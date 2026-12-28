// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;
use crate::sampling::Signal;

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};
use std::task::Waker;

use crate::backpressure::{set_queue_policy, try_acquire, QueuePolicy};
use crate::cardinality::{register_cardinality_limit, CardinalityLimit};
use crate::classification::{
    register_classification_rule, set_classification_policy, ClassificationPolicy,
    ClassificationRule, DataClass,
};
use crate::consent::{set_consent_level, ConsentLevel};
use crate::context::ContextGuard;
use crate::health::get_health_snapshot;
use crate::pii::{register_pii_rule, PIIMode, PIIRule};
use crate::propagation::{bind_propagation_context, extract_w3c_context};
use crate::sampling::{set_sampling_policy, SamplingPolicy};
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};
use crate::tracer::{get_trace_context, get_tracer, set_trace_context};

const REMOTE_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736"; // pragma: allowlist secret
const REMOTE_SPAN: &str = "00f067aa0ba902b7";

/// Pending on the first poll, ready on the second.
struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _cx: &mut TaskContext<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        Poll::Pending
    }
}

fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    Pin::new(future).poll(&mut TaskContext::from_waker(Waker::noop()))
}

/// The trace id and span id the context API reports right now.
fn current_ids() -> (Option<String>, Option<String>) {
    let context = get_trace_context();
    (context["trace_id"].clone(), context["span_id"].clone())
}

fn ids_of(span: &Span) -> (Option<String>, Option<String>) {
    (
        Some(span.trace_id().to_string()),
        Some(span.span_id().to_string()),
    )
}

fn is_w3c_id(value: &str, length: usize) -> bool {
    value.len() == length
        && value.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'))
        && value.chars().any(|c| c != '0')
}

fn bind_remote_parent() -> crate::propagation::PropagationGuard {
    bind_propagation_context(extract_w3c_context(
        Some(&format!("00-{REMOTE_TRACE}-{REMOTE_SPAN}-01")),
        None,
        None,
    ))
}

fn bind_ids(trace_id: &str, span_id: &str) -> ContextGuard {
    set_trace_context(Some(trace_id.to_string()), Some(span_id.to_string()))
}

fn one_trace_slot() {
    set_queue_policy(QueuePolicy {
        logs_maxsize: 0,
        traces_maxsize: 1,
        metrics_maxsize: 0,
    });
}

fn trace_slot_is_free() -> bool {
    try_acquire(Signal::Traces).is_some()
}

/// A span to set attributes on, outside any future.
fn recording_span() -> ActiveSpan {
    open_span("unit.span").0
}

fn attributes_after(key: &str, value: &str) -> BTreeMap<String, String> {
    let active = recording_span();
    active.span.set_attribute(key, value);
    active.span.attributes()
}

fn one(key: &str, value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(key.to_string(), value.to_string())])
}

#[test]
fn span_test_trace_async_runs_the_callback_inside_a_span() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let before = get_health_snapshot().emitted_traces;

    let mut traced = trace_async("unit.async", |span| async move {
        let inside = (current_ids(), span.is_recording());
        YieldOnce(false).await;
        (span.clone(), inside, current_ids())
    });
    assert_eq!(current_ids(), (None, None), "nothing starts before a poll");
    assert_eq!(get_health_snapshot().emitted_traces, before);

    assert!(poll_once(&mut traced).is_pending());
    assert_eq!(current_ids(), (None, None), "not current between polls");
    let Poll::Ready((span, inside, after_await)) = poll_once(&mut traced) else {
        panic!("second poll must finish");
    };

    assert!(is_w3c_id(span.trace_id(), 32), "{}", span.trace_id());
    assert!(is_w3c_id(span.span_id(), 16), "{}", span.span_id());
    assert_eq!(inside, (ids_of(&span), true));
    assert_eq!(after_await, ids_of(&span));
    assert_eq!(get_health_snapshot().emitted_traces, before + 1);
    assert_eq!(current_ids(), (None, None));
}

#[test]
fn span_test_two_spans_get_different_ids() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let first = recording_span();
    let second = recording_span();

    assert_ne!(first.span.trace_id(), second.span.trace_id());
    assert_ne!(first.span.span_id(), second.span.span_id());
}

#[test]
fn span_test_the_span_is_current_at_every_poll_on_any_thread() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut traced = trace_async("unit.hop", |span| async move {
        let first = (current_ids(), std::thread::current().id());
        YieldOnce(false).await;
        (
            ids_of(&span),
            first,
            (current_ids(), std::thread::current().id()),
        )
    });
    let mut traced = std::thread::spawn(move || {
        assert!(poll_once(&mut traced).is_pending());
        assert_eq!(current_ids(), (None, None));
        traced
    })
    .join()
    .expect("first poll");
    let (ids, first, second) = std::thread::spawn(move || {
        let Poll::Ready(output) = poll_once(&mut traced) else {
            panic!("second poll must finish");
        };
        output
    })
    .join()
    .expect("second poll");

    assert_eq!(first.0, ids);
    assert_eq!(second.0, ids);
    assert_ne!(first.1, second.1, "the two polls ran on different threads");
}

#[test]
fn span_test_the_span_ends_when_the_future_completes() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    one_trace_slot();

    let mut traced = trace_async("unit.done", |span| async move {
        YieldOnce(false).await;
        span
    });
    assert!(poll_once(&mut traced).is_pending());
    assert!(!trace_slot_is_free(), "a live span holds its queue slot");

    let Poll::Ready(span) = poll_once(&mut traced) else {
        panic!("second poll must finish");
    };
    // `traced` is still alive: the end must not wait for its drop.
    assert!(!span.is_recording());
    assert!(trace_slot_is_free());
    drop(traced);
}

#[test]
#[should_panic(expected = "polled after completion")]
fn span_test_polling_after_completion_panics() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut traced = trace_async("unit.done", |_span| async {});
    assert!(poll_once(&mut traced).is_ready());
    let _ = poll_once(&mut traced);
}

#[test]
fn span_test_dropping_mid_await_ends_the_span_and_restores_context() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    one_trace_slot();
    let _ambient = bind_ids("ambient-trace", "ambient-span");
    let ambient = current_ids();

    let seen = Arc::new(Mutex::new(None));
    let handle = Arc::clone(&seen);
    let mut traced = trace_async("unit.cancelled", move |span| async move {
        *crate::_lock::lock(&handle) = Some(span);
        let _held = bind_ids("inner-trace", "inner-span");
        YieldOnce(false).await;
    });
    assert!(poll_once(&mut traced).is_pending());
    let span = crate::_lock::lock(&seen).clone().expect("span handle");
    assert!(span.is_recording());
    assert_eq!(current_ids(), ambient);

    drop(traced);

    assert!(!span.is_recording());
    assert_eq!(span.error(), None, "a cancelled span is not an error");
    assert!(trace_slot_is_free());
    assert_eq!(current_ids(), ambient);
}

#[test]
fn span_test_a_panic_records_an_error_ends_the_span_and_restores_context() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    one_trace_slot();
    let _ambient = bind_ids("ambient-trace", "ambient-span");
    let ambient = current_ids();

    let seen = Arc::new(Mutex::new(None));
    let handle = Arc::clone(&seen);
    let mut traced = trace_async("unit.panics", move |span| async move {
        *crate::_lock::lock(&handle) = Some(span);
        YieldOnce(false).await;
        panic!("boom inside the span");
    });
    assert!(poll_once(&mut traced).is_pending());
    let span = crate::_lock::lock(&seen).clone().expect("span handle");
    assert_eq!(span.error(), None);

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _ = poll_once(&mut traced);
    }));
    assert!(outcome.is_err());
    assert_eq!(span.error().as_deref(), Some("panic"));
    assert_eq!(current_ids(), ambient);

    drop(traced);
    assert!(!span.is_recording());
    assert!(trace_slot_is_free());
    assert_eq!(current_ids(), ambient);
}

#[test]
fn span_test_a_nested_span_stays_in_the_trace_with_its_own_span_id() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut traced = trace_async("unit.outer", |outer| async move {
        let inner = trace_async("unit.inner", |inner| async move {
            YieldOnce(false).await;
            (inner.clone(), current_ids())
        })
        .await;
        (outer, inner, current_ids())
    });
    assert!(poll_once(&mut traced).is_pending());
    let Poll::Ready((outer, (inner, inside_inner), after_inner)) = poll_once(&mut traced) else {
        panic!("second poll must finish");
    };

    assert_eq!(inner.trace_id(), outer.trace_id());
    assert_ne!(inner.span_id(), outer.span_id());
    assert_eq!(inside_inner, ids_of(&inner));
    assert_eq!(
        after_inner,
        ids_of(&outer),
        "the outer span is current again"
    );
}

#[test]
fn span_test_a_bound_remote_parent_keeps_its_trace_id() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _remote = bind_remote_parent();

    let active = recording_span();

    assert_eq!(active.span.trace_id(), REMOTE_TRACE);
    assert_ne!(active.span.span_id(), REMOTE_SPAN);
    assert!(is_w3c_id(active.span.span_id(), 16));
}

#[test]
fn span_test_a_trace_id_that_is_not_a_w3c_id_is_replaced() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ambient = bind_ids("ambient-trace", "ambient-span");

    let active = recording_span();

    assert!(is_w3c_id(active.span.trace_id(), 32));
}

#[test]
fn span_test_sync_trace_goes_through_the_same_lifecycle() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _remote = bind_remote_parent();

    let (outer, inner) = crate::tracer::trace("unit.sync", || {
        (
            current_ids(),
            crate::tracer::trace("unit.sync.inner", current_ids),
        )
    });

    assert_eq!(outer.0.as_deref(), Some(REMOTE_TRACE));
    assert_eq!(inner.0.as_deref(), Some(REMOTE_TRACE));
    assert_ne!(outer.1, inner.1);
    assert_ne!(outer.1.as_deref(), Some(REMOTE_SPAN));
}

fn assert_refused(reason: &str) {
    let before = get_health_snapshot().emitted_traces;
    let _ambient = bind_ids("ambient-trace", "ambient-span");
    let ambient = current_ids();

    let mut traced = trace_async("unit.refused", |span| async move {
        span.set_attribute("kind", "internal");
        span.record_error("boom");
        (span, current_ids())
    });
    let Poll::Ready((span, inside)) = poll_once(&mut traced) else {
        panic!("{reason}: the callback must still run");
    };

    assert!(!span.is_recording(), "{reason}");
    assert_eq!(span.trace_id(), "", "{reason}");
    assert_eq!(span.span_id(), "", "{reason}");
    assert_eq!(span.attributes(), BTreeMap::new(), "{reason}");
    assert_eq!(span.error(), None, "{reason}");
    assert_eq!(inside, ambient, "{reason}: the context is left alone");
    assert_eq!(get_health_snapshot().emitted_traces, before, "{reason}");
}

#[test]
fn span_test_consent_refusal_runs_the_callback_without_a_span() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    set_consent_level(ConsentLevel::None);

    assert_refused("consent");
}

#[test]
fn span_test_sampling_refusal_runs_the_callback_without_a_span() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    set_sampling_policy(
        Signal::Traces,
        SamplingPolicy {
            default_rate: 0.0,
            overrides: BTreeMap::new(),
        },
    )
    .expect("sampling policy should set");

    assert_refused("sampling");
}

#[test]
fn span_test_a_full_queue_runs_the_callback_without_a_span() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    one_trace_slot();
    let _held = try_acquire(Signal::Traces).expect("the one slot");

    assert_refused("backpressure");
}

#[test]
fn span_test_concurrent_tasks_each_see_only_their_own_span() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .build()
        .expect("runtime");
    let spans = runtime.block_on(async {
        let tasks: Vec<_> = (0..8)
            .map(|_| {
                tokio::spawn(trace_async("unit.task", |span| async move {
                    for _ in 0..200 {
                        assert_eq!(current_ids(), ids_of(&span));
                        tokio::task::yield_now().await;
                    }
                    span.span_id().to_string()
                }))
            })
            .collect();
        let mut spans = std::collections::BTreeSet::new();
        for task in tasks {
            spans.insert(task.await.expect("task must only see its own span"));
        }
        spans
    });

    assert_eq!(spans.len(), 8);
}

#[test]
fn span_test_set_attribute_stores_the_attribute() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let active = recording_span();
    active.span.set_attribute("db.system", "postgres");
    active.span.set_attribute("db.rows", "3");
    active.span.set_attribute("db.rows", "4");

    assert_eq!(
        active.span.attributes(),
        BTreeMap::from([
            ("db.rows".to_string(), "4".to_string()),
            ("db.system".to_string(), "postgres".to_string()),
        ])
    );
}

#[test]
fn span_test_attributes_and_errors_are_ignored_after_the_end() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let active = recording_span();
    let span = active.span.clone();
    span.set_attribute("phase", "running");
    drop(active);
    span.set_attribute("phase", "late");
    span.set_attribute("late", "yes");
    span.record_error("late");

    assert_eq!(span.attributes(), one("phase", "running"));
    assert_eq!(span.error(), None);
}

#[test]
fn span_test_attribute_keys_and_values_are_hardened() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    assert_eq!(
        attributes_after("no\nte\x00", "line\x07 one"),
        one("note", "line one")
    );
    assert_eq!(attributes_after("\n\x00", "dropped"), BTreeMap::new());
    // Short words: one unbroken run this long would read as a secret.
    let long = attributes_after("long", &"ab ".repeat(700));
    assert_eq!(long["long"], format!("{}a...", "ab ".repeat(341)));
}

#[test]
fn span_test_attributes_pass_through_the_pii_rules() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    register_pii_rule(PIIRule::new(
        vec!["user.email".to_string()],
        PIIMode::Hash,
        0,
    ));
    register_pii_rule(PIIRule::new(
        vec!["user.address".to_string()],
        PIIMode::Drop,
        0,
    ));

    assert_eq!(
        attributes_after("password", "hunter2"),
        one("password", "***")
    );
    assert_eq!(
        attributes_after("user.address", "1 Main St"),
        BTreeMap::new()
    );
    let hashed = attributes_after("user.email", "a@example.com");
    assert_eq!(hashed["user.email"].len(), 12);
    assert_ne!(hashed["user.email"], "a@example.com");
    let secret = attributes_after(
        "note",
        "key AKIAIOSFODNN7EXAMPLE leaked", // pragma: allowlist secret
    );
    assert!(
        !secret["note"].contains("AKIAIOSFODNN7EXAMPLE"),
        "{secret:?}"
    );
}

#[test]
fn span_test_attributes_pass_through_the_classification_policy() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    register_classification_rule(ClassificationRule::new("patient.*", DataClass::Phi));
    register_classification_rule(ClassificationRule::new("user.*", DataClass::Pii));
    set_classification_policy(ClassificationPolicy::default());

    assert_eq!(attributes_after("patient.name", "Ada"), BTreeMap::new());
    assert_eq!(
        attributes_after("user.name", "Ada"),
        BTreeMap::from([
            ("__user.name__class".to_string(), "PII".to_string()),
            ("user.name".to_string(), "***".to_string()),
        ])
    );
}

#[test]
fn span_test_attributes_pass_through_the_cardinality_limits() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    register_cardinality_limit(
        "tenant",
        CardinalityLimit {
            max_values: 1,
            ttl_seconds: 60.0,
        },
    );

    assert_eq!(attributes_after("tenant", "acme"), one("tenant", "acme"));
    assert_eq!(
        attributes_after("tenant", "globex"),
        one("tenant", "__overflow__")
    );
}

#[test]
fn span_test_a_span_keeps_at_most_the_configured_number_of_attributes() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let active = recording_span();
    for index in 0..64 {
        active
            .span
            .set_attribute(&format!("key{index:02}"), "first");
    }
    active.span.set_attribute("one.too.many", "dropped");
    active.span.set_attribute("key00", "updated");

    let attributes = active.span.attributes();
    assert_eq!(attributes.len(), 64);
    assert!(!attributes.contains_key("one.too.many"));
    assert_eq!(attributes["key00"], "updated");
    assert_eq!(attributes["key63"], "first");
}

#[test]
fn span_test_attribute_room_treats_zero_as_no_limit() {
    let held = one("a", "1");

    assert!(has_room(&held, "b", 0));
    assert!(has_room(&held, "b", 2));
    assert!(!has_room(&held, "b", 1));
    assert!(has_room(&held, "a", 1));
}

#[test]
fn span_test_record_error_keeps_a_hardened_redacted_message() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let active = recording_span();
    assert_eq!(active.span.error(), None);
    active.span.record_error("first\x07 failure");
    assert_eq!(active.span.error().as_deref(), Some("first failure"));

    active.span.record_error("denied for AKIAIOSFODNN7EXAMPLE"); // pragma: allowlist secret
    let message = active.span.error().expect("error");
    assert!(message.starts_with("denied for "), "{message}");
    assert!(!message.contains("AKIAIOSFODNN7EXAMPLE"), "{message}");

    active.span.record_error(&"no ".repeat(700));
    assert_eq!(
        active.span.error(),
        Some(format!("{}n...", "no ".repeat(341)))
    );
}

#[test]
fn span_test_noop_span_attributes_and_errors_follow_the_same_policies() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let span = get_tracer(None).start_span("unit.noop");
    assert_eq!(span.attributes(), BTreeMap::new());
    assert_eq!(span.error(), None);

    span.set_attribute("kind", "internal");
    span.set_attribute("password", "hunter2");
    span.record_error("boom\x07");

    assert_eq!(
        span.attributes(),
        BTreeMap::from([
            ("kind".to_string(), "internal".to_string()),
            ("password".to_string(), "***".to_string()),
        ])
    );
    assert_eq!(span.error().as_deref(), Some("boom"));
}
