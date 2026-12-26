// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Series an observable stops reporting disappear from the next collection.

use super::*;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::config::TelemetryConfig;
use crate::observable::{
    observable_counter, observable_gauge, observable_group, observable_up_down_counter,
    ObservableSpec,
};
use crate::prometheus::render::{HistogramPoint, MetricView, ScopeView};
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};

#[mutants::skip] // test helper
fn attrs(key: &str, value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(key.to_string(), value.to_string())])
}

#[mutants::skip] // test helper
fn scrape() -> String {
    String::from_utf8(crate::prometheus::render_prometheus(None).unwrap().0).unwrap()
}

#[test]
fn a_series_the_callback_stops_reporting_disappears() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mut config = TelemetryConfig::default();
    config.metrics.exporters = vec!["prometheus".to_string()];
    crate::setup_telemetry(Some(config)).expect("setup");

    let both = Arc::new(AtomicBool::new(true));
    let flag = Arc::clone(&both);
    let _gauge = observable_gauge(
        "pool.size",
        move || {
            let mut out = vec![Observation::with_attributes(1.0, attrs("pool", "a"))];
            if flag.load(Ordering::SeqCst) {
                out.push(Observation::with_attributes(2.0, attrs("pool", "b")));
            }
            out
        },
        None,
        None,
    );
    // A second observable under the same name keeps its own series.
    let _twin = observable_counter(
        "pool.size",
        || vec![Observation::with_attributes(5.0, attrs("pool", "c"))],
        None,
        None,
    );
    let text = scrape();
    assert!(text.contains("pool_size{pool=\"a\"} 1\n"), "{text}");
    assert!(text.contains("pool_size{pool=\"b\"} 2\n"), "{text}");

    both.store(false, Ordering::SeqCst);
    let text = scrape();
    assert!(text.contains("pool_size{pool=\"a\"} 1\n"), "{text}");
    assert!(!text.contains("pool=\"b\""), "{text}");

    crate::shutdown_telemetry(None).expect("shutdown");
    assert!(crate::_lock::lock(observed()).is_empty());
    reset_telemetry_state();
}

#[test]
fn only_our_scope_and_value_series_are_filtered() {
    let _guard = acquire_test_state_lock();
    clear_observed();
    record_observed("shared.name", 1, &[Observation::new(1.0)]);
    let histogram = Points::Histogram(vec![HistogramPoint {
        attributes: vec![("k".to_string(), "v".to_string())],
        bounds: Vec::new(),
        bucket_counts: vec![1],
        count: 1,
        sum: 1.0,
    }]);
    let gauge = || Points::Gauge(vec![(vec![("k".to_string(), "v".to_string())], 1.0)]);
    let metric = |points| MetricView {
        name: "shared.name".to_string(),
        unit: String::new(),
        description: String::new(),
        points,
    };
    let mut view = ResourceView {
        attributes: Vec::new(),
        scopes: vec![
            ScopeView {
                name: METER_NAME.to_string(),
                version: None,
                metrics: vec![
                    metric(histogram.clone()),
                    metric(gauge()),
                    MetricView {
                        name: "synchronous.counter".to_string(),
                        ..metric(gauge())
                    },
                ],
            },
            ScopeView {
                name: "host.scope".to_string(),
                version: None,
                metrics: vec![metric(gauge())],
            },
        ],
    };
    retain_observed(&mut view);
    assert_eq!(view.scopes[0].metrics[0].points, histogram);
    assert_eq!(view.scopes[0].metrics[1].points, Points::Gauge(Vec::new()));
    assert_eq!(view.scopes[0].metrics[2].points, gauge());
    assert_eq!(view.scopes[1].metrics[0].points, gauge());
    clear_observed();
}

#[test]
fn attribute_order_does_not_matter() {
    assert_eq!(
        sorted(vec![
            ("b".to_string(), "1".to_string()),
            ("a".to_string(), "2".to_string())
        ]),
        vec![
            ("a".to_string(), "2".to_string()),
            ("b".to_string(), "1".to_string())
        ]
    );
}

#[mutants::skip] // test helper
fn limit(key: &str, max_values: usize) {
    crate::cardinality::register_cardinality_limit(
        key,
        crate::cardinality::CardinalityLimit {
            max_values,
            ttl_seconds: 60.0,
        },
    );
}

#[test]
fn cardinality_limits_apply_to_every_instrument() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mut config = TelemetryConfig::default();
    config.metrics.exporters = vec!["prometheus".to_string()];
    crate::setup_telemetry(Some(config)).expect("setup");
    limit("user", 1);

    let counter = crate::metrics::counter("logins", None, None);
    let gauge = crate::metrics::gauge("seen", None, None);
    let histogram = crate::metrics::histogram("wait", None, None);
    for user in ["a", "b", "c"] {
        counter.add(1.0, Some(attrs("user", user)));
        gauge.set(1.0, Some(attrs("user", user)));
        histogram.record(1.0, Some(attrs("user", user)));
        counter.add(1.0, Some(attrs("free", user)));
    }
    let users = || {
        [("a", 1.0), ("b", 2.0), ("c", 3.0)]
            .map(|(user, value)| Observation::with_attributes(value, attrs("user", user)))
            .to_vec()
    };
    let _total = observable_counter("jobs", users, None, None);
    let _level = observable_gauge("level", users, None, None);
    let _balance = observable_up_down_counter("balance", users, None, None);
    let _group = observable_group(
        vec![
            ObservableSpec::new("group.jobs", ObservableKind::Counter),
            ObservableSpec::new("group.balance", ObservableKind::UpDownCounter),
            ObservableSpec::new("group.level", ObservableKind::Gauge),
        ],
        move || {
            ["group.jobs", "group.balance", "group.level"]
                .map(|name| (name.to_string(), users()))
                .into()
        },
    );

    let text = scrape();
    for line in [
        "logins_total{user=\"a\"} 1\n",
        "logins_total{user=\"__overflow__\"} 2\n",
        "logins_total{free=\"c\"} 1\n",
        "seen{user=\"__overflow__\"} 1\n",
        "wait_count{user=\"__overflow__\"} 2\n",
        // A sum keeps every overflowed observation, a gauge the last.
        "\njobs_total{user=\"a\"} 1\n",
        "\njobs_total{user=\"__overflow__\"} 5\n",
        "\nlevel{user=\"a\"} 1\n",
        "\nlevel{user=\"__overflow__\"} 3\n",
        "\nbalance{user=\"__overflow__\"} 5\n",
        "group_jobs_total{user=\"__overflow__\"} 5\n",
        "group_balance{user=\"__overflow__\"} 5\n",
        "group_level{user=\"__overflow__\"} 3\n",
    ] {
        assert!(text.contains(line), "{line} not in {text}");
    }
    assert!(!text.contains("user=\"b\""), "{text}");
    reset_telemetry_state();
}

#[test]
fn only_a_sums_overflowed_observations_are_added_up() {
    let _guard = acquire_test_state_lock();
    crate::cardinality::clear_cardinality_limits();
    limit("k", 1);
    let observed =
        |value, key: &str, label: &str| Observation::with_attributes(value, attrs(key, label));
    let input = || {
        vec![
            observed(1.0, "k", "a"),
            observed(2.0, "k", "b"),
            observed(3.0, "k", "a"),
            observed(4.0, "k", "c"),
            Observation::new(5.0),
        ]
    };
    let sums = vec![
        observed(1.0, "k", "a"),
        observed(3.0, "k", "a"),
        Observation::with_attributes(5.0, BTreeMap::new()),
        observed(6.0, "k", OVERFLOW_VALUE),
    ];
    assert_eq!(guarded(ObservableKind::Counter, input()), sums);
    assert_eq!(guarded(ObservableKind::UpDownCounter, input()), sums);
    assert_eq!(
        guarded(ObservableKind::Gauge, input()),
        vec![
            observed(1.0, "k", "a"),
            observed(2.0, "k", OVERFLOW_VALUE),
            observed(3.0, "k", "a"),
            observed(4.0, "k", OVERFLOW_VALUE),
            Observation::with_attributes(5.0, BTreeMap::new()),
        ]
    );
    crate::cardinality::clear_cardinality_limits();
}

/// prometheus_metrics.exact_names, for both name sets a scraper can negotiate.
#[test]
fn no_translation_serves_names_as_written() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let mut config = TelemetryConfig::default();
    config.metrics.exporters = vec!["prometheus".to_string()];
    config.metrics.prometheus.translation = "NoTranslation".to_string();
    crate::setup_telemetry(Some(config)).expect("setup");
    crate::metrics::counter("app__jobs", None, Some("s")).add(1.0, None);
    crate::metrics::counter("app_sent_total", None, Some("By")).add(2.0, None);
    crate::metrics::gauge("app_load", None, Some("1")).set(3.0, None);
    crate::metrics::histogram("app__wait", None, Some("ms"))
        .with_boundaries(&[1.0])
        .record(4.0, None);
    let _observed = observable_counter(
        "app__seen",
        || vec![Observation::new(5.0)],
        None,
        Some("By"),
    );

    for accept in [None, Some("text/plain;escaping=allow-utf-8")] {
        let body = crate::prometheus::render_prometheus(accept).unwrap().0;
        let text = String::from_utf8(body).unwrap();
        for line in [
            "# TYPE app__jobs counter\napp__jobs 1\n",
            "# TYPE app_sent_total counter\napp_sent_total 2\n",
            "# TYPE app_load gauge\napp_load 3\n",
            "# TYPE app__seen counter\napp__seen 5\n",
            "# TYPE app__wait histogram\napp__wait_bucket{le=\"1\"} 0\n\
             app__wait_bucket{le=\"+Inf\"} 1\napp__wait_sum 4\napp__wait_count 1\n",
        ] {
            assert!(text.contains(line), "{line} not in {text}");
        }
    }
    reset_telemetry_state();
}
