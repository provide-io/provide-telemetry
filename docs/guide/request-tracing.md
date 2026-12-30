# Trace an HTTP request across services

Suppose a storefront handles `GET /users/42` and calls a profile service.
With both adapters installed, the storefront's server span has a client
child. The profile service receives that child's ID in `traceparent` and
starts its own server span. All three spans share a trace ID. Logs in each
handler carry that handler's request and session context.

Configure telemetry once at startup. Install the server adapter around the
routes you want to trace and use the client adapter on outgoing calls.
Each integration is optional.

| SDK | Server | Client | Ignore outside trace context |
| --- | --- | --- | --- |
| Python | `provide.telemetry.asgi.TelemetryMiddleware` | `provide.telemetry.httpx2.TelemetryTransport` or `AsyncTelemetryTransport` with the `httpx2` extra; the same two in `provide.telemetry.httpx` with the `httpx` extra | `trust_incoming_trace=False` |
| TypeScript | `telemetryMiddleware()` from `@provide-io/telemetry/express` | `createTracedFetch()` from `@provide-io/telemetry` | `{ trustIncomingTrace: false }` |
| Go | `telemetry.HTTPMiddleware(mux)` | `telemetry.NewHTTPTransport(nil)` for the default transport, or pass your own | `telemetry.WithTrustIncomingTrace(false)` |
| Rust | `http_server::TelemetryLayer::default()` on an Axum router with feature `tower` | `http_client::send(&client, request).await` with feature `reqwest-client` | `TelemetryLayer { trust_incoming_trace: false }` |
| C# | `app.UseProvideTelemetry()` from `Provide.Telemetry.AspNetCore` | `new TelemetryHttpHandler(new HttpClientHandler())` from the core package | `new TelemetryOptions { TrustIncomingTrace = false }` |

## Python example

Install `provide-telemetry[otel,httpx2,fastapi]`. The ASGI middleware binds
the incoming trace before the handler runs. The transport automatically
injects the outgoing client span.

```python
import httpx2
from fastapi import FastAPI

from provide.telemetry import setup_telemetry
from provide.telemetry.asgi import TelemetryMiddleware
from provide.telemetry.httpx2 import AsyncTelemetryTransport

setup_telemetry()
# Let the middleware own server tracing and metrics.
app = FastAPI(telemetry={"tracing": False, "metrics": False})
app.add_middleware(TelemetryMiddleware, trust_incoming_trace=False)


@app.get("/users/{user_id}")
async def profile(user_id: int) -> dict:
    async with httpx2.AsyncClient(transport=AsyncTelemetryTransport()) as client:
        result = await client.get(f"https://profiles.example/users/{user_id}")
        result.raise_for_status()
        return result.json()
```

For an HTTPX client, install the `httpx` extra and import the same two
transports from `provide.telemetry.httpx`.

In a FastAPI application that already emits native HTTP spans, the framework
can choose a parent and record the query before middleware runs. The example
disables those native spans and metrics so the middleware controls both the
trust boundary and the recorded attributes.

For connection reuse, keep the client in your application's lifespan and
close it at shutdown. Wrap a custom transport by passing it to the constructor.
For other clients use `inject_traceparent(headers)` inside a `client_span`.
The equivalent helpers are `injectTraceparent`, `InjectTraceparent(ctx, headers)`,
`inject_traceparent(&mut headers)` and `Propagation.InjectTraceparent`.

## Where to trust a caller

Incoming W3C headers are trusted by default. A parent-based sampler can drop
a request if its caller sent an unsampled trace. Turn off incoming trust at
a public boundary to ignore `traceparent`, `tracestate` and `baggage` there.
Keep it on between trusted services. If an upstream framework or independent
instrumentation extracts those headers first, configure that component's
trust policy too.

The middleware reads `x-request-id` or generates a 32-digit hexadecimal ID.
It takes `x-session-id` first, then the `session_id` baggage entry when
trusted. These values correlate logs. They are caller-supplied data and
must never authorize a request. The client adapters send trace context.
Forward application-specific IDs separately if your application needs them.

Use one owner for HTTP instrumentation. A current local span on the server
or an existing outbound `traceparent` suppresses the corresponding span and
duration measurement. ASP.NET Core and HttpClient also use activity source
listeners to detect instrumentation. If automatic client instrumentation
runs inside a transport and only adds a header later, use that instrumentation
on its own.

## What to look for

- A matched server span uses the method and route template, such as
  `GET /users/{user_id}`. An unmatched request uses the method alone.
  Unknown methods use `HTTP` and the bounded method label `_OTHER`.
- Client spans use the method. Server 5xx, client 4xx and 5xx, and unhandled
  failures set error status. The original response or exception reaches the caller.
- HTTP span attributes can include the path. Keep secrets out of paths.
  The adapters omit query strings, URL credentials, fragments, headers and
  bodies from HTTP attributes. Duration labels omit the raw path and full URL.
- The histograms `http.server.request.duration` and
  `http.client.request.duration` record seconds through the SDK metric gates.
  A dropped span can still produce a measurement. Python's `auto_slo=True`
  adds the existing request count, error count and millisecond duration.

## Sampling logs and linking work

Set `PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE=true` to keep logs from sampled traces
and drop logs from unsampled traces at the log sampling step. Without a known
decision, the usual log rate and overrides apply. This option defaults to
false. It leaves level filtering, consent, backpressure and sanitization in
effect. Consider whether dropping a trace should also drop its error logs
before enabling it.

A batch may depend on many earlier requests. Supply their W3C traceparent
strings as span links. The current span remains the parent. Invalid links
are ignored. Python uses `with linked_span("batch", parents)`. TypeScript
and Rust use `links` on `SpanOptions`, and Go and C# use `Links`.
For ordinary operations the default span kind remains internal.

See the [shared cases](../../spec/request_tracing_fixtures.yaml) for exact
names, attributes and status decisions.
