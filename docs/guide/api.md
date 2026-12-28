# API Reference

All public symbols are exported from `provide.telemetry`. Import everything from
the top-level package:

```python
from provide.telemetry import setup_telemetry, get_logger, trace
```

Rust follows the same top-level contract from `rust/src/lib.rs`, but
context-setting APIs return guards so prior state is restored automatically when
the guard drops.

This document is the shared semantic contract for Python, TypeScript, Go, Rust,
and C#. Names and signatures vary by language, but the behavioral guarantees
described here are the parity target.

## Contents

- [Setup and Lifecycle](#setup-and-lifecycle)
- [Runtime Configuration](#runtime-configuration)
- [Logging](#logging)
- [Tracing](#tracing)
- [Metrics](#metrics)
- [Session Context](#session-context)
- [Error Fingerprinting](#error-fingerprinting)
- [Event Schema](#event-schema)
- [ASGI Integration](#asgi-integration)
- [W3C Propagation](#w3c-propagation)
- [Sampling Policies](#sampling-policies)
- [Backpressure Policies](#backpressure-policies)
- [Exporter Resilience Policies](#exporter-resilience-policies)
- [PII Sanitization](#pii-sanitization)
- [Cardinality Guards](#cardinality-guards)
- [Health and Self-Observability](#health-and-self-observability)
- [SLO Helpers](#slo-helpers)
- [Exceptions](#exceptions)
- [Config Dataclasses](#config-dataclasses)
- [Rust Notes](#rust-notes)

## Setup and Lifecycle

### `setup_telemetry(config: TelemetryConfig | None = None) -> TelemetryConfig`

Initialize logging, tracing, and metrics providers. Lock-protected and
idempotent — safe to call concurrently. Accepts an optional config; defaults to
`TelemetryConfig.from_env()`. Returns the applied config.

> **Per-language signatures:** Python accepts an optional `TelemetryConfig` object.
> TypeScript accepts `Partial<TelemetryConfig>` overrides merged over env config.
> Go reads env vars by default and accepts functional `SetupOption` arguments,
> including `WithConfig(*TelemetryConfig)` for in-memory config (preferred for
> hosts that re-exec or fork and must not mutate process environment).
> Rust takes `Option<TelemetryConfig>` (`None` reads env vars) and C# an optional
> `TelemetryConfig`.
> Env is the common default; in-memory / override config is preferred when hosts
> own process lifecycle.
>
> Exporter/provider initialization is fail-open by default: if OTLP provider
> construction fails, setup still succeeds and the affected signals remain on
> the local fallback path.

### `flush_telemetry(timeout_seconds: float | None = None) -> bool`

Drain without teardown: force-flush every provider *we* installed and leave them
installed and usable. Use it where records must be out before control returns —
a request boundary, a checkpoint, a serverless freeze — rather than shutting
telemetry down and paying to set it up again.

The deadline defaults to the bounded-shutdown one
(`PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS`, 5.0s). Unlike
`shutdown_telemetry`, an expired deadline is **reported, not swallowed** — a
caller flushing to be sure its records are out needs to learn when they were
not. Every signal gets its attempt even when an earlier one is abandoned or
fails.

Signature and return shape are idiomatic per language:

| Language | Signature | Per-call deadline |
| --- | --- | --- |
| Python | `flush_telemetry(timeout_seconds: float \| None = None) -> bool` | `timeout_seconds` |
| TypeScript | `flushTelemetry(timeoutMs?: number): Promise<boolean>` | `timeoutMs` |
| Go | `FlushTelemetry(ctx context.Context) error` | via `ctx` deadline |
| Rust | `flush_telemetry() -> Result<(), TelemetryError>` | config only |
| C# | `FlushTelemetry(TimeSpan? timeout = null) -> FlushResult` | `timeout`, as one absolute deadline shared by every signal |

Where the SDK reports a drain as incomplete rather than raising — OTel Python's
`force_flush()` returning `False` is the case that exists today — that counts as
a failure, not a success.

Calling it before setup, or after shutdown, is a successful no-op: there is
nothing installed to drain.

> Repeated use is the designed case, so a drain abandoned at its deadline leaves
> a worker running in the exporter's retry loop. Those are capped: past 8 still
> stranded, a further *flush* declines immediately and reports failure rather
> than adding to the pile. `shutdown_telemetry` is never declined — it runs once
> at exit and is the last chance to get queued records out.

### `shutdown_telemetry(timeout_seconds: float | None = None) -> None`

Flush and tear down all providers and clear local runtime state. A later
`setup_telemetry()` call returns the package to the same runtime-status shape as
the initial setup for the common path, including after lazy logger use.

`timeout_seconds` bounds the drain that precedes teardown — the part that can
hang on an unreachable collector — and defaults to the configured
bounded-shutdown deadline. Pass the time remaining in a SIGTERM handler so the
drain cannot overrun the orchestrator's termination grace period; teardown
itself is local work and always completes.

Provider-changing `reconfigure_telemetry()` remains intentionally rejected once
real OpenTelemetry providers are live; restart the process before applying
provider-changing config.

## Runtime Configuration

### `update_runtime_config(overrides: RuntimeOverrides) -> TelemetryConfig`

Apply hot-reloadable runtime overrides only. Cold/provider fields are excluded
from `RuntimeOverrides`. Returns the applied runtime snapshot. Safe logging
pipeline settings are rebuilt in-process; provider-changing OTLP log settings
are rejected once a global OTel log provider is installed.

### `reload_runtime_from_env() -> TelemetryConfig`

Reload config from environment variables, apply only hot-reloadable fields, warn
on cold-field drift, and return the active snapshot.

### `get_runtime_config() -> TelemetryConfig`

Return a defensive copy of the effective runtime config. If explicit setup or
runtime reconfiguration has already run, this is the active in-process snapshot.
Otherwise it is the environment-derived config that lazy-init would use.

> **Per-language behavior before setup:** Python and TypeScript return a config
> snapshot derived from environment variables even before `setup_telemetry()` is
> called. Go returns `nil`, Rust returns `None`, and C# returns `null` until
> explicit setup — callers must check before accessing config fields.

### `get_runtime_status() -> RuntimeStatus`

Return runtime/provider state using the shared cross-language shape:

```text
{
  setup_done: bool,
  signals: { logs: bool, traces: bool, metrics: bool },
  providers: { logs: bool, traces: bool, metrics: bool },
  fallback: { logs: bool, traces: bool, metrics: bool },
  setup_error: str | null,
}
```

Field names follow each language's normal casing conventions (`setup_done` in
Python/Rust, `setupDone` in TypeScript, `SetupDone` in Go and C#), but the
semantic shape is the same.

Semantics:

- `setup_done` means explicit setup completed in this process.
- `signals` reports whether each signal is enabled by config.
- `providers` reports whether each signal has a real provider/export path
  installed.
- `fallback` reports whether the signal is currently on the local fallback/no-op
  path.
- `setup_error` is the last setup-time error snapshot exposed for diagnostics.

### `reconfigure_telemetry(config: TelemetryConfig | None = None) -> TelemetryConfig`

Apply hot runtime changes. Raises `RuntimeError` if provider-changing config
differs and OTel providers are already installed (requires process restart),
including OTLP log-provider changes after the global OTel log provider is live.

## Logging

### `get_logger(name: str | None = None) -> structlog-compatible logger`

Return a structlog-compatible wrapped logger (internally a `_TraceWrapper`
around a `FilteringBoundLogger`). Auto-configures on first call if
`setup_telemetry()` hasn't been called.

The lazy-init path uses the same effective environment config as explicit setup
for the common logging path, including `service`, `env`, `version`,
timestamp/caller toggles, and strict-schema / required-key behavior.

### `logger`

Module-level lazy logger instance. Resolves on first attribute access.

### Logger call shapes

Every level method — `.trace()`, `.debug()`, `.info()`, `.warning()`,
`.error()`, `.critical()` — takes the same shape as structlog's bound logger,
`(event, *args, **kwargs)`, and interpolates `event % args`:

```python
log.info("io.chunk.read", size=len(chunk))  # event + structured fields
log.info("chunk %d of %s", 3, "reader")  # printf-style interpolation
log.trace("chunk %d of %s", 3, "reader")  # identical at every level
```

Both shapes work at every level, including `.trace()`. Demoting a call from
`info` to `trace` never changes what arguments it accepts.

### `.log(level, event, *args, **kwargs)` — logging at a runtime level

For callers that receive a level as *data* rather than choosing it in source.
The level is a `LogSeverity`, a level string, or a stdlib numeric level.

```python
from provide.telemetry import LogSeverity, parse_level

log.log(LogSeverity.WARN, "io.retry", attempt=3)
log.log(parse_level(level_from_config), "io.retry")  # level held as a string
```

Without it, every adapter that bridges a `(level, message)` callback into a
logger re-implements the same dispatch chain, and each branch only runs when
that severity actually occurs — so most of them sit permanently uncovered:

```python
# before
if level == "debug":
    log.debug(message)
elif level in ("warn", "warning"):
    log.warning(message)
elif level == "error":
    log.error(message)
else:
    log.info(message)

# after
log.log(parse_level(level), message)
```

`parse_level` is the single alias-tolerant converter. It trims whitespace,
compares case-insensitively, accepts `WARNING` for `WARN` and `FATAL` for
`CRITICAL`, and substitutes a caller-supplied fallback — `INFO` by default — for
anything it does not recognise. `try_parse_level` reports non-recognition
instead of substituting. The canonical ladder is `TRACE(0) DEBUG(1) INFO(2)
WARN(3) ERROR(4) CRITICAL(5)`; `WARNING` and `FATAL` are spellings, not members.

> **Per-language names:** Python `logger.log(level, event, **kw)` with
> `LogSeverity` / `parse_level`. TypeScript `Logger.log(level, obj, msg)` with
> `LogSeverity` / `parseLevel`. Rust `Logger::log_at(LogSeverity, &str)` —
> `log` was already taken by the pre-existing string form, which is unchanged.
> C# `Logger.Log(LogSeverity, message, fields)` with `Levels.Parse`; the type is
> `LogSeverity` rather than `LogLevel` because
> `Microsoft.Extensions.Logging.LogLevel` would collide. Go needs no new door —
> `slog.Logger.Log(ctx, slog.Level, msg, args...)` is already it — and gains
> only `ParseLevel(string) slog.Level` and `LevelName(slog.Level) string`.
>
> Every port publishes the same canonical `level` on the record —
> `TRACE DEBUG INFO WARN ERROR CRITICAL`, uppercase. Python's TRACE records
> still carry `_trace: true` as well, because the pipeline floors structlog at
> DEBUG and implements `.trace()` as `debug(_trace=True)`; the published level
> is `TRACE` regardless.

### `.trace()`, `.is_debug_enabled()`, `.is_trace_enabled()`

Additions on top of structlog's `FilteringBoundLogger`. `TRACE` is level 5,
below `DEBUG`; records emitted through it carry `_trace: true`. The two
predicates are O(1) checks baked in at class creation, for guarding expensive
argument construction:

```python
if log.is_trace_enabled():
    log.trace("payload %s", expensive_repr(obj))
```

Standalone `is_debug_enabled()` / `is_trace_enabled()` functions, exported from
`provide.telemetry.logger` rather than the top-level package, read the active
config directly and return `True` when telemetry is unconfigured.

### `bind_context(**kwargs: Any) -> None`

Bind key-value pairs into the structlog contextvars context. Available to all
subsequent log events in the current async task.

The fields the SDK stamps — `service`, `env`, `version` from config, and
`trace_id` / `span_id` from the live span — replace a bound or per-call value
of the same name; one the SDK does not stamp on a record (no live span, an
empty config value) leaves yours standing. To name a remote service, use
`peer.service`. See `reserved_root_fields` in `spec/telemetry-api.yaml`.

A replacement that loses a different value is reported: it adds to the
`reserved_field_replacements` health counter, and the first replacement of each
field in the process logs one WARN record, `logger.reserved_field.replaced`,
naming the field under `field` (never your value), just before the record it
affected. A value equal to the stamped one is not a replacement.

### `unbind_context(*keys: str) -> None`

Remove keys from the structlog contextvars context.

### `clear_context() -> None`

Clear all structlog contextvars context.

## Tracing

Use `with span(name, **attrs)` for an internal operation, `server_span` for
inbound work or `client_span` for an outbound call. Use
`linked_span(name, traceparents, **attrs)` to link related W3C contexts.
An existing `kind` attribute passed to `span` remains a normal attribute.

### `trace(name: str | None = None) -> Callable`

Decorator that wraps a function in an OTel span. Works on both sync and async
functions. Uses the real tracer if available, no-op otherwise.

### `get_tracer(name: str | None = None) -> Tracer`

Return an OTel tracer (or no-op fallback).

### `tracer`

Module-level lazy tracer instance.

### `get_trace_context() -> dict[str, str | None]`

Return the current `{"trace_id": ..., "span_id": ...}` from contextvars.

### `set_trace_context(trace_id: str | None, span_id: str | None) -> None`

Manually set trace/span IDs in contextvars.

## Metrics

### `counter(name: str, description: str | None = None, unit: str | None = None) -> Counter`

Create or retrieve a named counter instrument.

### `gauge(name: str, description: str | None = None, unit: str | None = None) -> Gauge`

Create or retrieve a named gauge instrument.

### `histogram(name: str, description: str | None = None, unit: str | None = None, boundaries: Sequence[float] | None = None) -> Histogram`

Create or retrieve a named histogram instrument. `boundaries` sets its buckets:
the upper bound of each finite bucket, in ascending order, e.g.
`[0.005, 0.05, 0.5, 5]`. The `+Inf` bucket is always added. They apply to OTLP
and Prometheus alike; a view the host configured on its own `MeterProvider` wins
over them. Without them, OpenTelemetry's default buckets apply (0 to 10000,
suited to milliseconds). Boundaries that are not strictly increasing and finite
are ignored, and `metrics.histogram.invalid_boundaries` is logged.

### `get_meter(name: str | None = None) -> Meter | None`

Return the active OTel meter if a real meter provider is available; otherwise
return `None`. The in-process fallback lives in the `counter()`, `gauge()`, and
`histogram()` wrapper APIs.

### `observable_counter` / `observable_gauge` / `observable_up_down_counter`

`(name: str, callback: ObservableCallback, description: str | None = None, unit: str | None = None) -> ObservableInstrument`

Register a callback-reported instrument. The zero-argument callback returns
`Observation(value, attributes)` items and runs at each collection — every
scrape for Prometheus, every export interval for OTLP. A callback that raises
contributes nothing to that collection. The returned handle's `unregister()`
stops the callback; calling it twice is a no-op. Create observables after
setup: one created before setup, or with no provider, is never invoked.

### `observable_group(instruments: Sequence[ObservableSpec], callback: ObservableGroupCallback) -> ObservableInstrument`

Register several observable instruments behind one callback, which runs once per
collection and returns a mapping from instrument name to observations. Use it
when the values come from one snapshot. `ObservableSpec(name, kind, description,
unit)` declares each instrument; `kind` is `"counter"`, `"gauge"` or
`"up_down_counter"`. The handle's `unregister()` stops the whole group.

### `metrics_handler()` / `render_prometheus(accept: str | None = None) -> tuple[bytes, str]`

The Prometheus pull surface. `metrics_handler()` returns an ASGI app serving
`GET`/`HEAD` with one collection per request; `render_prometheus()` returns the
body and content type for other frameworks. Both need `prometheus` in
`OTEL_METRICS_EXPORTER` (or the listener enabled) and answer with 503 — or, for
`render_prometheus()`, raise `TelemetryError` — before setup, after shutdown,
with metrics disabled, or when the host owns the `MeterProvider`. See [Configuration Reference](configuration.md#serving-metrics-for-prometheus-to-scrape-go-python-typescript-c-rust).

### `register_health_metrics(registry: CollectorRegistry, prefix: str = "") -> None`

Serve the `provide_telemetry_*` health series from a `prometheus_client` registry
the host owns. `prefix` goes in front of every name verbatim (`"myapp_"`). Values
are read at each scrape, with or without `setup_telemetry()`. A second
registration of the same names raises the registry's `ValueError`. See
[Health series in your own registry](configuration.md#health-series-in-your-own-registry).

### `attach_prometheus_registry(registry: CollectorRegistry) -> None` / `detach_prometheus_registry(registry: CollectorRegistry) -> None`

Serve a `prometheus_client` registry the host owns from the SDK's own endpoint,
after the SDK's series, whether or not `setup_telemetry()` has run. A family
already served is left out with one warning. See
[Moving from a Prometheus client](configuration.md#moving-from-a-prometheus-client).

## Session Context

### `bind_session_context(session_id: str) -> None`

Bind a session ID to all subsequent telemetry events in the current async
context. The session ID is injected into every log record, trace span, and
metric attribute until cleared.

### `get_session_id() -> str | None`

Return the current session ID from contextvars, or `None` if no session is
bound.

### `clear_session_context() -> None`

Clear the session ID from the current async context.

## Error Fingerprinting

Error events automatically receive an `error_fingerprint` field — a 12-character
hex digest derived from the exception type and the top three stack frames.
Fingerprints are stable across deploys and process restarts, making them
suitable for deduplication and alert grouping.

## Event Schema

### `event(*segments: str) -> Event`

Build a structured event from 3 or 4 segments following the DA(R)S pattern
(Domain, Action, Resource, Status). Returns an `Event` — a `str` subclass that
behaves as a dot-joined string and exposes typed fields.

Requires exactly 3 or 4 segments. In strict mode
(`PROVIDE_TELEMETRY_STRICT_EVENT_NAME=true`), also validates each segment against
`^[a-z][a-z0-9_]*$` (a lowercase letter, then lowercase letters, digits or
underscores); in non-strict mode (the default), only the segment
count is checked.

```python
# 3-segment DAS (domain.action.status)
e = event("auth", "login", "success")  # -> "auth.login.success"
e.domain  # "auth"
e.action  # "login"
e.status  # "success"
e.resource  # None

# 4-segment DARS (domain.action.resource.status)
e = event("payment", "subscription", "renewal", "success")
e.domain  # "payment"
e.action  # "subscription"
e.resource  # "renewal"
e.status  # "success"
```

### `EventRecord` (TypeScript)

The type TypeScript's `event(...segments)` returns: a plain object carrying the
dot-joined name as `event` and the same `domain` / `action` / `resource` / `status`
fields, rather than a string subclass. See the [TypeScript
README](../../typescript/README.md) for usage.

## ASGI Integration

### `TelemetryMiddleware`

Wrap an ASGI application with `TelemetryMiddleware(app, auto_slo=False,
trust_incoming_trace=True)`. HTTP requests start a server span and record
duration in seconds. Request and session context is restored on exit.
WebSockets continue to use the existing context helpers. See
[request tracing](request-tracing.md) for client transports and trust settings.

### `bind_websocket_context(scope: dict) -> ContextToken`

Bind context fields from a WebSocket ASGI scope. Binds any of `request_id`,
`session_id`, `actor_id` found in headers. Returns a `ContextToken` for cleanup
— pass it to `clear_websocket_context()`.

### `clear_websocket_context(token: ContextToken) -> None`

Restore logger context to the state before `bind_websocket_context()` was
called.

## W3C Propagation

### `extract_w3c_context(scope: dict) -> PropagationContext`

Parse `traceparent`, `tracestate`, and `baggage` headers from an ASGI scope.
Returns a `PropagationContext` dataclass. Invalid traceparent values are
rejected silently.

### `bind_propagation_context(context: PropagationContext) -> None`

Push propagation fields into structlog context and trace context. Stackable —
supports nested bind/clear pairs.

### `inject_traceparent(headers: MutableMapping[str, str]) -> MutableMapping[str, str]`

Write the current trace context into an outbound headers mapping as W3C
`traceparent`/`tracestate`. Prefers the live OTel span context (SDK propagator
injection); without OTel it falls back to the facade contextvars mirrored by
`@trace`/`span()` and inbound extraction. The version-00 header preserves the
bound flags for the same trace and defaults to `01` otherwise. Without a valid
context it leaves the headers unchanged. It returns the same mapping.

```python
await client.post(url, json=payload, headers=inject_traceparent({"authorization": token}))
```

## Sampling Policies

### `SamplingPolicy`

```python
@dataclass(frozen=True, slots=True)
class SamplingPolicy:
    default_rate: float = 1.0
    overrides: dict[str, float] = field(default_factory=dict)
```

### `set_sampling_policy(signal: str, policy: SamplingPolicy) -> None`

Set the sampling policy for a signal (`"logs"`, `"traces"`, or `"metrics"`).
Rates are clamped to 0.0-1.0.

### `get_sampling_policy(signal: str) -> SamplingPolicy`

Return a copy of the current sampling policy for the given signal.

### `should_sample(signal: str, key: str | None = None) -> bool`

Probabilistic sampling check. Uses per-key override rate if `key` matches, else
the default rate. Increments drop counter on rejection. Every call performs a
fresh uniform random draw; `key` selects the rate bucket, not a deterministic
keep/drop result.

## Backpressure Policies

### `QueuePolicy`

```python
@dataclass(frozen=True, slots=True)
class QueuePolicy:
    logs_maxsize: int = 0
    traces_maxsize: int = 0
    metrics_maxsize: int = 0
```

### `set_queue_policy(policy: QueuePolicy) -> None`

Replace the active queue policy.

### `get_queue_policy() -> QueuePolicy`

Return the current queue policy.

### Manual tickets

Manual backpressure acquisition uses an opaque ticket in languages that expose
the primitive directly. In Go:

```go
ticket := telemetry.TryAcquire("logs")
if ticket == nil {
    return
}
defer telemetry.Release(ticket)
```

`Release` consumes the returned ticket, which ties release ownership to the slot
acquired from the queue.

### Cross-language scope of backpressure

Tickets bound the **full in-process emit path** in all five languages (consent →
sampling → ticket → ... → release), including renderer work and handler/exporter
I/O.

| Language | Ticket released |
|----------|-----------------|
| TypeScript | After full `emit()` including handler I/O |
| Go | Deferred — at end of handler chain |
| Rust | After `emit_event()` returns |
| Python | After the stdlib logging handler fanout returns |
| C# | In the `finally` of `SignalPipeline.Process`, after local render and backend delivery |

## Exporter Resilience Policies

### `ExporterPolicy`

```python
@dataclass(frozen=True, slots=True)
class ExporterPolicy:
    retries: int = 0
    backoff_seconds: float = 0.0
    timeout_seconds: float = 10.0
    fail_open: bool = True
    allow_blocking_in_event_loop: bool = False
```

### `set_exporter_policy(signal: str, policy: ExporterPolicy) -> None`

Set the exporter resilience policy for a signal.

### `get_exporter_policy(signal: str) -> ExporterPolicy`

Return the current exporter policy for a signal.

## PII Sanitization

### `PIIRule`

```python
@dataclass(frozen=True, slots=True)
class PIIRule:
    path: tuple[str, ...]
    mode: MaskMode = "redact"  # "drop" | "redact" | "hash" | "truncate"
    truncate_to: int = 8
```

Mode semantics are identical in all five SDKs (`spec/telemetry-api.yaml`,
`pii_truncation` / `pii_hash`):

- `truncate` keeps the first `truncate_to` Unicode scalar values (code points,
  never UTF-16 units or bytes) and appends `...` when anything was cut. An unset
  limit is `8`; `0` keeps only the suffix; a negative limit is clamped to `0`.
  Go's zero-value `TruncateTo` means "unset" and is normalised to `8` when the
  rule is registered.
- `hash` is the first 12 lowercase hex characters of SHA-256. A string hashes
  its own UTF-8 bytes; any other value hashes its RFC 8785 canonical JSON (the
  same canonicaliser receipts use), so `True` → `"true"`, `None` → `"null"`,
  `1.5` → `"1.5"` and mappings are key-sorted before hashing. The digest is a
  deterministic 48-bit fingerprint: equal inputs are linkable across services,
  and low-entropy inputs can be recovered by guessing — it is not anonymisation.

### `register_pii_rule(rule: PIIRule) -> None`

Append a PII rule to the active rule list.

### `replace_pii_rules(rules: list[PIIRule]) -> None`

Replace all PII rules atomically.

### `get_pii_rules() -> tuple[PIIRule, ...]`

Return the current PII rules as an immutable tuple.

### `register_secret_pattern(name: str, pattern: re.Pattern[str]) -> None`

Register a custom regex used by the value-based secret detector. Built-in
patterns cover AWS access keys, JWTs, GitHub tokens, and long hex/base64 runs;
this hook lets callers add organization-specific token shapes (e.g. internal API
key prefixes). Registered patterns apply to both structured payload values and
the free-form log message string when `sanitize=true`. Re-registering an
existing `name` replaces the previous pattern. In Python this also covers
records from plain stdlib `logging` loggers that reach the root handlers: their
message, arguments and extra attributes are hardened and sanitized like
structlog events before any handler writes them. Mirrored in TypeScript
(`registerSecretPattern`), Go (`telemetry.RegisterSecretPattern`), Rust
(`pii::register_secret_pattern`), and C# (`Pii.RegisterSecretPattern`).

### `get_secret_patterns() -> tuple[tuple[str, re.Pattern[str]], ...]`

Return a thread-safe snapshot of `(name, pattern)` pairs — built-in patterns
first, then custom ones in registration order.

## Cardinality Guards

### `CardinalityLimit`

```python
@dataclass(frozen=True, slots=True)
class CardinalityLimit:
    max_values: int
    ttl_seconds: float = 300.0
```

### `register_cardinality_limit(key: str, max_values: int, ttl_seconds: float = 300.0) -> None`

Register a cardinality limit for an attribute key. Every instrument, observables
included, applies it to its attributes; `guard_attributes` is for other data. Values beyond `max_values`
are replaced with `"__overflow__"`.

### `get_cardinality_limits() -> dict[str, CardinalityLimit]`

Return the current cardinality limits.

### `clear_cardinality_limits() -> None`

Remove all cardinality limits and reset seen-value tracking.

## Health and Self-Observability

### `HealthSnapshot`

NamedTuple with per-signal counters:

Canonical 27-field layout (8 per signal × 3 signals + 3 global), shared across
Python, TypeScript, Go, Rust, and C#:

- `emitted_{logs,traces,metrics}` — events accepted and forwarded; for logs,
  counted once the record has reached its local and backend sinks (the
  `health` stage of `spec/pipeline_fixtures.yaml`), and still counted when the
  backend export then fails — `export_failures_*` records that
- `dropped_{logs,traces,metrics}` — events refused by consent, sampling or
  backpressure
- `export_failures_{logs,traces,metrics}` — failed export attempts
- `retries_{logs,traces,metrics}` — exporter retry count
- `export_latency_ms_{logs,traces,metrics}` — latest export latency in ms
- `async_blocking_risk_{logs,traces,metrics}` — calls where retry/backoff ran
  inside an event loop
- `circuit_state_{logs,traces,metrics}` — circuit breaker state: `"closed"`,
  `"open"`, or `"half-open"` (hyphen, per `spec/telemetry-api.yaml`)
- `circuit_open_count_{logs,traces,metrics}` — number of times circuit has
  opened
- `setup_error` — error message from `setup_telemetry()`, or `None`
- `receipt_failures` — redaction receipts the sink refused or faulted on (in
  Python, a sink's `emit` returning anything other than exactly `True` counts
  as a refusal)
- `reserved_field_replacements` — reserved root fields (`service`, `env`,
  `version`, `trace_id`, `span_id`) whose caller or bound value differed from
  the value the SDK stamped, one per field per record

C# populates every field except `async_blocking_risk_{logs,traces,metrics}`,
which is always zero because C# ships no event-loop blocking guard — see the
Failure Behavior section of [`runbook.md`](../operations/runbook.md).

### `get_health_snapshot() -> HealthSnapshot`

Return a point-in-time snapshot of all health counters. Thread-safe.

## SLO Helpers

### `record_red_metrics(route: str, method: str, status_code: int, duration_ms: float) -> None`

Emit RED (Rate/Error/Duration) metrics for an HTTP request. Always executes when
called directly; the `PROVIDE_SLO_ENABLE_RED_METRICS` flag only controls whether
`TelemetryMiddleware` calls this automatically.

### `record_use_metrics(resource: str, utilization_percent: int) -> None`

Emit USE (Utilization) metrics for a resource. Always executes when called
directly; the `PROVIDE_SLO_ENABLE_USE_METRICS` flag only controls whether
`TelemetryMiddleware` calls this automatically.

### `classify_error(exc_name: str, status_code: int | None = None) -> dict[str, str]`

Return `{"error_type": ..., "error_code": ..., "error_name": ...}`
classification. Server (500+), client (400-499), or internal.

## Exceptions

### `TelemetryError`

Base exception for all provide.telemetry errors.

### `ConfigurationError`

Raised for invalid configuration. Inherits from both `TelemetryError` and
`ValueError`.

### `EventSchemaError`

Raised when an event name or required keys violate schema policy. Inherits from
both `TelemetryError` and `ValueError`.

## Config Dataclasses

All config models are `@dataclass(slots=True)`, defined in
`provide.telemetry.config` (only `TelemetryConfig` is re-exported from the
top-level package), and are constructed via `TelemetryConfig.from_env()`:

- **`TelemetryConfig`** — top-level container with nested sub-configs, plus
  `strict_config` (`PROVIDE_TELEMETRY_STRICT_CONFIG`)
- **`LoggingConfig`** — log level, format, caller info, sanitization, pretty
  renderer settings
- **`TracingConfig`** — tracing enabled, sample rate, OTLP endpoint
- **`MetricsConfig`** — metrics enabled, OTLP endpoint, exporters
  (`OTEL_METRICS_EXPORTER`) and the `exporter_warnings` describing any entries
  it ignored, health-over-OTLP, and a nested `PrometheusConfig`
- **`PrometheusConfig`** — Prometheus listener mode, host, port, path, name
  translation, scope labels, `target_info`, web config
- **`SchemaConfig`** — strict event name, required keys
- **`SamplingConfig`** — per-signal sampling rates
- **`BackpressureConfig`** — per-signal queue max sizes
- **`ExporterPolicyConfig`** — per-signal retries, backoff, timeout, fail-open,
  async blocking
- **`SLOConfig`** — RED/USE metrics toggles, error taxonomy
- **`SecurityConfig`** — attribute value length, attribute count, and nesting
  depth limits

See [Configuration Reference](configuration.md) for the environment variables
that drive each field.

## Rust Notes

- `bind_context`, `unbind_context`, `clear_context`, `bind_session_context`,
  `clear_session_context`, `set_trace_context`, and `bind_propagation_context`
  return guard objects in Rust. Drop restores the previous snapshot.
- `trace` is exposed as a wrapper function in Rust rather than a decorator.
  `trace_async` is its async form: the closure receives a `Span` handle with
  `set_attribute` and `record_error`, and the span's ids are current at every
  poll of the future.
- A spawned task or a blocking thread starts with an empty context in Rust.
  `capture_context().scope(future)` and `capture_context().run(closure)` carry
  the current one across.
- `inject_traceparent` accepts string-keyed maps and lists of header pairs.
  It removes previous trace headers regardless of casing when it writes a
  valid trace parent. `outgoing_propagation_context()` returns the trace
  headers and validated baggage as a `PropagationContext`.
- `get_meter()` returns a fallback meter wrapper in Rust; fallback `counter()`,
  `gauge()`, and `histogram()` remain callable without OTel setup.
