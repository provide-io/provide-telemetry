# Capability Matrix

This matrix separates core guaranteed behavior from idiomatic differences and
feature-gated OTLP paths.

Legend:

- `core` — guaranteed by the shared semantic contract and parity suite
- `idiomatic` — intentionally language-specific surface difference
- `feature-gated` — supported, but only when the language-specific OTLP feature
  path is enabled

| Capability | Python | TypeScript | Go | Rust | C# | Contract |
| --- | --- | --- | --- | --- | --- | --- |
| Canonical JSON log envelope (`service`, `env`, `version`, `logger_name`, trace/span IDs, timestamp policy) | core | core | core | core | core | core guaranteed |
| Canonical level vocabulary on the record (`TRACE DEBUG INFO WARN ERROR CRITICAL`, uppercase) | core | core | core | core | core | core guaranteed |
| Level-parameterised logging door for a level known only at runtime | core | core | core | core | core | core guaranteed; Go's is stdlib `slog.Logger.Log` |
| One alias-tolerant string-to-level converter, `WARNING`→`WARN` and `FATAL`→`CRITICAL` | core | core | core | core | core | core guaranteed |
| Lazy logger init uses effective env config | core | core | core | core | core | core guaranteed |
| Strict-schema rejection emits `_schema_error` instead of dropping the record | core | core | core | core | core | core guaranteed |
| Required-key rejection emits `_schema_error` instead of dropping the record | core | core | core | core | core | core guaranteed |
| Invalid config fails fast at setup | core | core | core | core | core | core guaranteed |
| Fail-open exporter initialization degrades to fallback without marking providers installed | core | core | core | feature-gated | feature-gated | core guaranteed when OTLP path is enabled |
| Shutdown followed by setup restores the same runtime-status shape | core | core | core | core | core | core guaranteed |
| `get_runtime_config()` returns effective config after setup (Python/TS also return env fallback before setup; Go/Rust/C# return nil/None/null) | core | core | core | core | core | core guaranteed after setup; pre-setup behavior varies |
| `get_runtime_status()` exposes `setup_done`, `signals`, `providers`, `fallback`, and `setup_error` | core | core | core | core | core | core guaranteed |
| `flush_telemetry()` drains installed providers without tearing them down, and reports a drain it could not complete | core | core | core | core | core | core guaranteed |
| A tracer/meter provider a *host application* installed on the OTel globals is emitted through and reported as installed | auto-detected | auto-detected | auto-detected | host-asserted | host-asserted | core guaranteed; detection mechanism is idiomatic |
| Real OTLP traces export | core | core | core | feature-gated | feature-gated | feature/dependency gated |
| Real OTLP metrics export | core | core | core | feature-gated | feature-gated | feature/dependency gated |
| Real OTLP logs export | core | core | core | feature-gated | feature-gated | feature/dependency gated |
| Guard-based context restoration | idiomatic | no | no | idiomatic | idiomatic | idiomatic language difference |
| Browser log capture / React helpers | no | idiomatic | no | no | no | idiomatic language difference |
| `Gauge.value` returns aggregate across all attribute sets | aggregate | last-reading | last-reading | last-reading | last-reading | capability difference — see notes |
| Counter / gauge / histogram values readable from the instrument | core | core | concrete type only | core | core | core guaranteed; Go's exported `Histogram` interface declares only `Record` |
| ASGI/HTTP request-lifecycle middleware (binds request/session context, extracts W3C baggage) | core | missing | missing | missing | missing | known gap — Python only |
| `PROVIDE_LOG_FORMAT=pretty` renderer | core | core | core | core | core | core guaranteed — C# uses fixed colors, see notes |
| Prometheus pull: `metrics_handler` / `render_prometheus` and the opt-in listener | core | Node only | core | feature-gated | feature-gated | core guaranteed where the OTLP path is enabled — see notes |
| Metrics fallback export on shutdown when OTel is unavailable | no | no | no | no | no | uniform — fallback state drops on shutdown in every language; see notes |

Notes:

- Instrument value readback is pinned cross-language by the
  `metric_instrument_values` runtime-probe case, which compares counter, gauge
  and histogram output across all five. Go is the outlier: its exported
  `Counter`/`Gauge`/`Histogram` interfaces declare only the write method, so a
  consumer holding the interface cannot read a value back — the concrete
  fallback types have `Value()`, `Count()` and `Sum()`, and the probe reaches
  them by type assertion. C#'s `ICounter`/`IGauge`/`IHistogram` do declare the
  readers (`Value`, `Count`, `Sum`), so the interface is enough. Note that Go
  and C# both name the histogram sum `Sum` where the other three say `total`;
  the C# probe renames it at the boundary. Neither is fixed here; changing an
  exported interface is a separate decision.
- The `Real OTLP * export` rows are only as good as what verifies them.
  Python, TypeScript, Go and Rust each have a collector-backed integration job
  that asserts the named signal reaches a real OTel collector; the
  cross-language parity harness does not cover them, because its contract
  probes carry no SDK dependency by design and so verify facade behaviour
  rather than bytes on the wire. TypeScript's logs row was wrong for a period
  — the row said `core` while the log processor had no exporter and dropped
  every record — and the integration test did not catch it because it asserted
  only `providers.traces`. C#'s OTLP rows are backed by
  `csharp/tests/Provide.Telemetry.OpenTelemetry.Tests/WireDeliveryTests.cs`,
  which asserts logs, traces and metrics delivery against the in-process
  `FakeOtlpCollector`. It needs no credentials and runs in `ci-csharp.yml`, so
  it is blocking evidence. The credentialed
  `csharp/tests/Provide.Telemetry.Tests/OpenObserveIntegrationTests.cs` remains
  as live-backend verification: it asserts all three signals but is a
  `SkippableFact` that self-skips when `OPENOBSERVE_*` is unset, and it is
  additional to the wire test rather than a substitute for it.

  Artifact-level evidence is separate again:
  `ci/verify-csharp-consumer-packages.sh` packs both packages into a throwaway
  feed and installs them at an exact version with our package ids confined to
  that feed, so a broken nuspec, a wrong target framework or a missing
  dependency group fails CI rather than reaching a consumer.
  If you add a signal or a language, the collector job is the
  row's evidence: make it assert every signal it claims.
- Rust and C# cannot auto-detect a host-installed provider. In Rust,
  `opentelemetry`'s `global::tracer_provider()` returns an opaque
  `GlobalTracerProvider` with no downcast and no `is_noop`; the host asserts it
  instead, via `adopt_global_providers(AdoptedProviders { traces, metrics })`.
  C#'s core package names no OpenTelemetry type at all, so it has nothing to
  inspect; the host asserts adoption via
  `TelemetryBackendRegistry.MarkHostProviders(traces:, metrics:, logs:)`. The
  observable contract is identical across all five and is pinned by the
  `host_provider_adoption` runtime-probe case.
- Rust OTLP export requires the `otel` cargo feature, or `otel-plain-http` for
  `http://` collectors only. `otel-plain-http` has no TLS and no C dependency;
  it refuses an `https://` endpoint or a certificate setting at setup.
- TypeScript OTLP export requires the optional OpenTelemetry peer dependencies.
- Python OTLP export requires the `otel` extras.
- Go OTLP export is built into the module, but still follows fail-open setup and
  runtime fallback semantics when provider construction fails.
- C# OTLP export requires the separate `Provide.Telemetry.OpenTelemetry`
  package *and* a one-time `OpenTelemetryBackendRegistration.Register()` call
  before setup. This is a harder gate than Python's extras or TypeScript's peer
  dependencies: the core package deliberately names no OpenTelemetry type, so
  adding the dependency alone changes nothing until the backend factory is
  registered. Everything the fail-open row describes —
  `PROVIDE_EXPORTER_*_FAIL_OPEN` degrading a failed provider build to fallback
  without setting the provider flag — lives in `OpenTelemetryBackend.Install*`
  and therefore lives behind that same gate.
- Gauge semantics: Python tracks per-attribute-set values and exposes the
  aggregate in-process `value` as the sum across all attribute sets
  (`src/provide/telemetry/metrics/fallback.py`). TypeScript, Go, Rust, and C#
  follow the OTel-native last-reading model — `value` returns the most recent
  value written, regardless of attribute set. The OTel-exported metric stream
  is consistent across all five languages (per-series last reading); only the
  in-process `.value()` accessor differs. Cross-language comparisons of the
  aggregate accessor are not supported.
- Log output sink: Go (`WithLogOutput`), Python and Rust (`set_log_output`)
  let a host replace the log destination. TypeScript and C# do not, because
  their hosts redirect through the console methods and `Console.SetError`
  (`log_output` in `spec/telemetry-api.yaml`). In all three, a writer that
  fails costs only the record it was writing. That record counts as a log
  export failure. A record the writer logs back through the SDK from inside
  itself is handled the same way: it is dropped, not deadlocked on or
  recursed into. Re-entry is detected per goroutine in Go and per thread in
  Python and Rust, so records from other goroutines or threads wait their
  turn and are never dropped.
- ASGI/HTTP middleware: only Python ships a pre-built request-lifecycle
  middleware, `provide.telemetry.asgi.TelemetryMiddleware`
  (`src/provide/telemetry/asgi/middleware.py`). TypeScript, Go, Rust and C#
  do not; their READMEs show the manual pattern instead — extract W3C context
  via `extractW3CContext()` / `ExtractW3CContext()` / `extract_w3c_context()`,
  bind it with the language's context helpers at request start, and clear it
  at request end.
- Pretty log rendering: Python, TypeScript, Go, and Rust honour
  `PROVIDE_LOG_FORMAT=pretty` with an ANSI renderer. Python's lives in
  `src/provide/telemetry/logger/pretty.py`, TypeScript's in
  `typescript/src/pretty.ts`, Go's in `go/logger_pretty.go`, and Rust's
  in `rust/src/logger/pretty.rs`. All four gate ANSI output on the log
  destination being a TTY. In Python and Rust that is stderr unless a host
  installed a sink with `set_log_output` (Python asks the sink's `isatty`;
  Rust never colours a sink); in Go, whichever writer `WithLogOutput`
  installed, which is stderr unless a host says otherwise; in TypeScript, the
  stream the console method writes to — stdout for trace, debug and info,
  stderr for warn and error. All four honour
  `PROVIDE_LOG_PRETTY_KEY_COLOR` and
  `PROVIDE_LOG_PRETTY_VALUE_COLOR`, honour `PROVIDE_LOG_PRETTY_FIELDS`,
  and emit the same standard field set (timestamp, level, message, kv
  pairs). The Go row covers the root
  `github.com/provide-io/provide-telemetry/go` package; compatibility
  subpackages intentionally expose narrower surfaces.
  **C# renders the same shape with fixed colors**
  (`csharp/src/Provide.Telemetry/PrettyRenderer.cs`): dim timestamp,
  severity-colored level padded to nine columns, dim keys, quoted escaped
  values, ANSI only when the process stderr is a real terminal. What it does
  not do is read `PROVIDE_LOG_PRETTY_KEY_COLOR` / `PRETTY_VALUE_COLOR` /
  `PRETTY_FIELDS` — `spec/telemetry-api.yaml` scopes those variables to
  Python, TypeScript, Go and Rust, so C# uses the spec's defaults (dim keys,
  uncolored values, all fields). The former `LoggingConfig.PrettyKeyColor` /
  `PrettyValueColor` / `PrettyFields` properties stay deleted for the same
  reason: a property the contract does not grant reads as support.
- Prometheus pull (`prometheus_metrics` in `spec/telemetry-api.yaml`): Go
  serves it from the `github.com/provide-io/provide-telemetry/go/otel`
  package; TypeScript from the `@provide-io/telemetry/prometheus` entry point,
  Node only — the browser build has no pull support; Rust's handler has a reader to serve
  only with the `otel` cargo feature (otherwise it answers 503), and the
  listener needs `prometheus-listener`; C#
  needs `Provide.Telemetry.OpenTelemetry`, where `PrometheusMetrics` lives.
  Python's web-config support for the listener needs the
  `provide-telemetry[prometheus]` extra. `register_health_metrics` takes a
  registry from the language's own Prometheus client, as does
  `attach_prometheus_registry`, which serves that registry from the SDK's
  endpoint; Rust needs the `prometheus-client` feature for both.
  `PROVIDE_METRICS_PROMETHEUS_RUNTIME` serves what each language's client
  defines, so the series differ by language. Configuration and usage are in
  [configuration.md](configuration.md#serving-metrics-for-prometheus-to-scrape-go-python-typescript-c-rust).
- Metrics fallback export: when no OTel backend is installed, fallback
  counter/gauge/histogram state accumulates in-process and is dropped at
  shutdown — identically in all five languages. (This entry previously
  claimed Python flushes a stderr JSON snapshot during `shutdown_telemetry()`;
  no such flush exists in `src/provide/telemetry/metrics/fallback.py` or
  anywhere in the package's history — the claim described code that never
  shipped.) The uniform drop is the contract: a caller who needs the final
  values reads the instruments or `get_health_snapshot()` before shutting
  down.
