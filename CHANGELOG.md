# Changelog

All notable changes to this project are documented here.
Format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
All packages — PyPI `provide-telemetry`, npm `@provide-io/telemetry`,
`github.com/provide-io/provide-telemetry/go`, crates.io `provide-telemetry`,
NuGet `Provide.Telemetry` — share a version number.

---

## [Unreleased]

### Added

- [HTTP request tracing](docs/guide/request-tracing.md) for ASGI and HTTPX,
  Express and fetch, net/http, Axum and reqwest, and ASP.NET Core and HttpClient.
  The server and client duration histograms use seconds. Existing SLO series
  retain their names and units.
- All five SDKs support server and client span kinds, outbound W3C injection,
  span links and opt-in `PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE`. Python adds
  `server_span`, `client_span`, `linked_span` and the optional `httpx` extra.

### Changed

- Go, Rust and C# spans now join bound remote parents and honor their sampling
  decisions. Python's existing ASGI middleware now starts HTTP server spans.
  See [To 0.13](docs/guide/upgrading.md#to-013) for trust and dashboard settings.
- Python fallback injection preserves an unsampled parent. TypeScript can
  continue a remote trace in the published ESM build.

## [0.13.1] — Python

- The optional `httpx2` extra adds `provide.telemetry.httpx2`, with the same
  `TelemetryTransport` and `AsyncTelemetryTransport` as `provide.telemetry.httpx`,
  for HTTPX2 clients. See [HTTP request tracing](docs/guide/request-tracing.md).
- A request sent through `TelemetryTransport` or `AsyncTelemetryTransport` keeps
  its extensions. 0.13.0 dropped them, so a traced request lost the timeout its
  client set and could wait for a silent server without end.

## [0.13.0] — Rust

- The Rust request-tracing release includes Axum and reqwest adapters, span
  links, and opt-in trace-based log sampling.
- `trace_async` exposes a span handle for governed attributes and errors.
  `capture_context` carries request and trace context to spawned tasks and
  blocking threads. Console logs carry the same trace IDs as JSON logs.
- `otel-plain-http` adds an OTLP and Prometheus build without TLS or a C
  toolchain. The `otel` feature still includes TLS. See the
  [Rust async service guide](docs/guide/rust-async-service.md).

## [0.12.0] — 2026-12-26

### Breaking

No existing public API changed in any of the five packages. What changed is
which OpenTelemetry releases they work with.

- **Python: the `otel` extra needs OpenTelemetry 1.46 or newer** (it was 1.27).
  1.46 declared the logs signal stable: its modules lost their leading
  underscore, and `LoggingHandler` left the SDK for
  `opentelemetry-instrumentation-logging`, which the extra already installs. An
  environment with the SDK but without that package now logs
  `otel.logs.handler_unavailable` and exports no logs.
- **TypeScript: OpenTelemetry JS 3.x is required for OTLP export**, along with
  `@opentelemetry/api` 1.10 and Node.js 22.15. Install
  `@opentelemetry/sdk-trace` in place of `@opentelemetry/sdk-trace-base`, and
  drop `@opentelemetry/api-logs`: the logs API is part of `@opentelemetry/api`.
  A host that still registers its logger provider through `api-logs` no longer
  shares the logs global with this library.

### Added

- **A stamped field that replaces a different caller value is reported, in all
  five languages.** Since 0.11 the SDK's `service`, `env`, `version`,
  `trace_id` and `span_id` replace a caller or bound field of the same name,
  and the caller's value was lost without a trace. Now each such replacement
  adds one to the new health field `reserved_field_replacements`, exported as
  `provide_telemetry_reserved_field_replacements_total`. The first replacement
  of each field in a process also logs one WARN record,
  `logger.reserved_field.replaced`, naming the field under `field`, never the
  value. The warning comes just before the record whose field was replaced.
  - A caller value equal to the stamped one is not a replacement, so code that
    logs the same `version` the SDK stamps sees nothing new.
  - A record refused by consent, sampling or backpressure is neither counted
    nor warned about.
  - The health snapshot grows from 26 fields to 27, and the Prometheus and OTLP
    health output from 10 families to 11.
  - The rule is `reserved_root_fields.replacement_reporting` in
    `spec/telemetry-api.yaml`, and the contract case
    `reserved_root_fields_replacement_reported` checks it in all five SDKs.
- **Histogram bucket boundaries, in all five languages.** `histogram()` takes the
  upper bounds of its finite buckets when it is created: `boundaries=[...]` in
  Python, `{ boundaries: [...] }` in TypeScript, `WithBoundaries(...)` in Go,
  `.with_boundaries(&[...])` in Rust and `Histogram(name, [...])` in C#. They
  apply to OTLP and Prometheus alike. Boundaries that are not strictly increasing
  and finite are ignored with a warning. (#99)
- **The health series in a registry the host owns, in all five languages.**
  `register_health_metrics(registry, prefix)` serves the `provide_telemetry_*`
  series from the host's own `prometheus_client`, `prom-client`,
  `client_golang`, `prometheus-client` (Rust, behind the `prometheus-client`
  feature) or `prometheus-net` registry, with an optional name prefix. A host
  that brings its own `MeterProvider` could not see them before. (#99)
- **One endpoint while a host moves off its Prometheus client, in all five
  languages.** `attach_prometheus_registry(registry)` serves the host's registry
  from the SDK's own handler and listener, even while the SDK has nothing to
  serve. A name served by both appears once. (#99)
- **Observable groups, in all five languages.** `observable_group(instruments,
  callback)` reports many metrics from one callback that runs once per
  collection, as a custom Prometheus collector does. (#99)
- **Process and runtime series on the pull endpoint.**
  `PROVIDE_METRICS_PROMETHEUS_RUNTIME=true` adds the ones the language's
  Prometheus client defines (`go_*`, `python_*`, `nodejs_*`, `dotnet_*`,
  `process_*`); Rust serves `process_*` on Linux. Python's
  `provide-telemetry[prometheus]` extra now includes `prometheus-client`. (#99)
- **Go and C#: counters that take fractional amounts.** `NewFloatCounter` and
  `FloatCounter`; the existing counters take whole numbers. (#99)
- **Go: `LogDepth` names the caller of a logging adapter.** With
  `PROVIDE_LOG_INCLUDE_CALLER` on, a record's `filename` and `lineno` come from
  the slog record's program counter. A host that bridges another logging API
  onto slog logs from inside its adapter, so every bridged record named the
  adapter's own line. `LogDepth(ctx, logger, level, depth, msg, args...)` sets
  the program counter `depth` frames above its caller, so the adapter can name
  whoever called it. `slog.NewLogLogger` already does this for the standard
  library's `log`. `callsite_fields.record_fields.adapters` in
  `spec/telemetry-api.yaml` describes how each SDK finds an adapter's caller.

### Changed

- **`PROVIDE_EXPORTER_*_RETRIES` is now the only retry count, in all five
  languages.** The OpenTelemetry exporters for Python, TypeScript and Go also
  retried on their own, inside a single export: a 429, 502, 503 or 504, or a
  failed connection, was resent with backoff until the export timeout even at
  the default of 0 retries. An unreachable collector therefore used up the whole
  flush deadline. Each export is now one request per configured attempt.
  **If you relied on the built-in retries, set `PROVIDE_EXPORTER_LOGS_RETRIES`,
  `PROVIDE_EXPORTER_TRACES_RETRIES` and `PROVIDE_EXPORTER_METRICS_RETRIES`:**
  at 0, a batch that meets one transient error is dropped and counted.
- **Cardinality limits apply to every instrument by themselves, in all five
  languages.** Before, only Python's counters, gauges and histograms applied
  them, and the other SDKs left it to the caller to run `guard_attributes`. If you
  registered a limit without calling it, values over the limit are now reported
  as `__overflow__`. (#99)
- **Go: OpenTelemetry Go 1.48.**
- **C#: OpenTelemetry 1.22 and Microsoft.Extensions 11.0.1.** The target
  framework is still `net10.0`.
- Every other dependency moved to its latest compatible release, `serde-saphyr`
  3 in Rust and `client_golang` 1.25 in Go among them.

### Fixed

- **Python: a failed OTLP export is counted and retried.** The exporters report a
  failed request by returning `FAILURE`, which the resilience policy read as a
  success: `PROVIDE_EXPORTER_*_RETRIES` had no effect on it, and
  `export_failures_*` stayed at 0 while every batch was lost.
- **Python and TypeScript: an exporter timeout of 0 no longer breaks export.** It
  turns the policy timeout off, but it was also passed to the OpenTelemetry
  exporter, which rejects it. The exporter now uses its own default instead.
- **TypeScript: a series an observable stops reporting leaves the scrape.** The
  callback for a deleted item stopped reporting it, but Prometheus kept getting
  its last value until the process ended. The other four languages already
  dropped it.
- **C#: an OTLP header value containing `,` or `%` reaches the collector
  intact.** A comma used to end the value and start another header.

- **Go: a backend that panics while reporting its providers no longer blocks the
  library.** `GetRuntimeStatus` asked the backend while holding the setup lock
  and did not release it on a panic, so every later telemetry call waited
  forever.

### Security

- **C#: YamlDotNet 18.1.2** replaces 16.3.0, which has a high-severity advisory
  (GHSA-r5w3-c3gf-w53h).

## [0.11.0] — 2026-10-13

### Breaking

**The fields the SDK stamps now replace caller-supplied fields of the same
name, in all five languages.** The reserved fields are `service`, `env`,
`version`, `trace_id` and `span_id`, plus each SDK's raw spelling of them:
Go's `service.name`, `service.env`, `service.version`, `trace.id` and
`span.id`, and C#'s `service_name` and `environment` attributes. When the SDK
stamps one of these fields on a record, a bound or per-call value of the same
name is replaced, not duplicated. When the SDK stamps nothing for that field,
the caller's value stays. That covers `trace_id`/`span_id` when no span is
live, and an identity field whose config value is empty.

- Python, TypeScript and Rust used to let a caller's `service`, `env` or
  `version` win. A record logged with `service="billing"` now carries
  `PROVIDE_TELEMETRY_SERVICE_NAME` instead, and `PROVIDE_TELEMETRY_ENV` and
  `PROVIDE_TELEMETRY_VERSION` work the same way.
- Go wrote the stamped field next to the caller's, so a record could carry
  both a forged value and the real one.
- When a span is live, Rust drops a caller's `trace_id`/`span_id` instead of
  forwarding it as an OTel attribute next to the real trace context.
- C#'s local line dropped a caller's `trace_id`, `span_id`, `service_name`
  and `environment` even when nothing was stamped. It now keeps them.

To name a remote service, use `peer.service`, which is not reserved. The rule
is `reserved_root_fields` in `spec/telemetry-api.yaml`, and two contract cases
hold every SDK to it.

**Python and TypeScript: `gauge()` is backed by an OTel Gauge instead of an
UpDownCounter.** Go, Rust and C# already worked this way. Over OTLP these
gauges now arrive as gauge data points rather than non-monotonic sums, and
`set()` records the absolute value rather than a delta. Under Prometheus'
suffix strategies a gauge with unit `1` gains `_ratio`. For example, a gauge
pushed as `cpu_utilization` is now stored as `cpu_utilization_ratio`. Update
any query on the old name or the old metric type.

**Python: a receipt sink must return exactly `True`.** `emit_receipt` used to
treat any truthy return as delivered. A sink returning a count, a status
object or the receipt itself now adds to `receipt_failures`. `enable_receipts`
raises `ConfigurationError` for a sink with no callable `emit`, including one
whose `emit` property raises. Before this, such a sink was accepted and every
later redaction failed. A mapping whose keys cannot be read, or two of whose
keys render to the same name (`1` and `"1"`), now canonicalizes to `null`.

**TypeScript: Node.js 22 or newer is required.** `engines.node` is now
`>=22`, so installing on Node 18 or 20 prints an npm `EBADENGINE` warning, and
fails outright with `engine-strict=true`. Node 18 reached end-of-life on
2025-04-30 and Node 20 on 2026-04-30; CI has only tested Node 22 and newer.

**Rust: move to OpenTelemetry Rust 0.33 and Rust 1.89.** The `otel`
features now build on `opentelemetry`, `opentelemetry_sdk` and
`opentelemetry-otlp` 0.33, up from 0.31. If your application uses OTel's API
directly, move its own `opentelemetry*` crates to 0.33 as well. Otherwise
Cargo builds both versions side by side, each with its own global providers,
and spans or metrics made through 0.31 never reach this SDK's exporters. The
minimum supported Rust version rises from 1.81 to 1.89.

- 0.33 fixes GHSA-w9wp-h8wv-79jx, unbounded memory in the SDK's W3C Baggage
  propagator. This SDK parses baggage itself and never used that propagator,
  but an application that installed it was exposed.
- The OTLP exporters' own retries, on by default since 0.33, are turned off.
  The SDK's resilience policy stays the only retry layer.
- aws-lc-rs replaces ring as the crate's only crypto provider: in reqwest
  0.13's TLS, the gRPC exporter's TLS and the Prometheus listener's rustls
  config. Building it needs a C compiler. On Windows x86-64 it also needs
  NASM, or `AWS_LC_SYS_PREBUILT_NASM=1` to use the prebuilt objects
  aws-lc-sys ships.
- The Prometheus listener reads its web config with `serde-saphyr` instead of
  the deprecated `serde_yaml`, which pulled in the unmaintained
  `unsafe-libyaml`.

### Added

- **Prometheus scrape support in all five languages.** Add `prometheus` to
  `OTEL_METRICS_EXPORTER` (alone, or `otlp,prometheus` to push as well) to
  attach a cumulative pull reader. It sits next to the OTLP reader on the same
  `MeterProvider`. The host can mount a handler on a server it already runs:
  - Python: `metrics_handler()`, an ASGI app.
  - Go: `MetricsHandler()`, an `http.Handler` in the `go/otel` module.
  - TypeScript: `metricsHandler()`, a `node:http`/Express/Connect listener,
    from the Node-only `@provide-io/telemetry/prometheus` entry. It is not in
    the browser build.
  - C#: `PrometheusMetrics.MetricsHandler(method, accept)` in
    `Provide.Telemetry.OpenTelemetry`.
  - Rust: `metrics_handler(method, accept)`.

  C#'s and Rust's handlers are framework-neutral: they take the request's
  method and `Accept` header. A host whose server fits none of these can call
  `render_prometheus` in its language's spelling, which returns the body and
  content type. Before setup, after shutdown, with metrics disabled, or when
  the host owns the `MeterProvider`, the handler answers 503 and names the
  reason, never an empty 200. Python adds a `process_locked` reason:
  OpenTelemetry Python sets the global provider once per process, so a second
  setup after shutdown cannot serve.

- **`OTEL_METRICS_EXPORTER` is read in all five languages.** Every SDK
  ignored it before. It takes a comma-separated list of `otlp` and
  `prometheus`, or `none` alone, and the default is `otlp`. `none` turns
  metrics export off, and a list without `otlp` no longer builds the OTLP
  metrics reader. Any other entry is ignored with a warning, as the OTel
  spec asks of an enum value an SDK does not recognise. That covers OTel
  values this SDK does not implement, such as `console`, as well as typos.
  `none` next to another entry is ignored too. If nothing usable is left,
  the default `otlp` applies. Setup does not fail: each ignored entry logs
  `config.metrics_exporter.value_ignored`, and the health snapshot's setup
  error lists them. Set `PROVIDE_TELEMETRY_STRICT_CONFIG=true` to make any of
  these a `ConfigurationError` instead, for CI or tests. For now that switch
  covers only this variable. The resolution rules are
  `metrics_exporter_warnings` in `spec/telemetry-api.yaml`, and shared cases
  in `spec/prometheus_fixtures.yaml` hold every SDK to the same exporters and
  the same warning text.

- **An optional standalone listener.** `PROVIDE_METRICS_PROMETHEUS_LISTEN`
  takes `false`, `true` or `auto`. `true` starts the listener. `auto` starts
  it whenever `prometheus` is selected. The listener binds
  `OTEL_EXPORTER_PROMETHEUS_HOST:OTEL_EXPORTER_PROMETHEUS_PORT` (default
  `127.0.0.1:9464`) and serves only `PROVIDE_METRICS_PROMETHEUS_PATH` (default
  `/metrics`). `PROVIDE_METRICS_PROMETHEUS_WEB_CONFIG` takes a file in the
  format Prometheus reads with `--web.config.file`, limited to
  `tls_server_config` (`cert_file`, `key_file`, `client_ca_file`,
  `client_auth_type`, `min_version`) and bcrypt `basic_auth_users`.

  The listener fails closed. If the file or a certificate it names has a
  problem, the listener does not start, and the reason is logged and recorded
  as the health snapshot's setup error. Setup itself does not fail.
  Certificates are re-read when they change. A non-loopback bind, or basic
  auth without TLS, logs a warning. Some languages need an extra package:
  - Python: the `provide-telemetry[prometheus]` extra (`bcrypt`, `PyYAML`).
  - TypeScript: the optional `yaml` and `bcryptjs` peers.
  - Rust: the `prometheus-listener` cargo feature, which the listener needs at
    all.

- **Prometheus name translation follows `otlptranslator` v1.0.0.** Choose the
  strategy with `PROVIDE_METRICS_PROMETHEUS_TRANSLATION`; the default is
  `UnderscoreEscapingWithSuffixes`, as in Prometheus 3. The other strategies
  are `UnderscoreEscapingWithoutSuffixes`, `NoUTF8EscapingWithSuffixes` and
  `NoTranslation`. The UTF-8 strategies serve UTF-8 names only to a scraper
  that negotiates them. Two more switches control the output:
  - `PROVIDE_METRICS_PROMETHEUS_SCOPE_LABELS` (default `false`) adds
    `otel_scope_name`/`otel_scope_version`.
  - `PROVIDE_METRICS_PROMETHEUS_TARGET_INFO` (default `true`) emits
    `target_info`.

  An attribute whose label the translator rejects, or translates to a name
  starting with `__`, is dropped from that sample, and the metric is kept. In
  Go this is a provider-level attribute filter, so while the Prometheus reader
  is attached those keys are missing from OTLP export too. Every SDK is
  checked against the shared corpus in `spec/prometheus_fixtures.yaml`, and
  `known_divergences` is empty.

- **Observable instruments in all five languages.** These are
  `observable_counter`, `observable_gauge` and `observable_up_down_counter`
  in each language's spelling:
  - Go: `NewObservableCounter`, `NewObservableGauge` and
    `NewObservableUpDownCounter`.
  - TypeScript: `observableCounter`, `observableGauge` and
    `observableUpDownCounter`.
  - C#: `ProvideTelemetry.ObservableCounter`, `ObservableGauge` and
    `ObservableUpDownCounter`.

  Callbacks run at each scrape and each OTLP export interval. A callback that
  raises contributes nothing to that collection and logs one warning per
  instrument. Observations are gated by metrics enablement and consent at
  collection time, and are neither sampled nor backpressured. The returned
  handle's `unregister` is idempotent. An observable created before setup
  never runs. In Go, backends opt in through the new optional
  `ObservableBackend` interface, so third-party `Backend` implementations
  still compile.

- **SDK health as metrics.** A scrape carries the health snapshot as
  `provide_telemetry_*` series, for example
  `provide_telemetry_export_failures_total{signal}`,
  `provide_telemetry_circuit_state{signal}` and
  `provide_telemetry_setup_error`. These series stay visible while OTLP export
  is failing. `PROVIDE_METRICS_HEALTH_OTLP=true` also registers them as
  observable instruments on the provider the SDK installs, so push-only
  services get them over OTLP. They are not consent-gated and do not count
  toward `emitted_metrics`, and a scrape carries each family once.

- **OTLP push security is uniform across all five languages.** The SDKs
  support per-signal `OTEL_EXPORTER_OTLP_{LOGS,TRACES,METRICS}_HEADERS`, which
  are new in C#, and `OTEL_EXPORTER_OTLP_CERTIFICATE`,
  `OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE` and `OTEL_EXPORTER_OTLP_CLIENT_KEY`
  with their per-signal forms, which are new in C# and Rust. The per-signal
  value wins. Before this, Rust ignored the certificate variables and C#
  ignored those and the per-signal headers. Export then failed silently
  against a private CA or a Prometheus requiring basic auth.

  Some TLS files cannot be used: a CA file that cannot be read, one with no
  PEM certificates, or a client certificate and key that do not pair. In all
  five languages such a file now leaves that signal's exporter unbuilt and
  logs `otlp.tls_file_unreadable`. The health snapshot's setup error names
  the variable and path. Setup does not fail, and the other signals and the
  pull reader keep working. Before this, Python built the exporter anyway and
  every export failed. Go fell back to the system trust store. In Rust,
  changing these files or the Prometheus settings with a live reconfiguration
  is refused, and needs a restart.

### Changed

- **Log health counters change meaning in all five languages.** `emitted_logs`
  is now counted once a record has passed through both its local and backend
  sinks, not when it is admitted. A record whose backend export fails still
  counts as emitted, and also adds to `export_failures_logs`. A refused record
  is never counted as emitted. A record refused by consent now counts toward
  `dropped_logs`, as sampling and backpressure refusals already did. Before
  this, Python, TypeScript, Go and Rust counted nothing for a consent refusal.
  Python and Go counted `emitted_logs` when the backpressure ticket was taken,
  before PII and either sink ran. TypeScript counted it before either sink ran.
  C# skipped health entirely when the backend threw. That exception still
  reaches the caller, but the emission and the export failure are now recorded
  first.

  Values move after upgrade. A service whose consent level refuses logs will
  now report a rising `dropped_logs`, and so will
  `provide_telemetry_dropped_total{signal="logs"}`. Recheck any alert built on
  either counter.

- **Log pipeline stages run in the canonical order of
  `spec/pipeline_fixtures.yaml`.** Python now runs consent, sampling and
  backpressure before hardening, so a refused record does no payload work.
  TypeScript now renders the local line before it exports to OTLP. It used to
  export first. Custom processors or sinks that relied on the old order may see
  records at a different point.

- **C#: `Counter`, `Gauge` and `Histogram` take an optional description and
  unit.** `ProvideTelemetry.Counter(name, description: null, unit: null)` and
  its siblings, on both the facade and `IMeter`, match the other four SDKs.
  The OpenTelemetry backend passes both to the BCL instrument, so C# metrics
  now reach OTLP backends with their unit, and Prometheus stores a histogram
  with unit `ms` as `<name>_milliseconds_sum` rather than `<name>_sum`. The
  in-process fallback accepts and ignores them.

  Binary-breaking: an assembly built against 0.10.x raises
  `MissingMethodException` on these calls and must be rebuilt. Source-breaking
  only for a third-party `IMeter` implementation, which must add the two
  parameters.

- **Dependency floors move up in three SDKs.**
  - **Go:** `go/otel` now requires OpenTelemetry Go v1.47.0, where `otel/log`
    and `sdk/log` are stable at v1.47.0 too. That `otel/log` line is a breaking
    change upstream: code of yours that builds OTel log records with
    `log.Value`/`log.KeyValue` needs OTel's `attribute` types. The SDK reads and
    sets the global logger provider through `otel.GetLoggerProvider` and
    `otel.SetLoggerProvider`, which share one global with the deprecated
    `otel/log/global`.
  - **TypeScript:** the experimental OpenTelemetry JS peers (`api-logs`,
    `sdk-logs` and the three OTLP HTTP exporters) accept `>=0.221.0 <0.224.0`.
    `^0.221.0` accepted only 0.221.x.
  - **C#:** `Provide.Telemetry.OpenTelemetry` depends on OpenTelemetry 1.19.1
    and Microsoft.Extensions 10.0.12.

### Fixed

- **Rust: metric unit and description now reach OTel.** `counter()`,
  `gauge()` and `histogram()` stored both values but built the instrument
  without them. Every Rust metric therefore reached OTLP with no unit: a `ms`
  histogram arrived in Prometheus as `<name>_sum` instead of
  `<name>_milliseconds_sum`. The first instrument to record under a name
  still fixes its unit and description until teardown.
- **Python: a runtime update that fails partway rolls its policies back.**
  `update_runtime_config` and `apply_runtime_config` wrote the sampling, queue
  and exporter policies one at a time. A later failure left the new policies
  in force under the old config. The policies in force before the call are
  now restored.
- **Python: some keys took the log call down.** If a key object's `__str__`
  raised, the whole log call failed. Such a key now becomes the placeholder,
  with its value masked.
- **Python: the sanitizer no longer deadlocks when it is re-entered on the
  same thread.** A GC finalizer that logged while secret patterns were being
  read blocked forever on a non-reentrant lock.
- **Go: a failed `SetupTelemetry` leaves the process as it found it.** Setup
  installs consent, the sampling, queue and exporter policies, strict schema,
  the logger and the log sink before backend wiring. Before this, a wiring
  failure left all of them in place. They are now restored.
- **Go: setup refuses invalid exporter durations.**
  `PROVIDE_EXPORTER_{LOGS,TRACES,METRICS}_{BACKOFF,TIMEOUT}_SECONDS` and
  `PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS` now reject `NaN` and `Inf`.
  A `NaN` timeout used to disable the bound it set. `SetupTelemetry(WithConfig)`
  now runs the same validation as `ReconfigureTelemetry`, so values that call
  refuses, such as a negative queue size, can no longer be installed at
  setup. A zero or negative shutdown timeout still switches the bound off.
- **Go: caller code that panics no longer takes the log call down.**
  - An `Error()` or `MarshalText()` method that panics during hardening turns
    that one value into the redaction marker.
  - A `WithLogOutput` writer that panics in `Write` is counted as an export
    failure.
  - A writer that panics in `Flush` no longer aborts `ShutdownTelemetry`
    partway.
- **A log output writer that logs back through the SDK no longer deadlocks
  or recurses.** This covers Go's `WithLogOutput` and Python's and Rust's
  `set_log_output`. When the writer logs from inside its own write or flush,
  on the goroutine or thread that is already writing, that nested record is
  dropped and counted as a log export failure. The record being written is
  not affected. Writes from other goroutines or threads still wait their turn
  and are never dropped.
  - Go deadlocked on the sink's lock, or on the lock slog's JSON and text
    handlers hold while they write.
  - Python recursed instead, because the stdlib handler lock is re-entrant.
    About a hundred nested writes later, `RecursionError` escaped the log
    call, and nothing was written or counted. A writer that logs through
    stdlib `logging` is caught as well.
  - Rust deadlocked on its sink mutex, on its render-capture mutex, and on
    the pretty renderer's colour check. It also deadlocked when shutdown
    flushed a writer that logged, or when a replaced writer logged from
    `Drop`.
  - Python and Rust now also count a writer that fails as a log export
    failure, as Go does. Python's writer raising used to print a traceback
    and the record to stderr. Rust's writer returning an error lost the record
    silently, and a panic unwound out of the log call or aborted
    `shutdown_telemetry`.
  - TypeScript and C# have no log output sink, so this does not apply to
    them. Their hosts redirect through the console methods and
    `Console.SetError`.

  The rule is `log_output.reentrance` in `spec/telemetry-api.yaml`.
- **TypeScript: an OTel logger that throws now counts an export failure.**
  Before this, the exception failed the log call and the record skipped
  health.

### Security

- **Python: records from third-party stdlib loggers are now hardened and
  PII-redacted.** The SDK's handler sits on the root logger. A record from any
  `logging.getLogger(...)` reached the console, JSON and OTLP output without
  going through the processor chain. Secrets in its message, its positional or
  mapping arguments, or its `extra` attributes left the process verbatim.
  These records are now rebuilt from a cleaned copy. The message is formatted
  from the cleaned arguments and cleaned again. Malformed arguments fail closed
  to the redaction marker instead of raising out of `emit`.
- **Python: endpoint credentials are masked even in a malformed URL.** The
  endpoint masker could not handle every URL. `repr(config)` raised on a
  non-numeric or out-of-range port, which is the bad endpoint an operator most
  needs to see. A scheme-less `user:password@host` was printed with its
  password intact. The password is now replaced in the authority text itself.
  The host's case and an IPv6 literal's brackets are kept.

## [0.10.1] — 2026-09-09

### Added

- **Python: `set_log_output` selects where rendered log records go.** With
  `clear_log_output` and `log_output_installed`, a host can move the SDK's log
  stream, tee it, or drop it. Python's console handler is built unconditionally
  (`logger/core.py`, `_build_handlers`) and `configure_logging` takes the root
  with `basicConfig(force=True)`, so a host had no way to reach the destination
  from outside and no configuration that omitted the handler.

  The free-function shape follows Rust's rather than Go's `SetupOption`:
  `setup_telemetry` takes a config and no options, so there is nothing for an
  option to attach to, while `set_sampling_policy`, `set_consent_level` and ten
  more like them are already the Python surface for a process-wide switch of
  this kind. A writer the host installed is taken as given rather than passed
  through `utf8_writer`, which exists for the console stream this process did
  not choose.

  It meets the four terms `log_output` sets, which the first cut of it did not.
  **Colour follows the writer**: `ansi_supported` asks the destination's own
  `isatty`, so a file or a buffer receives no escapes even from a process whose
  stderr is a terminal — under a pty, a `StringIO` was collecting `\x1b[2m…`
  against an invariant that section states outright. Python can afford the
  question Rust declines, every file object carrying `isatty`, so this is Go's
  answer rather than Rust's. **A writer that cannot be written to is a
  `ConfigurationError`** before installation rather than a silent fall back to a
  stream the host is not reading; `None` is included, since `clear_log_output`
  is how a writer is removed. **Shutdown flushes it and lets it go**, ahead of
  the log provider's teardown so a host with a writer and no OTel provider is
  still drained; a writer the host already closed raises on flush, and teardown
  is not the place to surface that — which is why the handlers are pointed back
  at the error stream by assignment rather than through `setStream`, whose flush
  of the outgoing stream would raise on exactly that closed writer, before it
  swapped anything. **Installing is effective at once** — a host
  installing a writer is asking for the records it has not seen yet, not for the
  ones after some later reconfiguration.

  `spec/telemetry-api.yaml` gains `python` in `log_output.applicability`, and
  `host_control.python` is corrected: it named the stdlib root logger as the
  host's mechanism, and `basicConfig(force=True)` is precisely what takes that
  away. A runtime is closed either because the SDK owns the write, as Go's and
  Rust's do, or because it owns the host's logging configuration, as Python's
  does. TypeScript and C# are open in both senses, so this stays a
  three-language contract, recorded as a decision rather than left as an
  absence.

  `tests/tooling/test_log_output_contract.py` asserted the spec against the
  sources and still let a fifth sink appear, because it compared the spec with
  its own list of languages and never read Python's. It reads Python's now, and
  the colour clause is asserted per language rather than for Rust alone.

### Fixed

- **A lazy `get_logger()` no longer claims the host's root logger.**
  `configure_logging()` reaches `basicConfig(force=True)`, which removes *and
  closes* every handler on the root. That is defensible for `setup_telemetry()`,
  which a host calls deliberately. `get_logger()` reached the same code on its
  lazy path, which runs when the SDK has not been set up — so importing a module
  holding `log = get_logger(__name__)` at module scope closed handlers the SDK
  never installed, the pytest capture handler among them. The lazy path now
  attaches beside what is already on the root. On a root with no handlers, the
  ordinary case, both paths install the same single handler.

  This is what the other four SDKs already do: Go's `GetLogger` returns a
  `slog.Logger` and touches `slog.SetDefault` only from setup, Rust exposes
  `set_as_global_logger()` as an explicit opt-in, TypeScript returns a pino
  child, and C# hands back a static instance.

- **The log provider builds its resource with the shared builder.** Traces and
  metrics call `build_resource`; the log provider hand-rolled
  `Resource.create({"service.name": ..., "service.version": ...})`. Two things
  followed. The identity on exported log records never went through
  `floor < OTEL_* env < explicit`, so an operator's `OTEL_SERVICE_NAME` applied
  to spans and not to logs. And `deployment.environment` was absent entirely, so
  an exported record could not say which environment produced it.
  `log_provider_config_key` gains `config.environment`, since a key blind to it
  hands a second environment the first one's resource.

  Go passes `_buildResource` to `sdklog`, TypeScript passes `buildOtelResource`
  in `otel-logs.ts`, Rust hands one resource to `install_logger_provider`, and
  C# gives all three signals the same resource. Python was the exception.

- **Python's console and pretty renderers leave out the identity fields.**
  `service`/`env`/`version` tell a backend which service a record came from; on
  a console line they are three constants on every line, read by someone who
  started the process and knows all three. A value the caller passed under one
  of those keys is kept, whatever the format, and the `json` record is
  unchanged.

  This is a rendering choice, and the four other SDKs show the fields on those
  renderers. `spec/telemetry-api.yaml` gains a `console_rendering` section that
  states console output is language-local and records what each SDK does, so the
  split is declared rather than invisible — no fixture covers console output, so
  nothing in CI would otherwise report it.

- **An installed writer no longer leaks between tests.**
  `_reset_logging_for_tests` cleared the four globals carrying configuration
  state and not the writer, which is process-global like the rest of them — so a
  test that installed one and did not clear it rendered every later test in that
  worker into a buffer nobody reads.

- **The dependency scanner no longer audits itself.** Its own environment was
  inside the tree it walks, so its dependencies were reported as the project's.

## [0.10.0] — 2026-09-03

### Added

- **`ReconfigureTelemetry` accepts `WithLogOutput`.** A host can move its log
  destination without tearing the runtime down. The option was already part of
  the `SetupOption` set the call takes, and the writer in it was built into the
  option state and then ignored — so the only way to change destination was
  `ShutdownTelemetry` followed by a fresh setup, losing every provider with it.

  Absent means unchanged, not cleared: a reconfigure that says nothing about the
  destination leaves the installed writer alone, so reloading a log level does
  not quietly return records to `os.Stderr`. A nil writer is rejected here
  exactly as at setup, before anything is installed, and a reconfigure refused
  for any other reason leaves the destination where it found it. The previous
  writer is flushed before the new one takes over.

- **Rust: `set_log_output` selects where rendered log records go.** All three
  formats — `json`, `console` and `pretty` — write to it, writes are serialised
  so a record arrives whole, and `shutdown_telemetry` flushes and releases it.
  This is the surface a host needs to wrap the SDK's log stream: to prefix it
  when several language runtimes share one, to tee it, or to drop it.

  Emission wrote to stderr through `eprintln!` and nothing could intercept it,
  which made Rust one of the two runtimes a host cannot redirect from outside.
  A host running Go and Rust into one stream could prefix the Go half and not
  the Rust half, so the combined output could not be attributed to a runtime
  and the Rust side was pushed onto a separate logging stack that emitted
  structurally different telemetry for the same operation.

  The writer is a handle rather than a string, so no environment variable names
  it and it is not part of `TelemetryConfig` — the config is a value callers
  receive by copy and Rust deserialises across a reconfiguration, and a handle
  survives neither. It is installed and cleared on its own, which settles when
  it may change: a reconfiguration does not touch the writer, and a host can
  swap or drop it without reconfiguring.

  Colour is off while a writer is installed. The invariant is that ANSI never
  reaches a destination not known to render it, and a `Write` is not something
  the crate can ask — expressing Go's optional `IsTerminal` in Rust would cost
  every host a trait implementation and the ability to pass a plain `File`. The
  default stderr path still probes.

### Fixed

- **Python: a runtime reload no longer removes handlers the host installed.**
  `configure_logging` configures the root logger with
  `logging.basicConfig(force=True)`, which removes and closes every handler
  already attached — and every reconfiguration re-entered it. A host that added
  its own handler after `setup_telemetry()` lost it at the next config change,
  silently, and its records went to stderr instead: nothing raised, nothing
  warned, and the destination it was reading stayed empty.

  This is the one place Python's redirection story broke. The SDK exposes no
  log sink there, deliberately, on the grounds that a host redirects with the
  stdlib's own mechanism — which is worth nothing if the next reload revokes it.

  Setting up keeps its clean slate: the first configuration still clears the
  root, because a host that had already called `basicConfig()` would otherwise
  see every record twice. A reload no longer touches the root's handler list at
  all — the fan-out handler already installed keeps its place and its children
  are swapped inside it. That also means the handler cannot accumulate, however
  often config reloads, and a reload that finds no handler of the SDK's own —
  one a host removed — rebuilds rather than emitting into nothing.

The TypeScript and C# packages moved for version parity only.

## [0.9.0] — 2026-09-03

### Breaking

**TypeScript: the callsite fields are renamed, and the OTel code attributes
move to current semantic conventions.** Anyone filtering a saved query on the
old names loses it.

| Old | New |
|---|---|
| `caller_file` | `filename` |
| `caller_line` | `lineno` |
| `code.filepath` | `code.file.path` |
| `code.lineno` | `code.line.number` |
| `code.namespace` | *removed — no cross-language meaning* |
| — | `code.function.name` (new; omitted when the frame resolves no name) |

`code.file.path` also changes value: it carries the whole path, as
OpenTelemetry defines it and as Python and Go send it, rather than the base
name `filename` carries.

`PROVIDE_LOG_CODE_ATTRIBUTES` also stops depending on
`PROVIDE_LOG_INCLUDE_CALLER`. It previously emitted nothing unless both were
on, because the `code.*` attributes were derived from the record fields; each
knob now controls only its own output.

**C#: the nine public log methods gain two optional parameters.** `Trace`,
`Debug`, `Info`, `Warn`, `Warning`, `Critical`, both `Error` overloads and
`Log` each take `[CallerFilePath]` and `[CallerLineNumber]` arguments the
compiler supplies.

Binary-breaking: an assembly built against 0.8.x must be rebuilt, or its first
log call raises `MissingMethodException`.

Source-breaking in two shapes, both of which compiled on 0.8.x:

- `log.Error("m", null)` and `log.Error("m", null, null)` become **CS0121**,
  ambiguous between the two `Error` overloads. Overload resolution used to
  break the tie by preferring the candidate that omitted fewer optional
  parameters; both candidates now omit the same two, so the tie-break never
  fires and neither `null → IReadOnlyDictionary?` nor `null → Exception` is
  better. Name the argument (`fields: null`) or cast it.
- A method-group conversion — `Action<string, IReadOnlyDictionary<string,
  object?>?> h = log.Info;` — becomes **CS0123**. The conversion requires exact
  arity, and `Info` went from two parameters to four. Wrap it in a lambda.

Ordinary call sites, expression trees over them, and every call in this repo's
examples and docs bind exactly as before.

Two shapes lose the callsite silently, because `[CallerFilePath]` is a
compile-time substitution and neither goes through the compiler: `dynamic`
dispatch and `MethodInfo.Invoke`. Both emit a record with no `filename` or
`lineno` rather than a wrong one. Reflection that looks the methods up by
their old two-parameter signature finds nothing and must add the two.

### Added

- **Callsite fields are canonical, implemented in all four applicable SDKs, and
  compared across them.** `PROVIDE_LOG_INCLUDE_CALLER` emits `filename` (a base
  name, never a full path — a full path stamps the build machine's layout onto
  every record) and `lineno`. `PROVIDE_LOG_CODE_ATTRIBUTES` emits
  `code.file.path`, `code.function.name` and `code.line.number`. The two are
  independent: each selects its own output from one capture.

  The two outputs have two audiences, and the spec now says so. `filename` and
  `lineno` are ordinary log fields: every renderer carries them, and so does the
  exported record. The `code.*` attributes are for the exported record alone —
  they carry the full source path, so rendering them locally would print the
  compiling machine's directory layout on every line, which is the leak
  `filename` reports a base name to avoid.

  Go and C# honour both knobs for the first time — each parsed the variable into
  a config field nothing read. Go additionally implements
  `PROVIDE_LOG_CODE_ATTRIBUTES`, and attaches `filename`/`lineno` in the shared
  middleware rather than through `slog.HandlerOptions`, so the `console`, `json`
  and `pretty` renderers and the OTLP log bridge all carry them.

  A cross-language pass in the behavioural parity harness runs the probes with
  capture enabled and asserts each SDK names its *caller's* file and a positive
  line. That pass is what was missing: every harness in the repo forced
  `PROVIDE_LOG_INCLUDE_CALLER=false` for deterministic output, so the one
  behaviour the knob controls was never compared, and the SDKs drifted four ways
  unseen.

- **Go: `WithLogOutput(w io.Writer)` selects where rendered log records go.**
  All three renderers — `console`, `json` and `pretty` — write to it. This is
  the surface a host needs to wrap the SDK's log stream: to prefix it when
  several language runtimes share one stream, to tee it, or to drop it with
  `io.Discard`.

  A writer is a handle rather than a string, so no environment variable names
  it and it is not part of `TelemetryConfig` — it sits beside the provider
  options. That placement is what makes it durable. `TelemetryConfig` is the
  cross-language wire shape Rust deserializes on the far side of a
  `ReconfigureResult`, and the type callers receive as a deep copy that cannot
  reach live runtime state; a handle survives neither. Keeping the writer out
  of it also means no reload path can lose it, since every one of them rebuilds
  from a config.

  Writes are serialized, `ShutdownTelemetry` flushes a writer that implements
  `Flush() error`, and a nil writer is a `ConfigurationError` rather than a
  silent fall back to `os.Stderr`. Pretty-format colors follow the destination:
  an `*os.File` is probed for a terminal, any other writer is asked via
  `IsTerminal() bool`.

  Go only. Whether an output sink belongs in the cross-language spec is
  tracked separately; the other four SDKs route their output through their own
  native logging stacks today.

### Fixed

- **Go: the PII pass dropped duplicate attribute keys and randomized attribute
  order.** Sanitizing converts a record's attributes to a `map[string]any`, runs
  the rule engine, and converts back — and a Go map cannot represent two things
  slog guarantees.

  Duplicate keys collapsed. slog permits them and leaves rendering to the
  handler, so `logger.Info("m", slog.String("k", "a"), slog.String("k", "b"))` is
  legitimate; keying a map by name meant the last write won and `"a"` was gone,
  with nothing reporting it. Anything accumulating a repeated field in a loop
  lost all but the final one.

  Order was randomized, because Go deliberately randomizes map iteration. Six
  emissions of one identical call produced six orders — irrelevant to a JSON
  consumer, and visible churn for the console and pretty renderers, for anyone
  diffing log files, and for golden-output tests.

  The handler now keeps the attributes as an ordered slice and passes maps only
  as arguments, sanitizing in rounds — one per occurrence of a repeated key, so
  every duplicate is judged by the engine under its own key rather than smuggled
  past it. Almost every record takes exactly one round. The engine is untouched:
  `SanitizePayload` remains the cross-language contract the fixtures pin, and
  splitting one map into several changes no decision it makes, because
  `SanitizeMap` judges each entry on its own key, path and value and no rule
  consults a sibling.

  Keys are cleaned before the split, not after. Hardening strips control
  characters from keys — a newline in one used to forge a second log line
  through the pretty renderer — so the engine returns them under the cleaned
  name, and a rebuild keyed on the caller's original spelling would have found
  nothing and dropped exactly the attributes that most need to survive.

- **TypeScript decided colour from the wrong stream, and Rust emitted ANSI to
  Windows consoles that cannot render it.** `supportsColor()` asked
  `process.stderr`, always — but `console.debug` and `console.log` write to
  stdout, and those carry trace, debug and info, most of the records. A run with
  one stream piped and the other a terminal was coloured wrongly in whichever
  direction. It now takes the stream, and the hook passes the destination the
  level actually resolves to.

  Rust's pretty renderer gated on `is_terminal()` alone, which is true for every
  Windows console including a legacy conhost that prints `ESC[36m` literally. It
  enables virtual-terminal processing once per process and reports colour from
  whether that succeeded, restoring the mode at shutdown — the same contract Go
  and C# already follow, and the last SDK that owed it.

  Also corrects TypeScript's `consoleOutput` doc comment, which claimed "Default
  false" while both the default config and the environment path set true.

- **TypeScript reported its own source file as the callsite in every published
  build.** The stack walk skipped frames matching `logger.ts`, but consumers run
  the compiled `logger.js`, so the walk stopped on the logger's own frame and
  every record named the SDK instead of the caller. Correct in the source tree
  and in the tests, wrong everywhere it mattered.

  The walk identifies its own frames by the file the capture is in, rather than
  by a list of file names, which also fixes three cases the list got wrong: a
  library that logs is reported instead of whoever called it, a consumer whose
  own module is named `logger.ts` is reported instead of skipped, and a bundle —
  where nothing distinguishes the caller — carries no callsite rather than one
  naming the logger. A Windows CJS frame no longer publishes its full path as
  `filename`, a host owning `Error.prepareStackTrace` no longer costs the record
  (in a browser it threw into the caller), and a nested-eval frame no longer
  produces a malformed filename.

- **Go rendered the `code.*` attributes locally.** They were attached to the
  record, so every renderer printed them — including `code.file.path`, the
  absolute path of the machine that compiled the binary, on every line. The knob
  is specified as attaching them to OTel log records, which is what Python and
  TypeScript do; in Go a handler wrapping the log bridge now does it, and the
  local renderers carry `filename`/`lineno` only.

- **Go could emit a duplicate `filename` or `lineno`.** Callsite attachment is
  the only step that runs after the PII pass, which is where the map round-trip
  collapses every earlier duplicate — so an application logging its own
  `filename` got the key twice. The callsite now shadows a caller's field of the
  same name, as Python and C# do.

- **Python: a redirected stream on Windows mangled non-ASCII, and a Windows
  terminal without colorama cost the whole logging pipeline.** Two separate
  silent failures, neither of which raises anything a caller sees.

  A redirected stream on Windows carries the locale encoding — cp1252, not
  UTF-8, on every version before 3.15 — and CPython gives stderr
  `errors="backslashreplace"`, so an emoji was written out as the literal text
  `\U0001f439` rather than failing. A parent process capturing the stream, which
  is the case this SDK serves when several language runtimes share one log, read
  mangled records. The stderr handler now writes UTF-8 through the stream's byte
  layer, draining the text layer first so the two do not interleave. A stream
  that already encodes UTF-8 — which is every stream off Windows — is used
  exactly as it was, so nothing changes there.

  Separately, `structlog.dev.ConsoleRenderer(colors=True)` raises `SystemError`
  on Windows when colorama is not installed, and colorama is not a dependency of
  this package. `configure_logging` catches every exception, so on any Windows
  terminal without it the entire configuration — context, OTel, module levels —
  was replaced by the WARNING-level emergency fallback, with one `RuntimeWarning`
  as the only trace. Colour is now answered by asking whether escapes will
  actually render: virtual-terminal processing enabled, and, for structlog's
  renderer, colorama present.

  That also settles a second-order problem. `colorama.init()` rebinds
  `sys.stderr` to a translating wrapper, but the stderr handler is built before
  the renderer and holds the original stream, so colorama's translation never
  reached log output anyway. With colour now conditional on VT, escapes are
  emitted only where the terminal renders them itself, and nothing depends on
  that translation.

- **Go and C#: ANSI was emitted to Windows consoles that cannot render it, and
  C# lost non-ASCII output there entirely.** A console handle is a character
  device, so both SDKs' terminal probes reported colour as available on every
  console — including legacy conhost, which prints `ESC[36m` literally because
  `ENABLE_VIRTUAL_TERMINAL_PROCESSING` is not set on it. Setup enables it and its
  success is now the colour answer; shutdown restores the mode.

  C# additionally sets the console's output code page to UTF-8, because
  `Console.Error` is a writer over `Console.OutputEncoding`, which defaults to
  that code page, and the encoded bytes go out through `WriteFile` — so any
  character the code page cannot represent was lost before it reached the
  console.

  **Go does not, and that correction is the useful part of this change.** The
  first version set the code page in Go too, on the assumption that Go writes
  raw bytes as C# does. The console test disproved it: `os.File` classifies a
  console handle as `kindConsole` and `internal/poll`'s `writeConsole` decodes
  the UTF-8, encodes UTF-16 and calls `WriteConsoleW`, so the code page is no
  part of Go's path. CPython, libuv and Rust std do the same. `windows_console`
  in `spec/telemetry-api.yaml` now lists C# alone for the code page, and says
  the list was arrived at by testing rather than by reading.

  Tested against a real console screen buffer — the test allocates one, writes a
  record through the SDK and reads the cells back. A `bytes.Buffer` cannot see
  any of this, and no CI job has a console, because GitHub Actions redirects
  every stream to a pipe. That is why the wrong assumption survived being
  written down twice before a test looked at it.

- **Go: a log record the destination refuses is counted as an export failure.**
  `log/slog` discards a handler's returned error, so a failing writer lost every
  record silently while `LogsEmitted` kept climbing — the SDK's own health
  snapshot asserting a delivery that never happened. The failure now lands in
  `LogsExportFailures`; `LogsDropped` stays reserved for records refused before
  export, and `LogsEmitted` keeps counting records that pass the admission
  gates.

- **Go: the package logger keeps exporting to OTLP after a reconfigure.** The
  log bridge was attached only during setup, while every reload path rebuilds
  the handler chain through a constructor that omitted it — so `Logger()` and
  `slog.Default()` silently stopped reaching the collector after any
  reconfigure, with the config still reporting the endpoint as enabled.
  `GetLogger(ctx, name)` was unaffected. Three independent constructions of the
  same chain are now one, so a reload cannot build a chain that differs from
  the one setup installed.

- **Go: attributes bound with `logger.With(...)` are sanitized and validated.**
  `WithAttrs` passed them to the base handler as well as recording them, and
  the base handler formats what it is given straight to the output — so bound
  attributes bypassed both the PII engine and schema validation. A credential
  bound once at a request boundary appeared in the clear on every record after
  it, while the same key passed inline was redacted. Bound attributes now join
  the record before any processor runs.

  Go alone was affected. Python folds `.bind()` into the same `event_dict`
  every processor reads, TypeScript re-parses pino's serialized line before
  redacting, and Rust and C# expose no per-logger binding API — only the
  context helpers, which are merged ahead of PII.

- **Go: a `slog.Group` passed as a record attribute keeps its contents.** The
  chain converted attributes to a map with `Value.Any()`, which returns
  `[]slog.Attr` for a group — invisible to the PII engine, and rendered by the
  JSON handler as the exported half of each `Attr`. Groups round-trip as
  nested maps now, so they render correctly and sanitization reaches inside
  them.

- **Go: `service.*` and trace fields stay at the top level** instead of landing
  inside whatever group the caller left open, and an empty group is elided
  again.

## [0.8.1] — 2026-08-22

### Fixed

- The Go fuzz gate tolerates Go's end-of-run deadline race and has room to
  retry. `go test -fuzz` reports `context deadline exceeded` as a FAIL when
  `-fuzztime` expires mid-exchange between coordinator and worker; it happened
  to `FuzzValidatedSignalEndpointURL` at 900.10s of a 15m budget after three
  targets had each run 900.09s green, with no input minimised and nothing
  written to `testdata/fuzz`. `ci/run-go-fuzz.sh` now runs the targets and
  retries only that shape of failure, once — a corpus entry or any other
  failure is fatal immediately. Scheduled runs drop to 12m per target so five
  targets plus one retry fit inside the job budget, which moves to 120
  minutes; a tooling test pins that arithmetic and the runner's target list.
- The Go release consumer probe compiles again. Removing the `go/logger`
  package dropped its import from `ci/verify-go-consumer-module.sh` but left
  the `logger.GetLogger(...)` call behind, so `verify-go-consumer-direct`
  failed to build on the `go/v0.8.1` tag. The module itself published and
  resolved correctly; only the probe was broken. It now calls
  `telemetry.GetLogger`, which is where that function lives.
- The npm publish postcondition retries. `npm publish` succeeded for 0.8.1,
  signed its provenance and logged it to the transparency log, and then
  `npm view` answered an empty string a second later — the registry is not
  read-your-writes — so the job failed a release that was already live. The
  check now polls for up to a minute before giving up, and still fails a
  publish that genuinely never lands.
- The npm publish job checks the repository out. `publish-npm` runs
  `ci/publish-npm.sh`, but the job set up Node and downloaded the built tarball
  without ever fetching the tree, so the 0.8.1 release exited 127 on a script
  that exists. A tooling test now fails any workflow job that runs a repo file
  without an `actions/checkout` step.

All five languages.

- **`PROVIDE_CONSENT_LEVEL` is honoured by setup and by the lazy logger path
  in every SDK.** Python, TypeScript and Go shipped an environment loader that
  nothing called, and Rust had none, so an operator opt-out of `NONE` left
  telemetry at `FULL`; only C# applied it. All five now read the variable at
  `setup_telemetry()` and on the first `get_logger()` before setup. Loader
  semantics are unified: unset or blank leaves the current level untouched
  (Python and TypeScript used to reset it to `FULL`), an unrecognised value
  fails closed (see Breaking), and a `set_consent_level()` made after setup is
  never overwritten. A runtime probe (`consent_env_none_at_setup`,
  `consent_env_none_lazy_logger`) pins it cross-language.
- **PII `truncate` behaves identically everywhere.** C#'s `PIIRule.TruncateTo`
  defaulted to `0`, which returned the whole plaintext; it now defaults to `8`
  and `0` keeps only the suffix, like the other SDKs. Go clamps a negative
  limit to `0` instead of panicking on a negative slice bound, and normalises
  its zero-value `TruncateTo` to the spec default `8` at registration. Rust
  gains `DEFAULT_TRUNCATE_TO` and a `Default` for `PIIRule`. TypeScript and C#
  count Unicode scalar values rather than UTF-16 units, so a limit can no
  longer split a surrogate pair.
- **PII `hash` of a non-string value is the same digest in every SDK.** The
  value is serialised with the RFC 8785 canonical-JSON routine receipts already
  use before hashing; previously each SDK used its native string form, so a
  boolean hashed as `"True"` in Python and C# but `"true"` elsewhere. Strings
  and integers are unchanged.
- Python's cross-context-safe OTel runtime context adopts the live
  `ContextVar` instead of copying only the caller's current value, so tasks
  already holding a span when `setup_telemetry()` runs keep their context and
  their tokens still detach cleanly. A renamed private OTel attribute now
  degrades setup with a `RuntimeWarning` instead of failing it.
- The Python runtime-reconfiguration examples pass `RuntimeOverrides` instead
  of a whole `TelemetryConfig`, and `examples/` is type-checked in CI.
- `go/otel` is now linted, vetted and scanned by gosec/govulncheck in CI (the
  root-module patterns never reached the nested module) and its five
  outstanding lint findings are fixed.
- `scripts/check_max_loc.py` scans every git-tracked source file (`.sh`,
  `.js`, `.mjs`, `.mts`, `.tsx`, `Makefile`, `Dockerfile` included) instead of
  a hand-kept root list that silently omitted `e2e/`, TypeScript scripts and
  examples, Rust benches and C# perf code.
- `scripts/oss-fuzz-local.sh` starts with its shebang again, the operations
  runbook no longer claims an `*_ALLOW_BLOCKING_EVENT_LOOP` guard for
  TypeScript, Rust or C#, and a memray test fixture no longer emits a
  `SyntaxWarning`.

### Breaking

**`event_name` now behaves identically in all five languages.** Relaxed mode —
the default — accepts one or more non-empty segments and enforces no segment
grammar. Strict mode accepts three to five segments, each matching
`^[a-z][a-z0-9_]*$`. Zero segments and empty segments fail in both modes.

Two things changed to get there.

*Go and C# stop enforcing the strict count in relaxed mode.* `EventName` and
`ValidateEventName` rejected anything outside 3–5 segments regardless of mode,
while Python, TypeScript and Rust have always accepted `event_name("startup")`.
Go and C# now accept it too. To restore count enforcement, enable strict schema
mode (`PROVIDE_TELEMETRY_STRICT_SCHEMA`).

*All five languages start rejecting an empty segment.* In Go and C# the count
check was the only thing that rejected one; in Python, TypeScript and Rust
nothing did. These used to succeed and now raise:

```
event_name("user", "", "ok")     ->  was "user..ok"
validate_event_name("a..b")      ->  was accepted
validate_event_name("")          ->  was accepted
```

TypeScript's `validateEventName` already rejected empty segments in relaxed
mode; its `eventName` did not, so the two entry points disagreed.

**C#'s `Schema.ValidateEventName` now reads `GetStrictSchema()`.** It applied
the segment grammar on every call regardless of mode — a deliberate choice, on
the reasoning that a caller reaching for the validator has already asked for the
check, but one no other language made. Relaxed mode was therefore strict in that
one method and relaxed in its sibling `EventName`.

`event()` / `Event()` is unchanged. It still requires exactly three or four
segments in every mode: that count belongs to the DAS/DARS record shape, not to
the name.

**`PROVIDE_CONSENT_LEVEL` fails closed on a value it does not recognise.** A
set, non-empty value other than `FULL`, `FUNCTIONAL`, `MINIMAL` or `NONE`
(trimmed, case-insensitive) now sets consent to `NONE` and warns once per
process, naming the value — Python through `warnings.warn(RuntimeWarning)`,
TypeScript through `console.warn`, Go, Rust and C# on stderr, deliberately
outside the SDK's own logger so the warning cannot be dropped by the `NONE` it
just applied. Previously every SDK ignored the value and left the current
level in place, so a misspelled opt-out (`PROVIDE_CONSENT_LEVEL=NOEN`) in an
otherwise untouched process kept collecting at `FULL`. That is the one failure
an opt-out control must not have. Unset and blank (empty or whitespace-only)
remain no-ops, so `PROVIDE_CONSENT_LEVEL=` in a compose file still changes
nothing. `get_consent_level()` reports the applied `NONE`. A runtime probe
(`consent_env_invalid_fails_closed`) pins it cross-language.

**Go: the `go/logger` package is removed.** `github.com/provide-io/provide-telemetry/go/logger`
duplicated the root package's API (`GetLogger`, `EventName`, PII rules, error
fingerprinting, schema validation) behind a second import path, was imported
by nothing in the repository, and was the one surface that skipped the root
package's `init`-time PII hash canonicaliser — a binary linking only
`go/logger` hashed non-string values with `%v` rather than RFC 8785 canonical
JSON. Import the root package instead:
`telemetry "github.com/provide-io/provide-telemetry/go"`. The ten names that
existed only in `go/logger` (`Configure`, `DefaultLogConfig`,
`GetDefaultLogger`, `IsEnabled`, `NewBufferLogger`, `NewNullLogger`,
`ResetPIIRules`, `ResetSecretPatterns`, `SetSamplingFunc`,
`SetSanitizePayloadFunc`) were test helpers and hooks with no root-package
equivalent. Its gremlins step and the two `ci-go.yml` coverage steps — gated
on a `go/logger/go.mod` that never existed, so they had silently never run —
go with it.

### Changed

- `spec/telemetry-api.yaml` spells out the `pii_truncation` unit (Unicode
  scalar values), zero/negative/unset limits, and the `pii_hash` serialisation
  of non-string values; `spec/behavioral_fixtures.yaml` gains the matching
  cases and every language's parity tests execute them.
- The canonical `event_schema` block in `spec/telemetry-api.yaml` now describes
  the record builder and the name builder separately, with relaxed and strict
  sub-contracts. The single `min_segments: 3` / `max_segments: 4` pair could not
  express the split and already disagreed with the 3–5 range every `EventName`
  implementation shipped.
- Go's OTel backend only resets a global provider that still holds the exact
  provider it installed. A host application that registered its own provider
  after `SetupTelemetry` had it replaced with an API no-op at shutdown, silently
  disabling its telemetry.
- Go's provider-conflict warning no longer suppresses itself for a concrete SDK
  provider on the global. That check is only reached when Provide has installed
  nothing, so the incumbent belongs to the host — the most likely real conflict
  rather than the least.

### Security

- Rust: `h2` upgraded 0.4.15 → 0.4.18 for RUSTSEC-2026-0258 ("unbounded empty
  DATA frames"), reachable through `hyper` from both `reqwest` and `tonic` under
  `opentelemetry-otlp`.
- Blocking dependency-vulnerability gates added for Python (`pip-audit` over the
  committed `uv.lock`), TypeScript (`npm audit` over the full graph), Rust
  (`cargo audit` with expiring, rationale-bearing exceptions in `rust/deny.toml`)
  and C# (`dotnet list package --vulnerable --include-transitive`). Each asserts
  a non-empty inventory, because a scanner that examined nothing is a broken
  scan rather than a clean one. Go's existing `gosec` and `govulncheck` already
  cover it.
- TypeScript: five transitive development advisories upgraded away (`fast-uri`,
  `nanoid`, `qs` via `typed-rest-client`).

## [0.8.0] — 2026-08-19

All five languages. A minor bump rather than a patch: the `level` field
on every emitted record changed in three ports, and the TypeScript
`Logger` interface gained a required member.

Published to all five registries: PyPI, npm, crates.io, the Go proxy and
NuGet. This is the first release to reach NuGet — Trusted Publishing had been
rejecting the token exchange since the C# package was added, until the
`provide.io` organization confirmed its email address.
`Provide.Telemetry.OpenTelemetry` appears there for the first time at 0.8.0.

### Breaking

**The `level` field on every emitted record is now one vocabulary in all five
languages: `TRACE DEBUG INFO WARN ERROR CRITICAL`, uppercase.** It was not
before, and nothing caught it because the canonical-envelope probe only ever
emitted at INFO — the one severity where the five happened to agree.

```
                 before                     after
Python           "warning" "critical"       "WARN" "CRITICAL"
TypeScript       40 50 60  (pino numbers)   "WARN" "ERROR" "CRITICAL"
Go               "DEBUG-4" for TRACE        "TRACE"
Go               "ERROR+4" for CRITICAL     "CRITICAL"
Rust  log(s, m)  whatever string s was      normalised, so log("bogus", m) is INFO
C#               already canonical          unchanged
```

Anything matching on Python's lowercase levels, or reading TypeScript's numeric
`level`, must be updated. A dashboard querying `level="WARN"` previously missed
every Python and TypeScript service; it now matches all five.

Two of these were never valid values at all: Go rendered its custom rungs by
arithmetic on the nearest level slog knows (`"DEBUG-4"`, `"ERROR+4"`), which no
level table anywhere recognises, and Rust's string door published the caller's
raw text so `log("bogus", m)` put `"bogus"` on the wire.

Related, TypeScript only:

- **TRACE records no longer go through `console.trace()`.** It prepends
  `"Trace: "` and appends a stack dump, so a TRACE line was not parseable JSON.
  They use `console.debug` now.
- **`PROVIDE_LOG_LEVEL=WARNING` and `=CRITICAL` no longer throw** at logger
  construction.

The canonical ladder and its aliases are pinned for all five by the `log_levels`
section of `spec/behavioral_fixtures.yaml`, and the parity harness now emits one
record per rung and fails if the ports disagree — so this cannot silently drift
again.

Check these before deploying — each is triggered by one specific configured
value, and nothing warns you at runtime.

- **C#: `PROVIDE_LOG_LEVEL=FATAL` now admits only `CRITICAL`.** It previously
  admitted everything from `INFO` up, because `FATAL` was absent from the level
  table and fell through to the default rank of 20 — which is `INFO`. C#
  validates no log level, so nobody was ever told. If you set `FATAL` and rely
  on seeing `ERROR` records, change it to `ERROR`.

- **Go and Rust: `PROVIDE_LOG_LEVEL=CRITICAL` now excludes `ERROR` records.**
  Both folded `CRITICAL` onto `ERROR`, so a `CRITICAL` threshold admitted
  `ERROR`. It no longer does. Applies to `PROVIDE_LOG_MODULE_LEVELS` entries
  too. If you set `CRITICAL` and rely on seeing `ERROR`, change it to `ERROR`.

- **Rust: `PROVIDE_LOG_LEVEL=FATAL` narrows from an `ERROR` threshold to a
  `CRITICAL` one**, for the same reason.

- **TypeScript: `log` is now a required member of the exported `Logger`
  interface.** Any consumer that implements `Logger` — a test double, a fake, an
  adapter — fails to compile with `TS2741: Property 'log' is missing`. Add a
  `log` member, or take the logger from `getLogger()` rather than implementing
  the interface. It is required rather than optional so that
  `logger.log(level, obj, msg)` needs no `?.` guard at the call site, which is
  the entire point of the method.

- **Python: `logger.log(5, event)` now emits** instead of being silently
  dropped. `5` is `TRACE`; structlog's own `log()` compared it against a floor
  of `DEBUG` and discarded the record. Other stdlib numerics are unaffected.

Everything else in this release is strictly more permissive and cannot break a
working configuration: TypeScript stops throwing on `WARNING` and `CRITICAL`,
and Python and Go stop rejecting `WARN` and `FATAL` at startup.

### Added

- **A level-parameterised logging door.** Callers that receive a level as
  *data* had to re-implement a dispatch chain per adapter, and each branch
  only ran when that severity actually occurred — so most sat permanently
  uncovered and flapped the consuming repo's coverage gate. The chain is now
  one expression:

  ```csharp
  // before
  if (level == "debug") log.Debug(message);
  else if (level == "warn" || level == "warning") log.Warn(message);
  else if (level == "error") log.Error(message);
  else log.Info(message);

  // after
  log.Log(Levels.Parse(level), message);
  ```

  Python `logger.log(level, event, **kw)`, TypeScript `Logger.log(level, obj,
  msg)`, Rust `Logger::log_at(LogSeverity, &str)`, C# `Logger.Log(LogSeverity,
  message, fields)`. Go already had one — `slog.Logger.Log` — and gains only
  the converter. The level is typed; one alias-tolerant parser per port
  converts a string at the boundary. Existing per-level methods are unchanged.

- **A public string-to-level parser** in every port: `parse_level` /
  `parseLevel` / `ParseLevel` / `Levels.Parse`, with a `try` form that reports
  an unrecognised level instead of substituting for it. The fallback is a
  parameter, not a hidden constant, so the substitution is visible at the call
  site.

### Fixed

- **`PROVIDE_LOG_LEVEL=WARNING` crashed TypeScript at logger construction.**
  The raw value was lowercased and handed to pino, whose vocabulary is
  `trace|debug|info|warn|error|fatal`; `WARNING` and `CRITICAL` — both listed
  as applicable to TypeScript in `spec/telemetry-api.yaml` — threw
  `default level:warning must be included in custom levels`.
  `PROVIDE_LOG_MODULE_LEVELS` had the same fault.

- **`CRITICAL` was not one severity across the tree.** Python, C# and every
  consent table ranked it above `ERROR`; Go's `_parseLevel` and Rust's
  `level_order` folded it onto `ERROR`. A `CRITICAL` threshold therefore
  admitted `ERROR` records in Go and Rust, and inside Go a single record could
  be ranked one way for filtering and another for consent. `CRITICAL` is now a
  distinct rank in all five, carried in Go by a new `LevelCritical` slog level.

- **`FATAL` was understood only by Rust.** Everywhere else it was an
  unrecognised level, which the consent gates ranked lowest — so the most
  severe record in the ladder was dropped as if it were the least. It is now an
  alias for `CRITICAL` in all five, matching stdlib `logging.FATAL`.

- **`WARN` was missing from both of Python's level tables** and rejected by
  Python's and Go's config validators, while Rust accepted it. All five now
  accept `WARN` and `WARNING`.

- **Go ranked custom levels by `slog.Level.String()`**, which renders them as
  `"DEBUG-4"` and `"ERROR+4"`. No level table contains those, so records at
  `LevelTrace` reached the consent gate as unrecognised. `LevelName` renders
  the canonical spelling instead.

### Changed

- Each port now resolves every level through **one** table. Previously Python
  had three, Go four, C# three, Rust two, and TypeScript none. The canonical
  ladder and its alias table are pinned for all five by the new `log_levels`
  section of `spec/behavioral_fixtures.yaml`.

- An unrecognised level ranks `INFO` in the consent gates rather than `TRACE`.
  Both sit below the `WARN` and `ERROR` gates, so no consent decision changes.

---

## [0.7.2] — 2026-08-16

All five languages. The redaction fix is present in every implementation;
the `.trace()` fix is Python only.

### Fixed

- **Secret redaction kept only the first match in a value.** A string
  carrying two credentials lost the first and emitted the second intact,
  because the scan stopped at the earliest match and replaced that single
  span. `log.info("creds", v="AKIA… and eyJ…")` published the JWT.
- **A filesystem path could shield a secret behind it.** Path-shaped
  matches are deliberately exempt so log lines naming real files stay
  readable, but the exemption was applied to the first match and then
  abandoned the whole value — a genuine credential later in the same
  string was never examined.

  Both follow from scanning for one match instead of all of them. Every
  pattern now runs across the whole value, each match is judged on its own
  token, and the surviving spans are merged and replaced right to left.
  The path exemption is per match, not per value. A `search`-first fast
  path keeps the clean case at one scan: collecting all matches
  unconditionally cost 92% on a benchmark, because `finditer` allocates
  per pattern even when nothing matches.

- **`logger.trace()` rejected positional arguments** (Python). structlog's
  bound-logger methods are `(event, *args, **kw)` and interpolate
  `event % args`, so `log.info("chunk %d", n)` works at every level except
  trace, where three hand-written definitions narrowed the signature.
  Demoting an `info` call to `trace` — the obvious way to quiet a noisy
  log — raised `TypeError`, and it raised even when TRACE was disabled and
  the call was a guaranteed no-op.

### Changed

- **Go `internal/` packages are now mutation-gated.** `internal/piicore`,
  `internal/fingerprintcore` and `internal/schemacore` had no mutation
  coverage at all despite 100% line coverage: the root gremlins step
  excludes `internal/` and the logger step targets `./logger`. piicore
  failed on its first gated run, which is how the redaction leak surfaced.
- C# Stryker baseline re-measured at 86.50% (1634 killed-or-timed-out of
  1889 scored); the mutant population moved with `Pii.cs`. Break stays 85.

## [0.7.1] — 2026-08-15

Python only. The other languages remain on 0.7.0 — their renderers already
pin plain tracebacks or have no rich-formatter dependency to fall into.

### Fixed

- **`logger.error(..., exc_info=True)` no longer renders frame locals.**
  structlog's default exception formatter is
  `RichTracebackFormatter(show_locals=True)`, which prints the local
  variables of every frame in a traceback — a secret held in any local
  along the raising path leaked into rendered output. All three
  `ConsoleRenderer` construction sites (the default console render path,
  the emergency fallback renderer, and the caplog test-compat helper) now
  pin `exception_formatter=plain_traceback`. The existing PII sanitizer
  could not catch this: it scrubs the event dict, not the live frame
  objects the rich formatter walks at render time. Pinned by a test that
  raises with a sentinel local and asserts it never renders, at every
  construction site, colorless in every venv.

## [0.7.0] — 2026-08-14

### Added

- **C# — the fifth SDK.** `Provide.Telemetry` is a dependency-free core
  (`dotnet list package --include-transitive` reports none): logging, tracing,
  metrics, W3C propagation, PII/secret redaction, cardinality guards,
  backpressure, resilience, SLO helpers, governance receipts and the 26-field
  health snapshot, at full parity with the other four languages. OTLP export
  lives in a second package, `Provide.Telemetry.OpenTelemetry` — an application
  calls `OpenTelemetryBackendRegistration.Register()` before setup, exactly the
  side-effect-import pattern Go's `go/otel` module uses. Parity is evidence,
  not intent: C# passes spec conformance, every behavioral-fixture category,
  the cross-language contract harness and the shared receipt/JCS vectors, and
  its canonical log envelope is byte-identical to Python's. It ships with its
  own CI workflow, benchmark suite with seeded perf budgets, a Stryker mutation
  gate that was proven able to fail, and release packaging that produces and
  verifies both `.nupkg`s before publishing them to NuGet.org via trusted
  publishing (OIDC — no stored API key), under the `provide.io` organization.
  First NuGet release.
- **tracestate is now validated against the W3C list-member grammar in every
  runtime.** Python was the only one validating beyond length and pair count,
  so the other four kept — and where applicable forwarded — a header whose
  member carried CRLF or other control characters: header injection at the
  next hop. All five now apply the same grammar (OWS, lcalpha/digit-first key
  of ≤256 chars with multi-tenant `@`, `=`, printable-ASCII value minus comma
  and equals), and one bad member discards the whole header. Pinned by a new
  16-case `propagation_tracestate_grammar` fixture category mirrored into all
  five parity suites.
- **`async_blocking_risk` now moves in every runtime that can detect the
  condition.** It is one of the 26 canonical health fields and could not
  increment in three of five SDKs. Rust detects a blocking drain on a Tokio
  worker via `Handle::try_current()` on the caller's thread; TypeScript
  measures the synchronous span of a provider's `forceFlush`/`shutdown`
  against the 50ms long-task threshold; C# fires on a present
  `SynchronizationContext`. Go provably cannot detect it — a goroutine parked
  in a drain costs one goroutine and blocks nothing — so its incrementer is
  deleted and a test pins all three counters at zero, keeping the field only
  as cross-language contract.
- **Propagation fuzzing in all four established runtimes.** W3C headers are
  the only network-supplied input this library takes, and fuzzing was
  config-focused before. Each runtime now fuzzes
  traceparent/tracestate/baggage with the same invariants: no
  panic/raise/throw on any bytes; parsed ids are well-formed hex, never
  all-zero, and all-or-nothing as a pair; baggage keys are RFC 7230 tokens and
  values carry no control characters. Go's existing fuzz targets were
  strengthened to the same invariants and exercised at 3.3M executions.

### Changed

- **BREAKING: receipts are canonical, and enabling them requires a sink — in
  every language.** Four changes land together:
  - `original_hash` is SHA-256 over RFC 8785 canonical JSON (JCS) instead of
    each language's default stringification (`str(value)`,
    `fmt.Sprintf("%v")`, `Value::to_string()`), so the number `1` and the
    string `"1"` no longer share a digest. Every previously issued receipt
    hashes differently now. Seven shared vectors in
    `spec/receipt_fixtures.yaml` reproduce byte-for-byte — canonical JSON,
    hash, payload and signature — in all five SDKs.
  - TypeScript's signature is real HMAC-SHA256 (RFC 2104, checked against
    RFC 4231 vectors). It was `sha256("key|payload")` — a length-extendable
    keyed digest that could not reproduce any cross-language vector.
  - `HealthSnapshot` gains `receipt_failures` (25 → 26 fields; breaks
    exhaustive struct literals in Go and Rust). Sink delivery sits behind a
    panic/exception boundary and failures are counted, never logged — the
    logger produces redactions and redactions produce receipts, so reporting
    a sink failure through the logger is an unbounded cycle.
  - Enabling receipts without a sink is refused everywhere:
    `enable_receipts(True, key, service)` with no `sink=` and no
    `TelemetryConfig.receipt_sink` raises `MissingReceiptSinkError`
    (`ConfigurationError`) instead of succeeding — an audit trail with no
    destination is a silent no-op, and 0.6's implicit debug-log delivery hid
    exactly that misconfiguration. Go and Rust move to option structs
    (`ReceiptOptions`) because the old positional forms could not carry a
    sink or return an error. Migration is one line for a service whose log
    stream really is its receipt destination:
    `enable_receipts(True, key, service, sink=LoggingReceiptSink())` — the
    new public sink delivers each receipt as one stdlib debug log line
    (id/timestamp/field/action/hash/hmac, never the original value).
    Test-mode behavior (the built-in collector) is unchanged.
- **BREAKING: runtime write paths require a live config.** Python's
  `update_runtime_config`, `reload_runtime_from_env` and
  `reconfigure_telemetry`, and TypeScript's `reconfigureTelemetry`, raise
  `ConfigurationError`/throw when telemetry is not set up, where they
  previously performed an implicit first-time setup from whatever the
  environment happened to hold — and reported setup done with no providers
  installed and no shutdown owed. Go always refused this; C# now does; reads
  (`get_runtime_config`, the drain paths) deliberately keep their fallback.
- **BREAKING (Go): `telemetry.Logger` is now `telemetry.Logger()`**, with
  `SetLogger()` as the write half. The variable could not be both publicly
  assignable and race-free — the race detector reported `_configureLogger`
  reassigning it during reconfiguration while `GetLogger` read it, with the
  `go/otel` module writing it from another package. Both halves now share one
  atomic. Relatedly, Go runtime state is published as immutable generations:
  config plus the logger built from it, swapped under one atomic store and
  never written again, which is what removed six `-race` reports from the
  hot-reload path without putting a mutex on every log call.
- **BREAKING (Rust): the facade takes optional arguments.**
  `setup_telemetry(Option<TelemetryConfig>)`,
  `flush_telemetry(Option<f64>)` and `shutdown_telemetry(Option<f64>)` — there
  was previously no way to inject a config or bound a drain from Rust at any
  layer, capabilities Python, TypeScript and Go all had. The caller's deadline
  threads into the bounded drain and overrides the configured one; shutdown
  drains under it before teardown. `enable_receipts` becomes
  `enable_receipts(ReceiptOptions) -> Result<(), ConfigurationError>`, and the
  receipt timestamp is fixed-width UTC instead of `SystemTime`'s debug format.
- **BREAKING: `ReconfigureResult` has one shape.** It differed in all four
  languages; converged on `applied`/`previous`/`current`/`state`/`error`,
  dropping the `status` field that always duplicated `state`. Go's struct
  gains JSON tags so it round-trips with Rust's serde output.
- **Python: the lifecycle is serialized.** Setup, reconfigure, update, reload
  and shutdown run through one coordinator that publishes immutable
  generations under a condition variable — setup and reconfigure previously
  took different locks over the same state, so a reader could observe a torn
  runtime. Config snapshots deep-copy everything except the receipt sink
  (cloning a sink that holds a socket either delivers receipts to a copy the
  caller never sees, or raises outright).

### Fixed

- **Security: a W3C baggage key from an inbound request could forge a log
  record.** All four established runtimes shared the flaw: `harden_input`
  sanitized values but never keys, and the console renderer (the default
  `PROVIDE_LOG_FORMAT`) quotes values while emitting keys bare — so a newline
  inside a baggage key split one log call into two rendered lines, letting a
  remote caller fabricate an arbitrary log record such as a fake
  `[critical] security.breach` line. Fixed at both layers in each language:
  `parse_baggage` now requires RFC 7230 token keys (which the W3C Baggage spec
  already mandates) and strips control characters from values, and
  `harden_input` hardens keys as well as values. Injection suites now cover
  every untrusted surface: log attributes, OTLP endpoint URLs, W3C headers,
  and PII/secret scanning (ReDoS).
- **Go: OTLP-exported log records now pass through the telemetry pipeline.**
  The OTel log bridge was wired as a sibling of the telemetry handler, not
  downstream of it, so every record exported to a backend bypassed consent,
  schema validation, sampling, backpressure, hardening and PII redaction — a
  password masked as `***` in the local log left the process in the clear on
  the bridge. The bridge now receives what the local sink receives. In the
  same family: PII traversal handled only `map[string]any` and `[]any`, so a
  `[]credentials` or a struct carried its `Password` field to the log
  verbatim; hardening now normalizes typed maps, structs, arrays and slices
  reflectively, with cycles and repeated references collapsing to `"***"`.
  `SecurityConfig`'s three caps, previously parsed and read by nothing, now
  actually bound log attributes.
- **TypeScript: concurrent requests shared log context and trace IDs in the
  published ESM package.** `context.ts` and `tracing.ts` acquired
  `AsyncLocalStorage` with a bare `require()` at module scope; the package
  declares `"type": "module"`, so in the shipped artifact the `require` was
  undefined, the surrounding try/catch swallowed it, and both modules fell
  back to a single module-level store. Vitest and tsx load the package as CJS
  and could never see it; a packed-tarball test now pins the ESM behavior.
- **TypeScript: a custom secret pattern with a `g`/`y` flag alternated
  between detecting and leaking** the same secret on consecutive calls
  (`RegExp.test` advances `lastIndex`). Patterns are stored as stateless
  clones.
- **Credentialed OTLP endpoints are accepted.** Python, Rust and TypeScript
  each read the userinfo colon in `https://user:pw@collector.example` as an <!-- pragma: allowlist secret -->
  empty-port separator and refused the endpoint (Go and C# were correct).
  All three strip userinfo before the port scan; both URL forms are pinned in
  the shared behavioral fixtures.
- **Python: two JCS number-rendering bugs collapsed distinct receipts.**
  `1e21` and `1e22` both rendered as `"0.1"` — an exponent-branch bound
  excluded values it was claimed to cover — so `0.1`, `1e21` and `1e22`
  shared one canonical form and one SHA-256, strictly worse than the
  stringification that canonicalization replaced. The bound is restated in
  full, and `spec/jcs_number_fixtures.yaml` now pins 21 vectors (one per
  formatter branch, generated by `JSON.stringify`, cross-checked against
  `rfc8785`) executed by all five SDKs.
- **The facade parity sweep.** A max-effort cross-language review of the
  runtime surface found and fixed, among others: Python's documented
  `get_logger()` raised `TypeError` (name became mandatory during the parity
  work); Go's `UpdateConfig` discarded its config, `Reconfigure` dropped
  config/options/context and re-read the environment, and `Flush` collapsed
  one aggregate error onto all three signals; TypeScript's `flush()` reported
  success for signals with no provider installed, `shutdown()` inverted the
  STOPPING/STOPPED order, and `getTracer(name)` discarded the name,
  collapsing every span into one instrumentation scope; Python and TypeScript
  accepted a `shutdown(timeout)` deadline they never forwarded, so a SIGTERM
  handler's budget did not bound the drain; `ProviderImmutableError` is a
  distinct type in Go (it aliased `ConfigurationError`, so a
  restart-on-immutable handler matched ordinary config errors) and Rust now
  actually produces it.
- **Drain outcomes are honest in every language.** Rust's bounded drains no
  longer panic, a zero budget times out instead of hanging, and an
  in-deadline exporter rejection reports `failed` rather than `timed_out`;
  TypeScript reports per-provider flush outcomes, and a synchronously
  throwing `forceFlush` no longer skips that provider's `shutdown()`; Go's
  `Flush` reports `NotOwned` — never `Flushed` — for a backend without a
  flush interface; Python's `shutdown_telemetry` always runs its resets and
  reaches `STOPPED`, then re-raises the first drain error.
- **Hardening agrees across the five SDKs.** Composite values at the depth
  ceiling collapse to `"***"` everywhere (Python handed them back unchanged —
  an unbounded value returned by the hardening pass is not hardening); map
  and attribute keys are hardened at every depth with shared collision
  semantics; canonical JSON serialization guards against cycles by emitting
  `null` (matching Python) while shared acyclic subtrees still serialize;
  Rust strips exactly the C0/C1 controls the others strip and strips before
  truncating; Python appends the cross-SDK `"..."` truncation marker;
  TypeScript passes `NaN`/`±Infinity` through hardening and canonicalization
  spells them `null`; Python validates all six exporter backoff/timeout
  floats as finite and non-negative, matching the rest.

## [0.6.0] — 2026-07-29

### Added

- **`flush_telemetry` / `flushTelemetry` / `FlushTelemetry` / `flush_telemetry`** — drain without teardown, in all four languages. Until now the only way to be sure records were out was `shutdown_telemetry`, which tears the providers down (and, in Python, resets sampling, backpressure, resilience and runtime policy), so a caller that just wanted a drain at a request boundary, a checkpoint or a serverless freeze had to pay for a full re-setup. Flush force-flushes every provider *we* installed and leaves them installed and usable. The deadline is the existing bounded-shutdown one (`PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS`, 5.0s default) and can be overridden per call; unlike shutdown, an expired deadline is reported rather than swallowed — a caller flushing to be sure its records are out needs to learn when they were not. Python/TypeScript return a boolean, Go returns `error`, Rust returns `Result`. Every signal gets its attempt even when an earlier one is abandoned. Covered by the cross-language contract harness (`flush_drains_without_teardown` in `spec/contract_fixtures.yaml`), which asserts all four agree that flush succeeds, is repeatable, and leaves telemetry working.
- **Provider adoption no longer depends on install order** — the fix above landed with two ordering holes, both closed. Go snapshotted the global during `Setup`, so an auto-instrumentation agent or lazily-initialised vendor distro that registered afterwards was never seen; the global is now probed per span, and the facade tracer is resolved per span too (`_effectiveTracer`) so a late provider is actually emitted through rather than merely reported. Python decided "is this a real provider" by comparing the global against a baseline captured inside `setup_tracing`/`setup_metrics` — which meant a host provider installed *before* our setup was itself the baseline and was mistaken for the API placeholder, the common case for `opentelemetry-instrument` and vendor distros that install ahead of application code. The baseline is gone; both languages now duck-type the `force_flush`/`shutdown` pair, matching TypeScript.
- **Go's shutdown no longer switches off a host's instrumentation** — `Shutdown` reset the OTel globals to no-ops unconditionally, so tearing our telemetry down also unregistered a provider the host had installed, silently stopping its own instrumentation. Only globals this backend registered are reset now.
- **Go and Rust now honour a provider a host application installed** — Python and TypeScript have always emitted through a tracer/meter provider found on the OTel globals; Go used one only when it was handed in via `BackendSetupState`, and Rust never. Go now adopts `otel.GetTracerProvider()` / `GetMeterProvider()` for any signal where it installed nothing of its own, duck-typed on the `ForceFlush`/`Shutdown` pair so the API's delegating placeholder is not mistaken for a live provider. Adoption never implies ownership: `ShutdownTelemetry` drops the reference without tearing the host's SDK down, and `FlushTelemetry` does not drain it. Rust cannot detect a foreign provider at all — `opentelemetry 0.31`'s `global::tracer_provider()` returns an opaque `GlobalTracerProvider` with no downcast and no `is_noop` — so the host asserts it instead, via the new `adopt_global_providers(AdoptedProviders { traces, metrics })`. After that assertion `trace()` routes through `global::tracer(..)` (which already resolves the host's provider) rather than the no-op path, the host's sampler becomes the sampling authority, and `get_runtime_status()` reports the signal as installed. `shutdown_telemetry` releases the assertion without touching the host's providers.
- **Go `WithConfig(*TelemetryConfig)`** — `SetupTelemetry(WithConfig(cfg))` accepts an in-memory config instead of reading process environment. Prefer this for hosts that re-exec or fork and must not mutate `os.Environ` to configure telemetry.

### Fixed

- **A disabled signal is never reported or treated as having a provider** — the live-provider probes answered "is one in play" without the disablement check the emit paths make first. In Python that let `@trace` skip facade sampling for spans `get_tracer()` then served from a no-op tracer: nothing exported, but counted as emitted and holding a backpressure ticket, so health showed 100% of calls emitted at a configured 1% rate. Go's variant was worse-shaped — enablement was snapshotted inside the OTel backend's `Setup`, which `_setupBackendLocked` skips entirely on the endpoint-less (pure-adoption) path, so the flags went stale in both directions and adoption died permanently after one shutdown/re-setup cycle. Enablement is now read live from the runtime config that owns it (`telemetry.TracingEnabled`/`MetricsEnabled`), and TypeScript's `getRuntimeStatus` gates on it too.
- **Flush reports failure honestly in every language** — three different mistakes, one per language. Python's `flush_telemetry` evaluated its signals left to right, so an exporter raising in the first aborted the other two drains and escaped a function documented to return `bool`; each signal is now attempted independently and a raised error is logged with its signal name and reported as a failed drain. Go shared one context deadline across all three `ForceFlush` calls in sequence, so a stalled traces exporter consumed the whole budget and metrics and logs returned `DeadlineExceeded` without exporting anything; the three now drain concurrently, each with the caller's full budget. Rust discarded `force_flush()` results with `let _ =`, so a drain that failed promptly still returned `Ok(())` — the exact misreport the API exists to prevent.
- **Repeated flushes cannot exhaust the process's threads** — the bounded-drain helper abandons its worker at the deadline, which is fine for `shutdown_telemetry` (once per process) and not for `flush_telemetry` (documented for per-request use). Against an unreachable collector every call stranded another thread in the exporter's retry loop until interpreter exit. Workers still running past their deadline are now capped at 8, and past that a *flush* declines immediately and reports failure rather than adding to the pile. Only abandoned workers count against the budget — drains still inside their deadline are running normally and give their slot back — and `shutdown_telemetry` is never declined, because it runs once at exit and is the last chance to get queued records out.
- **Go: no data race on the per-span provider lookup, and no lock held across a flush** — resolving the tracer per span moved reads of the setup-time globals onto the hot path while setup and shutdown wrote them under `_setupMu`. The instrumentation-scope name is now atomic and the OTel backend's provider globals have their own `RWMutex`. Separately, `FlushTelemetry` held `_setupMu` for the whole drain, and every `Trace()` and metric call takes that same mutex — a slow collector stalled the entire process for the deadline. It now snapshots under the lock and drains outside it.
- **Go: `FlushTelemetry`'s godoc is its own** — the declaration sat directly under `ShutdownTelemetry`'s comment block with no blank line, so `go doc` attributed shutdown's contract (which suppresses an expired deadline) to flush (which deliberately does not), and left `ShutdownTelemetry` undocumented.
- **SDK-level trace sampling is real across all four languages** — the default OTel `TracerProvider` is now built with `ParentBased(TraceIdRatioBased(effective_rate))` where `effective_rate = min(sampling.traces_rate, tracing.sample_rate)`. Previously the rate only gated the library facade (`Trace` / `withTrace` / `should_sample`) while the global tracer and instrumentations (e.g. gRPC) always sampled at 100%. Rate `0` drops root spans; rate `1` samples all. When a live provider is installed the facade skips its probabilistic gate so spans are not double-sampled.
- **Python: the sampling bypass and runtime status ask the same question the tracer does** — `_has_live_tracing_provider()` / `_has_live_meter_provider()` answer "did *we* install one". That is the right question for the reconfiguration guard and the wrong one everywhere else: `get_tracer()` / `get_meter()` already resolve a provider a host application installed on the OTel global, so spans and measurements flowed through it while `@trace` still applied the facade's probabilistic gate on top (facade_rate x sdk_rate) and `get_runtime_status()` reported the signal as running in fallback. Both consumers now use `_has_effective_tracing_provider()` / `_has_effective_meter_provider()`, which delegate to the very predicate the tracer and meter gate on, so they cannot disagree. `providers["logs"]` stays install-scoped: our records reach OTel through the handler *we* attach, so a foreign logger provider is genuinely not in our path.
- **TypeScript: "a live provider is installed" is now probed, not remembered** — the double-sampling guard above read a flag that only `registerOtelProviders` ever set, so it answered "did *we* install a provider", not "is one installed". A host application whose own SDK owns the OTel globals got `facadeRate x sdkRate` and `getRuntimeStatus()` reported traces as running in fallback while spans were exporting. `withTrace` and `getRuntimeStatus` now probe the global tracer provider instead; `getRuntimeStatus` probes the global meter provider the same way (status only — metrics have no SDK-side sampler to double up with).
- **`providers` and `signals` in runtime status now mean two different things, identically in all four languages** — `providers.*` answers "would a record emitted right now reach a real SDK provider", which is what the emit paths ask, so a provider a host application installed on the OTel globals counts and a signal reads as fallback only once a *loaded* config switches it off. `signals.*` answers "what did the operator configure", from the effective config (the active config once setup has run, the environment before that). The three facades had drifted: before setup, TypeScript gated the provider probes on the environment while its own `withTrace` did not, and Rust ignored enablement entirely — a host that adopted a provider and then set up with tracing disabled still saw `providers.traces: true`. The rule is now spec'd as `behavioral_parity.provider_adoption_reporting` and enforced across all four by the `host_provider_adoption` runtime-probe case. `providers.logs` stays install-scoped everywhere.
- **Go adopts a host application's provider before `SetupTelemetry` has run** — gating adoption on the runtime config meant the gate was shut until setup, so an app that installed its own SDK on the OTel globals and never called `SetupTelemetry` had every span started on the no-op tracer while `GetRuntimeStatus()` counted them as emitted. The gates now default open and close only when a loaded config switches the signal off, which is what `Trace()` has always done.
- **Go's `ShutdownTelemetry` drains the three signals concurrently** — they shared one context deadline in sequence, so a stalled traces exporter consumed the whole budget and queued metrics and log records were dropped without an export attempt. This is the same fix `FlushTelemetry` already had; both now run through one drain path, so they cannot diverge again.
- **Python reports an incomplete flush as a failure** — OTel's `force_flush()` returns `False` when it gave up with records still queued, and the return value was discarded, so `flush_telemetry()` reported success for a lossy drain. That is the exact failure a caller flushing before a serverless freeze is asking about, and it disagreed with Rust, where the same drain already returned false.
- **Go: an expired flush deadline survives an `==` comparison** — `FlushTelemetry`'s godoc promises `context.DeadlineExceeded`, but the OTel backend joined its per-signal errors unconditionally and `errors.Join` wraps even a single error, so `err == context.DeadlineExceeded` silently stopped matching. A lone failure is now returned untouched; only genuinely multiple failures are joined.
- **TypeScript OTLP log export never happened.** `BatchLogRecordProcessor` takes an options object — `{ exporter }` — and it was handed the exporter positionally, so `options.exporter` was `undefined` and the processor discarded every record. Silently: no throw, no warning, `getRuntimeStatus().providers.logs` still reported `true`, the provider was registered on the OTel global, and `emit()` returned normally. Traces and metrics were unaffected (`BatchSpanProcessor` is still positional; `PeriodicExportingMetricReader` already used the options form), so TypeScript looked healthy on every signal but the one that was dead — a real parity break against Python, Go and Rust for as long as it was present. Two things let it hide: the collector-backed integration test asserted only `providers.traces`, and the two unit tests covering this wiring asserted the *positional* call against a mocked SDK, pinning the bug instead of catching it. All three now assert the real contract. The cross-language parity harness could not have caught it either — its contract probes carry no SDK dependency by design, so they check facade behaviour, not bytes reaching a collector.

### Removed

- **`go/tracer`** — a standalone parallel copy of the tracer machinery (`DefaultTracer`, `GetTracer`, `Trace`, a no-op tracer) that nothing imported, carrying its own unsynchronized exported global. Its CI test and mutation steps were guarded on `hashFiles('go/tracer/go.mod')` and that module file never existed, so they had never run; `check_version_sync` likewise read a `go/tracer/VERSION` that was not there. Use the root `telemetry` package.

### Changed

- **Go: `DefaultTracer` is no longer an exported variable** — the binding is read from every traced call and written during setup and shutdown, and a two-word interface value read while it is being written can tear. It is now an atomic behind `GetTracer(name)` (read) and the new exported `SetDefaultTracer(t)` (replace), which is both race-free and ~20ns/span cheaper than the mutex that guarding an assignable exported var would have required. The spec's "tracer instance" symbol is satisfied by the exported `Tracer` type, as before.

### Dependencies

All four languages moved to the latest versions their constraints allow, plus
these direct-dependency majors: Rust `thiserror` 1→2, `base64` 0.22→0.23,
`criterion` 0.5→0.8, `rstest` 0.25→0.26; TypeScript `@types/node` 25→26 and the
OTLP exporters 0.220→0.221; Go module dependencies refreshed (`go get -u` +
`go mod tidy`, which also dropped `go.opentelemetry.io/otel/trace` from the root
module — its only importer was the deleted `go/tracer`).

Four upgrades were attempted and deliberately held back, each a real migration
rather than a version bump:

- **Rust `opentelemetry` 0.31 → 0.32** (and the `-otlp` / `_sdk` /
  `-semantic-conventions` / `tracing-opentelemetry` family that must move with
  it). The processor traits changed the signatures of `shutdown`,
  `shutdown_with_timeout` and `force_flush`, and `Protocol::HttpJson` no longer
  exists. Six compile errors; needs a migration, not a bump.
- **Rust `hmac` 0.13 / `sha2` 0.11.** The RustCrypto next-generation release
  swaps `generic-array` for `hybrid-array`, so `Hmac::new_from_slice` is gone
  and the digest output no longer implements `LowerHex`.
- **TypeScript 7.** The native compiler port relocates the compiler API that
  `tests/propagation.module-scope-await.test.ts` uses to assert no module-scope
  `await`; every `ts.*` AST helper resolves to the wrong module.
- **Vite 8.1.** Fails to transform `tests/tracing.test.ts` with a bare
  `SyntaxError: Invalid or unexpected token`, while `tsc` and ESLint both accept
  the file. Pinned to `~8.0.16`.

One known advisory remains: `qs` (moderate, DoS) reaches the tree through
`@stryker-mutator/core` → `typed-rest-client`. Dev-only, never shipped, and not
resolvable by `npm audit fix` — it needs an upstream Stryker release.


---

## [typescript/0.5.3] — 2026-07-28

TypeScript only. Python, Go and Rust remain on 0.5.1 — language patch versions
drift independently (see `release.yml`; only major.minor must match `VERSION`).

### Fixed

- **The published package is loadable from Node** — `dist` was emitted with `moduleResolution: "bundler"` into a package declaring `"type": "module"`, and `tsc` never rewrites specifiers on emit, so it shipped `import './config'` with no extension. Every Node consumer failed at the first import with `ERR_MODULE_NOT_FOUND`; only bundlers could resolve it. The compiler is now `nodenext` and all 137 relative specifiers in `src` carry an explicit `.js`.

### Added

- **`ci/verify-npm-consumer-package.sh`** — packs the tarball, installs it into a throwaway project and imports every entry point from a real Node process. Nothing already in the pipeline could catch the above: lint, typecheck and the 1666-test vitest suite all resolve like a bundler and were green throughout. Runs in `ci-typescript.yml` and in `release.yml`'s `build-npm`, before the tarball can be uploaded.

## [typescript/0.5.2] — 2026-07-12

TypeScript only.

### Fixed

- **Optional OTel dynamic imports resolve for bundler consumers.**

---

## [0.5.1] — 2026-07-10

### Added

- **Go coverage-guided fuzz targets** — `go/fuzz_test.go` fuzzes OTLP header parsing, endpoint URL masking, sample-rate validation (including NaN/Inf rejection), and signal endpoint URL validation. Local continuous fuzz via `make -C go fuzz` and GitHub Actions `ci-go-fuzz.yml`. Local OSS-Fuzz libFuzzer builds via `./scripts/oss-fuzz-local.sh` (Google cloud onboarding shelved).

### Fixed

- **Go `validateRate` rejects NaN and Inf** — previously a bare range check accepted NaN (`NaN < 0` and `NaN > 1` are both false), so a `PROVIDE_*_SAMPLE_RATE=NaN` env value could pass config load. Matches the library's cross-language "rate in [0,1]" contract.

## [0.5.0] — 2026-07-05

### Added

- **OTel `Resource` attribute provenance — `OTEL_RESOURCE_ATTRIBUTES` / `OTEL_SERVICE_NAME` honored across all four languages** — every emitted trace, metric, and log now carries a resource built on a single, cross-language precedence ladder: **framework default < `OTEL_*` env < explicit config**. An identity attribute (`service.name` / `deployment.environment` / `service.version`) joins the top layer only when its configured value differs from the framework default, so an explicitly named service is never hijacked by an ambient `OTEL_RESOURCE_ATTRIBUTES` (e.g. a platform-injected `service.name`), while `OTEL_SERVICE_NAME` still fills an *unset* service name. Additive env keys (`host.name`, `service.instance.id`, `k8s.*`, …) always merge, so callers can attach deployment metadata without a custom provider. Previously Go and TypeScript ignored these env vars entirely (the resource was built from config only); Python and Rust honored env but with different precedence. The shared contract is pinned by the `resource_precedence` fixture in `spec/behavioral_fixtures.yaml`. See `docs/guide/configuration.md` → *Resource Attributes*.

### Changed

- **`deployment.environment` resource key unified across languages** — Rust previously emitted the newer, experimental `deployment.environment.name`; it now emits `deployment.environment`, matching Go, Python, and TypeScript. A cross-language query on `deployment.environment` now covers every service. **Dashboards/alerts filtering Rust telemetry on `deployment.environment.name` must switch to `deployment.environment`.**
- **Python providers now emit `deployment.environment`** — the trace and metric providers previously set only `service.name` and `service.version`; the deployment environment is now included, at parity with the other languages.
- **OpenObserve dev/E2E image → `v0.91.1`** (from `v0.14.5`) across `docker-compose.yml`, `scripts/start-openobserve.sh`, and the `setup-openobserve` CI action. The start script now uses a named Docker volume (avoids a Docker Desktop for macOS bind-mount failure) and waits on `/healthz`. Note: OpenObserve ≥ v0.91 enforces root-password complexity (lowercase + uppercase + digit + special).

---

## [0.4.8] — 2026-06-10

### Added

- **`provide.telemetry.span()` — block-level span context manager** — `with span("area.verb", **attrs): ...` opens a span around an arbitrary code block, the counterpart to the `@trace` decorator for code that isn't a whole function. It shares the *exact same* lifecycle as `@trace` via a single internal helper (`_open_span`): consent → sampling → backpressure → health counting → OTel↔contextvars correlation (so logs emitted inside the block carry the span's trace/span IDs) → context restore + ticket release. A plain `with` works inside `async def` — the cross-context detach is handled by the runtime context from setup, not by the context manager's shape. Attributes are coerced (`None` dropped, primitives and sequences of primitives passed through, everything else stringified). Companions **`set_attrs(span, **attrs)`** (set attributes mid-block once values are known) and **`record_exception(span, exc)`** (record a failure and mark the span ERROR without re-raising) are exported alongside it. All three no-op safely when tracing is disabled.

### Fixed

- **OpenTelemetry "Failed to detach context" storm in async services** — a span whose `start_as_current_span` lifetime straddles an async-context boundary (an async generator `aclose()`d from another task, a cancelled or garbage-collected coroutine) detaches its contextvars Token in a different `Context` than it was created in, so `opentelemetry.context.detach` logged a full traceback *per occurrence* (long-running async servers saw thousands). `setup_tracing()` now installs `_SafeContextVarsRuntimeContext`, a runtime context whose `detach` swallows *only* that benign cross-context `ValueError` (the owning context is already being abandoned, so there is nothing to reset) and behaves identically otherwise. Applies to every span — decorator, manual, or library-created — with no consumer code change.
- **OTel 1.42 `LogExportResult` deprecation** — the resilient log-exporter wrapper resolved `LogExportResult` by static import; OpenTelemetry 1.42 deprecated it in favour of `LogRecordExportResult`. It is now resolved via the SDK module namespace (new name preferred, old name as fallback), preserving the `opentelemetry-sdk>=1.27` floor while silencing the deprecation on newer SDKs.

### Dependencies

- **Cross-language dependency refresh** — all four language packages updated to the latest versions permitted by their existing constraints. Python (`opentelemetry` 1.41.1 → 1.42.1, `structlog` 25.5 → 26.1, plus tooling); Go (`go.opentelemetry.io/otel` 1.43 → 1.44, `otel/log` 0.19 → 0.20, `grpc`/`golang.org/x/*`); Rust (`tonic`, `tower-http`, `wasm-bindgen`, `serde_json`, et al. via `cargo update`); TypeScript (within-range `npm update`).

---

## [0.4.7] — 2026-05-24

_Reconstructed from git history — this release shipped without a changelog entry._

### Fixed

- **Go: a library-applied `DeadlineExceeded` is swallowed on shutdown** — the bounded shutdown path treated its own deadline as a caller-visible error.

The TypeScript and Rust packages moved for version parity only.

---

## [0.4.4] — 2026-05-03

### Release pipeline fixes

- **TypeScript: realign peer dep ranges with installed versions** — `@opentelemetry/api-logs` and `@opentelemetry/sdk-logs` peerDependencies bumped from `^0.214.0` to `^0.216.0` (was unsatisfiable because for 0.x semver `^0.214.0` excludes 0.215.x and 0.216.x). The mismatch broke `npm ls` which `Generate-TypeScript-SBOM` depends on, blocking the PyPI publish job. All `@opentelemetry/*` deps now align with the latest 0.216.0 / 2.7.1 minors.
- **crates.io trusted publishing wired correctly** — `release.yml` `publish-rust` now uses `rust-lang/crates-io-auth-action@v1.0.4` to exchange the GitHub OIDC token for a short-lived `CARGO_REGISTRY_TOKEN`. The previous step ran `cargo publish` without any token-exchange step.
- **Go consumer probe now runs `go mod tidy`** — `ci/verify-go-consumer-module.sh` populates the consumer probe's `go.sum` with transitive deps (e.g., `go.opentelemetry.io/otel/trace` imported by `go/tracer`) before `go test`. Previously failed for `go/v*` tags with "missing go.sum entry".

### Dependency refresh (latest within current ranges)

- **TypeScript**: `@opentelemetry/{api-logs,sdk-logs,exporter-*-otlp-http}` 0.215.0 → 0.216.0; `@opentelemetry/{context-async-hooks,resources,sdk-metrics,sdk-trace-base}` 2.6.1 → 2.7.1; `@types/node` 25.5.2 → 25.6.0; `vitest` 4.1.2 → 4.1.5; `eslint` 10.2.0 → 10.3.0; `typescript` 6.0.2 → 6.0.3.
- **Python**: `opentelemetry-{api,sdk,exporter-otlp-proto-http,proto}` 1.41.0 → 1.41.1; `opentelemetry-instrumentation-logging` 0.62b0 → 0.62b1; `pre-commit` 4.5.1 → 4.6.0; `ruff` 0.15.11 → 0.15.12; `ty` 0.0.32 → 0.0.34; plus minor updates across `mypy`, `playwright`, `textual`, `virtualenv`, `pip`, `wcwidth`.
- **Go (otel submodule)**: `otelslog` 0.17.0 → 0.18.0; `otlplog/otlploghttp` 0.18.0 → 0.19.0; `otel/log` 0.18.0 → 0.19.0; `otel/sdk/log` 0.18.0 → 0.19.0; `golang.org/x/{net,sys,text}` 0.52/0.42/0.35 → 0.53/0.43/0.36; `grpc-gateway/v2` 2.28.0 → 2.29.0; `genproto/googleapis/{api,rpc}` advanced.
- **Rust**: `cargo update` advanced numerous transitive deps to latest semver-compatible (wasm-bindgen 0.2.117 → 0.2.120, web-sys 0.3.94 → 0.3.97, etc.).

### Verification

- TypeScript: 1638 tests pass, 2 skipped, 2 todo
- Python: 2315 tests pass, 1 skipped, 100% branch coverage
- Go (root + otel submodule): all packages green
- Rust: workspace-wide tests green

---

## [0.4.3] — 2026-05-03

### API Alignment

- **Go: ticket-based backpressure API** — `TryAcquire(signal)` returns a `*QueueTicket`; pass that ticket to `Release(ticket)` so acquisition and release share one opaque queue handle.
- **TypeScript: canonical sanitizer export** — `sanitize` is exported from the package root and implemented by the PII module; no separate sanitizer module is shipped.

### Reliability

- **All: OTLP shared endpoint expansion** — `OTEL_EXPORTER_OTLP_ENDPOINT=http://collector:4318` resolves to `/v1/traces`, `/v1/metrics`, and `/v1/logs` consistently across implementations.
- **Rust: probabilistic sampling** — fractional sampling rates now perform a fresh uniform random draw per call; keys only select override rates.
- **Go: disabled signal gates** — disabled tracing and metrics no longer install providers or emit through local instrument wrappers.
- **Python: tracing failure cleanup** — tracing decorators now release backpressure tickets and restore local context if span entry fails.
- **TypeScript: PII path specificity** — exact custom rules no longer exempt unrelated default-sensitive keys.
- **Go/TypeScript/Rust: lazy logger sampling** — log sampling from environment is applied consistently before explicit setup.

### Quality

- **Cross-language tests** — added focused regression tests for sampling, OTLP endpoint resolution, disabled-signal gates, lazy logging, backpressure release, tracing cleanup, and PII rule specificity.
- **End-state cleanup** — removed duplicate sanitizer and backpressure surfaces so the public API matches the canonical implementation from the start.

---

## [0.3.0] — 2026-04-12

_Reconstructed from git history — this release shipped without a changelog entry.
Note this is the April 0.3.0, after the version rewind; it is unrelated to the
March 0.3.x line covered by "0.3.16 and earlier" below._

### Added

- **`guard_attributes`, `set_strict_schema` / `get_strict_schema`** — added to the spec and implemented in all four languages.
- **Governance modules are mandatory** — classification, consent, and receipts are required and always present across language builds.
- **Rust: SLO metrics and a secret-pattern API**, plus examples rewritten onto the public `setup_telemetry()` surface.

### Fixed

- **Go: PII engines unified**, the slice drop mode corrected, and a backpressure TOCTOU closed.

---

## [0.2.6] — 2026-04-10

_Reconstructed from git history — this release shipped without a changelog entry._

### Fixed

- **Go: logger global state is guarded by an `RWMutex`** — concurrent reconfiguration and logging raced on the same globals.

The TypeScript package moved for version parity only.

---

## [0.2.4] — 2026-04-08

### Features

- **All: `register_secret_pattern` API** — register custom secret detection patterns for PII sanitization; name-based deduplication, thread-safe, near-zero overhead
- **All: cross-language benchmark suite** — `scripts/bench.sh` with normalized output across Python, TypeScript, Go; `make bench` targets
- **All: stress test parity** — 6 scenarios (logging, sampling, PII, backpressure, metrics, tracing) across all three languages

### Performance

- **Python: hot-path optimization** — `event_name` 22x faster (cached deferred import), `counter.add` 3.3x faster (unchecked fast paths, no per-call health tracking), `shouldSample` 2.8x faster (lock-free read), `getHealthSnapshot` 1.7x faster (NamedTuple)
- **Python: `_resolve_otel` caching** — cache "no OTel provider" result to avoid repeated deferred imports (963ns → 20ns per call)

### Bug Fixes

- **Go: health tracking double-count** — `TryAcquire` no longer increments `emitted_*` (was double-counting with `ShouldSample`)
- **Go: `export_latency_ms` always 0** — wired `_recordExportLatencyForSignal` into `RunWithResilience` on success
- **TypeScript: `emitted_*`/`dropped_*` always 0** — added health counter calls to `shouldSample` and `tryAcquire`
- **TypeScript: browser crash on import** — `receipts.ts` replaced Node.js `crypto` with pure-JS `hash.ts` (SHA-256, randomHex)
- **Spec: removed stale Go W3C propagation divergence note** — Go already discards oversized headers
- **Docs: 13 inaccuracies fixed** — spec env var names, circuit state hyphen, HealthSnapshot type, export counts, field names, processor pipeline

### Quality

- **Python: 100% mutation kill** (3022 mutants, 0 survivors)
- **TypeScript: 100% mutation kill** (1762 mutants, 0 survivors — was 93.81%)
- **Spec: `health_counters` behavioral parity section** — defines when emitted/dropped/retries/failures/latency counters fire

---

## [0.2.3] — 2026-04-06

### Features

- **All: `StrictSchema` in `RuntimeOverrides`** — `strict_schema` / `StrictSchema` / `strictSchema` is now hot-reloadable via `update_runtime_config` / `UpdateRuntimeConfig` / `updateRuntimeConfig`

### Improvements

- **Python: PII `deepcopy` removed** — `sanitize_payload` no longer calls `copy.deepcopy` for nested rules; traversal already builds new nodes, so a shallow top-level copy is sufficient
- **TypeScript: `updateRuntimeConfig` validation** — rates, sizes, retries, and timeouts validated on call; rejects NaN, negatives, and out-of-range rates
- **Go: `UpdateRuntimeConfig` validation** — input validation added matching Python/TypeScript behaviour
- **React: `useTelemetryContext` key ownership** — documented that sibling components must not bind the same key in browser environments

### Bug Fixes

- **CI: Go workflow** — renamed to `🐹 CI — Go`; gosec excludes `cmd/e2e_cross_language_client` (separate Go 1.26 module) to fix Dependabot PR failures

---

## [0.2.2] — 2026-04-06

### Features

- **Go: control-plane integrity** — `RuntimeOverrides` type; `UpdateRuntimeConfig` accepts hot-field-only overrides; `ReloadRuntimeFromEnv` warns on cold-field drift; `ReconfigureTelemetry` for full restart
- **Go: data governance** — `ClassificationPolicy`, `ConsentLevel`/`ShouldAllow`, cryptographic redaction receipts with HMAC signing.
- **Go: config masking** — `TelemetryConfig.String()` masks OTLP header values and endpoint passwords
- **Go: PII depth** — `PROVIDE_LOG_PII_MAX_DEPTH` env var; default max depth 8; depth limit applied across all rule types
- **All: canonical 25-field `HealthSnapshot`** — per-signal fields aligned across Go, TypeScript, and Python

### Improvements

- **Go: golangci-lint v2** — full linter suite now runs in CI against Go 1.25
- **Go: parity alignment** — sampling signal validation, backpressure unlimited default, cardinality clamping, OTLP header `+` preservation, event name strict mode
- **CI: npm publish** — `@provide-io/telemetry` now publishes to npm on GitHub release via `NPM_TOKEN`

### Bug Fixes

- Go: `UpdateRuntimeConfig` TOCTOU race in frozen idempotent path
- Go: `golangci-lint` v1/v2 config format mismatch (switched to v2 module path)
- Go: gosec `#nosec` directive format corrected in OpenObserve example
- Go: `_receiptsEnabled` unused field removed; `consent.go` exhaustive switch; `ReloadRuntimeFromEnv` cyclomatic complexity reduced

---

## [0.4.2] — 2026-03-29

### Features

* **react:** add `useTelemetryContext` hook and `TelemetryErrorBoundary` with render-prop fallback and reset ([c824108](https://github.com/provide-io/provide-telemetry/commit/c824108))

### Bug Fixes

* fix: use absolute GitHub URLs in README for PyPI/TestPyPI rendering ([bc8196b](https://github.com/provide-io/provide-telemetry/commit/bc8196b))
* fix: move pragma: no mutate to depth parameter line in `_apply_rule` signature ([ea7400d](https://github.com/provide-io/provide-telemetry/commit/ea7400d))

### CI/CD

* gate production PyPI behind release event, tag only triggers TestPyPI ([9b8e05e](https://github.com/provide-io/provide-telemetry/commit/9b8e05e))
* decouple mutation testing into separate non-blocking workflow ([d72564d](https://github.com/provide-io/provide-telemetry/commit/d72564d))
* upgrade setup-uv v7→v8, remove redundant setup-python, update codeql + sigstore SHAs ([ea10928](https://github.com/provide-io/provide-telemetry/commit/ea10928))

### Tests

* kill remaining pii/propagation mutation survivors ([b9de97f](https://github.com/provide-io/provide-telemetry/commit/b9de97f))
* kill all surviving Python and TypeScript mutations ([3d89ed2](https://github.com/provide-io/provide-telemetry/commit/3d89ed2))

---

## [0.4.1] — 2026-03-28

### Features

* **typescript:** add error fingerprinting and session correlation with 100% coverage ([6769ed7](https://github.com/provide-io/provide-telemetry/commit/6769ed7))
* **typescript:** add pretty ANSI log renderer with color support and TTY detection ([add0cc2](https://github.com/provide-io/provide-telemetry/commit/add0cc2))
* **typescript:** add conditional exports for browser/edge OTel no-op stub ([c0f0879](https://github.com/provide-io/provide-telemetry/commit/c0f0879))
* add SecurityConfig dataclass with attr/depth limits ([1cd3677](https://github.com/provide-io/provide-telemetry/commit/1cd3677))
* add secret pattern detection and depth guards to PII sanitizer ([78565e1](https://github.com/provide-io/provide-telemetry/commit/78565e1))
* add protocol size guards to W3C context extraction ([96661c4](https://github.com/provide-io/provide-telemetry/commit/96661c4))

### Bug Fixes

* W3C baggage property stripping, BaseException fingerprinting, session context leak prevention ([f3d4eed](https://github.com/provide-io/provide-telemetry/commit/f3d4eed))
* replace executor after circuit breaker trips to prevent ghost thread accumulation ([3dc405d](https://github.com/provide-io/provide-telemetry/commit/3dc405d))
* add ASIA prefix to AWS key detection, wire max_depth through sanitize processor ([72a59ca](https://github.com/provide-io/provide-telemetry/commit/72a59ca))
* add TYPE_CHECKING imports for lazy SLO exports (IDE autocomplete) ([a7632b2](https://github.com/provide-io/provide-telemetry/commit/a7632b2))
* **deps:** upgrade cryptography 46.0.5→46.0.6, requests 2.32.5→2.33.0 (security) ([1b826f7](https://github.com/provide-io/provide-telemetry/commit/1b826f7))

### CI/CD

* add TestPyPI staging + verification before production PyPI publish ([40676f1](https://github.com/provide-io/provide-telemetry/commit/40676f1))
* add Windows testing to Python and TypeScript quality jobs ([86272ab](https://github.com/provide-io/provide-telemetry/commit/86272ab))
* pin all runners to specific versions, add macOS ARM64 (Apple Silicon) testing ([859ceb9](https://github.com/provide-io/provide-telemetry/commit/859ceb9))

---

## [0.4.0](https://github.com/provide-io/provide-telemetry/compare/provide-telemetry-v0.3.0...provide-telemetry-v0.4.0) (2026-03-28)


### Features

* add memray memory profiling infrastructure and optimize hot paths ([648177c](https://github.com/provide-io/provide-telemetry/commit/648177c7394591841cefabdf132304c4a2fdea78))
* **browser-e2e:** add Vite-served browser tracer page and proxy config ([e0bbdc3](https://github.com/provide-io/provide-telemetry/commit/e0bbdc3a5bb6deb3aa75ede51a3e784884f44937))
* enterprise hardening — governance, releases, supply chain, ops ([d42ce5a](https://github.com/provide-io/provide-telemetry/commit/d42ce5a11874e3e25aec184ba43995f7c0feb7a7))
* per-module log level overrides (PROVIDE_LOG_MODULE_LEVELS) ([c4a3b12](https://github.com/provide-io/provide-telemetry/commit/c4a3b12a752ada3fade0021e43dc12683f6e056c))
* per-module log level overrides (PROVIDE_LOG_MODULE_LEVELS) ([c947f41](https://github.com/provide-io/provide-telemetry/commit/c947f4178939efc6f44c3547e512a7565b76bc77))
* polyglot spec infrastructure for multi-language support ([a5711af](https://github.com/provide-io/provide-telemetry/commit/a5711af396c9da2517e31815587ce70612b828bd))
* **spec:** add canonical API surface definition for polyglot conformance ([8a70c00](https://github.com/provide-io/provide-telemetry/commit/8a70c008b97ddaa78280b44e0396953c93e40af1))
* **spec:** add conformance validation script for Python and TypeScript ([b74c58f](https://github.com/provide-io/provide-telemetry/commit/b74c58f54e816a78c94f1080359125cb93dd47ce))
* **typescript:** add TypeScript package with 100% mutation score ([d70527f](https://github.com/provide-io/provide-telemetry/commit/d70527f8136504a0533ddd53271c58af3e443235))
* **typescript:** implement shutdownTelemetry with full OTel provider drain ([0a740f7](https://github.com/provide-io/provide-telemetry/commit/0a740f723e1dcc2bab5321eba3f96e38c3c4ea39))
* **version:** transition to shared major.minor versioning with per-language patch ([48c8728](https://github.com/provide-io/provide-telemetry/commit/48c87284e845ba3cf1df1d5e2d09ce4c0723d28d))


### Bug Fixes

* add e2e/ to ruff per-file-ignores after test promotion ([d1c20a3](https://github.com/provide-io/provide-telemetry/commit/d1c20a3329518b761206e07a41108fb768aa9788))
* address PR review feedback — lock file sync, parser robustness, exception narrowing, license link ([fb6428a](https://github.com/provide-io/provide-telemetry/commit/fb6428a4a2d06a910c977f8eb2a0b2b0904cfee4))
* allow logging config changes without provider restart ([fb3620e](https://github.com/provide-io/provide-telemetry/commit/fb3620ea90e589eaac12f6ad0e34ee3388685560))
* anchor memray test paths to project root via VERSION file ([61dc9a4](https://github.com/provide-io/provide-telemetry/commit/61dc9a412751d21e055c7ed73169947c54c2486e))
* **e2e:** collect console messages properly, retry Vite page load instead of sleep ([dd8fa58](https://github.com/provide-io/provide-telemetry/commit/dd8fa58854f0fa88901e86a84f98b303705390ce))
* exclude memray tests from mutmut stats collection ([7ee1885](https://github.com/provide-io/provide-telemetry/commit/7ee1885ebf2b20ce19449895d59c66b5350c4609))
* exclude node_modules from SPDX header check ([705af03](https://github.com/provide-io/provide-telemetry/commit/705af03a2ea4ad5ac91a723485b067452fc67de9))
* format e2e test, add REUSE annotations for new config files ([c7d67c9](https://github.com/provide-io/provide-telemetry/commit/c7d67c9144efe981ca119a4feaf22c9390af3389))
* lint errors, 100% coverage, exclude stryker sandbox from v8 coverage ([02cfe3b](https://github.com/provide-io/provide-telemetry/commit/02cfe3b90e8bc43504e79eb4058811efa2e567f1))
* mark pytest hook parameters as used for vulture ([b02c01e](https://github.com/provide-io/provide-telemetry/commit/b02c01e6529d76971103e28464952674ad4a4201))
* mark setattr API names as no-mutate, bypass resilience in handler tests for CI stability ([0326c48](https://github.com/provide-io/provide-telemetry/commit/0326c486c447ef12ebcc45636310d5c07ce7c001))
* remove invalid --CI flag from mutmut run ([3d0aa9e](https://github.com/provide-io/provide-telemetry/commit/3d0aa9e5acb0c2bca9f602bcc62ed9ae51df4be1))
* remove stale eslint-disable directives, bump perf threshold for CI, update happy-dom ([dc1bbdf](https://github.com/provide-io/provide-telemetry/commit/dc1bbdfa9a0f32c88cb1bd1630568ba0223a05e2))
* rename unused loop variable to satisfy ruff B007 ([cd07499](https://github.com/provide-io/provide-telemetry/commit/cd07499e2e1ee3c1e40d88f869657697a1917828))
* reset sampling policy between tests; correct config.py docs ([5f92e32](https://github.com/provide-io/provide-telemetry/commit/5f92e32b954d181843b6bfba978bd8186daf7e04))
* resolve pre-existing ruff and mypy errors in test files ([f8daaff](https://github.com/provide-io/provide-telemetry/commit/f8daaff7a1e2d54d4ec0d27b461e3db85d3572ec))
* resolve ty type-checker errors in processors and test overrides ([942bb15](https://github.com/provide-io/provide-telemetry/commit/942bb1553bfb004dd1d1f97a02858ec8a9e666cf))
* resolve ty type-checker errors with setattr/getattr for dynamic attributes ([6b6888a](https://github.com/provide-io/provide-telemetry/commit/6b6888a79ad5d39dfc498da16a0a7f754bad4677))
* restore 25μs perf threshold for CI runners, remove flaky marker ([bfd9e62](https://github.com/provide-io/provide-telemetry/commit/bfd9e623106b4eb399db3d47ebf594e89b2b6526))
* **spec:** address review issues in conformance validation ([6ce01f7](https://github.com/provide-io/provide-telemetry/commit/6ce01f7452050a23a0ccc3ab90d91c9fc4abe857))
* **test:** accept 2-segment version after major.minor transition ([c41a517](https://github.com/provide-io/provide-telemetry/commit/c41a5179092b6cd7ab65b1bccc89387ada4ee868))
* three bugs in telemetry logger — static isBrowser, stale cfg, Node.js write hook ([59e076d](https://github.com/provide-io/provide-telemetry/commit/59e076d0cd4ee159873c4c98484c5b8733583bd8))


### Tests

* add circuit breaker lifecycle test ([2e33f78](https://github.com/provide-io/provide-telemetry/commit/2e33f7804ee5d385092fcd8195c2cc9d24524c8e))
* add cross-signal isolation test ([c6082be](https://github.com/provide-io/provide-telemetry/commit/c6082be9756c8f92da6a199b1671ca84b79bee95))
* add ghost thread accumulation test ([db62d0c](https://github.com/provide-io/provide-telemetry/commit/db62d0cf587f37ef591d988163606ffaf4af6e44))
* add pytest-rerunfailures for flaky performance tests ([debace7](https://github.com/provide-io/provide-telemetry/commit/debace798eb5420123b9583853d13cc31bd8aec3))
* **e2e:** browser distributed trace linkage via Playwright + Vite proxy ([0075d5a](https://github.com/provide-io/provide-telemetry/commit/0075d5af8ee75a62b6cd464bf9e749f1e4a2d9c9))
* **e2e:** cross-language distributed trace linkage via W3C traceparent ([61611c8](https://github.com/provide-io/provide-telemetry/commit/61611c859d8c09df8ff2835d6ca85fe26facb5af))
* **e2e:** cross-language distributed trace linkage via W3C traceparent ([1bada42](https://github.com/provide-io/provide-telemetry/commit/1bada42f39e7b7bd422aa640b8341e3bf5329ffd))
* fix scaffold lint issues and defensive teardown ([fea1b3d](https://github.com/provide-io/provide-telemetry/commit/fea1b3dcf0b20237da1b048ec0b8dc2ab96aa4af))
* harden assertions, add cross-signal isolation, fix OTel markers and docs ([47bda6d](https://github.com/provide-io/provide-telemetry/commit/47bda6d044ac0f7c7bec68e47a46e6c8ace7d63a))
* kill 34 no_tests mutation survivors in otel component loaders ([3186330](https://github.com/provide-io/provide-telemetry/commit/318633086364184cc484588a8b35287d8676d7d8))
* kill 7 mutation survivors in _otel and provider guard conditions ([1c4f863](https://github.com/provide-io/provide-telemetry/commit/1c4f863a5b3a471477ce39a01b47cfa05c5a2823))
* kill final 2 no_tests mutation survivors in provider component guards ([e15cb97](https://github.com/provide-io/provide-telemetry/commit/e15cb97dea8a0cf15b873a0caa3a919ca7cc9545))
* scaffold executor saturation test file with fixtures and helpers ([ce77b28](https://github.com/provide-io/provide-telemetry/commit/ce77b2816a5093e70e4847abe91a2014c89aade4))
* **ts:** add full coverage and mutation tests for otel.ts ([e5187eb](https://github.com/provide-io/provide-telemetry/commit/e5187ebb273453097c746e5125a08bd17429d408))
* **ts:** kill window typeof-check mutation survivors in node env ([125f561](https://github.com/provide-io/provide-telemetry/commit/125f561fab0099fdf33e69959fa04c3fde0a69ee))
* **typescript:** kill config.ts logFormat string mutation with empty-string test ([4a765cf](https://github.com/provide-io/provide-telemetry/commit/4a765cf83c798fe10835ec21826e657c95734d6f))
* **typescript:** kill surviving mutants in backpressure, cardinality, resilience ([eb8ee9b](https://github.com/provide-io/provide-telemetry/commit/eb8ee9ba6ecb7557c5276f5ca677e07214c7c536))
* use &lt;= for thread drain assertion (safer under parallel runners) ([c11afff](https://github.com/provide-io/provide-telemetry/commit/c11afff62ecfae4c3411c63a2defd8d852a9e542))


### CI/CD

* add changed-files mutation gate for Python PRs ([a2a680e](https://github.com/provide-io/provide-telemetry/commit/a2a680eb5620deef7ff332893228d699ddfa2c43))
* add changed-files mutation gate for TypeScript PRs ([6f42454](https://github.com/provide-io/provide-telemetry/commit/6f424545eb2bef79c4a000053297d1af4f454ac7))
* add CODEOWNERS for code review assignment ([f3bdae2](https://github.com/provide-io/provide-telemetry/commit/f3bdae2eac6104090aff8a8d92df364b3e321fd4))
* add CodeQL SAST scanning for Python and TypeScript ([2ca88df](https://github.com/provide-io/provide-telemetry/commit/2ca88df015b145248b73e0b28913b257a1461dc6))
* add commitlint for conventional commit enforcement ([4b218d4](https://github.com/provide-io/provide-telemetry/commit/4b218d4912d85219999435c04cb4dfe17a93b147))
* add CycloneDX SBOM generation to release pipeline ([81b0f72](https://github.com/provide-io/provide-telemetry/commit/81b0f72908c3a8bedb81de228ccaa739efe7a9fb))
* add Dependabot for automated dependency updates ([fe93b0d](https://github.com/provide-io/provide-telemetry/commit/fe93b0dcc7581e5ae0254166406a5b2b4746e72c))
* add numbered emoji prefixes to workflow names for sorted display ([f2704a6](https://github.com/provide-io/provide-telemetry/commit/f2704a660073ec11e152cdf2a4f15a1363da57ff))
* add playwright chromium install to openobserve-e2e job ([7bde5e4](https://github.com/provide-io/provide-telemetry/commit/7bde5e4514ef031b342d912e7bccfcdac85b5ed5))
* add pull request template ([7cc5e24](https://github.com/provide-io/provide-telemetry/commit/7cc5e24d60fa79ac9ce019538497cbbbd451619c))
* add Sigstore artifact signing to release pipeline ([219bbaf](https://github.com/provide-io/provide-telemetry/commit/219bbaf1155c3b3d46381d0a2b5f7b934f81729e))
* add spec conformance and version sync workflow ([a11de50](https://github.com/provide-io/provide-telemetry/commit/a11de50f1e92faf132753c914c3e6ac298eaf47d))
* configure release-please for automated releases ([ab3b8af](https://github.com/provide-io/provide-telemetry/commit/ab3b8af8cda50c06d265635437dadc1f00e907e4))
* log surviving mutant names on mutation gate failure ([810c740](https://github.com/provide-io/provide-telemetry/commit/810c7406af3a01874731a92733bd08569b8bddbe))
* pin all GitHub Actions to SHA for supply chain security ([8bd28e8](https://github.com/provide-io/provide-telemetry/commit/8bd28e880c80759d04b97bb7572abc43d39bd872))
* run mutation-gate, otlp-integration, performance-smoke, and TS mutation on every PR ([bf3219b](https://github.com/provide-io/provide-telemetry/commit/bf3219b2f6755cbeef7eec2ccd2bb9c0310aa020))
* split monolithic CI into language-specific workflows with path filters ([b184204](https://github.com/provide-io/provide-telemetry/commit/b1842042d0b46d600a5ef71f8c05584e7e7c4cca))
* update all GitHub Actions to latest major versions ([881b467](https://github.com/provide-io/provide-telemetry/commit/881b467f46b2ef3f1b02f3a50d0da1a419183488))


### Documentation

* add branch protection configuration guide ([5c17102](https://github.com/provide-io/provide-telemetry/commit/5c1710241975fc210e88d0e890d95310d45eee6f))
* add enterprise hardening design spec ([e5c24f2](https://github.com/provide-io/provide-telemetry/commit/e5c24f2353eda731f44da053e7355a5971e77aa7))
* add enterprise hardening implementation plan ([49d2920](https://github.com/provide-io/provide-telemetry/commit/49d2920a2ebee5269bb297d134e58da69cc00f6f))
* add executor saturation load test design spec ([a768008](https://github.com/provide-io/provide-telemetry/commit/a768008beb55e0f53ddd64f2686657c1192c7203))
* add executor saturation load test implementation plan ([d2e3113](https://github.com/provide-io/provide-telemetry/commit/d2e3113589aee1a5aa32f0bb02e6d4822ba1a3bf))
* add polyglot structure section to CLAUDE.md ([1b5d6fc](https://github.com/provide-io/provide-telemetry/commit/1b5d6fc14cb89db4620ef03524525a88b832e475))
* remove stale migration language, stub references, and history comments ([68b6317](https://github.com/provide-io/provide-telemetry/commit/68b631700096b72297887dc986c4e65c20c27f79))
* rewrite README for polyglot end-state with badges and TypeScript ([2f65d9f](https://github.com/provide-io/provide-telemetry/commit/2f65d9f86067635e35de4e0a3ea416985d92d498))


### Refactoring

* **e2e:** promote cross-language E2E tests to repo root ([3481b0c](https://github.com/provide-io/provide-telemetry/commit/3481b0c1a0986aaff54d1c3961b1336fbfae8fe1))

## [0.3.18] — 2026-03-27

### Added
- **TypeScript: `shutdownTelemetry()`** — flushes and drains all registered OTel providers
  using `Promise.allSettled`; safe to call before process exit or on hot-reload.
- **TypeScript: `registerOtelProviders()` provider registry** — providers created by
  `registerOtelProviders` are now stored in `runtime.ts` so `shutdownTelemetry` can drain them.
- **Cross-language distributed tracing E2E test** — pytest test spawns a TypeScript OTel client
  and a Python HTTP backend as subprocesses; verifies both spans share the same W3C `trace_id`
  in OpenObserve.
- **TypeScript CI jobs** — `typescript-quality` (lint + format + typecheck + 100% coverage) runs
  on every push/PR; `typescript-mutation-gate` (Stryker 100% kill) runs on schedule/dispatch.
- **npm publish pipeline** — `release.yml` builds and publishes `@provide-io/telemetry` to npm on
  GitHub release via `NPM_TOKEN`.
- **TypeScript package metadata** — `author`, `homepage`, `repository`, `keywords`,
  `sideEffects: false`, `engines: { "node": ">=18" }`, `prepublishOnly` guard.

### Changed
- **TypeScript version aligned to Python** — `@provide-io/telemetry` is now `0.3.18` (was `0.1.0`).
- **Stryker mutation threshold raised to 100** — `break: 100` enforced in CI (was 70).
- **`src/otel.ts` included in strict type-checking** — removed from `tsconfig.json` exclude list;
  all 20 TypeScript source files are now fully type-checked under `strict: true`.
- **Python development status** — classifier updated from `3 - Alpha` to `4 - Beta`.
- **TypeScript upgraded to v6**, all npm dependencies updated to latest.

### Fixed
- Removed stale `provide-telemetry → repo-root` symlink that caused pytest to loop infinitely
  when discovering tests from a background shell.

---

## [0.3.17] — 2026-03-25

### Added
- **Hardened test assertions** — replaced `assert x is not None` patterns with typed/value
  checks across 15 test files (trace/span ID format, QueueTicket isinstance, counter/gauge
  behavioral checks, etc.).
- **Cross-signal isolation tests** (`tests/resilience/test_cross_signal_isolation.py`) —
  verifies that queue, sampling, and health-counter state is fully independent per signal.
- **OTel pytest markers** — `pytest.mark.otel` added to `test_otel_loader.py`,
  `test_provider_helpers.py`, and `test_otlp_integration.py`.
- **Executor saturation load tests** (`tests/resilience/test_executor_saturation.py`) —
  covers ghost thread accumulation, circuit breaker lifecycle, and cross-signal isolation
  under sustained export failures.

### Fixed
- Sampling policy now resets between tests; corrected `config.py` docstring.

---

## [0.3.16] and earlier

Earlier versions are not individually documented. See the git log for details:

```bash
git log --oneline v0.3.16..HEAD
```
