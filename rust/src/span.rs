// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Spans around async work, and the span handle with attributes and errors.
//!
//! [`trace_async`] is the async counterpart of [`trace`](crate::trace). Both
//! go through one lifecycle: consent, sampling and backpressure decide whether
//! there is a span; the span takes its parent from the current context; its
//! ids are current while the work runs; it ends exactly once.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll};

use serde_json::{Map, Value};

use crate::backpressure::{try_acquire, QueueTicket};
use crate::cardinality::guard_in_place;
use crate::consent::should_allow;
use crate::context::{capture_context, CapturedContext, ContextScope};
use crate::harden::{clean_key, harden_value, HardenLimits};
use crate::health::increment_emitted;
use crate::logger::hardening_policy;
use crate::pii::{redact_if_secret, sanitize_payload};
use crate::propagation::is_w3c_id;
use crate::sampling::{should_sample, Signal};

/// What a span holds: attributes that passed the policies, and the last error.
#[derive(Default)]
pub(crate) struct SpanRecord {
    attributes: BTreeMap<String, String>,
    error: Option<String>,
}

/// Whether a span holding `held` may take an attribute under `key`.
/// A key it already holds is an update; `max_attr_count` 0 means no limit.
fn has_room(held: &BTreeMap<String, String>, key: &str, max_attr_count: usize) -> bool {
    max_attr_count == 0 || held.len() < max_attr_count || held.contains_key(key)
}

fn hardened_string(text: &str, limits: HardenLimits) -> String {
    harden_value(&Value::String(text.to_string()), limits, 1)
        .as_str()
        .unwrap_or_default()
        .to_string()
}

impl SpanRecord {
    /// Store one attribute after the policies a log field goes through, in
    /// the same order (hardening, PII rules and secret detection,
    /// classification), then the cardinality limits a metric attribute goes
    /// through. Returns what was stored: nothing when a rule drops the
    /// attribute, an extra `__<key>__class` entry when a class applies.
    pub(crate) fn set_attribute(&mut self, key: &str, value: &str) -> Vec<(String, String)> {
        let (limits, pii_max_depth) = hardening_policy();
        let key = clean_key(key);
        if key.is_empty() {
            return Vec::new();
        }
        let value = Value::String(hardened_string(value, limits));
        let payload = Value::Object(Map::from_iter([(key, value)]));
        let cleaned = sanitize_payload(&payload, true, pii_max_depth);
        let mut governed: BTreeMap<String, String> = cleaned
            .as_object()
            .expect("sanitize_payload preserves object shape")
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
            .collect();
        guard_in_place(governed.iter_mut());

        let mut stored = Vec::new();
        for (key, value) in governed {
            if has_room(&self.attributes, &key, limits.max_attr_count) {
                self.attributes.insert(key.clone(), value.clone());
                stored.push((key, value));
            }
        }
        stored
    }

    /// Store an error message, hardened and with secrets redacted like a log
    /// message. Returns what was stored.
    pub(crate) fn record_error(&mut self, error: &str) -> String {
        let (limits, _) = hardening_policy();
        let hardened = hardened_string(error, limits);
        let message = redact_if_secret(&hardened).unwrap_or(hardened);
        self.error = Some(message.clone());
        message
    }

    pub(crate) fn attributes(&self) -> BTreeMap<String, String> {
        self.attributes.clone()
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error.clone()
    }
}

struct SpanInner {
    trace_id: String,
    span_id: String,
    admitted: bool,
    ended: AtomicBool,
    record: Mutex<SpanRecord>,
    #[cfg(feature = "otel-plain-http")]
    otel: Option<opentelemetry::Context>,
}

/// A handle to the span [`trace_async`] opened.
///
/// Cheap to clone and safe to send to other tasks. Attributes and errors go
/// through the PII rules, secret detection, the classification policy, input
/// hardening and the cardinality limits before they are stored, and reach the
/// OpenTelemetry span when a tracer provider is live.
#[derive(Clone)]
pub struct Span {
    inner: Arc<SpanInner>,
}

impl Span {
    fn new(
        ids: Option<(String, String)>,
        #[cfg(feature = "otel-plain-http")] otel: Option<opentelemetry::Context>,
    ) -> Self {
        let admitted = ids.is_some();
        let (trace_id, span_id) = ids.unwrap_or_default();
        Self {
            inner: Arc::new(SpanInner {
                trace_id,
                span_id,
                admitted,
                ended: AtomicBool::new(false),
                record: Mutex::new(SpanRecord::default()),
                #[cfg(feature = "otel-plain-http")]
                otel,
            }),
        }
    }

    /// The span consent, sampling or backpressure refused: it records nothing.
    fn refused() -> Self {
        Self::new(
            None,
            #[cfg(feature = "otel-plain-http")]
            None,
        )
    }

    /// The trace id, 32 lowercase hex characters. Empty when the span was refused.
    pub fn trace_id(&self) -> &str {
        &self.inner.trace_id
    }

    /// The span id, 16 lowercase hex characters. Empty when the span was refused.
    pub fn span_id(&self) -> &str {
        &self.inner.span_id
    }

    /// False when consent, sampling or backpressure refused the span, and
    /// after it ended. Attributes and errors are then ignored.
    pub fn is_recording(&self) -> bool {
        self.inner.admitted && !self.inner.ended.load(Ordering::Acquire)
    }

    /// Set an attribute. A later value for the same key replaces the earlier one.
    pub fn set_attribute(&self, key: &str, value: &str) {
        if !self.is_recording() {
            return;
        }
        let stored = crate::_lock::lock(&self.inner.record).set_attribute(key, value);
        #[cfg(feature = "otel-plain-http")]
        if let Some(otel) = &self.inner.otel {
            crate::otel::traces::set_span_attributes(otel, stored);
        }
        #[cfg(not(feature = "otel-plain-http"))]
        let _ = stored;
    }

    /// Record an error and mark the span as failed.
    pub fn record_error(&self, error: &str) {
        if !self.is_recording() {
            return;
        }
        let message = crate::_lock::lock(&self.inner.record).record_error(error);
        #[cfg(feature = "otel-plain-http")]
        if let Some(otel) = &self.inner.otel {
            crate::otel::traces::record_span_error(otel, message);
        }
        #[cfg(not(feature = "otel-plain-http"))]
        let _ = message;
    }

    /// The attributes the span holds, as stored after the policies.
    pub fn attributes(&self) -> BTreeMap<String, String> {
        crate::_lock::lock(&self.inner.record).attributes()
    }

    /// The last recorded error, as stored after the policies.
    pub fn error(&self) -> Option<String> {
        crate::_lock::lock(&self.inner.record).error()
    }

    fn end(&self) {
        self.inner.ended.store(true, Ordering::Release);
        #[cfg(feature = "otel-plain-http")]
        if let Some(otel) = &self.inner.otel {
            crate::otel::traces::end_span(otel);
        }
    }
}

/// A span and its backpressure slot. Dropping it ends the span and frees the slot.
pub(crate) struct ActiveSpan {
    pub(crate) span: Span,
    _ticket: Option<QueueTicket>,
}

impl Drop for ActiveSpan {
    fn drop(&mut self) {
        self.span.end();
    }
}

/// Consent, then sampling, then backpressure. With a live tracer provider its
/// sampler is the only sampling authority, so the facade does not sample too.
fn admit(name: &str, provider_live: bool) -> Option<QueueTicket> {
    if !should_allow("traces", None) {
        return None;
    }
    if !provider_live && !should_sample(Signal::Traces, Some(name)).unwrap_or(true) {
        return None;
    }
    try_acquire(Signal::Traces)
}

fn random_span_id() -> String {
    format!("{:016x}", rand::random::<u64>().max(1))
}

fn random_trace_id() -> String {
    format!("{:032x}", rand::random::<u128>().max(1))
}

/// Start a span under the current context. Returns the span and the context
/// its work runs in: the current one, with the span's ids when it was admitted.
pub(crate) fn open_span(name: &str) -> (ActiveSpan, CapturedContext) {
    let context = capture_context();
    #[cfg(feature = "otel-plain-http")]
    let provider_live = crate::otel::traces_provider_effective();
    #[cfg(not(feature = "otel-plain-http"))]
    let provider_live = false;

    let Some(ticket) = admit(name, provider_live) else {
        let active = ActiveSpan {
            span: Span::refused(),
            _ticket: None,
        };
        return (active, context);
    };
    increment_emitted(Signal::Traces, 1);

    #[cfg(feature = "otel-plain-http")]
    if provider_live {
        let started = crate::otel::traces::start_span_under(name, context.snapshot());
        let ids = (started.trace_id, started.span_id);
        let active = ActiveSpan {
            span: Span::new(Some(ids.clone()), Some(started.context.clone())),
            _ticket: Some(ticket),
        };
        let context = context
            .with_trace_ids(ids.0, ids.1)
            .with_otel_context(started.context);
        return (active, context);
    }

    // No exporter: keep a trace id that can be propagated, so a bound remote
    // parent and an enclosing span stay one trace, and make a new span id.
    let trace_id = context
        .snapshot()
        .trace_id
        .clone()
        .filter(|id| is_w3c_id(id, 32))
        .unwrap_or_else(random_trace_id);
    let span_id = random_span_id();
    let active = ActiveSpan {
        span: Span::new(
            Some((trace_id.clone(), span_id.clone())),
            #[cfg(feature = "otel-plain-http")]
            None,
        ),
        _ticket: Some(ticket),
    };
    (active, context.with_trace_ids(trace_id, span_id))
}

/// Records an error on the span when the poll it guards unwinds.
struct PanicWatch<'a>(&'a Span);

impl Drop for PanicWatch<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.record_error("panic");
        }
    }
}

enum TraceState<F, Fut> {
    Idle(F),
    Running {
        // Dropped first, inside the span's context; then the span ends.
        scope: ContextScope<Fut>,
        active: ActiveSpan,
    },
    Done,
}

/// The future [`trace_async`] returns.
pub struct TraceFuture<F, Fut> {
    name: String,
    state: TraceState<F, Fut>,
}

// The callback is only ever moved out and called, and the future it returns is
// boxed, so nothing in here is pinned in place.
impl<F, Fut> Unpin for TraceFuture<F, Fut> {}

impl<F, Fut> Future for TraceFuture<F, Fut>
where
    F: FnOnce(Span) -> Fut,
    Fut: Future,
{
    type Output = Fut::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Fut::Output> {
        let this = &mut *self;
        this.state = match std::mem::replace(&mut this.state, TraceState::Done) {
            TraceState::Idle(callback) => {
                let (active, context) = open_span(&this.name);
                let span = active.span.clone();
                TraceState::Running {
                    scope: context.scope_with(move || callback(span)),
                    active,
                }
            }
            started => started,
        };
        let TraceState::Running { scope, active } = &mut this.state else {
            panic!("TraceFuture polled after completion");
        };
        let output = {
            let _watch = PanicWatch(&active.span);
            Pin::new(scope).poll(cx)
        };
        if output.is_ready() {
            this.state = TraceState::Done;
        }
        output
    }
}

/// Run async work inside a span.
///
/// The span starts when the returned future is first polled, as a child of
/// whatever is current then: an enclosing span, or a remote parent bound with
/// [`bind_propagation_context`](crate::bind_propagation_context). Its ids are
/// what [`get_trace_context`](crate::get_trace_context) reports during every
/// poll, on whichever thread polls, and only then. It ends once: when the
/// future completes, when it is dropped before completing, or when it panics
/// (which also records an error).
///
/// With the `otel` feature and a live tracer provider the span is an
/// OpenTelemetry span. Without one it has generated ids and keeps a bound W3C
/// trace id. When consent, sampling or backpressure refuses the span the work
/// still runs, and the handle ignores what it is given.
///
/// ```
/// use provide_telemetry::{get_trace_context, trace_async};
///
/// # let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
/// # runtime.block_on(async {
/// let rows = trace_async("db.query", |span| async move {
///     span.set_attribute("db.system", "postgres");
///     assert_eq!(
///         get_trace_context()["span_id"].as_deref(),
///         Some(span.span_id())
///     );
///     tokio::task::yield_now().await;
///     if let Err(error) = "3".parse::<u32>() {
///         span.record_error(&error.to_string());
///     }
///     3
/// })
/// .await;
/// assert_eq!(rows, 3);
/// # });
/// ```
///
/// To carry the current span into a new task, capture the context:
/// `tokio::spawn(capture_context().scope(trace_async("job", |_| work())))`.
pub fn trace_async<F, Fut>(name: &str, callback: F) -> TraceFuture<F, Fut>
where
    F: FnOnce(Span) -> Fut,
    Fut: Future,
{
    TraceFuture {
        name: name.to_string(),
        state: TraceState::Idle(callback),
    }
}

#[cfg(test)]
#[path = "span_tests.rs"]
mod tests;

#[cfg(all(test, feature = "otel-plain-http"))]
#[path = "span_otel_tests.rs"]
mod otel_tests;
