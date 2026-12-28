// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::task::{Context as TaskContext, Poll};

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextSnapshot {
    pub fields: BTreeMap<String, Value>,
    pub session_id: Option<String>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
enum ContextScopeKey {
    Task(tokio::task::Id),
    #[default]
    Thread,
}

#[derive(Default)]
pub struct ContextGuard {
    key: ContextScopeKey,
    previous: ContextSnapshot,
    epoch: u64,
}

thread_local! {
    static THREAD_CONTEXT: RefCell<ContextSnapshot> = RefCell::new(ContextSnapshot::default());
    // How many scopes are entered on this thread. While one is, its context
    // is in THREAD_CONTEXT: a poll does not change threads, so the thread's
    // slot is exact and the shared task table and its lock are not needed.
    static ENTERED_SCOPES: Cell<usize> = const { Cell::new(0) };
}

static TASK_CONTEXTS: OnceLock<Mutex<HashMap<tokio::task::Id, ContextSnapshot>>> = OnceLock::new();
static CONTEXT_EPOCH: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only swap in Mutex::default().
fn empty_task_contexts_mutex() -> Mutex<HashMap<tokio::task::Id, ContextSnapshot>> {
    Mutex::new(HashMap::new())
}

#[cfg_attr(test, mutants::skip)] // cargo-mutants synthesizes tokio::task::Id::default(), which cannot compile.
fn task_contexts() -> &'static Mutex<HashMap<tokio::task::Id, ContextSnapshot>> {
    TASK_CONTEXTS.get_or_init(empty_task_contexts_mutex)
}

fn current_scope_key() -> ContextScopeKey {
    if ENTERED_SCOPES.get() > 0 {
        return ContextScopeKey::Thread;
    }
    tokio::task::try_id()
        .map(ContextScopeKey::Task)
        .unwrap_or(ContextScopeKey::Thread)
}

fn current_snapshot() -> ContextSnapshot {
    match current_scope_key() {
        ContextScopeKey::Task(task_id) => crate::_lock::lock(task_contexts())
            .get(&task_id)
            .cloned()
            .unwrap_or_default(),
        ContextScopeKey::Thread => THREAD_CONTEXT.with(|ctx| ctx.borrow().clone()),
    }
}

fn set_snapshot_for_key(key: ContextScopeKey, snapshot: ContextSnapshot) {
    match key {
        ContextScopeKey::Task(task_id) => {
            let mut map = crate::_lock::lock(task_contexts());
            if snapshot == ContextSnapshot::default() {
                // Remove the entry when restoring to default to prevent unbounded growth
                map.remove(&task_id);
            } else {
                map.insert(task_id, snapshot);
            }
        }
        ContextScopeKey::Thread => {
            THREAD_CONTEXT.with(|ctx| {
                *ctx.borrow_mut() = snapshot;
            });
        }
    }
}

fn replace_snapshot(next: ContextSnapshot) -> ContextGuard {
    let key = current_scope_key();
    let previous = current_snapshot();
    let epoch = CONTEXT_EPOCH.load(Ordering::SeqCst);
    set_snapshot_for_key(key, next);
    ContextGuard {
        key,
        previous,
        epoch,
    }
}

pub fn get_context() -> BTreeMap<String, Value> {
    current_snapshot().fields
}

pub fn bind_context<I, K>(fields: I) -> ContextGuard
where
    I: IntoIterator<Item = (K, Value)>,
    K: Into<String>,
{
    let mut next = current_snapshot();
    for (key, value) in fields {
        next.fields.insert(key.into(), value);
    }
    replace_snapshot(next)
}

pub fn unbind_context(keys: &[&str]) -> ContextGuard {
    let mut next = current_snapshot();
    for key in keys {
        next.fields.remove(*key);
    }
    replace_snapshot(next)
}

pub fn clear_context() -> ContextGuard {
    let mut next = current_snapshot();
    next.fields.clear();
    replace_snapshot(next)
}

pub fn bind_session_context(session_id: impl Into<String>) -> ContextGuard {
    let mut next = current_snapshot();
    let session_id = session_id.into();
    next.session_id = Some(session_id.clone());
    next.fields
        .insert("session_id".to_string(), Value::String(session_id));
    replace_snapshot(next)
}

pub fn get_session_id() -> Option<String> {
    current_snapshot().session_id
}

pub fn clear_session_context() -> ContextGuard {
    let mut next = current_snapshot();
    next.session_id = None;
    next.fields.remove("session_id");
    replace_snapshot(next)
}

pub(crate) fn set_trace_context_internal(
    trace_id: Option<String>,
    span_id: Option<String>,
) -> ContextGuard {
    let mut next = current_snapshot();
    next.trace_id = trace_id;
    next.span_id = span_id;
    replace_snapshot(next)
}

pub(crate) fn trace_snapshot() -> ContextSnapshot {
    current_snapshot()
}

pub(crate) fn reset_context_for_tests() {
    CONTEXT_EPOCH.fetch_add(1, Ordering::SeqCst);
    THREAD_CONTEXT.with(|ctx| {
        *ctx.borrow_mut() = ContextSnapshot::default();
    });
    crate::_lock::lock(task_contexts()).clear();
}

pub(crate) fn reset_trace_context_for_tests() {
    CONTEXT_EPOCH.fetch_add(1, Ordering::SeqCst);
    THREAD_CONTEXT.with(|ctx| {
        let mut snapshot = ctx.borrow_mut();
        snapshot.trace_id = None;
        snapshot.span_id = None;
    });
    let mut tasks = crate::_lock::lock(task_contexts());
    for snapshot in tasks.values_mut() {
        snapshot.trace_id = None;
        snapshot.span_id = None;
    }
}

/// Put `next` in this thread's slot and return what the slot held.
fn swap_thread_snapshot(next: ContextSnapshot) -> ContextSnapshot {
    THREAD_CONTEXT.with(|ctx| std::mem::replace(&mut *ctx.borrow_mut(), next))
}

/// The context of one moment, to run other work in later.
///
/// The guard-based functions ([`bind_context`], [`bind_session_context`],
/// `set_trace_context`, `bind_propagation_context`) write to a slot that belongs
/// to the current tokio task, or to the current thread outside a task. A new
/// task or a blocking thread starts with an empty slot, and futures joined
/// inside one task share one. A `CapturedContext` carries the fields, the
/// session id and the trace ids (and, with the `otel` feature, the current
/// OpenTelemetry context) to wherever the work runs:
///
/// ```
/// use provide_telemetry::{bind_context, capture_context, context::get_context};
/// use serde_json::json;
///
/// # let runtime = tokio::runtime::Builder::new_multi_thread().build().unwrap();
/// # runtime.block_on(async {
/// let _request = bind_context([("request_id", json!("req-1"))]);
///
/// // Into a spawned task.
/// let task = tokio::spawn(capture_context().scope(async {
///     get_context().get("request_id").cloned()
/// }));
/// assert_eq!(task.await.unwrap(), Some(json!("req-1")));
///
/// // Into a blocking thread.
/// let captured = capture_context();
/// let blocking = tokio::task::spawn_blocking(move || {
///     captured.run(|| get_context().get("request_id").cloned())
/// });
/// assert_eq!(blocking.await.unwrap(), Some(json!("req-1")));
/// # });
/// ```
///
/// Nothing flows back: what the work binds stays inside it.
#[derive(Clone)]
pub struct CapturedContext {
    snapshot: ContextSnapshot,
    #[cfg(feature = "otel-plain-http")]
    otel: opentelemetry::Context,
}

/// Capture the current context. See [`CapturedContext`].
pub fn capture_context() -> CapturedContext {
    CapturedContext {
        snapshot: current_snapshot(),
        #[cfg(feature = "otel-plain-http")]
        otel: opentelemetry::Context::current(),
    }
}

/// The captured context is current for as long as this lives.
struct Entered<'a> {
    // Holds the displaced ambient snapshot while entered.
    slot: &'a mut ContextSnapshot,
    #[cfg(feature = "otel-plain-http")]
    _otel: opentelemetry::ContextGuard,
}

impl Drop for Entered<'_> {
    fn drop(&mut self) {
        // Keep what the work left bound, for its next poll, and put the
        // ambient snapshot back. Runs on unwind too.
        let ambient = std::mem::take(self.slot);
        *self.slot = swap_thread_snapshot(ambient);
        ENTERED_SCOPES.set(ENTERED_SCOPES.get() - 1);
    }
}

impl CapturedContext {
    fn enter(&mut self) -> Entered<'_> {
        // The slot holds what the thread had (another entered scope's
        // context, or a non-task caller's) until this scope is left.
        self.snapshot = swap_thread_snapshot(std::mem::take(&mut self.snapshot));
        ENTERED_SCOPES.set(ENTERED_SCOPES.get() + 1);
        Entered {
            slot: &mut self.snapshot,
            #[cfg(feature = "otel-plain-http")]
            _otel: self.otel.clone().attach(),
        }
    }

    /// Run `future` in this context.
    ///
    /// The context is current during every poll, on whichever thread polls,
    /// and while the future is dropped. Between polls the polling task or
    /// thread has its own context back. No runtime is required.
    pub fn scope<F: Future>(self, future: F) -> ContextScope<F> {
        ContextScope {
            context: self,
            future: Some(Box::pin(future)),
        }
    }

    /// [`scope`](Self::scope), with the future made inside the context.
    pub(crate) fn scope_with<F: Future>(mut self, make: impl FnOnce() -> F) -> ContextScope<F> {
        let future = {
            let _entered = self.enter();
            make()
        };
        self.scope(future)
    }

    /// Call `callback` in this context, on the current thread.
    pub fn run<T>(mut self, callback: impl FnOnce() -> T) -> T {
        let _entered = self.enter();
        callback()
    }

    /// The same context with the trace ids replaced.
    pub(crate) fn with_trace_ids(mut self, trace_id: String, span_id: String) -> Self {
        self.snapshot.trace_id = Some(trace_id);
        self.snapshot.span_id = Some(span_id);
        self
    }

    /// The same context with the OpenTelemetry context replaced.
    #[cfg(feature = "otel-plain-http")]
    pub(crate) fn with_otel_context(mut self, otel: opentelemetry::Context) -> Self {
        self.otel = otel;
        self
    }

    pub(crate) fn snapshot(&self) -> &ContextSnapshot {
        &self.snapshot
    }
}

/// A future that runs in a [`CapturedContext`]. Made by
/// [`CapturedContext::scope`].
pub struct ContextScope<F> {
    context: CapturedContext,
    // Boxed so the scope is `Unpin`; `None` only while being dropped.
    future: Option<Pin<Box<F>>>,
}

impl<F: Future> Future for ContextScope<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<F::Output> {
        let this = &mut *self;
        let _entered = this.context.enter();
        this.future
            .as_mut()
            .expect("the future is present until the scope is dropped")
            .as_mut()
            .poll(cx)
    }
}

impl<F> Drop for ContextScope<F> {
    fn drop(&mut self) {
        // Guards the future still holds restore into this context, not into
        // the context of whoever is dropping it.
        let _entered = self.context.enter();
        self.future = None;
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        if CONTEXT_EPOCH.load(Ordering::SeqCst) == self.epoch {
            set_snapshot_for_key(self.key, self.previous.clone());
        }
    }
}

#[cfg(test)]
#[path = "context_scope_tests.rs"]
mod scope_tests;

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    use crate::testing::acquire_test_state_lock;

    #[test]
    fn context_test_bind_context_roundtrip_restores_previous_fields() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        let outer = bind_context([
            ("request_id".to_string(), json!("req-1")),
            ("tenant_id".to_string(), json!("tenant-1")),
        ]);
        assert_eq!(get_context().get("request_id"), Some(&json!("req-1")));
        assert_eq!(get_context().get("tenant_id"), Some(&json!("tenant-1")));

        {
            let cleared = clear_context();
            assert!(get_context().is_empty());
            drop(cleared);
        }

        assert_eq!(get_context().get("request_id"), Some(&json!("req-1")));
        assert_eq!(get_context().get("tenant_id"), Some(&json!("tenant-1")));
        drop(outer);
        assert!(get_context().is_empty());
    }

    #[test]
    fn context_test_unbind_context_removes_selected_fields_and_restores_them() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        let outer = bind_context([
            ("request_id".to_string(), json!("req-1")),
            ("tenant_id".to_string(), json!("tenant-1")),
        ]);

        {
            let unbound = unbind_context(&["tenant_id"]);
            assert_eq!(get_context().get("request_id"), Some(&json!("req-1")));
            assert!(!get_context().contains_key("tenant_id"));
            drop(unbound);
        }

        assert_eq!(get_context().get("request_id"), Some(&json!("req-1")));
        assert_eq!(get_context().get("tenant_id"), Some(&json!("tenant-1")));
        drop(outer);
        assert!(get_context().is_empty());
    }

    #[test]
    fn context_test_a_session_context_roundtrip_restores_session_id() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        let outer = bind_session_context("session-123");
        assert_eq!(get_session_id(), Some("session-123".to_string()));
        assert_eq!(get_context().get("session_id"), Some(&json!("session-123")));

        {
            let cleared = clear_session_context();
            assert_eq!(get_session_id(), None);
            assert!(!get_context().contains_key("session_id"));
            drop(cleared);
        }

        assert_eq!(get_session_id(), Some("session-123".to_string()));
        assert_eq!(get_context().get("session_id"), Some(&json!("session-123")));
        drop(outer);
        assert_eq!(get_session_id(), None);
        assert!(!get_context().contains_key("session_id"));
    }

    #[test]
    fn context_test_current_scope_key_tracks_tasks_without_leaking_to_threads() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        assert_eq!(current_scope_key(), ContextScopeKey::Thread);

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            tokio::spawn(async {
                let task_id = tokio::task::id();
                assert_eq!(current_scope_key(), ContextScopeKey::Task(task_id));

                let _bound = bind_context([("task_id".to_string(), json!(task_id.to_string()))]);
                assert_eq!(
                    get_context().get("task_id"),
                    Some(&json!(task_id.to_string()))
                );
            })
            .await
            .expect("task should complete");
        });

        assert!(!get_context().contains_key("task_id"));
    }

    #[test]
    fn context_test_set_trace_context_roundtrip_restores_previous_snapshot() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        let outer = set_trace_context_internal(
            Some("outer-trace".to_string()),
            Some("outer-span".to_string()),
        );
        let snapshot = trace_snapshot();
        assert_eq!(snapshot.trace_id.as_deref(), Some("outer-trace"));
        assert_eq!(snapshot.span_id.as_deref(), Some("outer-span"));

        {
            let inner = set_trace_context_internal(
                Some("inner-trace".to_string()),
                Some("inner-span".to_string()),
            );
            let snapshot = trace_snapshot();
            assert_eq!(snapshot.trace_id.as_deref(), Some("inner-trace"));
            assert_eq!(snapshot.span_id.as_deref(), Some("inner-span"));
            drop(inner);
        }

        let snapshot = trace_snapshot();
        assert_eq!(snapshot.trace_id.as_deref(), Some("outer-trace"));
        assert_eq!(snapshot.span_id.as_deref(), Some("outer-span"));
        drop(outer);

        let snapshot = trace_snapshot();
        assert_eq!(snapshot.trace_id, None);
        assert_eq!(snapshot.span_id, None);
    }

    #[test]
    fn context_test_reset_trace_context_clears_task_snapshots_too() {
        let _guard = acquire_test_state_lock();
        reset_context_for_tests();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            tokio::spawn(async {
                let task_id = tokio::task::id();
                crate::_lock::lock(task_contexts()).insert(
                    task_id,
                    ContextSnapshot {
                        trace_id: Some("trace".to_string()),
                        span_id: Some("span".to_string()),
                        ..ContextSnapshot::default()
                    },
                );

                reset_trace_context_for_tests();

                let tasks = crate::_lock::lock(task_contexts());
                let snapshot = tasks
                    .get(&task_id)
                    .expect("task snapshot should still exist");
                assert_eq!(snapshot.trace_id, None);
                assert_eq!(snapshot.span_id, None);
            })
            .await
            .expect("task should complete");
        });
    }
}
