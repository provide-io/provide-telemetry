// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The health series in a host's prometheus-client registry match the handler's.

use super::*;

use crate::health::{increment_emitted, set_setup_error};
use crate::prometheus::render::render;
use crate::sampling::Signal;
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};
use prometheus_client::encoding::text::encode;

/// The sample lines as (series, value): the client writes 7.0 where the SDK writes 7.
#[mutants::skip] // test helper
fn series(text: &str) -> Vec<(String, f64)> {
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let (name, value) = line.rsplit_once(' ').expect("series and value");
            (name.to_string(), value.parse().expect("a number"))
        })
        .collect()
}

#[test]
fn the_host_registry_serves_what_the_handler_serves() {
    let _guard = acquire_test_state_lock();
    for prefix in ["", "myapp_"] {
        reset_telemetry_state();
        let mut registry = Registry::default();
        register_health_metrics(&mut registry, prefix);
        // Changes after registration show: each scrape reads a fresh snapshot.
        increment_emitted(Signal::Logs, 7);
        set_setup_error(Some("boom".to_string()));

        let mut host = String::new();
        encode(&mut host, &registry).expect("encode");
        let want: Vec<(String, f64)> = series(&render(&health_families(&get_health_snapshot())))
            .into_iter()
            .map(|(name, value)| (format!("{prefix}{name}"), value))
            .collect();
        assert_eq!(series(&host), want, "{host}");
        assert!(!want.is_empty());
        let emitted = format!("{prefix}provide_telemetry_emitted");
        assert!(want.contains(&(format!("{emitted}_total{{signal=\"logs\"}}"), 7.0)));
        assert!(
            host.contains(&format!("# TYPE {emitted} counter\n")),
            "{host}"
        );
        let state = format!("# TYPE {prefix}provide_telemetry_circuit_state gauge\n");
        assert!(host.contains(&state), "{host}");
    }
    reset_telemetry_state();
}
