# Rust Changelog

Releases of the crates.io package `provide-telemetry`. The root `CHANGELOG.md`
covers all five languages; this file covers only what shipped to crates.io.
Versions 0.5.x and 0.6.0 predate this file — see the root changelog for what
they contained.

---

## [Unreleased]

## [0.13.0] — 2026-12-28

### Changed

- Spans now join a bound incoming trace. A ParentBased OpenTelemetry sampler
  follows the caller's sampling decision. Nested spans use their local parent.
  Without a provider, spans retain the incoming trace ID and generate new
  span IDs for log correlation.

### Added

- `trace_with` and `trace_future` accept `SpanOptions` with span kind,
  attributes, and links to other W3C traceparents.
- Optional Axum middleware (`tower`) and a reqwest wrapper (`reqwest-client`)
  record HTTP spans and duration histograms in seconds. Set
  `trust_incoming_trace` to false at public boundaries.
- `PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE` and `set_logs_follow_trace` opt logs
  into following a known trace sampling decision. The default stays off.

- Feature `otel-plain-http`: the OpenTelemetry SDK with OTLP over `http://`
  and the Prometheus pull handler, without TLS. Its dependency tree has no C or
  assembly, so it builds for `x86_64-unknown-linux-musl` with the Rust
  toolchain alone. An `https://` endpoint, or an
  `OTEL_EXPORTER_OTLP_*CERTIFICATE` or `*CLIENT_KEY` setting, is refused at
  setup with a message that names the `otel` feature. `otel` is now
  `otel-plain-http` plus TLS and behaves as before.
- `examples/async_service/`: an axum service with a request span from the
  incoming `traceparent`, context in spawned and blocking work, outgoing trace
  headers, RED metrics by route template and a `/metrics` route. A test runs it
  against an in-process OTLP receiver. The guide is
  `docs/guide/rust-async-service.md`.

- `capture_context`, `CapturedContext::scope` and `CapturedContext::run`: carry
  the bound fields, session id and trace ids into `tokio::spawn`,
  `spawn_blocking` or any other executor. A scoped future has its own context at
  every poll, so futures joined inside one task no longer share one.
- `trace_async`: a span around a future. Its ids are current at every poll, on
  whichever thread polls, and it ends once on completion, on drop or on panic.
- `Span`, the handle `trace_async` passes to its closure, with `set_attribute`
  and `record_error`. Both apply input hardening, the PII rules, secret
  detection, the classification policy and the cardinality limits, and reach
  the OpenTelemetry span when a tracer provider is live.
- `NoopSpan::set_attribute` and `NoopSpan::record_error` now store what they
  are given, after the same policies; `NoopSpan::attributes` and
  `NoopSpan::error` read it back.
- `inject_traceparent` and `outgoing_propagation_context`: W3C `traceparent`
  and `tracestate` for the current span, for outgoing requests. The result
  passes `extract_w3c_context` unchanged.

### Fixed

- Console log lines end with `trace_id` and `span_id` when a span is live, as
  the json and pretty formats already did.

## [0.12.0] — 2026-12-26

### Added

- `reserved_field_replacements` in the health snapshot, and one `logger.reserved_field.replaced` warning
  per field: a stamped `service`, `env`, `version`, `trace_id` or `span_id`
  replaced a different value from the caller.
- `attach_prometheus_registry` and `detach_prometheus_registry` (feature
  `prometheus-client`): the pull endpoint also serves a `prometheus-client`
  registry the host owns.
- `observable_group`: several observable instruments from one callback that runs
  once per collection.
- `PROVIDE_METRICS_PROMETHEUS_RUNTIME=true` serves `process_*` on Linux.
- `Histogram::with_boundaries`: bucket boundaries for a histogram.
- `register_health_metrics`: the `provide_telemetry_*`
  health series in a `prometheus-client` registry the host owns. Needs the new
  `prometheus-client` feature.

### Changed

- Registered cardinality limits apply to every instrument's attributes without a
  call to `guard_attributes`. A value over the limit is reported as `__overflow__`.
- Dependencies moved to their latest releases, `serde-saphyr` 3 among them. It
  reads the Prometheus listener's web config, whose format is unchanged.

## [0.10.0] — 2026-09-03

### Added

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

## [0.9.0] — 2026-09-03

### Fixed

- **ANSI is emitted to a Windows console only once it can render it.** The
  pretty renderer gated colour on `is_terminal()`, which is true for every
  Windows console — including a legacy conhost, which prints `ESC[36m` literally
  because `ENABLE_VIRTUAL_TERMINAL_PROCESSING` is not set on it. The platform
  least able to render ANSI was the one that got it unasked.

  Virtual-terminal processing is enabled once per process and its success is now
  the colour answer; `shutdown_telemetry` restores the mode the host had.
  Behaviour away from Windows is unchanged.

  This introduces the crate's first `unsafe`: three `kernel32` calls declared
  directly, confined to a `#[cfg(windows)]` module, and each carrying a SAFETY
  note. No dependency was added — the sibling SDKs reach the same API the same
  way, Go through `syscall.NewLazyDLL` and C# through `DllImport`.

  The console's output *code page* is deliberately untouched: `std`'s Windows
  stdio converts to UTF-16 and calls `WriteConsoleW`, so a code page never sees
  what this crate writes. Only C# encodes through one, and only C# sets it.

## [0.8.1] — 2026-08-22

### Breaking

- **`PROVIDE_CONSENT_LEVEL` fails closed on a value it does not recognise.**
  A set, non-empty value other than `FULL`, `FUNCTIONAL`, `MINIMAL` or `NONE`
  (trimmed, case-insensitive) sets consent to `NONE` on every read and writes
  one warning per process to stderr naming the value, e.g.
  `[provide-telemetry] PROVIDE_CONSENT_LEVEL="NOEN" is not one of FULL,
  FUNCTIONAL, MINIMAL, NONE; consent set to NONE (fail-closed)`. The warning
  deliberately bypasses the crate's own logger, which the `NONE` it just
  applied would silence. A process whose environment carries a misspelled
  opt-out therefore stops collecting instead of carrying on at `FULL` -- the
  one failure an opt-out control must not have. Unset and blank (empty or
  whitespace-only) remain no-ops, so `PROVIDE_CONSENT_LEVEL=` in a compose
  file still changes nothing. `reset_consent_for_tests` re-arms the warning.
  The other four SDKs make the same change; the runtime probe
  (`consent_env_invalid_fails_closed`) pins it cross-language.

### Added

- `load_consent_from_env`, exported from the crate root. Reads
  `PROVIDE_CONSENT_LEVEL` (trimmed, case-insensitive; `FULL`, `FUNCTIONAL`,
  `MINIMAL` or `NONE`) and applies it; an unset or blank value leaves the
  current level untouched, and an unrecognised one fails closed (see
  Breaking). `setup_telemetry` calls it on its first, installing pass and
  `get_logger` calls it before setup has run, so an operator opt-out now takes
  effect in Rust as it already did in the other four SDKs. A level set in code
  after setup is never clobbered.
- `DEFAULT_TRUNCATE_TO` (8) and `impl Default for PIIRule`, so
  `PIIRule { path, mode: PIIMode::Truncate, ..Default::default() }` truncates
  to the spec default rather than requiring a limit to be spelled out.

### Fixed

- `PIIMode::Hash` of a non-string value now hashes its RFC 8785 canonical
  JSON, produced by the same canonicaliser the receipts use, instead of its
  `Display` text. The two differ for floats (`2.0` versus `2`) and key order,
  so digests of booleans, null, numbers and objects now match the other SDKs.

## [0.8.0] — 2026-08-19

### Breaking

- **`PROVIDE_LOG_LEVEL=CRITICAL` now excludes `ERROR` records.** `level_order`
  folded `CRITICAL` and `FATAL` onto `ERROR`, so a CRITICAL threshold admitted
  ERROR and the ladder's top two levels were indistinguishable. `FATAL` narrows
  the same way, from an ERROR threshold to a CRITICAL one.

- **`Logger::log(&str, &str)` normalises the level it publishes.**
  `log("warning", m)` now records `WARN` and `log("bogus", m)` records `INFO`.
  It used to pass the caller's string through verbatim, which made this the
  only door in any of the five ports that could put a level no consumer
  recognises onto the wire, and made it disagree with `warn()` about how to
  spell rank 3. `log_fields` and `log_event` normalise too.

### Added

- `LogSeverity`, `parse_level`, `try_parse_level` and `level_order`, exported
  from the crate root. `parse_level` takes the fallback as an argument — Rust
  has no default arguments, so every call site states what an unrecognised
  token becomes.
- `Logger::log_at(LogSeverity, &str)` and `Logger::log_at_fields`. Named
  `log_at` because `log` was already taken by the string form, which keeps its
  signature. `Level` was unavailable: `log::Level` is in scope in the same
  module.

### Fixed

- Consent ranks through the one shared table rather than a second local copy.
- The `log` crate bridge had the ladder written twice — once as bare numbers
  for the threshold test, once as strings for the record. Now one mapping.

## [0.7.2] — 2026-08-16

### Fixed

- **Secret redaction kept only the first match in a value.** A string
  carrying two credentials lost the first and emitted the second intact.
  A filesystem path earlier in the string could also shield a genuine
  credential behind it, because the path exemption was applied to the
  first match and then abandoned the whole value. Every pattern now runs
  across the whole value, each match is judged on its own token, and the
  surviving spans are merged and replaced right to left.

## [0.7.0] — 2026-08-14

### Changed

- **BREAKING: the facade takes optional arguments.**
  `setup_telemetry(Option<TelemetryConfig>)`, `flush_telemetry(Option<f64>)`
  and `shutdown_telemetry(Option<f64>)` — there was previously no way to
  inject a config or bound a drain from Rust at any layer, capabilities the
  other SDKs all had. The caller's deadline threads into the bounded drain
  and overrides the configured one; shutdown drains under it before teardown.
- **BREAKING: receipts are canonical and need a sink.**
  `enable_receipts(bool, Option<&str>, Option<&str>)` becomes
  `enable_receipts(ReceiptOptions) -> Result<(), ConfigurationError>`;
  enabling receipts without a sink is an error rather than signing one per
  redaction and discarding it. `receipts::emit_receipt` is repurposed from
  the redaction hook to sink delivery with failure accounting (the hook is
  now crate-private and takes a `serde_json::Value` — pre-stringifying was
  the bug). `original_hash` is SHA-256 over RFC 8785 canonical JSON rather
  than `Value::to_string()`, so every previously issued receipt hashes
  differently; all seven `spec/receipt_fixtures.yaml` vectors reproduce
  byte-for-byte. `HealthSnapshot` gains `receipt_failures` (25 → 26 fields,
  breaks exhaustive struct literals), and the receipt timestamp is
  fixed-width UTC instead of `SystemTime`'s debug format.

### Fixed

- **Drain outcomes are honest.** The bounded drains no longer panic, a
  zero-second budget times out instead of hanging, and an in-deadline
  exporter rejection reports `failed` rather than `timed_out`.
- **`ProviderImmutableError` is actually produced.** The type was declared
  but no code path returned it; the rejection path now does, via a
  `TelemetryErrorKind` callers can branch on.
- **Baggage keys are RFC 7230 tokens.** A newline inside an inbound baggage
  key could forge a log record through the bare-key render path;
  `parse_baggage` rejects non-token keys and strips control characters from
  values, and hardening covers keys as well as values.
- **`tracestate` is validated against the W3C list-member grammar**; one bad
  member discards the whole header instead of forwarding CRLF to the next
  hop.
- **Control stripping matches the other SDKs** — exactly the C0/C1 classes
  the others strip, applied before truncation rather than after.
- **Credentialed OTLP endpoints are accepted** — the userinfo colon in
  `https://user:pw@collector.example` was read as an empty-port separator <!-- pragma: allowlist secret -->
  and the endpoint refused.

### Added

- **`async_blocking_risk` counters move.** `Handle::try_current()` on the
  caller's thread detects a synchronous `flush_telemetry`/
  `shutdown_telemetry` parked on a Tokio worker — measured on the caller's
  thread, not inside the drain primitives, which offload to fresh OS threads
  where the check is always negative.
- **Propagation fuzzing** via proptest over traceparent/tracestate/baggage
  with the shared cross-language invariants (no panic on any bytes, hex
  all-or-nothing ids, token keys, control-free values).
