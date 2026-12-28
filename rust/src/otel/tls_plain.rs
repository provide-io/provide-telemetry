// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! What `tls.rs` is when the crate is built with `otel-plain-http` and
//! without `otel`: there is no TLS stack, so OTLP goes over plain HTTP only.
//!
//! A configured `OTEL_EXPORTER_OTLP_*CERTIFICATE` or `*CLIENT_KEY` file cannot
//! be honoured. It is reported the way an unreadable file is in `tls.rs`:
//! that signal's exporter is left unbuilt, `otlp.tls_unavailable` is logged and
//! setup reports the problem as `setup_error`. Sending without the configured
//! trust or identity would be worse than not sending.

use std::sync::{Mutex, OnceLock};

use crate::errors::TelemetryError;

/// Never built: this feature set has no client TLS to carry.
#[derive(Clone, Debug)]
pub(super) enum ClientTls {}

static PROBLEMS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

fn problems() -> &'static Mutex<Vec<String>> {
    PROBLEMS.get_or_init(Mutex::default)
}

/// The first TLS variable configured for `signal`, per-signal before shared.
fn configured_variable(signal: &str) -> Option<String> {
    ["CERTIFICATE", "CLIENT_CERTIFICATE", "CLIENT_KEY"]
        .iter()
        .flat_map(|kind| {
            [
                format!("OTEL_EXPORTER_OTLP_{signal}_{kind}"),
                format!("OTEL_EXPORTER_OTLP_{kind}"),
            ]
        })
        .find(|name| std::env::var(name).is_ok_and(|path| !path.trim().is_empty()))
}

/// `Ok(None)` when no TLS file is configured for `signal`; otherwise `Err`
/// naming the variable this build cannot honour.
pub(super) fn client_tls(signal: &str) -> Result<Option<ClientTls>, String> {
    match configured_variable(signal) {
        Some(name) => Err(format!(
            "{name} is set, but this build has no TLS (enable the otel feature)"
        )),
        None => Ok(None),
    }
}

/// Whether `signal`'s OTLP exporter may be built: no TLS file is configured.
pub(super) fn ready(signal: &str) -> bool {
    let Err(problem) = client_tls(signal) else {
        return true;
    };
    eprintln!(
        "provide_telemetry: otlp.tls_unavailable signal={} error={problem}",
        signal.to_ascii_lowercase()
    );
    crate::_lock::lock(problems()).push(problem);
    false
}

/// The problems recorded since the last call, joined with "; ", or `None`; clears them.
pub(crate) fn take_problems() -> Option<String> {
    let mut recorded = crate::_lock::lock(problems());
    let joined = recorded.join("; ");
    recorded.clear();
    (!joined.is_empty()).then_some(joined)
}

/// Never called: there is no `ClientTls` value to call it with.
pub(super) fn http_client(
    tls: &ClientTls,
    _timeout: std::time::Duration,
) -> Result<reqwest::Client, TelemetryError> {
    match *tls {}
}

/// `signal`'s TLS for an exporter build: none, or the error [`client_tls`] gives.
pub(super) fn exporter_tls(signal: &str) -> Result<Option<ClientTls>, TelemetryError> {
    client_tls(signal).map_err(TelemetryError::new)
}

/// An `https` endpoint needs the TLS this build does not have.
pub(super) fn refuse_https(endpoint: &str) -> Result<(), TelemetryError> {
    if endpoint
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        return Err(TelemetryError::new(format!(
            "OTLP endpoint {endpoint:?} needs TLS, but this build has none (enable the otel feature)",
        )));
    }
    Ok(())
}

#[cfg(test)]
#[path = "tls_plain_tests.rs"]
mod tests;
