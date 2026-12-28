// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::context::{set_trace_context_internal, trace_snapshot, ContextGuard};
use crate::span::{open_span, SpanRecord};

/// The span [`Tracer::start_span`] returns: generated ids, current until it
/// is dropped, never exported.
pub struct NoopSpan {
    trace_id: String,
    span_id: String,
    record: Mutex<SpanRecord>,
    guard: Option<ContextGuard>,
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
        let trace_id = next_hex(32);
        let span_id = next_hex(16);
        let guard = set_trace_context(Some(trace_id.clone()), Some(span_id.clone()));
        NoopSpan {
            trace_id,
            span_id,
            record: Mutex::new(SpanRecord::default()),
            guard: Some(guard),
        }
    }
}

static TRACE_COUNTER: AtomicU64 = AtomicU64::new(1);

fn next_hex(len: usize) -> String {
    let seed = TRACE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut value = format!("{seed:016x}");
    // Iterate over the finite set of missing 16-character chunks. Keeping the
    // bound independent of the growing output prevents a faulty boundary
    // predicate from turning trace-ID generation into an unbounded loop.
    for _ in (16..len).step_by(16) {
        let snapshot = TRACE_COUNTER.fetch_add(1, Ordering::Relaxed);
        value.push_str(&format!("{snapshot:016x}"));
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

/// Run `callback` inside a span.
///
/// The span is a child of whatever is current: an enclosing span, or a remote
/// parent bound with [`bind_propagation_context`](crate::bind_propagation_context).
/// For async work use [`trace_async`](crate::trace_async).
pub fn trace<T, F>(name: &str, callback: F) -> T
where
    F: FnOnce() -> T,
{
    let (_active, context) = open_span(name);
    context.run(callback)
}

impl NoopSpan {
    pub fn trace_id(&self) -> &str {
        &self.trace_id
    }

    pub fn span_id(&self) -> &str {
        &self.span_id
    }

    /// Set an attribute, subject to the same policies as
    /// [`Span::set_attribute`](crate::Span::set_attribute).
    pub fn set_attribute(&self, key: &str, value: &str) {
        crate::_lock::lock(&self.record).set_attribute(key, value);
    }

    /// Record an error, subject to the same policies as
    /// [`Span::record_error`](crate::Span::record_error).
    pub fn record_error(&self, error: &str) {
        crate::_lock::lock(&self.record).record_error(error);
    }

    /// The attributes the span holds, as stored after the policies.
    pub fn attributes(&self) -> BTreeMap<String, String> {
        crate::_lock::lock(&self.record).attributes()
    }

    /// The last recorded error, as stored after the policies.
    pub fn error(&self) -> Option<String> {
        crate::_lock::lock(&self.record).error()
    }
}

impl Drop for NoopSpan {
    #[cfg_attr(test, mutants::skip)] // Equivalent: Option<ContextGuard> field drops automatically with identical effect.
    fn drop(&mut self) {
        drop(self.guard.take());
    }
}

#[cfg(test)]
#[path = "tracer_tests.rs"]
mod tests;
