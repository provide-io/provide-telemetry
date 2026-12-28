# Using provide-telemetry in an async tokio/axum service

This guide is for the Rust crate. It follows one request through an axum
service: the caller's trace context comes in, a span covers the request,
spawned work stays in the same trace, an outgoing call carries the trace on,
and the request is counted under its route. The code is the runnable example in
[`rust/examples/async_service/`](../../rust/examples/async_service/), which a
test runs end to end.

## Features to enable

| Feature set | Logs | Traces | Metrics | Needs a C compiler |
|---|---|---|---|---|
| none | console or JSON on stderr | span ids in logs | counted in process, not exported | no |
| `prometheus-client` | same | same | health series in a registry you own | no |
| `otel-plain-http` | + OTLP over `http://` | + OTLP over `http://` | + OTLP over `http://`, and the Prometheus pull endpoint with labels and histogram buckets | no |
| `otel` | + `https://` collectors | + `https://` collectors | + `https://` collectors | yes |
| `otel-grpc` | + OTLP over gRPC | + OTLP over gRPC | + OTLP over gRPC | yes |
| `prometheus-listener` | | | + a standalone HTTPS listener with basic auth | yes |

`otel-plain-http` is the choice for a service that talks to a collector on the
same host or the same private network, and for a static binary:

```toml
[dependencies]
provide-telemetry = { version = "0.12", features = ["otel-plain-http"] }
```

With it an `https://` endpoint, or a certificate setting, is refused at setup
with a message that names the `otel` feature. Nothing is sent in clear text to
an endpoint that was configured for TLS.

## Setup and shutdown

Call `setup_telemetry` inside the tokio runtime, because the exporters start
their workers on it. Call `shutdown_telemetry` after the server has stopped
taking requests, so the last spans and log records are sent. It blocks while it
waits, so run it on the blocking pool.

```rust
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    setup_telemetry(None)?; // reads the environment

    let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal()) // SIGINT or SIGTERM
        .await?;

    tokio::task::spawn_blocking(|| shutdown_telemetry(Some(5.0))).await??;
    Ok(())
}
```

The environment for a collector on the same host and a scrape endpoint:

```text
PROVIDE_TELEMETRY_SERVICE_NAME=my-service
OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318
OTEL_METRICS_EXPORTER=prometheus,otlp
```

## One request

A middleware does the per-request work once, for every route.

```rust
async fn request_telemetry(request: Request, next: Next) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_string();
    let method = request.method().as_str().to_string();
    let headers = request.headers();
    let inbound = extract_w3c_context(
        header_text(headers, "traceparent"),
        header_text(headers, "tracestate"),
        header_text(headers, "baggage"),
    );
    let started = Instant::now();

    let response = capture_context()
        .scope(async move {
            let _caller = bind_propagation_context(inbound);
            trace_async("http.request", |span| async move {
                span.set_attribute("http.route", &route);
                let response = next.run(request).await;
                if response.status().is_server_error() {
                    span.record_error(&format!("HTTP {}", response.status()));
                }
                response
            })
            .await
        })
        .await;

    record_red_metrics(&route, &method, response.status().as_u16(), elapsed_ms(started));
    response
}
```

What each part is for:

- **`extract_w3c_context` and `bind_propagation_context`** make the caller's
  span the parent. Invalid headers are dropped, not passed on.
- **`trace_async`** opens the request span as a child of it. The span's ids are
  current at every poll of the request's future, on whichever worker thread
  polls it, so every log record written while handling the request carries
  them. The span ends when the response is ready, and also when the client
  disconnects and axum drops the future.
- **`capture_context().scope(...)`** gives the request a context of its own.
  A connection's task serves many requests; without the scope, what one request
  binds would have to be undone by hand before the next.
- **`span.set_attribute` and `span.record_error`** apply the PII rules, secret
  detection, the classification policy and the cardinality limits before the
  value is stored or exported.

## Metrics by route template

`record_red_metrics` counts the request, counts it as an error for a 5xx
status, and records its duration. Pass the route template (`/items/{id}`), which
axum provides as `MatchedPath`, and never the path (`/items/17`): a label value
per id is a time series per id. The cardinality limits are a second line of
defence, not a reason to pass raw paths.

Your own instruments work the same way:

```rust
let queue_wait = histogram("jobs.queue_wait", Some("Time in queue"), Some("ms"))
    .with_boundaries(&[5.0, 50.0, 500.0]);
queue_wait.record(12.0, Some(BTreeMap::from([("queue".into(), "email".into())])));
```

## The Prometheus endpoint

`metrics_handler` takes the request method and the `Accept` header and returns
a status, headers and a body. It needs no HTTP server of its own, so no TLS
library either:

```rust
async fn metrics(request: Request) -> Response {
    let accept = header_text(request.headers(), "accept");
    let reply = metrics_handler(request.method().as_str(), accept);
    let mut response = Response::new(Body::from(reply.body));
    *response.status_mut() = StatusCode::from_u16(reply.status).unwrap();
    for (name, value) in reply.headers {
        response.headers_mut().insert(name, value.parse().unwrap());
    }
    response
}
```

Mount it outside the telemetry middleware so scrapes are not counted as
requests. It answers 503 with a one-line reason until setup has attached the
pull reader (`OTEL_METRICS_EXPORTER` includes `prometheus`) and after shutdown.

## Spawned tasks and blocking threads

A task started with `tokio::spawn`, and a closure passed to `spawn_blocking`,
start with an empty context. Without help, their log records have no trace id
and their spans start new traces. Capture the context where the work is
started and enter it where the work runs:

```rust
// Async work: the context is entered at every poll.
tokio::spawn(capture_context().scope(trace_async("items.audit", |_span| async {
    audit().await;
})));

// Blocking work: the context is entered for the duration of the call.
let context = capture_context();
let sum = tokio::task::spawn_blocking(move || context.run(|| checksum(&payload))).await?;
```

Use `scope` for futures you join inside one task as well (`tokio::join!`,
`select!`, `FuturesUnordered`): they share the task, so without a scope they
share one context.

## Outgoing calls

`inject_traceparent` writes `traceparent`, and `tracestate` when one came in,
for the current span. Call it inside the span that covers the call, so the
callee's spans become children of that span:

```rust
let body = trace_async("upstream.get_price", |span| async move {
    let mut trace_headers: Vec<(String, String)> = Vec::new();
    inject_traceparent(&mut trace_headers);
    let mut call = client.get(url);
    for (name, value) in trace_headers {
        call = call.header(name, value);
    }
    match call.send().await {
        Ok(reply) => reply.text().await.unwrap_or_default(),
        Err(error) => {
            span.record_error(&error.to_string());
            String::new()
        }
    }
})
.await;
```

Baggage is not written. It can carry data the callee should not see, so sending
it is a per-callee decision: `outgoing_propagation_context().baggage` has the
value when you want to send it.

## A static binary

The `otel-plain-http` feature set has no C or assembly dependency, so it builds
for musl with the Rust toolchain alone:

```text
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
```

`cargo tree --target x86_64-unknown-linux-musl -e normal,build | grep -- -sys`
prints nothing for this feature set. With `otel`, `otel-grpc` or
`prometheus-listener` it lists `aws-lc-sys`, which needs a C compiler for the
target.

## What it costs

Measured with [`rust/benches/async_service.rs`](../../rust/benches/async_service.rs)
(`cargo bench --bench async_service`) on an 8-core x86-64 laptop, default
features, no exporter installed. Treat the numbers as orders of magnitude and
run the benchmark on your own hardware.

| Operation | Time |
|---|---|
| Read the context inside a scope | 49 ns |
| Bind one field inside a scope | 224 ns |
| One event with four fields, written | 6.1 µs |
| One event with four fields, filtered out by level | 200 ns |
| Counter add with three labels | 240 ns |
| Histogram record with three labels | 250 ns |
| Open and close a span with `trace` | 190 ns |
| Open and close a span with `trace_async` | 260 ns |
| Extract a `traceparent` | 85 ns |
| Build the outgoing `traceparent` | 270 ns |

A request that does what the example does (one extract, one request span, one
child span, one outgoing header, the RED metrics and one log event) spends
about 8 µs in telemetry, and the log event is three quarters of that.

Context inside a scope is lock-free. Outside one, in a bare `tokio::spawn`
task, every read and bind takes a lock shared by all tasks: 78 ns alone, and
about 160 ns per read when 64 tasks on four workers read at once, where a
scoped read stays at 17 ns per task. That is one more reason to wrap spawned
work in `capture_context().scope(...)`.

Binary size of a program that uses every signal
(`examples/async_service/src/bin/size_probe.rs`), built static for
`x86_64-unknown-linux-musl` with `opt-level = "s"`, LTO, one codegen unit,
`panic = "abort"` and symbols stripped:

| Feature set | Size |
|---|---|
| none | 2.0 MiB |
| `prometheus-client` | 2.0 MiB |
| `otel-plain-http` | 3.2 MiB |

The example service itself, with axum and an HTTP client, is 3.5 MiB.

TLS is the larger step. The same program linked against glibc is 1.9 MiB with
no features, 3.1 MiB with `otel-plain-http` and 4.8 MiB with `otel`.
