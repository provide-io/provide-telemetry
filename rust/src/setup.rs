// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::sync::{Mutex, OnceLock};

use crate::config::TelemetryConfig;
use crate::consent::load_consent_from_env;
use crate::errors::TelemetryError;
use crate::otel::{flush_otel, setup_otel, shutdown_otel};
use crate::policies::apply_policies;
use crate::runtime::{get_runtime_config, set_active_config};

#[derive(Clone, Copy, Debug, Default)]
struct SetupState {
    done: bool,
}

static SETUP_STATE: OnceLock<Mutex<SetupState>> = OnceLock::new();

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only swap in Mutex::default().
fn default_setup_state_mutex() -> Mutex<SetupState> {
    Mutex::new(SetupState::default())
}

fn setup_state() -> &'static Mutex<SetupState> {
    SETUP_STATE.get_or_init(default_setup_state_mutex)
}

/// Install telemetry providers, idempotently.
///
/// `config` supplies an in-memory configuration instead of reading the process
/// environment — the Rust equivalent of Python's `setup_telemetry(config)`,
/// TypeScript's `setupTelemetry(config)` and Go's `WithConfig`. Pass `None` for
/// the environment-derived config. Rust has no default arguments, so `Option`
/// is the idiom here, matching `get_logger(Option<&str>)` elsewhere in this crate.
pub fn setup_telemetry(config: Option<TelemetryConfig>) -> Result<TelemetryConfig, TelemetryError> {
    let mut state = crate::_lock::lock(setup_state());
    if state.done {
        return get_runtime_config()
            .ok_or_else(|| TelemetryError::new("telemetry setup state is inconsistent"));
    }

    let config = match config {
        Some(explicit) => explicit,
        None => TelemetryConfig::from_env().map_err(|err| TelemetryError::new(err.message))?,
    };
    // An explicit config has been through no parser, so nothing has range-checked
    // it. `apply_policies` below clamps rather than rejects, which would leave
    // `get_runtime_config()` reporting a sampling rate that is not the one in
    // force. `from_env` already validates, so this only ever fires for Some(_).
    config
        .validate()
        .map_err(|err| TelemetryError::new(err.message))?;
    // Consent is read here, not by `TelemetryConfig`: PROVIDE_CONSENT_LEVEL is
    // an operator opt-out that must bind whether or not a config was passed in,
    // and it must be in force before any provider is installed. Only on this
    // first pass -- a repeated call returns above without re-reading it, so a
    // level set programmatically after setup is never clobbered.
    let follow_trace = crate::config::follow_trace_from_env()?;
    load_consent_from_env();
    // A stale error from an earlier attempt must not outlive this one; setup
    // records any new one below (an exporter or the Prometheus listener).
    // The ignored OTEL_METRICS_EXPORTER entries, if any, are this setup's error
    // until something worse replaces it.
    for line in ignored_exporter_lines(&config) {
        eprintln!("{line}");
    }
    crate::health::set_setup_error(crate::config::prometheus::setup_problems(
        &config.metrics.exporter_warnings,
        None,
    ));
    setup_otel(&config)?;
    // Without the SDK no meter provider records why the pull endpoint cannot
    // serve. A statement here rather than in the cfg'd setup_otel body, which
    // cargo-mutants (run with --all-features) would mutate but never compile.
    #[cfg(not(feature = "otel-plain-http"))]
    crate::prometheus::set_status(crate::prometheus::status_without_sdk(&config));
    apply_policies(&config);
    crate::sampling::set_logs_follow_trace(follow_trace);
    set_active_config(Some(config.clone()));
    // After the providers: the listener serves the pull reader they attached.
    crate::prometheus::sync_listener(&config);
    state.done = true;
    Ok(config)
}

/// One warning line per `OTEL_METRICS_EXPORTER` entry config parsing ignored
/// (spec `prometheus_metrics.metrics_exporter_warnings`).
fn ignored_exporter_lines(config: &TelemetryConfig) -> Vec<String> {
    config
        .metrics
        .exporter_warnings
        .iter()
        .map(|reason| {
            format!("provide_telemetry: config.metrics_exporter.value_ignored reason={reason}")
        })
        .collect()
}

/// Force-flush installed providers without tearing them down.
///
/// The drain half of [`shutdown_telemetry`]: every provider we installed is
/// force-flushed under the bounded-shutdown deadline
/// (`PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS`) and stays installed and
/// usable. Use it where records must be out before control returns — a request
/// boundary, a checkpoint, a serverless freeze — rather than shutting telemetry
/// down and paying to set it up again.
///
/// Returns `Ok(())` when every signal drained within the deadline (including
/// when nothing is installed) and `Err` when any was abandoned, so a caller
/// flushing to be sure its records are out learns when they are not.
///
/// `timeout_seconds` overrides the configured deadline for this call; `None`
/// uses the configured one. Matches Python's `flush_telemetry(timeout_seconds)`,
/// TypeScript's `flushTelemetry(timeoutMs)` and Go's context deadline.
pub fn flush_telemetry(timeout_seconds: Option<f64>) -> Result<(), TelemetryError> {
    match flush_otel(timeout_seconds) {
        crate::otel::DrainOutcome::Drained => Ok(()),
        // The exporter answered inside the deadline and said no — claiming the
        // deadline was exceeded would send an operator tuning timeouts when
        // the fix is a bad auth header or an unreachable collector.
        crate::otel::DrainOutcome::Failed => Err(TelemetryError::new(
            "telemetry flush failed: an exporter rejected the drain; records may not have been exported",
        )),
        crate::otel::DrainOutcome::TimedOut => Err(TelemetryError::new(
            "telemetry flush exceeded its deadline; records may not have been exported",
        )),
    }
}

/// Flush and tear down providers, then clear local runtime state.
///
/// `timeout_seconds` bounds the whole drain-and-teardown — the part that can
/// hang on an unreachable collector — and `None` uses the configured deadline.
///
/// There is deliberately no separate pre-drain: each per-signal teardown already
/// runs `force_flush` then `shutdown` under this deadline, so draining first
/// would export every signal twice and could spend the caller's whole budget
/// before the teardown it was meant to bound had started.
pub fn shutdown_telemetry(timeout_seconds: Option<f64>) -> Result<(), TelemetryError> {
    {
        let mut state = crate::_lock::lock(setup_state());
        state.done = false;
    }
    // Nothing is left to serve once shutdown starts.
    crate::prometheus::stop_listener();
    shutdown_otel(timeout_seconds);
    crate::prometheus::set_status(crate::prometheus::Status::ShutDown);
    set_active_config(None);
    crate::sampling::set_logs_follow_trace(false);
    // Flush before releasing it: the host handed us a writer and is entitled to
    // everything written to it, and dropping a buffered writer here would lose
    // whatever it still held. Released because the telemetry runtime that was
    // given the writer is the one being torn down.
    crate::logger::sink::flush_log_output();
    crate::logger::sink::clear_log_output();
    // After the drain: a record still on its way out should not land on a
    // console already returned to the mode the host had.
    crate::logger::windows_console::restore();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testing::acquire_test_state_lock;

    /// The explicit-config arm of `setup_telemetry`, and the validation that
    /// now guards it. Nothing exercised `Some(_)` before, which left both the
    /// match arm and the reject path uncovered.
    #[test]
    fn an_explicit_config_is_installed_and_reported_back() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");

        let cfg = TelemetryConfig {
            service_name: "explicit-setup".to_string(),
            ..Default::default()
        };

        let got = setup_telemetry(Some(cfg)).expect("a valid explicit config should install");

        assert_eq!(got.service_name, "explicit-setup");
        // The runtime snapshot must agree with what was handed in — the whole
        // point of rejecting rather than clamping.
        assert_eq!(
            get_runtime_config()
                .expect("an explicit setup should leave a runtime config")
                .service_name,
            "explicit-setup"
        );

        shutdown_telemetry(None).expect("shutdown should succeed");
    }

    /// An out-of-range rate in an explicit config is rejected outright. Left to
    /// `apply_policies` it would be silently clamped to 1.0 while the snapshot
    /// kept reporting 2.0.
    #[test]
    fn an_invalid_explicit_config_is_rejected_before_install() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");

        let mut cfg = TelemetryConfig::default();
        cfg.sampling.logs_rate = 2.0;

        let err = setup_telemetry(Some(cfg)).expect_err("a rate above one must be rejected");

        assert!(
            err.message.contains("PROVIDE_SAMPLING_LOGS_RATE"),
            "unexpected message: {}",
            err.message
        );
        assert!(
            get_runtime_config().is_none(),
            "a rejected config must not be installed"
        );

        shutdown_telemetry(None).expect("shutdown should succeed");
    }

    #[test]
    fn flush_is_ok_when_nothing_is_installed() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");

        // Nothing installed means nothing to drain — a successful no-op, not
        // an error, so callers can flush unconditionally.
        flush_telemetry(None).expect("flush with no providers should succeed");
    }

    #[test]
    fn flush_leaves_telemetry_set_up_and_repeatable() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        let config = setup_telemetry(None).expect("setup should succeed");

        flush_telemetry(None).expect("first flush should succeed");
        flush_telemetry(None).expect("second flush should succeed");

        // Unlike shutdown, flush must leave the active runtime config in place.
        assert_eq!(
            get_runtime_config().expect("runtime config should survive a flush"),
            config
        );
        shutdown_telemetry(None).expect("shutdown should succeed");
    }

    #[test]
    fn setup_test_round_trip_sets_and_clears_runtime_state() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");

        let config = setup_telemetry(None).expect("setup should succeed");
        assert_eq!(
            get_runtime_config().expect("runtime config should exist"),
            config
        );
        assert!(crate::_lock::lock(setup_state()).done);

        shutdown_telemetry(None).expect("shutdown should succeed");
        assert!(get_runtime_config().is_none());
        assert!(!crate::_lock::lock(setup_state()).done);
    }

    #[test]
    fn setup_test_repeated_setup_returns_existing_runtime_config() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");

        let first = setup_telemetry(None).expect("first setup should succeed");
        let second = setup_telemetry(None).expect("second setup should return existing config");

        assert_eq!(first, second);
        shutdown_telemetry(None).expect("shutdown should succeed");
    }

    #[test]
    fn setup_test_inconsistent_done_state_returns_error() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        set_active_config(None);
        crate::_lock::lock(setup_state()).done = true;

        let err = setup_telemetry(None).expect_err("inconsistent state must fail");
        assert!(
            err.message.contains("inconsistent"),
            "unexpected error: {}",
            err.message
        );

        crate::_lock::lock(setup_state()).done = false;
    }

    #[test]
    fn setup_test_invalid_env_surfaces_parse_error() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        std::env::set_var("PROVIDE_LOG_INCLUDE_TIMESTAMP", "not-a-bool");

        let err = setup_telemetry(None).expect_err("invalid env must fail setup");
        assert!(err.message.contains("PROVIDE_LOG_INCLUDE_TIMESTAMP"));

        std::env::remove_var("PROVIDE_LOG_INCLUDE_TIMESTAMP");
    }

    /// PROVIDE_CONSENT_LEVEL=NONE is read by setup itself, so an operator
    /// opt-out takes effect without any code change in the host.
    #[test]
    fn setup_test_consent_env_is_loaded_at_setup() {
        use crate::consent::{get_consent_level, reset_consent_for_tests, ConsentLevel};

        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        reset_consent_for_tests();
        std::env::set_var(crate::consent::CONSENT_LEVEL_ENV_VAR, "NONE");

        setup_telemetry(None).expect("setup should succeed");
        assert_eq!(get_consent_level(), ConsentLevel::None);

        shutdown_telemetry(None).expect("shutdown should succeed");
        std::env::remove_var(crate::consent::CONSENT_LEVEL_ENV_VAR);
        reset_consent_for_tests();
    }

    /// With the variable unset, setup leaves a programmatically narrowed level
    /// alone -- it must not reset consent to FULL as a side effect.
    #[test]
    fn setup_test_unset_consent_env_leaves_programmatic_level_alone() {
        use crate::consent::{
            get_consent_level, reset_consent_for_tests, set_consent_level, ConsentLevel,
        };

        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        std::env::remove_var(crate::consent::CONSENT_LEVEL_ENV_VAR);
        set_consent_level(ConsentLevel::Minimal);

        setup_telemetry(None).expect("setup should succeed");
        assert_eq!(get_consent_level(), ConsentLevel::Minimal);

        shutdown_telemetry(None).expect("shutdown should succeed");
        reset_consent_for_tests();
    }

    /// Only the first, installing pass reads the variable. A repeated call
    /// returns the existing config and must not clobber a level set in code
    /// after setup.
    #[test]
    fn setup_test_repeated_setup_does_not_reload_consent_from_env() {
        use crate::consent::{
            get_consent_level, reset_consent_for_tests, set_consent_level, ConsentLevel,
        };

        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        reset_consent_for_tests();
        std::env::remove_var(crate::consent::CONSENT_LEVEL_ENV_VAR);

        setup_telemetry(None).expect("first setup should succeed");
        set_consent_level(ConsentLevel::Minimal);
        std::env::set_var(crate::consent::CONSENT_LEVEL_ENV_VAR, "NONE");
        setup_telemetry(None).expect("second setup should return existing config");
        assert_eq!(get_consent_level(), ConsentLevel::Minimal);

        shutdown_telemetry(None).expect("shutdown should succeed");
        std::env::remove_var(crate::consent::CONSENT_LEVEL_ENV_VAR);
        reset_consent_for_tests();
    }

    const CONSOLE: &str =
        "OTEL_METRICS_EXPORTER: console is not supported by provide-telemetry, ignored";
    const FALLBACK: &str = "OTEL_METRICS_EXPORTER: no supported exporter left, using otlp";

    fn exporter_config(value: &str) -> TelemetryConfig {
        TelemetryConfig::from_map(&std::collections::HashMap::from([(
            "OTEL_METRICS_EXPORTER".to_string(),
            value.to_string(),
        )]))
        .expect("an unusable exporter is not a parse error")
    }

    #[test]
    fn each_ignored_exporter_entry_is_one_warning_line() {
        assert!(ignored_exporter_lines(&exporter_config("prometheus")).is_empty());
        assert_eq!(
            ignored_exporter_lines(&exporter_config("console")),
            vec![
                format!(
                    "provide_telemetry: config.metrics_exporter.value_ignored reason={CONSOLE}"
                ),
                format!(
                    "provide_telemetry: config.metrics_exporter.value_ignored reason={FALLBACK}"
                ),
            ]
        );
    }

    #[test]
    fn ignored_exporter_entries_become_setup_error_and_setup_succeeds() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        crate::health::set_setup_error(Some("stale".to_string()));

        let cfg = setup_telemetry(Some(exporter_config("console"))).expect("setup succeeds");
        assert_eq!(cfg.metrics.exporters, vec!["otlp"]);
        let want = Some(format!("{CONSOLE}; {FALLBACK}"));
        assert_eq!(crate::health::get_health_snapshot().setup_error, want);
        // A repeated setup returns early: nothing is logged or recorded again.
        setup_telemetry(Some(exporter_config("prometheus"))).expect("repeat");
        assert_eq!(crate::health::get_health_snapshot().setup_error, want);
        shutdown_telemetry(None).expect("shutdown should succeed");

        // A clean value clears it.
        setup_telemetry(Some(exporter_config("prometheus"))).expect("setup succeeds");
        assert_eq!(crate::health::get_health_snapshot().setup_error, None);
        shutdown_telemetry(None).expect("shutdown should succeed");
    }

    #[test]
    fn strict_config_fails_setup_from_the_environment() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        std::env::set_var("OTEL_METRICS_EXPORTER", "console");
        std::env::set_var("PROVIDE_TELEMETRY_STRICT_CONFIG", "true");

        let err = setup_telemetry(None).expect_err("strict config must fail setup");
        assert_eq!(
            err.message,
            format!("PROVIDE_TELEMETRY_STRICT_CONFIG: {CONSOLE}; {FALLBACK}")
        );

        std::env::remove_var("OTEL_METRICS_EXPORTER");
        std::env::remove_var("PROVIDE_TELEMETRY_STRICT_CONFIG");
    }

    #[cfg(feature = "otel-plain-http")]
    #[test]
    fn setup_test_invalid_otel_endpoint_surfaces_setup_error() {
        let _guard = acquire_test_state_lock();
        shutdown_telemetry(None).expect("pre-test shutdown should succeed");
        std::env::set_var("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT", "ftp://collector:4318");
        std::env::set_var("PROVIDE_EXPORTER_LOGS_FAIL_OPEN", "false");

        let err = setup_telemetry(None).expect_err("invalid OTEL endpoint must fail setup");
        assert!(err.message.contains("scheme"));

        std::env::remove_var("OTEL_EXPORTER_OTLP_LOGS_ENDPOINT");
        std::env::remove_var("PROVIDE_EXPORTER_LOGS_FAIL_OPEN");
    }
}
