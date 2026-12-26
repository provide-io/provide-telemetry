// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! prometheus_metrics.observable_groups: one callback run per collection per
//! reader, whatever the callback returns.

use super::*;

use std::sync::Barrier;

use opentelemetry::global;
use opentelemetry_sdk::metrics::{Aggregation, Instrument, SdkMeterProvider, Stream};

use crate::config::TelemetryConfig;
use crate::observable::{observable_group, ObservableGroup, ObservableKind};
use crate::otel::prometheus_reader::PullReader;
use crate::prometheus::render::{Points, ResourceView};
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};

#[mutants::skip] // test helper
fn setup() {
    reset_telemetry_state();
    let mut config = TelemetryConfig::default();
    config.metrics.exporters = vec!["prometheus".to_string()];
    crate::setup_telemetry(Some(config)).expect("setup");
}

#[mutants::skip] // test helper
fn scrape() -> String {
    String::from_utf8(crate::prometheus::render_prometheus(None).unwrap().0).unwrap()
}

#[mutants::skip] // test helper
fn labelled(value: f64, pool: &str) -> Observation {
    Observation::with_attributes(
        value,
        BTreeMap::from([("pool".to_string(), pool.to_string())]),
    )
}

#[mutants::skip] // test helper
fn specs() -> Vec<ObservableSpec> {
    vec![
        ObservableSpec::new("pool.gets", ObservableKind::Counter)
            .with_description("Gets")
            .with_unit("{get}"),
        ObservableSpec::new("pool.size", ObservableKind::Gauge).with_unit("By"),
        ObservableSpec::new("pool.balance", ObservableKind::UpDownCounter),
    ]
}

/// A group whose callback counts its runs and reports the count everywhere.
#[mutants::skip] // test helper
fn counting_group(runs: &Arc<AtomicUsize>) -> ObservableGroup {
    let runs = Arc::clone(runs);
    observable_group(specs(), move || {
        let run = runs.fetch_add(1, Ordering::SeqCst) + 1;
        ["pool.gets", "pool.size", "pool.balance"]
            .map(|name| (name.to_string(), vec![Observation::new(run as f64)]))
            .into()
    })
}

#[test]
fn every_instrument_reports_from_one_run_per_scrape() {
    let _guard = acquire_test_state_lock();
    setup();
    let runs = Arc::new(AtomicUsize::new(0));
    let group = counting_group(&runs);
    assert!(group.registered());
    crate::health::_reset_health_for_tests();

    for run in 1..=3 {
        let text = scrape();
        assert_eq!(runs.load(Ordering::SeqCst), run);
        for line in [
            "# HELP pool_gets_total Gets\n".to_string(),
            "# TYPE pool_gets_total counter\n".to_string(),
            format!("\npool_gets_total {run}\n"),
            "# TYPE pool_size_bytes gauge\n".to_string(),
            format!("\npool_size_bytes {run}\n"),
            "# TYPE pool_balance gauge\n".to_string(),
            format!("\npool_balance {run}\n"),
        ] {
            assert!(text.contains(&line), "{line} not in {text}");
        }
    }
    assert_eq!(crate::health::get_health_snapshot().emitted_metrics, 9);
    PENDING.with_borrow(|pending| assert!(pending.is_empty()));

    group.unregister();
    assert!(!group.registered());
    let text = scrape();
    assert!(!text.contains("\npool_"), "{text}");
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    reset_telemetry_state();
}

#[test]
fn missing_undeclared_and_vanished_series_report_nothing() {
    let _guard = acquire_test_state_lock();
    setup();
    let runs = AtomicUsize::new(0);
    let _group = observable_group(specs(), move || {
        let mut sizes = vec![labelled(1.0, "a")];
        if runs.fetch_add(1, Ordering::SeqCst) == 0 {
            sizes.push(labelled(2.0, "b"));
        }
        BTreeMap::from([
            ("pool.size".to_string(), sizes),
            ("pool.other".to_string(), vec![Observation::new(9.0)]),
        ])
    });
    crate::health::_reset_health_for_tests();
    let text = scrape();
    assert!(text.contains("pool_size_bytes{pool=\"a\"} 1\n"), "{text}");
    assert!(text.contains("pool_size_bytes{pool=\"b\"} 2\n"), "{text}");
    assert!(!text.contains("\npool_gets"), "{text}");
    assert!(!text.contains("pool_other"), "{text}");
    // Undeclared observations are not counted as emitted.
    assert_eq!(crate::health::get_health_snapshot().emitted_metrics, 2);

    let text = scrape();
    assert!(text.contains("pool_size_bytes{pool=\"a\"} 1\n"), "{text}");
    assert!(!text.contains("pool=\"b\""), "{text}");
    reset_telemetry_state();
}

#[test]
fn a_panicking_group_contributes_nothing_and_leaves_the_rest() {
    let _guard = acquire_test_state_lock();
    setup();
    let runs = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&runs);
    let _failing = observable_group(specs(), move || {
        seen.fetch_add(1, Ordering::SeqCst);
        panic!("callback failure")
    });
    let _other = crate::observable::observable_gauge(
        "still.here",
        || vec![Observation::new(1.0)],
        None,
        None,
    );
    let text = scrape();
    assert!(!text.contains("\npool_"), "{text}");
    assert!(text.contains("\nstill_here 1\n"), "{text}");
    // The empty result is shared like any other: one run, one failure.
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    reset_telemetry_state();
}

#[mutants::skip] // test helper
fn bare_group(callback: Callback) -> Group {
    let shared = Shared::new("a,b".to_string());
    shared.registered.store(true, Ordering::SeqCst);
    Group::new(vec!["a".to_string(), "b".to_string()], shared, callback)
}

#[test]
fn an_undeclared_name_warns_once_per_group() {
    let group = bare_group(Box::new(BTreeMap::new));
    assert!(group.note_undeclared("x"));
    assert!(!group.note_undeclared("y"));
    let other = bare_group(Box::new(BTreeMap::new));
    assert!(other.note_undeclared("x"));
    assert_ne!(group.id, other.id);
}

#[test]
fn only_an_undeclared_name_uses_up_the_warning() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    for (name, unused) in [("a", true), ("x", false)] {
        let group = bare_group(Box::new(move || {
            BTreeMap::from([(name.to_string(), vec![Observation::new(1.0)])])
        }));
        group.take(0);
        assert_eq!(group.note_undeclared("y"), unused, "{name}");
        PENDING.with_borrow_mut(HashMap::clear);
    }
}

#[test]
fn readers_on_two_threads_never_share_a_result() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let runs = AtomicUsize::new(0);
    let group = bare_group(Box::new(move || {
        let run = runs.fetch_add(1, Ordering::SeqCst) as f64;
        ["a", "b"]
            .map(|name| (name.to_string(), vec![Observation::new(run)]))
            .into()
    }));
    let barrier = Barrier::new(2);
    let collect = || {
        let a = group.take(0);
        // Both threads are now halfway through their own collection.
        barrier.wait();
        (a, group.take(1))
    };
    let (first, second) = std::thread::scope(|scope| {
        let other = scope.spawn(collect);
        (collect(), other.join().unwrap())
    });
    assert_eq!(first.0, first.1);
    assert_eq!(second.0, second.1);
    assert_ne!(first.0, second.0);

    // An instrument asking again before the others did starts a new collection.
    let run = group.take(0);
    let next = group.take(0);
    assert_ne!(run, next);
    assert_eq!(group.take(1), next);
    PENDING.with_borrow(|pending| assert!(pending.is_empty()));
}

/// The gauge value of `name` in `view`.
#[mutants::skip] // test helper
fn gauge(view: &ResourceView, name: &str) -> Option<f64> {
    let metric = view.scopes[0].metrics.iter().find(|m| m.name == name)?;
    match &metric.points {
        Points::Gauge(points) => points.first().map(|(_, value)| *value),
        other => panic!("not a gauge: {other:?}"),
    }
}

#[test]
fn each_reader_gets_its_own_run_and_a_dropped_instrument_delays_nothing() {
    let _guard = acquire_test_state_lock();
    reset_telemetry_state();
    let (one, two) = (PullReader::new(), PullReader::new());
    let provider = SdkMeterProvider::builder()
        .with_reader(one.clone())
        .with_reader(two.clone())
        // An instrument a view drops never asks for its observations.
        .with_view(|instrument: &Instrument| {
            (instrument.name() == "dropped").then(|| {
                Stream::builder()
                    .with_aggregation(Aggregation::Drop)
                    .build()
                    .expect("valid stream")
            })
        })
        .build();
    global::set_meter_provider(provider.clone());
    super::super::metrics::install_meter_provider_for_tests(provider);

    let runs = AtomicUsize::new(0);
    let _group = observable_group(
        ["x", "dropped", "y"]
            .map(|name| ObservableSpec::new(name, ObservableKind::Gauge))
            .to_vec(),
        move || {
            let run = runs.fetch_add(1, Ordering::SeqCst) as f64;
            ["x", "dropped", "y"]
                .map(|name| (name.to_string(), vec![Observation::new(run)]))
                .into()
        },
    );
    for (run, reader) in [&one, &two, &one].into_iter().enumerate() {
        let view = reader.view();
        assert_eq!(gauge(&view, "x"), Some(run as f64));
        assert_eq!(gauge(&view, "y"), Some(run as f64));
        assert_eq!(gauge(&view, "dropped"), None);
    }
    reset_telemetry_state();
}
