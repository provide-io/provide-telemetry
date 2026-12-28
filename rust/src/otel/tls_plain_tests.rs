// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;

use crate::testing::acquire_test_state_lock;

const VARIABLES: [&str; 4] = [
    "OTEL_EXPORTER_OTLP_CERTIFICATE",
    "OTEL_EXPORTER_OTLP_CLIENT_CERTIFICATE",
    "OTEL_EXPORTER_OTLP_CLIENT_KEY",
    "OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY",
];

/// Sets one variable for the length of a test and clears all four after.
struct Env;

impl Env {
    fn with(name: &str, value: &str) -> Self {
        Self::clear();
        std::env::set_var(name, value);
        Self
    }

    fn clear() {
        for name in VARIABLES {
            std::env::remove_var(name);
        }
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        Self::clear();
    }
}

#[test]
fn tls_plain_test_nothing_configured_is_ready() {
    let _lock = acquire_test_state_lock();
    Env::clear();
    let _ = take_problems();

    assert!(matches!(client_tls("TRACES"), Ok(None)));
    assert!(matches!(exporter_tls("TRACES"), Ok(None)));
    assert!(ready("TRACES"));
    assert_eq!(take_problems(), None);
}

#[test]
fn tls_plain_test_a_blank_variable_configures_nothing() {
    let _lock = acquire_test_state_lock();
    let _env = Env::with("OTEL_EXPORTER_OTLP_CERTIFICATE", "  ");

    assert!(ready("LOGS"));
}

#[test]
fn tls_plain_test_each_configured_variable_leaves_the_exporter_unbuilt() {
    let _lock = acquire_test_state_lock();
    for name in VARIABLES {
        let _env = Env::with(name, "/etc/otel/file.pem");
        let _ = take_problems();

        let expected =
            format!("{name} is set, but this build has no TLS (enable the otel feature)");
        assert_eq!(client_tls("TRACES").unwrap_err(), expected);
        assert_eq!(exporter_tls("TRACES").unwrap_err().message, expected);
        assert!(!ready("TRACES"));
        assert_eq!(take_problems(), Some(expected));
        assert_eq!(take_problems(), None, "taking the problems clears them");
    }
}

#[test]
fn tls_plain_test_another_signals_variable_does_not_count() {
    let _lock = acquire_test_state_lock();
    let _env = Env::with("OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY", "/etc/otel/key.pem");

    assert!(ready("METRICS"));
    assert!(!ready("TRACES"));
    let _ = take_problems();
}

#[test]
fn tls_plain_test_the_per_signal_variable_is_named_before_the_shared_one() {
    let _lock = acquire_test_state_lock();
    let _env = Env::with("OTEL_EXPORTER_OTLP_CLIENT_KEY", "/etc/otel/key.pem");
    std::env::set_var("OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY", "/etc/otel/own.pem");

    assert!(client_tls("TRACES")
        .unwrap_err()
        .starts_with("OTEL_EXPORTER_OTLP_TRACES_CLIENT_KEY is set"));
}

#[test]
fn tls_plain_test_https_endpoints_are_refused_and_http_ones_are_not() {
    for endpoint in ["https://collector:4318", "HTTPS://collector:4318/v1/traces"] {
        let error = refuse_https(endpoint).unwrap_err();
        assert_eq!(
            error.message,
            format!("OTLP endpoint {endpoint:?} needs TLS, but this build has none (enable the otel feature)")
        );
    }
    for endpoint in ["http://collector:4318", "http://https://x", "https:/", ""] {
        assert!(refuse_https(endpoint).is_ok(), "{endpoint}");
    }
}
