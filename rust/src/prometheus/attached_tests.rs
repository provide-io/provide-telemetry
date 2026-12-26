// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! prometheus_metrics.attached_registries, through the handler.

use super::*;

use std::sync::atomic::{AtomicU8, Ordering};

use crate::prometheus::render::{MetricView, Points, RenderOptions, ResourceView, ScopeView};
use crate::prometheus::{mark_ready, metrics_handler, note_duplicate, set_status, Status};
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};
use prometheus_client::collector::Collector;
use prometheus_client::encoding::DescriptorEncoder;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::gauge::Gauge;

/// A registry with one gauge per name, each at `value`.
#[mutants::skip] // test helper
fn registry(names: &[&str], value: i64) -> Arc<Registry> {
    let mut registry = Registry::default();
    for name in names {
        let gauge = Gauge::<i64>::default();
        gauge.set(value);
        registry.register(*name, "", gauge);
    }
    Arc::new(registry)
}

#[mutants::skip] // test helper
fn get() -> (u16, String) {
    let response = metrics_handler("GET", None);
    (response.status, String::from_utf8(response.body).unwrap())
}

/// The sample lines that are not the SDK's health series.
#[mutants::skip] // test helper
fn samples(body: &str) -> Vec<&str> {
    body.lines()
        .filter(|line| !line.starts_with('#') && !line.starts_with("provide_telemetry_"))
        .collect()
}

#[mutants::skip] // test helper
fn serve_one_sdk_gauge(name: &'static str, runtime: bool) {
    mark_ready(
        Arc::new(move || ResourceView {
            attributes: Vec::new(),
            scopes: vec![ScopeView {
                name: "s".to_string(),
                version: None,
                metrics: vec![MetricView {
                    name: name.to_string(),
                    unit: String::new(),
                    description: String::new(),
                    points: Points::Gauge(vec![(Vec::new(), 1.0)]),
                }],
            }],
        }),
        RenderOptions {
            strategy: "NoTranslation".to_string(),
            scope_labels: false,
            target_info: false,
            runtime,
        },
    );
}

#[test]
fn an_attached_registry_is_served_whatever_the_sdk_status() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mut host = Registry::default();
    let jobs: Counter = Counter::default();
    host.register("jobs", "Jobs", jobs.clone());
    let host = Arc::new(host);
    attach_prometheus_registry(Arc::clone(&host));
    attach_prometheus_registry(Arc::clone(&host));

    for status in [Status::NotSetUp, Status::ShutDown, Status::SetupFailed] {
        set_status(status);
        jobs.inc();
        let served = format!(
            "# HELP jobs_total Jobs.\n# TYPE jobs_total counter\njobs_total {}\n",
            jobs.get()
        );
        assert_eq!(get(), (200, served));
    }

    // Attached twice, it is still read once.
    assert!(note_duplicate("jobs_total"));

    // Shutdown does not detach.
    crate::setup_telemetry(None).expect("setup");
    crate::shutdown_telemetry(None).expect("shutdown");
    assert_eq!(get().0, 200);

    // Another registry is not this one, even with the same metrics.
    detach_prometheus_registry(&registry(&["other"], 1));
    assert_eq!(get().0, 200);
    detach_prometheus_registry(&host);
    detach_prometheus_registry(&host);
    assert_eq!(get().0, 503);
    reset_telemetry_state();
}

#[test]
fn registries_follow_the_sdk_in_order_without_duplicates() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    serve_one_sdk_gauge("shared", false);
    attach_prometheus_registry(registry(&["b", "shared"], 2));
    attach_prometheus_registry(registry(&["a", "b", "provide_telemetry_setup_error"], 3));

    let (status, body) = get();
    assert_eq!(status, 200);
    assert_eq!(samples(&body), vec!["shared 1", "b 2", "a 3"], "{body}");
    assert!(body.contains("provide_telemetry_setup_error 0\n"), "{body}");
    let health = body.find("provide_telemetry_emitted_total").unwrap();
    assert!(health < body.find("\nb 2\n").unwrap(), "{body}");

    // The scrape already warned about these, and the reset forgets that.
    assert!(!note_duplicate("shared"));
    assert!(!note_duplicate("b"));
    assert!(note_duplicate("a"));
    assert!(!note_duplicate("a"));
    reset_telemetry_state();
    assert!(note_duplicate("a"));
    assert_eq!(get().0, 503);
    reset_telemetry_state();
}

#[cfg(target_os = "linux")]
#[test]
fn the_runtime_series_come_between_the_sdk_and_the_registries() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    serve_one_sdk_gauge("process_max_fds", true);
    attach_prometheus_registry(registry(&["process_open_fds", "last"], -5));
    let (_, body) = get();
    let names: Vec<&str> = samples(&body)
        .iter()
        .map(|line| line.split(' ').next().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "process_max_fds",
            "process_cpu_seconds_total",
            "process_start_time_seconds",
            "process_resident_memory_bytes",
            "process_virtual_memory_bytes",
            "process_open_fds",
            "last",
        ]
    );
    assert!(!body.contains("process_open_fds -5"), "{body}");
    reset_telemetry_state();
}

/// Fails to encode, or panics, or neither, as told.
#[derive(Debug)]
struct Unreliable(Arc<AtomicU8>);

impl Collector for Unreliable {
    fn encode(&self, _encoder: DescriptorEncoder) -> Result<(), std::fmt::Error> {
        match self.0.load(Ordering::SeqCst) {
            0 => Ok(()),
            1 => Err(std::fmt::Error),
            _ => panic!("collector failure"),
        }
    }
}

#[test]
fn a_failing_registry_is_left_out_and_the_rest_served() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mode = Arc::new(AtomicU8::new(0));
    let mut failing = Registry::default();
    let gauge = Gauge::<i64>::default();
    failing.register("flaky", "", gauge);
    failing.register_collector(Box::new(Unreliable(Arc::clone(&mode))));
    let failing = Arc::new(failing);
    attach_prometheus_registry(Arc::clone(&failing));
    attach_prometheus_registry(registry(&["steady"], 1));
    for (how, expected) in [
        (0, vec!["flaky 0", "steady 1"]),
        (1, vec!["steady 1"]),
        (2, vec!["steady 1"]),
        (0, vec!["flaky 0", "steady 1"]),
    ] {
        mode.store(how, Ordering::SeqCst);
        let (status, body) = get();
        assert_eq!(status, 200);
        assert_eq!(samples(&body), expected, "{body}");
    }
    assert!(!note_failure(&failing));

    // One warning per registry, and none for one that is not attached.
    let fresh = registry(&["fresh"], 1);
    assert!(!note_failure(&fresh));
    attach_prometheus_registry(Arc::clone(&fresh));
    assert!(note_failure(&fresh));
    assert!(!note_failure(&fresh));
    reset_telemetry_state();
}

#[test]
fn names_outside_the_text_format_are_escaped_without_utf8() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mut host = Registry::with_labels(
        [
            ("a.b".into(), "x.y".into()),
            ("c:d".into(), "1".into()),
            ("0e".into(), "2".into()),
        ]
        .into_iter(),
    );
    host.register("7.job:z_9", "", Gauge::<i64>::default());
    attach_prometheus_registry(Arc::new(host));
    let (status, body) = get();
    assert_eq!(status, 200);
    assert_eq!(samples(&body), [r#"__job:z_9{a_b="x.y",c_d="1",_e="2"} 0"#]);
    let utf8 = metrics_handler("GET", Some("text/plain;version=1.0.0;escaping=allow-utf-8"));
    let body = String::from_utf8(utf8.body).unwrap();
    assert_eq!(
        samples(&body),
        [r#"{"7.job:z_9","a.b"="x.y","c:d"="1","0e"="2"} 0"#]
    );
    reset_telemetry_state();
}
