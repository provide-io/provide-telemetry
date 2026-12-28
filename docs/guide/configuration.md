# Configuration Reference

Runtime configuration is typically driven by environment variables, parsed via
`TelemetryConfig.from_env()` / `ConfigFromEnv()`. Every SDK also accepts
in-memory config at setup — Python `setup_telemetry(config)`, TypeScript
`setupTelemetry(overrides)`, Go `WithConfig(*TelemetryConfig)`, Rust
`setup_telemetry(Some(config))`, C# `SetupTelemetry(config)` — so hosts that
re-exec or fork need not mutate process environment to configure telemetry.

Not every variable is read by every SDK. The tables below list the union; the
`applicability` list of each entry under `config_defaults` in
`spec/telemetry-api.yaml` is authoritative. The variables not read by all five:

| Variable | Read by |
|----------|---------|
| `PROVIDE_LOG_INCLUDE_CALLER`, `PROVIDE_LOG_SANITIZE` | Python, TypeScript, Go, C# |
| `PROVIDE_LOG_CODE_ATTRIBUTES` | Python, TypeScript, Go |
| `PROVIDE_LOG_PRETTY_KEY_COLOR`, `PROVIDE_LOG_PRETTY_VALUE_COLOR`, `PROVIDE_LOG_PRETTY_FIELDS`, `PROVIDE_LOG_MODULE_LEVELS` | Python, TypeScript, Go, Rust |
| `PROVIDE_BACKPRESSURE_*_MAXSIZE` | Python, TypeScript, Go, Rust |
| `PROVIDE_EXPORTER_*_BACKOFF_SECONDS`, `PROVIDE_EXPORTER_*_TIMEOUT_SECONDS`, `PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS` | Python, TypeScript, Go, Rust |
| `PROVIDE_EXPORTER_*_ALLOW_BLOCKING_EVENT_LOOP` | Python, Go |
| `PROVIDE_SLO_ENABLE_RED_METRICS`, `PROVIDE_SLO_ENABLE_USE_METRICS` | Python, TypeScript, Go, Rust |
| `PROVIDE_SLO_INCLUDE_ERROR_TAXONOMY` | Python, Go |
| `PROVIDE_SECURITY_MAX_ATTR_VALUE_LENGTH`, `PROVIDE_SECURITY_MAX_ATTR_COUNT` | Python, TypeScript, Go, Rust |
| `PROVIDE_SECURITY_MAX_NESTING_DEPTH` | Python, Go, Rust |

## Core

<!-- BEGIN GENERATED CONFIG: core -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_TELEMETRY_SERVICE_NAME` | str | `provide-service` | Service identity attached to all signals |
| `PROVIDE_TELEMETRY_ENV` | str | `dev` | Deployment environment tag (e.g. dev, staging, prod) |
| `PROVIDE_TELEMETRY_VERSION` | str | `0.0.0` | Application version tag |
| `PROVIDE_TELEMETRY_STRICT_SCHEMA` | bool | `false` | Master switch: when true, overrides event name strictness to on |
| `PROVIDE_TELEMETRY_STRICT_CONFIG` | bool | `false` | When true, a configuration value the SDK would otherwise warn about and ignore fails config parsing with ConfigurationError instead. Today that covers OTEL_METRICS_EXPORTER only (prometheus_metrics.metrics_exporter_warnings); it does not touch event-name strictness (PROVIDE_TELEMETRY_STRICT_SCHEMA) or values that are already errors. |
<!-- END GENERATED CONFIG: core -->

## Event Schema

<!-- BEGIN GENERATED CONFIG: event_schema -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_TELEMETRY_STRICT_EVENT_NAME` | bool | `false` | Require 3-5 dot-separated lowercase segments in event names |
| `PROVIDE_TELEMETRY_REQUIRED_KEYS` | str | `""` | Comma-separated list of keys every log event must contain |
<!-- END GENERATED CONFIG: event_schema -->

## Logging

<!-- BEGIN GENERATED CONFIG: logging -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_LOG_LEVEL` | str | `INFO` | Log level: TRACE, DEBUG, INFO, WARNING, ERROR, CRITICAL |
| `PROVIDE_LOG_FORMAT` | str | `console` | Renderer: console, json, or pretty |
| `PROVIDE_LOG_INCLUDE_TIMESTAMP` | bool | `true` | Add ISO-8601 timestamp to each log event |
| `PROVIDE_LOG_INCLUDE_CALLER` | bool | `true` | Add filename and line number to each log event |
| `PROVIDE_LOG_SANITIZE` | bool | `true` | Enable PII/sensitive field redaction in log output |
| `PROVIDE_LOG_PII_MAX_DEPTH` | int | `8` | Maximum nesting depth for PII/sensitive field traversal during sanitization |
| `PROVIDE_LOG_CODE_ATTRIBUTES` | bool | `false` | Attach code attributes to OTel log records |
| `PROVIDE_LOG_PRETTY_KEY_COLOR` | str | `dim` | ANSI color name for keys in pretty format (see named colors below) |
| `PROVIDE_LOG_PRETTY_VALUE_COLOR` | str | `""` | ANSI color name for values in pretty format (empty = default) |
| `PROVIDE_LOG_PRETTY_FIELDS` | str | `""` | Comma-separated field names to display in pretty format |
| `PROVIDE_LOG_MODULE_LEVELS` | str | `""` | Per-module log level overrides (e.g. provide.server=DEBUG,asyncio=WARNING) |
| `PROVIDE_LOG_OTLP_ENABLED` | bool | `true` | Enable OTLP log export (independent of PROVIDE_TRACE_ENABLED / PROVIDE_METRICS_ENABLED; set false to skip OTLP handler even when OTEL_EXPORTER_OTLP_ENDPOINT is set) |
<!-- END GENERATED CONFIG: logging -->

## Tracing

<!-- BEGIN GENERATED CONFIG: tracing -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_TRACE_ENABLED` | bool | `true` | Enable OTel tracing provider (falls back to no-op when false) |
| `PROVIDE_TRACE_SAMPLE_RATE` | float | `1.0` | Trace sampling rate (0.0-1.0) applied to the OTel SDK ParentBased(TraceIdRatioBased) sampler (and facade when no live provider); combined via min() with PROVIDE_SAMPLING_TRACES_RATE |
<!-- END GENERATED CONFIG: tracing -->

## Metrics

<!-- BEGIN GENERATED CONFIG: metrics -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_METRICS_ENABLED` | bool | `true` | Enable OTel metrics provider (falls back to in-process when false) |
| `OTEL_METRICS_EXPORTER` | str | `otlp` | Comma-separated metric exporters: otlp, prometheus, none. prometheus attaches the pull reader. Other values are warned about and ignored (see prometheus_metrics.metrics_exporter_warnings). |
| `OTEL_EXPORTER_PROMETHEUS_HOST` | str | `127.0.0.1` | Tier 3 bind host. Loopback by default (the OTel spec says localhost); a non-loopback value logs one warning at setup. |
| `OTEL_EXPORTER_PROMETHEUS_PORT` | int | `9464` | Tier 3 bind port. |
| `PROVIDE_METRICS_PROMETHEUS_LISTEN` | str | `false` | Start the Tier 3 listener: false, true, or auto (start it whenever prometheus is in OTEL_METRICS_EXPORTER). |
| `PROVIDE_METRICS_PROMETHEUS_PATH` | str | `/metrics` | Tier 3 path. Ignored by Tier 2, where the host picks the mount path. |
| `PROVIDE_METRICS_PROMETHEUS_TRANSLATION` | str | `UnderscoreEscapingWithSuffixes` | Metric and label name translation strategy; one of translation.strategies. |
| `PROVIDE_METRICS_PROMETHEUS_SCOPE_LABELS` | bool | `false` | Add otel_scope_name / otel_scope_version labels to every series. |
| `PROVIDE_METRICS_PROMETHEUS_TARGET_INFO` | bool | `true` | Emit the target_info series carrying resource attributes. |
| `PROVIDE_METRICS_HEALTH_OTLP` | bool | `false` | Also export the health metrics over OTLP as observable instruments. |
| `PROVIDE_METRICS_PROMETHEUS_RUNTIME` | bool | `false` | Add the process and language runtime series (process_*, go_*, python_*, nodejs_*, dotnet_*) to the pull endpoint. |
| `PROVIDE_METRICS_PROMETHEUS_WEB_CONFIG` | str | `""` | Path to a Prometheus web config file (the --web.config.file format) enabling TLS and/or basic auth on the Tier 3 listener. Empty means plain HTTP, no auth. |
<!-- END GENERATED CONFIG: metrics -->

### `OTEL_METRICS_EXPORTER` values

Entries are split on commas, trimmed and lowercased, and empty entries are
dropped. `otlp` and `prometheus` can be combined in any order. `none` on its
own turns metrics export off. An empty or unset value means `otlp`.

As the OpenTelemetry spec asks for an enum value an SDK does not recognise, any
other entry is ignored with a warning rather than failing setup:

| Value | Result |
|-------|--------|
| `console`, `logging` | OTel values this SDK does not implement: ignored, with a warning |
| anything else, e.g. `statsd` | ignored, with a warning |
| `none` next to another entry, e.g. `none,prometheus` | `none` is ignored, with a warning; the other entries apply |
| nothing usable left, e.g. `console` | the default `otlp` applies, with a warning |

Every SDK reports the same messages, for example
`OTEL_METRICS_EXPORTER: unknown exporter statsd, ignored`. Setup logs each one
once as `config.metrics_exporter.value_ignored`, and the health snapshot's
setup error lists them, joined with `; `. Setup itself succeeds.

Set `PROVIDE_TELEMETRY_STRICT_CONFIG=true` (see [Core](#core)) to make any of
these cases a `ConfigurationError` from config parsing instead, for example in
CI or tests. It currently applies only to `OTEL_METRICS_EXPORTER`; values that
are already errors stay errors whatever it is set to, and it does not affect
event-name strictness. The rules are `prometheus_metrics.metrics_exporter_warnings`
in `spec/telemetry-api.yaml`.

## OTLP Endpoints and Headers

These follow the [OpenTelemetry
specification](https://opentelemetry.io/docs/specs/otel/protocol/exporter/) for
environment-based configuration. Per-signal variables take precedence over the
shared fallback.

<!-- BEGIN GENERATED CONFIG: otlp -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | str | `""` | Shared OTLP endpoint (fallback for all signals) |
| `OTEL_EXPORTER_OTLP_HEADERS` | str | `""` | Shared OTLP headers (fallback for all signals) |
| `OTEL_EXPORTER_OTLP_LOGS_ENDPOINT` | str | `""` | Per-signal OTLP endpoint for logs |
| `OTEL_EXPORTER_OTLP_LOGS_HEADERS` | str | `""` | Per-signal OTLP headers for logs |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | str | `""` | Per-signal OTLP endpoint for traces |
| `OTEL_EXPORTER_OTLP_TRACES_HEADERS` | str | `""` | Per-signal OTLP headers for traces |
| `OTEL_EXPORTER_OTLP_METRICS_ENDPOINT` | str | `""` | Per-signal OTLP endpoint for metrics |
| `OTEL_EXPORTER_OTLP_METRICS_HEADERS` | str | `""` | Per-signal OTLP headers for metrics |
<!-- END GENERATED CONFIG: otlp -->

TLS for OTLP push is read by each signal's exporter builder rather than by
config parsing (`push_tls_env` under `prometheus_metrics` in
`spec/telemetry-api.yaml`), in every SDK. Each takes a PEM file path, and a
per-signal variable, when set, overrides the shared one for that signal:

| Variable | Per-signal overrides | Description |
|----------|----------------------|-------------|
| `OTEL_EXPORTER_OTLP_CERTIFICATE` | `OTEL_EXPORTER_OTLP_LOGS_CERTIFICATE`, `OTEL_EXPORTER_OTLP_TRACES_CERTIFICATE`, `OTEL_EXPORTER_OTLP_METRICS_CERTIFICATE` | CA certificates trusted for the OTLP endpoint |
| `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` | `OTEL_EXPORTER_OTLP_LOGS_CLIENT_CERTIFICATE`, `OTEL_EXPORTER_OTLP_TRACES_CLIENT_CERTIFICATE`, `OTEL_EXPORTER_OTLP_METRICS_CLIENT_CERTIFICATE` | Client certificate for mutual TLS |
| `OTEL_EXPORTER_OTLP_CLIENT_KEY` | `OTEL_EXPORTER_OTLP_LOGS_CLIENT_KEY`, `OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY`, `OTEL_EXPORTER_OTLP_METRICS_CLIENT_KEY` | Private key for the client certificate |

A configured file that cannot be read or loaded (a CA file with no PEM
certificate; a client certificate and key that do not form a pair) leaves that
signal's OTLP exporter unbuilt, logs `otlp.tls_file_unreadable` and records the
health snapshot's setup error naming the variable and path. Setup itself does
not fail, the other signals are unaffected, and the file is never silently
replaced by the system trust store.

## Sampling

<!-- BEGIN GENERATED CONFIG: sampling -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE` | bool | `false` | Use the active trace's sampled flag for logs. Without a decision, use the log sampling policy. |
| `PROVIDE_SAMPLING_LOGS_RATE` | float | `1.0` | Probability (0.0-1.0) of keeping a log event |
| `PROVIDE_SAMPLING_TRACES_RATE` | float | `1.0` | Probability (0.0-1.0) of keeping a trace span; combined via min() with PROVIDE_TRACE_SAMPLE_RATE and applied to the OTel SDK sampler (global tracer, instrumentations, facade) |
| `PROVIDE_SAMPLING_METRICS_RATE` | float | `1.0` | Probability (0.0-1.0) of keeping a metric observation |
<!-- END GENERATED CONFIG: sampling -->

### Trace sampling semantics

The effective traces rate is `min(PROVIDE_SAMPLING_TRACES_RATE,
PROVIDE_TRACE_SAMPLE_RATE)`. When a live OTel `TracerProvider` is installed,
that rate is applied as `ParentBased(TraceIdRatioBased(rate))` on the SDK
provider — so the global tracer, auto-instrumentation (e.g. gRPC), and the
library facade share one sampling authority. Rate `0` drops root spans; rate `1`
samples all.

When no live provider is installed (noop path), the same rate gates the facade
`should_sample` / `ShouldSample` path only. Changing the sample rate after a
real provider is installed requires process restart (OTel global provider
limits), not in-process hot-reload.

## Backpressure

<!-- BEGIN GENERATED CONFIG: backpressure -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_BACKPRESSURE_LOGS_MAXSIZE` | int | `0` | Max queued log events (0 = unlimited) |
| `PROVIDE_BACKPRESSURE_TRACES_MAXSIZE` | int | `0` | Max queued trace spans (0 = unlimited) |
| `PROVIDE_BACKPRESSURE_METRICS_MAXSIZE` | int | `0` | Max queued metric observations (0 = unlimited) |
<!-- END GENERATED CONFIG: backpressure -->

## Exporter Resilience

Per-signal retry, backoff, timeout, and failure policy. Each variable is
prefixed with `PROVIDE_EXPORTER_{SIGNAL}_` where `{SIGNAL}` is `LOGS`, `TRACES`,
or `METRICS`.

<!-- BEGIN GENERATED CONFIG: exporter -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_EXPORTER_LOGS_RETRIES` | int | `0` | Max retry attempts for log export |
| `PROVIDE_EXPORTER_TRACES_RETRIES` | int | `0` | Max retry attempts for trace export |
| `PROVIDE_EXPORTER_METRICS_RETRIES` | int | `0` | Max retry attempts for metric export |
| `PROVIDE_EXPORTER_LOGS_BACKOFF_SECONDS` | float | `0.0` | Delay between retry attempts for logs |
| `PROVIDE_EXPORTER_TRACES_BACKOFF_SECONDS` | float | `0.0` | Delay between retry attempts for traces |
| `PROVIDE_EXPORTER_METRICS_BACKOFF_SECONDS` | float | `0.0` | Delay between retry attempts for metrics |
| `PROVIDE_EXPORTER_LOGS_TIMEOUT_SECONDS` | float | `10.0` | Per-attempt timeout for log export |
| `PROVIDE_EXPORTER_TRACES_TIMEOUT_SECONDS` | float | `10.0` | Per-attempt timeout for trace export |
| `PROVIDE_EXPORTER_METRICS_TIMEOUT_SECONDS` | float | `10.0` | Per-attempt timeout for metric export |
| `PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS` | float | `5.0` | Hard deadline for shutdown_logging() flush+shutdown — prevents process-exit hangs when the logs OTLP endpoint is unreachable; remaining records are dropped if exceeded |
| `PROVIDE_EXPORTER_LOGS_FAIL_OPEN` | bool | `true` | On exhausted retries: true = drop silently, false = raise |
| `PROVIDE_EXPORTER_TRACES_FAIL_OPEN` | bool | `true` | On exhausted retries: true = drop silently, false = raise |
| `PROVIDE_EXPORTER_METRICS_FAIL_OPEN` | bool | `true` | On exhausted retries: true = drop silently, false = raise |
| `PROVIDE_EXPORTER_LOGS_ALLOW_BLOCKING_EVENT_LOOP` | bool | `false` | Allow retries/backoff inside an async event loop for logs |
| `PROVIDE_EXPORTER_TRACES_ALLOW_BLOCKING_EVENT_LOOP` | bool | `false` | Allow retries/backoff inside an async event loop for traces |
| `PROVIDE_EXPORTER_METRICS_ALLOW_BLOCKING_EVENT_LOOP` | bool | `false` | Allow retries/backoff inside an async event loop for metrics |
<!-- END GENERATED CONFIG: exporter -->

## SLO

<!-- BEGIN GENERATED CONFIG: slo -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_SLO_ENABLE_RED_METRICS` | bool | `false` | Emit RED (Rate/Error/Duration) HTTP metrics |
| `PROVIDE_SLO_ENABLE_USE_METRICS` | bool | `false` | Emit USE (Utilization/Saturation/Errors) resource metrics |
| `PROVIDE_SLO_INCLUDE_ERROR_TAXONOMY` | bool | `true` | Auto-classify errors into server/client/internal taxonomy |
<!-- END GENERATED CONFIG: slo -->

## Security

<!-- BEGIN GENERATED CONFIG: security -->
| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_SECURITY_MAX_ATTR_VALUE_LENGTH` | int | `1024` | Maximum string length for log attribute values (truncated beyond this) |
| `PROVIDE_SECURITY_MAX_ATTR_COUNT` | int | `64` | Maximum number of attributes per log event (excess keys dropped) |
| `PROVIDE_SECURITY_MAX_NESTING_DEPTH` | int | `8` | Maximum nesting depth for dict/list attribute values |
<!-- END GENERATED CONFIG: security -->

## Consent

Read by the consent subsystem, not parsed by `TelemetryConfig.from_env()` — so
it does not appear in the generated tables above and is not part of the
config-parity contract. Every SDK reads it at the same two points: explicit
setup (`setup_telemetry()` / `setupTelemetry()` / `SetupTelemetry()`) and the
lazy logger path taken when a logger is requested before setup. A process that
never calls setup still honours the variable on its first `get_logger()`.

Precedence: the environment wins at setup time over a level set in code before
it; a `set_consent_level()` call made *after* setup is never overwritten (the
lazy path only runs while setup has not happened).

| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `PROVIDE_CONSENT_LEVEL` | str | `FULL` | Consent gate for telemetry collection: `FULL`, `FUNCTIONAL`, `MINIMAL`, or `NONE`. Parsed case-insensitively after trimming whitespace. Unset or blank (empty / whitespace-only) is a no-op — a level chosen in code survives setup. Any other value fails closed: consent becomes `NONE` and a warning naming the value is emitted once per process (Python `RuntimeWarning`, TypeScript `console.warn`, Go/Rust/C# stderr), so a misspelled opt-out stops collection rather than silently leaving it at `FULL`. Read at `setup_telemetry()` and on the first `get_logger()` before setup; a `set_consent_level()` made after setup is never overwritten by it. |

## OpenObserve (Examples and E2E Only)

These are not parsed by `TelemetryConfig.from_env()` but are used by the example
scripts and E2E tests.

| Variable | Type | Default | Description |
|----------|------|---------|-------------|
| `OPENOBSERVE_URL` | str | — | OpenObserve API base URL |
| `OPENOBSERVE_USER` | str | — | OpenObserve basic auth username |
| `OPENOBSERVE_PASSWORD` | str | — | OpenObserve basic auth password |
| `OPENOBSERVE_REQUIRED_SIGNALS` | str | `logs` | Comma-separated signals to verify in E2E tests |

## Sending Metrics to Prometheus

Prometheus 3 accepts OTLP directly, so the ordinary OTLP metrics exporter works
with it in every SDK; no Prometheus-specific setting is needed. Start
Prometheus with `--web.enable-otlp-receiver` (the `prometheus` service in
`docker-compose.yml` does) and point the metrics endpoint at it:

```bash
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=http://localhost:9090/api/v1/otlp/v1/metrics
# or, with the shared endpoint, the SDK appends /v1/metrics itself:
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:9090/api/v1/otlp
```

What to expect on the Prometheus side:

- `job` is the service name and `instance` is `service.instance.id`. Other
  resource attributes land on the `target_info` series unless they are listed
  under `otlp.promote_resource_attributes` (see `infra/prometheus/prometheus.yml`).
- Names are translated by Prometheus according to `otlp.translation_strategy`.
  With the default, `UnderscoreEscapingWithSuffixes`, dots become underscores,
  counters gain `_total` and units become suffixes: a histogram
  `http.request.duration` with unit `ms` is stored as
  `http_request_duration_milliseconds_bucket`, `_sum` and `_count`.
- Prometheus rejects delta temporality by default. The SDKs export cumulative
  metrics, which is what it expects.
- Units reach Prometheus from every SDK. In Rust the first
  `counter()`/`gauge()`/`histogram()` to record under a name fixes its unit and
  description until teardown; a later one with the same name and a different
  unit reuses the first instrument rather than exporting a second stream.

For a Prometheus that requires TLS or basic auth (its `--web.config.file`),
use the standard OTLP variables:

```bash
OTEL_EXPORTER_OTLP_METRICS_ENDPOINT=https://prom.example:9090/api/v1/otlp/v1/metrics
OTEL_EXPORTER_OTLP_METRICS_HEADERS="Authorization=Basic%20<base64 of user:password>"
OTEL_EXPORTER_OTLP_METRICS_CERTIFICATE=/etc/ssl/private-ca.crt   # only for a private CA
```

Python, TypeScript, Go, C# and Rust honour all three, and the
`_CLIENT_CERTIFICATE` / `_CLIENT_KEY` variables for mutual TLS (see
[OTLP Endpoints and Headers](#otlp-endpoints-and-headers)). A file that cannot
be read or loaded leaves that signal's exporter unbuilt with the health
snapshot's setup error set, so check `get_health_snapshot()` when nothing
arrives.

The `prometheus-push` job in `.github/workflows/ci-contracts.yml` pushes from
all five SDKs to real Prometheus instances (plain, basic auth, and TLS with a
private CA plus basic auth) and checks every series it reads back.

## Serving Metrics for Prometheus to Scrape (Go, Python, TypeScript, C#, Rust)

The Go, Python, TypeScript (Node only; the browser build has no pull support),
C# and Rust SDKs can also serve metrics for Prometheus to pull; see
`docs/plans/2026-10-10-prometheus-metrics-design.md`.

Add `prometheus` to `OTEL_METRICS_EXPORTER` (`prometheus` alone, or
`otlp,prometheus` to push as well), then either mount the handler on a server
you already run:

```go
import provideotel "github.com/provide-io/provide-telemetry/go/otel"

mux.Handle("/metrics", provideotel.MetricsHandler())
```

```python
from provide.telemetry import metrics_handler

app.mount("/metrics", metrics_handler())  # any ASGI framework; render_prometheus() for others
```

```typescript
import { metricsHandler } from '@provide-io/telemetry/prometheus';

app.get('/metrics', metricsHandler()); // node:http, Express or Connect; renderPrometheus() for others
```

(In TypeScript the reader is attached by `registerOtelProviders()`, which also
starts the listener described next.)

```csharp
using Provide.Telemetry.OpenTelemetry;

// MetricsHandler is framework-neutral: copy its status, headers and body onto
// your server's response. RenderPrometheus(accept) returns just body and content type.
app.MapMethods("/metrics", ["GET", "HEAD"], (HttpContext ctx) =>
{
    var r = PrometheusMetrics.MetricsHandler(ctx.Request.Method, ctx.Request.Headers.Accept);
    foreach (var (name, value) in r.Headers) ctx.Response.Headers[name] = value;
    ctx.Response.StatusCode = r.Status;
    return ctx.Response.Body.WriteAsync(r.Body).AsTask();
});
```

```rust
// Framework-neutral: pass the request's method and Accept header, write back
// the status, headers and body. render_prometheus(accept) returns (body, content type).
let response = provide_telemetry::metrics_handler(method, accept);
```

or let the SDK run its own listener with `PROVIDE_METRICS_PROMETHEUS_LISTEN=true`.
It binds `127.0.0.1:9464` and serves `/metrics` unless
`OTEL_EXPORTER_PROMETHEUS_HOST`, `OTEL_EXPORTER_PROMETHEUS_PORT` and
`PROVIDE_METRICS_PROMETHEUS_PATH` say otherwise. To require TLS or basic auth,
point `PROVIDE_METRICS_PROMETHEUS_WEB_CONFIG` at a file in the format
Prometheus itself takes as `--web.config.file` (Python needs the
`provide-telemetry[prometheus]` extra to read it, TypeScript the optional
`yaml` and `bcryptjs` packages; Rust needs the `prometheus-listener` cargo
feature for the listener at all):

```yaml
tls_server_config:
  cert_file: server.crt        # relative paths resolve against this file
  key_file: server.key
  client_ca_file: clients.crt  # optional: require client certificates
  min_version: TLS12           # or TLS13
basic_auth_users:
  scraper: $2a$10$...          # bcrypt hash, e.g. htpasswd -nBC 10 scraper
```

Only those keys are accepted. If the file or a certificate it names has a
problem, the listener does not start (it never falls back to plain HTTP); the
reason is logged (`otel.prometheus_listener_failed` in Go,
`metrics.prometheus_listener.failed` in Python, TypeScript, C# and Rust) and
appears as the health snapshot's setup error. Certificates are re-read when
they change.

The scrape also carries the SDK's own health as `provide_telemetry_*` series
(`provide_telemetry_export_failures_total{signal}`,
`provide_telemetry_circuit_state{signal}` and so on), which stay visible when
OTLP export is failing. Set `PROVIDE_METRICS_HEALTH_OTLP=true` to export the
same series over OTLP as well; a scrape still carries each one once.
Callback-reported values use observable instruments,
whose callbacks run on each scrape: `NewObservableGauge`,
`NewObservableCounter` and `NewObservableUpDownCounter` in Go;
`observable_gauge`, `observable_counter` and `observable_up_down_counter` in
Python and Rust, each taking a zero-argument callback that returns
`Observation`s and returning a handle with `unregister()`; `observableGauge`, `observableCounter`
and `observableUpDownCounter` in TypeScript, whose callback returns (or
resolves to) `{ value, attributes }` observations; `ObservableGauge`,
`ObservableCounter` and `ObservableUpDownCounter` on `ProvideTelemetry` in C#,
whose `Func<IEnumerable<Observation>>` callback returns an
`ObservableInstrument` with `Unregister()`. In C# the listener and the handler
live in `Provide.Telemetry.OpenTelemetry`; the core package stays
OpenTelemetry-free.

### Health series in your own registry

A host that scrapes its own Prometheus client registry, for example because it
brings its own `MeterProvider`, can add the `provide_telemetry_*` series to it.
The prefix is optional and goes in front of every name as written, so include the
separator. Values are read at each scrape.

```python
register_health_metrics(registry, "myapp_")  # prometheus_client CollectorRegistry
```

```typescript
import { registerHealthMetrics } from '@provide-io/telemetry/prometheus';

registerHealthMetrics(registry, 'myapp_'); // prom-client Registry
```

```go
err := otel.RegisterHealthMetrics(registry, "myapp_") // client_golang Registerer
```

```rust
// Needs the `prometheus-client` cargo feature.
provide_telemetry::register_health_metrics(&mut registry, "myapp_"); // prometheus-client Registry
```

```csharp
PrometheusMetrics.RegisterHealthMetrics(registry, "myapp_"); // prometheus-net CollectorRegistry
```

### Moving from a Prometheus client

A host that already has metrics in its own Prometheus client registry can move
them over one at a time, on one scrape endpoint and without renaming a series.

**Serve both from one endpoint.** `attach_prometheus_registry(registry)` adds
the host's registry to the SDK's handler, `render_prometheus()` and listener,
after the SDK's own series:

| Language | Call | Registry |
|---|---|---|
| Python | `attach_prometheus_registry(registry)` | `prometheus_client.CollectorRegistry` |
| TypeScript | `attachPrometheusRegistry(registry)` from `@provide-io/telemetry/prometheus` | `prom-client` `Registry` |
| Go | `otel.AttachPrometheusRegistry(prometheus.DefaultGatherer)` | any `client_golang` `Gatherer` |
| Rust | `attach_prometheus_registry(registry)` (cargo feature `prometheus-client`) | `Arc<prometheus_client::registry::Registry>` |
| C# | `PrometheusMetrics.AttachPrometheusRegistry(registry)` | `prometheus-net` `CollectorRegistry` |

The matching `detach` call undoes it. A name served twice is a broken scrape, so
a family the SDK already serves is left out of the host's part, and
`metrics.prometheus.duplicate_family` is logged once: delete the old metric when
you add the new one. The attached registry is served even before setup, after
shutdown, or with metrics disabled, when the endpoint would otherwise answer
503, so a host's own metrics do not depend on the SDK.

In C#, attach a custom registry rather than `Metrics.DefaultRegistry` where you
can: prometheus-net's default registry also republishes every .NET `Meter`, the
SDK's included, under names of its own. `Metrics.SuppressDefaultMetrics` turns
that off.

**Keep the names.** By default a counter gains `_total` and a unit becomes a
suffix. `PROVIDE_METRICS_PROMETHEUS_TRANSLATION=NoTranslation` serves every name
exactly as it was written. It covers the whole endpoint and does not change OTLP.
OpenTelemetry has the last word on which names an instrument may have: some of
its SDKs refuse a name that contains a `:` or starts with `_`, and Python's
lowercases every name.

**Replace a custom collector.** Metrics computed from one snapshot of the host's
state belong in an observable group: one callback, run once per collection,
reports them all. A series it stops reporting disappears.

```python
from provide.telemetry import ObservableSpec, Observation, observable_group


def report() -> dict[str, list[Observation]]:
    vms = snapshot()  # one lock, one query
    return {
        "vm_count": [Observation(len(vms))],
        "vm_cpu_seconds_total": [Observation(vm.cpu, {"vm": vm.name}) for vm in vms],
    }


observable_group([ObservableSpec("vm_count", "gauge"), ObservableSpec("vm_cpu_seconds_total", "counter")], report)
```

```go
telemetry.NewObservableGroup([]telemetry.ObservableSpec{
	{Name: "vm_count", Kind: telemetry.ObservableKindGauge},
	{Name: "vm_cpu_seconds_total", Kind: telemetry.ObservableKindCounter},
}, func(ctx context.Context) map[string][]telemetry.Observation {
	vms := snapshot()
	cpu := make([]telemetry.Observation, 0, len(vms))
	for _, vm := range vms {
		cpu = append(cpu, telemetry.Observation{Value: vm.CPU, Attrs: []slog.Attr{slog.String("vm", vm.Name)}})
	}
	return map[string][]telemetry.Observation{
		"vm_count": {{Value: float64(len(vms))}}, "vm_cpu_seconds_total": cpu,
	}
})
```

It is `observableGroup` in TypeScript, `observable_group` in Rust and
`ObservableGroup` in C#. Observables report counters and gauges; a histogram has
to be recorded as it happens.

**Keep the runtime series.** `PROVIDE_METRICS_PROMETHEUS_RUNTIME=true` serves the
process and runtime series under the names the language's Prometheus client gives
them (`go_*`, `python_*`, `nodejs_*`, `dotnet_*`, `process_*`). Python needs the
`provide-telemetry[prometheus]` extra, TypeScript the `prom-client` package. Rust reads
`process_*` from `/proc` itself, on Linux only.

**Whole-number counters.** `Counter` takes integers in Go and C#. For fractional
amounts use `NewFloatCounter` in Go or `FloatCounter` in C#.

## Resource Attributes

Every emitted trace, metric, and log carries an OTel **Resource** identifying
the service. Three identity attributes are populated from configuration:

| Resource attribute        | Config field / env var                          | Default           |
|---------------------------|-------------------------------------------------|-------------------|
| `service.name`            | `PROVIDE_TELEMETRY_SERVICE_NAME`                | `provide-service` |
| `deployment.environment`  | `PROVIDE_TELEMETRY_ENV`                          | `dev`             |
| `service.version`         | `PROVIDE_TELEMETRY_VERSION`                      | `0.0.0`           |

The standard OTel resource env vars — `OTEL_SERVICE_NAME` and
`OTEL_RESOURCE_ATTRIBUTES` (e.g.
`host.name=web-1,service.instance.id=abc,k8s.pod.name=…`) — are also honored, so
deployment/ops can attach attributes without a custom provider.

### Precedence

Identity attributes resolve on a single ladder, lowest to highest:

```
framework default  <  OTEL_* env  <  explicit config
```

- **Explicit config wins.** An identity attribute is treated as *explicitly set*
  only when its configured value differs from the framework default. Such a
  value overrides any `OTEL_*` env value, so an app that names itself `checkout`
  is never silently renamed by an ambient `OTEL_RESOURCE_ATTRIBUTES` injected by
  a platform.
- **Env fills the unset.** If an identity attribute is left at its default,
  `OTEL_SERVICE_NAME` / `OTEL_RESOURCE_ATTRIBUTES` fills it.
- **Additive env keys always merge.** Non-identity keys (`host.name`,
  `service.instance.id`, `k8s.*`, …) are always attached.

This ladder is identical across Python, TypeScript, Go, Rust, and C# — all five
emit the same attribute keys (`service.name`, `deployment.environment`,
`service.version`) — and the shared `resource_precedence` contract in
`spec/behavioral_fixtures.yaml` pins the "explicit = differs from default" gate
that every implementation applies. C#'s builder is
`csharp/src/Provide.Telemetry/ResourceBuilder.cs`, and its
`ResourcePrecedence_ServiceNameFromEnv` test is the C# entry for the
`resource_precedence` category in `spec/fixture_test_ids.yaml`.

## Parsing Notes

### Boolean Parsing

Boolean environment variables are parsed case-insensitively. The following
values are treated as **true**: `1`, `true`, `yes`, `on`. The following values
are treated as **false**: `0`, `false`, `no`, `off`. Empty or whitespace-only
values resolve to the field default. Any other non-empty value is rejected as
invalid configuration.

### OTLP Header Format

OTLP header variables use comma-separated `key=value` pairs following the OTel
spec:

```
OTEL_EXPORTER_OTLP_HEADERS="Authorization=Bearer%20token123,X-Custom=value"
```

Keys and values are URL-decoded. Malformed pairs (missing `=`) are silently
ignored with a warning.
