// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Mutex;

use crate::backpressure::{try_acquire, QueueTicket};
use crate::consent::should_allow;
use crate::context::{
    current_bindings, replace_snapshot, set_trace_context_internal, trace_snapshot, Bindings,
    ContextGuard, Scope,
};
use crate::health::increment_emitted;
use crate::sampling::{should_sample, Signal};

pub struct NoopSpan {
    trace_id: String,
    span_id: String,
    _guard: ContextGuard,
    record: Mutex<crate::span::SpanRecord>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpanKind {
    #[default]
    Internal,
    Server,
    Client,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpanOptions {
    pub kind: SpanKind,
    pub attributes: BTreeMap<String, serde_json::Value>,
    /// W3C traceparents to link at span creation. Invalid links are ignored.
    pub links: Vec<String>,
}

pub(crate) struct ActiveTrace {
    pub scope: Scope,
    // The owned queue permit releases automatically on completion or cancellation.
    pub(crate) ticket: Option<QueueTicket>,
    #[cfg(feature = "otel-plain-http")]
    pub owns_span: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tracer {
    name: String,
}

pub static tracer: std::sync::LazyLock<Tracer> = std::sync::LazyLock::new(|| Tracer::new(None));

impl Tracer {
    pub fn new(name: Option<&str>) -> Self {
        Self {
            name: name.unwrap_or("provide.telemetry").to_string(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn start_span(&self, _name: &str) -> NoopSpan {
        let mut bindings = current_bindings();
        let (trace_id, span_id) = fallback_ids(&mut bindings);
        NoopSpan {
            trace_id,
            span_id,
            _guard: replace_snapshot(bindings),
            record: Mutex::default(),
        }
    }
}

fn fallback_ids(bindings: &mut Bindings) -> (String, String) {
    let trace_id = bindings
        .snapshot
        .trace_id
        .take()
        .filter(|id| crate::propagation::valid_id(id, 32))
        .unwrap_or_else(|| next_hex(32));
    let span_id = next_hex(16);
    bindings.snapshot.trace_id = Some(trace_id.clone());
    bindings.snapshot.span_id = Some(span_id.clone());
    bindings.local = true;
    (trace_id, span_id)
}

// IDs can now cross service boundaries. Independent processes must not
// generate identical IDs by starting a counter at the same initial value.
fn next_hex(len: usize) -> String {
    let mut value = String::with_capacity(len);
    for _ in (0..len).step_by(32) {
        value.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    value.truncate(len);
    value
}

pub fn get_tracer(name: Option<&str>) -> Tracer {
    Tracer::new(name)
}

pub fn set_trace_context(trace_id: Option<String>, span_id: Option<String>) -> ContextGuard {
    set_trace_context_internal(trace_id, span_id)
}

pub fn get_trace_context() -> BTreeMap<String, Option<String>> {
    let snapshot = trace_snapshot();
    BTreeMap::from([
        ("trace_id".to_string(), snapshot.trace_id),
        ("span_id".to_string(), snapshot.span_id),
    ])
}

impl ActiveTrace {
    pub fn passthrough(bindings: Bindings) -> Self {
        Self {
            scope: Scope::new(bindings),
            ticket: None,
            #[cfg(feature = "otel-plain-http")]
            owns_span: false,
        }
    }

    pub fn start(name: &str, options: SpanOptions, mut bindings: Bindings) -> Self {
        // A host-adopted SDK is just as authoritative as an installed one.
        // Sampling a second time here would override ParentBased decisions.
        #[cfg(feature = "otel-plain-http")]
        let live = crate::otel::traces_provider_effective();
        #[cfg(not(feature = "otel-plain-http"))]
        let live = false;
        if !should_allow("traces", None)
            || (!live && !should_sample(Signal::Traces, Some(name)).unwrap_or(true))
        {
            return Self::passthrough(bindings);
        }
        let Some(ticket) = try_acquire(Signal::Traces) else {
            return Self::passthrough(bindings);
        };
        increment_emitted(Signal::Traces, 1);

        #[cfg(feature = "otel-plain-http")]
        if live {
            use opentelemetry::trace::TraceContextExt;
            let cx = crate::otel::traces::start_span(name, options, &bindings);
            let span = cx.span();
            let sc = span.span_context();
            bindings.snapshot.trace_id = Some(sc.trace_id().to_string());
            bindings.snapshot.span_id = Some(sc.span_id().to_string());
            bindings.local = true;
            let mut scope = Scope::new(bindings);
            scope.otel = cx;
            return Self {
                scope,
                ticket: Some(ticket),
                owns_span: true,
            };
        }
        #[cfg(not(feature = "otel-plain-http"))]
        let _ = options;
        fallback_ids(&mut bindings);
        Self {
            scope: Scope::new(bindings),
            ticket: Some(ticket),
            #[cfg(feature = "otel-plain-http")]
            owns_span: false,
        }
    }
}

#[cfg(feature = "otel-plain-http")]
impl Drop for ActiveTrace {
    fn drop(&mut self) {
        use opentelemetry::trace::TraceContextExt;
        if self.owns_span {
            self.scope.otel.span().end();
        }
    }
}

pub fn trace<T, F>(name: &str, callback: F) -> T
where
    F: FnOnce() -> T,
{
    trace_with(name, SpanOptions::default(), callback)
}

/// Run a synchronous callback in a span, or directly when admission is refused.
pub fn trace_with<T>(name: &str, options: SpanOptions, callback: impl FnOnce() -> T) -> T {
    ActiveTrace::start(name, options, current_bindings())
        .scope
        .enter(callback)
}

/// Attach context only while polling the supplied future, even when several
/// futures share a task. Dropping the future ends the span and releases its ticket.
pub async fn trace_future<F: Future>(name: &str, options: SpanOptions, future: F) -> F::Output {
    let active = ActiveTrace::start(name, options, current_bindings());
    active.scope.run(future).await
}

impl NoopSpan {
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn span_id(&self) -> &str {
        &self.span_id
    }

    pub fn set_attribute(&self, key: &str, value: &str) {
        crate::_lock::lock(&self.record).set_attribute(key, value);
    }

    pub fn record_error(&self, error: &str) {
        crate::_lock::lock(&self.record).record_error(error);
    }

    pub fn attributes(&self) -> BTreeMap<String, String> {
        crate::_lock::lock(&self.record).attributes()
    }

    pub fn error(&self) -> Option<String> {
        crate::_lock::lock(&self.record).error()
    }
}

#[cfg(test)]
#[path = "tracer_tests.rs"]
mod tests;
