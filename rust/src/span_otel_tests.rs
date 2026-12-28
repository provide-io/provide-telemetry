// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The span lifecycle against a live OpenTelemetry tracer provider.

use super::*;

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Waker;

use opentelemetry::trace::{Status, TraceContextExt};
use opentelemetry::Context as OtelContext;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider, SpanData, SpanProcessor};

use crate::otel::adopt::{adopt_global_providers, AdoptedProviders};
use crate::propagation::{
    bind_propagation_context, extract_w3c_context, outgoing_propagation_context, PropagationGuard,
};
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};
use crate::tracer::{get_trace_context, set_trace_context, trace};

const REMOTE_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736"; // pragma: allowlist secret
const REMOTE_SPAN: &str = "00f067aa0ba902b7";

/// Keeps every span the SDK ends.
#[derive(Clone, Debug, Default)]
struct Ended(Arc<Mutex<Vec<SpanData>>>);

impl SpanProcessor for Ended {
    fn on_start(&self, _span: &mut opentelemetry_sdk::trace::Span, _cx: &OtelContext) {}

    fn on_end(&self, span: SpanData) {
        crate::_lock::lock(&self.0).push(span);
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }

    fn shutdown_with_timeout(&self, _timeout: std::time::Duration) -> OTelSdkResult {
        Ok(())
    }
}

impl Ended {
    fn all(&self) -> Vec<SpanData> {
        crate::_lock::lock(&self.0).clone()
    }

    fn named(&self, name: &str) -> SpanData {
        let matching: Vec<SpanData> = self
            .all()
            .into_iter()
            .filter(|span| span.name == name)
            .collect();
        assert_eq!(matching.len(), 1, "exactly one ended span named {name}");
        matching.into_iter().next().expect("one span")
    }
}

/// A live provider for the length of a test: installed on the OTel global and
/// adopted, so the facade routes spans to it.
struct Live {
    ended: Ended,
    _lock: Option<MutexGuard<'static, ()>>,
}

impl Live {
    fn start() -> Self {
        let lock = acquire_test_state_lock();
        reset_telemetry_state();
        let ended = Ended::default();
        let provider = SdkTracerProvider::builder()
            .with_span_processor(ended.clone())
            .with_sampler(Sampler::ParentBased(Box::new(Sampler::AlwaysOn)))
            .build();
        opentelemetry::global::set_tracer_provider(provider);
        adopt_global_providers(AdoptedProviders {
            traces: true,
            metrics: false,
        });
        Self {
            ended,
            _lock: Some(lock),
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        adopt_global_providers(AdoptedProviders::default());
        opentelemetry::global::set_tracer_provider(SdkTracerProvider::builder().build());
    }
}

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

fn finish<F: Future + Unpin>(mut future: F) -> F::Output {
    loop {
        if let Poll::Ready(output) = poll_once(&mut future) {
            return output;
        }
    }
}

fn bind_remote(flags: &str, tracestate: Option<&str>) -> PropagationGuard {
    bind_propagation_context(extract_w3c_context(
        Some(&format!("00-{REMOTE_TRACE}-{REMOTE_SPAN}-{flags}")),
        tracestate,
        None,
    ))
}

fn trace_id_of(span: &SpanData) -> String {
    span.span_context.trace_id().to_string()
}

fn span_id_of(span: &SpanData) -> String {
    span.span_context.span_id().to_string()
}

fn attributes_of(span: &SpanData) -> BTreeMap<String, String> {
    span.attributes
        .iter()
        .map(|kv| (kv.key.to_string(), kv.value.to_string()))
        .collect()
}

/// The span id OpenTelemetry itself reports as current.
fn otel_current_span_id() -> String {
    OtelContext::current()
        .span()
        .span_context()
        .span_id()
        .to_string()
}

#[test]
fn span_otel_test_an_async_span_is_exported_once_with_the_ids_the_context_reported() {
    let live = Live::start();

    let (handle_ids, reported, otel_ids) = finish(trace_async("unit.async", |span| async move {
        let first = otel_current_span_id();
        YieldOnce(false).await;
        (
            (span.trace_id().to_string(), span.span_id().to_string()),
            get_trace_context(),
            (first, otel_current_span_id()),
        )
    }));

    let exported = live.ended.named("unit.async");
    assert_eq!(live.ended.all().len(), 1);
    assert_eq!(handle_ids, (trace_id_of(&exported), span_id_of(&exported)));
    assert_eq!(reported["trace_id"], Some(trace_id_of(&exported)));
    assert_eq!(reported["span_id"], Some(span_id_of(&exported)));
    assert_eq!(otel_ids, (span_id_of(&exported), span_id_of(&exported)));
    assert_eq!(exported.parent_span_id.to_string(), "0000000000000000");
    assert_eq!(otel_current_span_id(), "0000000000000000");
}

#[test]
fn span_otel_test_nested_async_and_sync_spans_are_children() {
    let live = Live::start();

    finish(trace_async("unit.outer", |_outer| async {
        trace_async("unit.inner", |_inner| async {
            YieldOnce(false).await;
            trace("unit.sync", || ());
        })
        .await;
    }));

    let outer = live.ended.named("unit.outer");
    let inner = live.ended.named("unit.inner");
    let sync = live.ended.named("unit.sync");
    assert_eq!(trace_id_of(&inner), trace_id_of(&outer));
    assert_eq!(inner.parent_span_id, outer.span_context.span_id());
    assert!(!inner.parent_span_is_remote);
    assert_eq!(trace_id_of(&sync), trace_id_of(&outer));
    assert_eq!(sync.parent_span_id, inner.span_context.span_id());
}

#[test]
fn span_otel_test_nested_sync_spans_are_children() {
    let live = Live::start();

    let (outer_ids, inner_ids) = trace("unit.sync.outer", || {
        (
            get_trace_context(),
            trace("unit.sync.inner", get_trace_context),
        )
    });

    let outer = live.ended.named("unit.sync.outer");
    let inner = live.ended.named("unit.sync.inner");
    assert_eq!(trace_id_of(&inner), trace_id_of(&outer));
    assert_eq!(inner.parent_span_id, outer.span_context.span_id());
    assert_eq!(outer_ids["span_id"], Some(span_id_of(&outer)));
    assert_eq!(inner_ids["span_id"], Some(span_id_of(&inner)));
    assert_eq!(get_trace_context()["span_id"], None);
}

#[test]
fn span_otel_test_a_bound_remote_parent_becomes_the_parent() {
    let live = Live::start();
    let _remote = bind_remote("01", Some("vendor=value"));

    finish(trace_async("unit.handler", |_span| async {}));

    let exported = live.ended.named("unit.handler");
    assert_eq!(trace_id_of(&exported), REMOTE_TRACE);
    assert_eq!(exported.parent_span_id.to_string(), REMOTE_SPAN);
    assert!(exported.parent_span_is_remote);
    assert_eq!(exported.span_context.trace_state().header(), "vendor=value");
    assert!(exported.span_context.is_sampled());
}

#[test]
fn span_otel_test_a_remote_parent_that_was_not_sampled_is_not_exported() {
    let live = Live::start();
    let _remote = bind_remote("00", None);

    let (trace_id, outgoing) = finish(trace_async("unit.unsampled", |span| async move {
        (
            span.trace_id().to_string(),
            outgoing_propagation_context().traceparent,
        )
    }));

    assert_eq!(live.ended.all().len(), 0);
    assert_eq!(trace_id, REMOTE_TRACE, "the trace continues all the same");
    let outgoing = outgoing.expect("traceparent");
    assert!(outgoing.ends_with("-00"), "{outgoing}");
}

#[test]
fn span_otel_test_the_outgoing_traceparent_names_the_live_span() {
    let live = Live::start();

    let outgoing = finish(trace_async("unit.client", |_span| async {
        outgoing_propagation_context().traceparent
    }));

    let exported = live.ended.named("unit.client");
    assert_eq!(
        outgoing,
        Some(format!(
            "00-{}-{}-01",
            trace_id_of(&exported),
            span_id_of(&exported)
        ))
    );
}

#[test]
fn span_otel_test_bound_ids_win_over_a_different_active_span() {
    let live = Live::start();

    finish(trace_async("unit.batch", |batch| async move {
        // Same trace, another span: only the span id tells them apart.
        let _item = set_trace_context(
            Some(batch.trace_id().to_string()),
            Some(REMOTE_SPAN.to_string()),
        );
        trace("unit.item", || ());
    }));

    let item = live.ended.named("unit.item");
    assert_eq!(item.parent_span_id.to_string(), REMOTE_SPAN);
    assert!(item.parent_span_is_remote);
}

#[test]
fn span_otel_test_ids_that_are_not_w3c_ids_do_not_become_a_parent() {
    let live = Live::start();
    let _ambient = set_trace_context(
        Some("ambient-trace".to_string()),
        Some(REMOTE_SPAN.to_string()),
    );
    finish(trace_async("unit.bad.trace", |_span| async {}));
    drop(_ambient);
    let _ambient = set_trace_context(
        Some(REMOTE_TRACE.to_string()),
        Some("ambient-span".to_string()),
    );
    finish(trace_async("unit.bad.span", |_span| async {}));

    for name in ["unit.bad.trace", "unit.bad.span"] {
        let exported = live.ended.named(name);
        assert_eq!(exported.parent_span_id.to_string(), "0000000000000000");
        assert_ne!(trace_id_of(&exported), REMOTE_TRACE);
    }
}

#[test]
fn span_otel_test_attributes_reach_the_exported_span_after_the_policies() {
    let live = Live::start();

    finish(trace_async("unit.attributes", |span| async move {
        span.set_attribute("db.system", "postgres");
        span.set_attribute("password", "hunter2");
        span.set_attribute("\n", "dropped");
    }));

    assert_eq!(
        attributes_of(&live.ended.named("unit.attributes")),
        BTreeMap::from([
            ("db.system".to_string(), "postgres".to_string()),
            ("password".to_string(), "***".to_string()),
        ])
    );
}

#[test]
fn span_otel_test_record_error_marks_the_exported_span_failed() {
    let live = Live::start();

    finish(trace_async("unit.fails", |span| async move {
        span.record_error("boom\x07");
    }));
    finish(trace_async("unit.fine", |_span| async {}));

    let failed = live.ended.named("unit.fails");
    assert_eq!(failed.status, Status::error("boom"));
    let events: Vec<_> = failed.events.iter().collect();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name, "exception");
    assert_eq!(events[0].attributes.len(), 1);
    assert_eq!(events[0].attributes[0].key.as_str(), "exception.message");
    assert_eq!(events[0].attributes[0].value.to_string(), "boom");
    assert_eq!(live.ended.named("unit.fine").status, Status::Unset);
}

#[test]
fn span_otel_test_a_dropped_future_ends_its_span_once() {
    let live = Live::start();

    let mut traced = trace_async("unit.cancelled", |_span| async {
        YieldOnce(false).await;
    });
    assert!(poll_once(&mut traced).is_pending());
    assert_eq!(live.ended.all().len(), 0, "still running");
    drop(traced);

    assert_eq!(live.ended.named("unit.cancelled").status, Status::Unset);
}

#[test]
fn span_otel_test_a_panic_ends_the_span_once_as_failed() {
    let live = Live::start();

    let mut traced = trace_async("unit.panics", |_span| async {
        YieldOnce(false).await;
        panic!("boom inside the span");
    });
    assert!(poll_once(&mut traced).is_pending());
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _ = poll_once(&mut traced);
    }));
    assert!(outcome.is_err());
    drop(traced);

    assert_eq!(
        live.ended.named("unit.panics").status,
        Status::error("panic")
    );
    assert_eq!(otel_current_span_id(), "0000000000000000");
}

#[test]
fn span_otel_test_a_span_follows_its_task_across_worker_threads() {
    let live = Live::start();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let tasks: Vec<_> = (0..8)
            .map(|index| {
                tokio::spawn(trace_async("unit.task", move |span| async move {
                    span.set_attribute("index", &index.to_string());
                    for _ in 0..100 {
                        assert_eq!(otel_current_span_id(), span.span_id());
                        tokio::task::yield_now().await;
                    }
                }))
            })
            .collect();
        for task in tasks {
            task.await.expect("task must only see its own span");
        }
    });

    let ended = live.ended.all();
    assert_eq!(ended.len(), 8);
    let indexes: std::collections::BTreeSet<String> = ended
        .iter()
        .map(|span| attributes_of(span)["index"].clone())
        .collect();
    assert_eq!(indexes.len(), 8);
}

#[test]
fn span_otel_test_live_provider_fixture_restores_provider_on_drop() {
    let mut live = Live::start();
    let _lock = live._lock.take().expect("test lock");
    let ended = live.ended.clone();
    drop(live);
    assert_eq!(
        crate::otel::adopt::adopted_global_providers(),
        AdoptedProviders::default()
    );
    use opentelemetry::trace::{Span as _, Tracer as _};
    opentelemetry::global::tracer("cleanup-check")
        .start("after-fixture")
        .end();
    assert!(ended.all().is_empty());
}

#[test]
fn span_otel_test_bound_parent_matches_both_active_ids() {
    let live = Live::start();
    let _remote = bind_remote("01", None);
    let other_trace = "e".repeat(32);
    let batch_id = finish(trace_async("unit.parent-match", |batch| {
        let other = other_trace.clone();
        async move {
            let trace_id = batch.trace_id().to_owned();
            let span_id = batch.span_id().to_owned();
            {
                let _same = set_trace_context(Some(trace_id), Some(span_id.clone()));
                trace("unit.same-parent", || ());
            }
            {
                let _other = set_trace_context(Some(other), Some(span_id.clone()));
                trace("unit.same-span-other-trace", || ());
            }
            span_id
        }
    }));
    let same = live.ended.named("unit.same-parent");
    assert!(!same.parent_span_is_remote);
    assert_eq!(same.parent_span_id.to_string(), batch_id);
    let other = live.ended.named("unit.same-span-other-trace");
    assert!(other.parent_span_is_remote);
    assert_eq!(other.parent_span_id.to_string(), batch_id);
    assert_eq!(trace_id_of(&other), other_trace);
}

#[test]
fn span_otel_test_a_panic_before_future_creation_ends_the_span_once() {
    let live = Live::start();
    let mut traced = trace_async("unit.construction_panics", |_| -> std::future::Ready<()> {
        panic!("before creating a future");
    });

    assert!(catch_unwind(AssertUnwindSafe(|| poll_once(&mut traced))).is_err());
    drop(traced);
    let span = live.ended.named("unit.construction_panics");
    assert_eq!(span.status, Status::error("panic"));
    assert_eq!(otel_current_span_id(), "0000000000000000");
}
