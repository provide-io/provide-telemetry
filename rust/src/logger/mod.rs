// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use serde_json::Value;

use crate::backpressure::{release, try_acquire, QueueTicket};
use crate::config::TelemetryConfig;
use crate::consent::{load_consent_from_env, should_allow};
use crate::context::get_context;
use crate::health::{increment_dropped, increment_emitted, record_export_failure};
use crate::runtime::get_runtime_config;
use crate::sampling::{set_sampling_policy, SamplingPolicy, Signal};
use crate::tracer::get_trace_context;

mod emit;
pub mod levels;
mod pretty;
mod processors;
mod reserved;
pub mod sink;
mod stages;
pub(crate) mod windows_console;

use emit::{emit_if_console, emit_if_json, emit_if_otel, emit_if_pretty};
// Receipts timestamp their records with the same clock and the same rendering
// the logger uses, so an operator can line a receipt up against the log line
// that produced it.
pub(crate) use emit::now_iso8601;
pub use emit::{
    enable_console_capture_for_tests, enable_json_capture_for_tests,
    enable_pretty_capture_for_tests, take_console_capture, take_json_capture, take_pretty_capture,
};
use levels::{effective_level_threshold, level_order};
pub use levels::{parse_level, try_parse_level, LogSeverity};
pub use stages::set_pipeline_stage_hook;
use stages::{
    close_refused, pipeline_stage, STAGE_BACKPRESSURE, STAGE_CONSENT, STAGE_HEALTH, STAGE_RELEASE,
    STAGE_SAMPLING,
};
#[cfg(feature = "otel-plain-http")]
pub(crate) use stages::{pipeline_stage as report_pipeline_stage, STAGE_BACKEND};

/// Normalise a caller-supplied level string to its canonical spelling.
fn canonical_level(level: &str) -> &'static str {
    parse_level(level, LogSeverity::Info).name()
}
pub(crate) use processors::hardening_policy;
use processors::process_event;

#[inline(always)]
fn consent_allows_logs(level: &str) -> bool {
    should_allow("logs", Some(level))
}

const MAX_FALLBACK_EVENTS: usize = 1000;

static LOGGING_CONFIG_OVERRIDE: LazyLock<Mutex<Option<crate::config::LoggingConfig>>> =
    LazyLock::new(|| Mutex::new(None));

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only rewrite Vec::new() syntax.
fn empty_events_mutex() -> Mutex<Vec<LogEvent>> {
    Mutex::new(Vec::new())
}

/// Override the active logging configuration programmatically.
///
/// Takes precedence over both `setup_telemetry(None)` config and env vars.
/// Useful when the caller wants to set level/format at startup in code
/// rather than relying solely on environment variables.
pub fn configure_logging(config: crate::config::LoggingConfig) {
    *crate::_lock::lock(&LOGGING_CONFIG_OVERRIDE) = Some(config);
}

/// Clear the programmatic logging override (test helper).
pub fn reset_logging_config_for_tests() {
    *crate::_lock::lock(&LOGGING_CONFIG_OVERRIDE) = None;
    reserved::reset_reserved_warnings();
}

/// Forget which reserved fields have been warned about (test helper).
pub(crate) fn reset_reserved_warnings_for_tests() {
    reserved::reset_reserved_warnings();
}

/// Read the active logging config.
/// Priority order: programmatic override, runtime config, then env/defaults.
fn active_logging_config() -> crate::config::LoggingConfig {
    let override_cfg = crate::_lock::lock(&LOGGING_CONFIG_OVERRIDE).clone();
    if let Some(cfg) = override_cfg {
        return cfg;
    }
    if let Some(cfg) = get_runtime_config() {
        return cfg.logging.clone();
    }
    match TelemetryConfig::from_env() {
        Ok(cfg) => cfg.logging,
        Err(err) => {
            eprintln!("provide_telemetry: logging config parse failed, using defaults: {err}");
            crate::config::LoggingConfig::default()
        }
    }
}

fn runtime_identity_config() -> Option<TelemetryConfig> {
    match get_runtime_config() {
        Some(cfg) => Some(cfg),
        None => TelemetryConfig::from_env().ok(),
    }
}

fn apply_lazy_logger_policies_from_env() {
    if get_runtime_config().is_some() {
        return;
    }
    // The pre-setup path must honour PROVIDE_CONSENT_LEVEL too: a process that
    // only ever calls get_logger() still gets the operator's opt-out. Read
    // before the sampling short-circuit below, which would otherwise skip it
    // whenever no sampling rate is set. Once setup has run this whole helper is
    // skipped, so a level set programmatically after setup stays put.
    load_consent_from_env();
    if let Ok(raw) = std::env::var(crate::config::FOLLOW_TRACE_ENV) {
        crate::sampling::set_logs_follow_trace(
            crate::config::parse_follow_trace(Some(&raw)).unwrap_or(false),
        );
    }
    if std::env::var_os("PROVIDE_SAMPLING_LOGS_RATE").is_none() {
        return;
    }
    let Ok(cfg) = TelemetryConfig::from_env() else {
        return;
    };
    let _ = set_sampling_policy(
        Signal::Logs,
        SamplingPolicy {
            default_rate: cfg.sampling.logs_rate,
            overrides: BTreeMap::new(),
        },
    );
}

/// Stamp the service identity, replacing any caller field of the same name.
///
/// The identity is the SDK's to state: a caller who logs `service` or `env`
/// has either made a mistake or is describing some other service, which is
/// what `peer.service` is for, and a record carrying a forged identity would
/// be filed under the wrong service by every backend. An empty config value
/// is not stamped, and then the caller's field stands, since nothing better
/// is known — the same rule `trace_id` and `span_id` follow.
///
/// Returns the fields whose different caller value it replaced.
fn inject_identity_fields(
    context: &mut BTreeMap<String, Value>,
    cfg: TelemetryConfig,
) -> Vec<&'static str> {
    let mut replaced = Vec::new();
    for (key, value) in [
        ("service", cfg.service_name),
        ("env", cfg.environment),
        ("version", cfg.version),
    ] {
        if !value.is_empty() {
            if reserved::replaces(context, key, &value) {
                replaced.push(key);
            }
            context.insert(key.to_string(), Value::String(value));
        }
    }
    replaced
}

fn inject_runtime_identity_fields(context: &mut BTreeMap<String, Value>) -> Vec<&'static str> {
    match runtime_identity_config() {
        Some(cfg) => inject_identity_fields(context, cfg),
        None => Vec::new(),
    }
}

/// Shared emit path: run processors, emit, buffer.
///
/// Reports whether the local write failed — the host's writer refused the
/// record, panicked, or was re-entered — so the health stage can count it.
fn emit_event(mut event: LogEvent) -> Result<(), sink::WriteFailure> {
    process_event(&mut event);
    let local = emit_if_json(&event)
        .and(emit_if_pretty(&event))
        .and(emit_if_console(&event));
    emit_if_otel(&event);
    let mut buf = crate::_lock::lock(events());
    if buf.len() < MAX_FALLBACK_EVENTS {
        buf.push(event);
    }
    local
}

fn acquire_log_ticket(level: &str, target: &str, sample_key: Option<&str>) -> Option<QueueTicket> {
    let config = active_logging_config();
    if level_order(level) < effective_level_threshold(target, &config) {
        return None;
    }
    pipeline_stage(STAGE_CONSENT);
    if !consent_allows_logs(level) {
        // A drop like any other admission refusal: dropped_logs names consent
        // alongside sampling and backpressure, which count their own.
        increment_dropped(Signal::Logs, 1);
        close_refused();
        return None;
    }
    pipeline_stage(STAGE_SAMPLING);
    if !crate::sampling::sample_log(sample_key) {
        close_refused();
        return None;
    }
    pipeline_stage(STAGE_BACKPRESSURE);
    let ticket = try_acquire(Signal::Logs);
    if ticket.is_none() {
        close_refused();
    }
    ticket
}

/// The health and release stages of an admitted record, after every sink.
///
/// A record the local writer did not take is still emitted — it passed every
/// admission gate, and the sinks ran — and is an export failure as well, the
/// same split Go's handler makes.
fn finish_log(ticket: QueueTicket, local: Result<(), sink::WriteFailure>) {
    pipeline_stage(STAGE_HEALTH);
    increment_emitted(Signal::Logs, 1);
    if local.is_err() {
        record_export_failure(Signal::Logs);
    }
    pipeline_stage(STAGE_RELEASE);
    release(ticket);
}

/// Like `log_event` but merges extra caller-supplied fields into the event context.
fn log_event_with_fields(
    level: &str,
    target: &str,
    message: &str,
    extra: &BTreeMap<String, Value>,
) {
    let Some(ticket) = acquire_log_ticket(level, target, Some(message)) else {
        return;
    };
    let local = emit_event(build_event(target, level, message, extra));
    finish_log(ticket, local);
}

/// Shared core: gate, build, process, emit, count.
fn log_event(level: &str, target: &str, message: &str) {
    let Some(ticket) = acquire_log_ticket(level, target, Some(message)) else {
        return;
    };
    let local = emit_event(new_event(target, level, message));
    finish_log(ticket, local);
}

/// Like `log_event` but attaches DARS metadata from an `Event`.
fn log_event_with_event(level: &str, target: &str, ev: &crate::schema::Event) {
    let Some(ticket) = acquire_log_ticket(level, target, Some(&ev.event)) else {
        return;
    };
    let mut event = new_event(target, level, &ev.event);
    event.event_metadata = Some(EventMetadata {
        domain: ev.domain.clone(),
        action: ev.action.clone(),
        resource: ev.resource.clone(),
        status: ev.status.clone(),
    });
    let local = emit_event(event);
    finish_log(ticket, local);
}

/// DARS metadata extracted from an `Event` when the caller uses the
/// `_event` logger methods. `None` for plain string messages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventMetadata {
    pub domain: String,
    pub action: String,
    pub resource: Option<String>,
    pub status: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LogEvent {
    pub level: String,
    pub target: String,
    pub message: String,
    pub context: BTreeMap<String, Value>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
    pub event_metadata: Option<EventMetadata>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Logger {
    target: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NullLogger {
    target: String,
}

#[derive(Clone, Debug, Default)]
pub struct BufferLogger {
    target: String,
    events: Arc<Mutex<Vec<LogEvent>>>,
}

static EVENTS: OnceLock<Mutex<Vec<LogEvent>>> = OnceLock::new();

fn events() -> &'static Mutex<Vec<LogEvent>> {
    EVENTS.get_or_init(empty_events_mutex)
}

fn default_logger() -> Logger {
    Logger::new(None)
}

pub static logger: LazyLock<Logger> = LazyLock::new(default_logger);

fn logger_target(target: Option<&str>) -> String {
    match target {
        Some(target) => target.to_string(),
        None => "provide.telemetry".to_string(),
    }
}

fn new_event(target: &str, level: &str, message: &str) -> LogEvent {
    build_event(target, level, message, &BTreeMap::new())
}

/// Build a record from bound context, then the caller's fields, then the
/// fields the SDK stamps — in that order, so each layer overrides the last.
///
/// The live trace context is carried beside the context map and rendered over
/// it, so a caller's `trace_id` or `span_id` is removed here when a live one
/// exists: otherwise the OTel bridge would forward the forged key as an
/// attribute next to the real trace context. With no live span the caller's
/// value stands, since nothing better is known.
fn build_event(
    target: &str,
    level: &str,
    message: &str,
    extra: &BTreeMap<String, Value>,
) -> LogEvent {
    let trace = get_trace_context();
    let mut context = get_context();
    context.extend(extra.clone());
    let mut replaced = inject_runtime_identity_fields(&mut context);
    let trace_id = trace.get("trace_id").and_then(Clone::clone);
    let span_id = trace.get("span_id").and_then(Clone::clone);
    for (key, live) in [("trace_id", &trace_id), ("span_id", &span_id)] {
        if let Some(live) = live {
            if reserved::replaces(&context, key, live) {
                replaced.push(key);
            }
            context.remove(key);
        }
    }
    // Admission has already passed, so the replacement is worth reporting,
    // and a warning logged here reaches the output before this record.
    reserved::report(&replaced);
    LogEvent {
        level: level.to_string(),
        target: target.to_string(),
        message: message.to_string(),
        context,
        trace_id,
        span_id,
        event_metadata: None,
    }
}

impl Logger {
    pub fn new(target: Option<&str>) -> Self {
        Self {
            target: logger_target(target),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn debug(&self, message: &str) {
        self.log("DEBUG", message);
    }

    pub fn info(&self, message: &str) {
        self.log("INFO", message);
    }

    pub fn warn(&self, message: &str) {
        self.log("WARN", message);
    }

    pub fn error(&self, message: &str) {
        self.log("ERROR", message);
    }

    /// Emit at a level given as a string.
    ///
    /// The level is normalised through the shared table before it reaches the
    /// record: `log("warning", m)` publishes `WARN` and `log("bogus", m)`
    /// publishes `INFO`. It used to pass the caller's string through verbatim,
    /// which made this the only door in any port that could put a level no
    /// consumer recognises — `"bogus"` — onto the wire, and made it disagree
    /// with `warn()` about how to spell rank 3.
    pub fn log(&self, level: &str, message: &str) {
        log_event(canonical_level(level), &self.target, message);
    }

    /// Emit at a level known only at runtime, typed.
    ///
    /// Named `log_at` rather than `log` because `log` was already taken by the
    /// string form above, which predates this and stays as it was. For adapters
    /// that receive a level as data: convert once at the boundary with
    /// [`parse_level`] rather than re-implementing a dispatch chain whose arms
    /// only run when that severity actually occurs.
    pub fn log_at(&self, level: LogSeverity, message: &str) {
        self.log(level.name(), message);
    }

    /// [`Logger::log_at`] with extra step-local structured fields.
    pub fn log_at_fields(
        &self,
        level: LogSeverity,
        message: &str,
        fields: &BTreeMap<String, Value>,
    ) {
        self.log_fields(level.name(), message, fields);
    }

    /// Emit with extra step-local structured fields merged into the event context.
    pub fn log_fields(&self, level: &str, message: &str, fields: &BTreeMap<String, Value>) {
        log_event_with_fields(canonical_level(level), &self.target, message, fields);
    }

    pub fn debug_fields(&self, message: &str, fields: &BTreeMap<String, Value>) {
        self.log_fields("DEBUG", message, fields);
    }

    pub fn info_fields(&self, message: &str, fields: &BTreeMap<String, Value>) {
        self.log_fields("INFO", message, fields);
    }

    pub fn warn_fields(&self, message: &str, fields: &BTreeMap<String, Value>) {
        self.log_fields("WARN", message, fields);
    }

    pub fn error_fields(&self, message: &str, fields: &BTreeMap<String, Value>) {
        self.log_fields("ERROR", message, fields);
    }

    pub fn debug_event(&self, event: &crate::schema::Event) {
        self.log_event("DEBUG", event);
    }

    pub fn info_event(&self, event: &crate::schema::Event) {
        self.log_event("INFO", event);
    }

    pub fn warn_event(&self, event: &crate::schema::Event) {
        self.log_event("WARN", event);
    }

    pub fn error_event(&self, event: &crate::schema::Event) {
        self.log_event("ERROR", event);
    }

    pub fn log_event(&self, level: &str, event: &crate::schema::Event) {
        log_event_with_event(canonical_level(level), &self.target, event);
    }

    pub fn drain_events_for_tests() -> Vec<LogEvent> {
        std::mem::take(&mut *crate::_lock::lock(events()))
    }
}

impl NullLogger {
    pub fn new(target: Option<&str>) -> Self {
        Self {
            target: logger_target(target),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn debug(&self, _message: &str) {}

    pub fn info(&self, _message: &str) {}

    pub fn warn(&self, _message: &str) {}

    pub fn error(&self, _message: &str) {}
}

impl BufferLogger {
    pub fn new(target: Option<&str>) -> Self {
        Self {
            target: logger_target(target),
            events: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn debug(&self, message: &str) {
        self.log("DEBUG", message);
    }

    pub fn info(&self, message: &str) {
        self.log("INFO", message);
    }

    pub fn warn(&self, message: &str) {
        self.log("WARN", message);
    }

    pub fn error(&self, message: &str) {
        self.log("ERROR", message);
    }

    pub fn log(&self, level: &str, message: &str) {
        let config = active_logging_config();
        let level = canonical_level(level);
        if level_order(level) < effective_level_threshold(&self.target, &config) {
            return;
        }
        let mut event = new_event(&self.target, level, message);
        process_event(&mut event);
        crate::_lock::lock(&self.events).push(event);
    }

    pub fn drain(&self) -> Vec<LogEvent> {
        std::mem::take(&mut *crate::_lock::lock(&self.events))
    }
}

pub fn get_logger(name: Option<&str>) -> Logger {
    apply_lazy_logger_policies_from_env();
    Logger::new(name)
}

pub fn null_logger(name: Option<&str>) -> NullLogger {
    NullLogger::new(name)
}

pub fn buffer_logger(name: Option<&str>) -> BufferLogger {
    BufferLogger::new(name)
}

/// Map a `log` crate level onto the canonical ladder.
///
/// The `log` crate's ladder tops out at Error and has no CRITICAL, so records
/// arriving through it can never exceed ERROR. This used to be two separate
/// matches -- one to a bare number for the threshold test, one to a string for
/// the record -- which is two more places for the ladder to drift.
fn severity_of(level: log::Level) -> LogSeverity {
    match level {
        log::Level::Error => LogSeverity::Error,
        log::Level::Warn => LogSeverity::Warn,
        log::Level::Info => LogSeverity::Info,
        log::Level::Debug => LogSeverity::Debug,
        log::Level::Trace => LogSeverity::Trace,
    }
}

impl log::Log for Logger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        let config = active_logging_config();
        severity_of(metadata.level()).order()
            >= effective_level_threshold(metadata.target(), &config)
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        log_event(
            severity_of(record.level()).name(),
            record.target(),
            &record.args().to_string(),
        );
    }

    fn flush(&self) {}
}

/// Register the package-level logger as the global `log` crate backend.
pub fn set_as_global_logger() -> Result<(), log::SetLoggerError> {
    match log::set_logger(&*logger) {
        Ok(()) => {
            log::set_max_level(log::LevelFilter::Trace);
            Ok(())
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "log_trait_tests.rs"]
mod log_trait_tests;
