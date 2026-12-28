// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context as TaskContext, Poll};

use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ContextSnapshot {
    pub fields: BTreeMap<String, Value>,
    pub session_id: Option<String>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
}

// Propagation metadata is private. User-supplied log fields named "traceparent"
// cannot select a parent, change sampling decisions or inject headers.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Bindings {
    pub snapshot: ContextSnapshot,
    pub remote: Option<crate::propagation::TraceParent>,
    pub local: bool,
}

impl Bindings {
    fn clear_trace(&mut self) {
        self.snapshot.trace_id = None;
        self.snapshot.span_id = None;
        self.remote = None;
        self.local = false;
    }
}

type Scoped = Arc<Mutex<Bindings>>;

#[derive(Default)]
enum ContextScopeKey {
    Scoped(Scoped),
    Task(tokio::task::Id),
    #[default]
    Thread,
}

#[derive(Default)]
pub struct ContextGuard {
    key: ContextScopeKey,
    previous: Bindings,
    epoch: u64,
}

thread_local! {
    static THREAD_CONTEXT: RefCell<Bindings> = RefCell::new(Bindings::default());
}

// A Tokio task can poll several requests interleaved (e.g. join!). Scope each
// future independently and restore both contexts on every return from poll.
tokio::task_local! {
    static SCOPED_CONTEXT: Scoped;
}

pub(crate) struct Scope {
    context: Scoped,
    #[cfg(feature = "otel-plain-http")]
    pub otel: opentelemetry::Context,
}

impl Scope {
    pub fn new(bindings: Bindings) -> Self {
        Self {
            context: Arc::new(Mutex::new(bindings)),
            #[cfg(feature = "otel-plain-http")]
            otel: opentelemetry::Context::current(),
        }
    }

    pub fn enter<T>(&self, callback: impl FnOnce() -> T) -> T {
        #[cfg(feature = "otel-plain-http")]
        let _attached = self.otel.clone().attach();
        SCOPED_CONTEXT.sync_scope(self.context.clone(), callback)
    }

    pub(crate) fn capture(&self) -> CapturedContext {
        CapturedContext {
            bindings: crate::_lock::lock(&self.context).clone(),
            #[cfg(feature = "otel-plain-http")]
            otel: self.otel.clone(),
        }
    }

    pub async fn run<F: Future>(&self, future: F) -> F::Output {
        #[cfg(feature = "otel-plain-http")]
        let future = {
            use opentelemetry::context::FutureExt;
            future.with_context(self.otel.clone())
        };
        SCOPED_CONTEXT.scope(self.context.clone(), future).await
    }
}

static TASK_CONTEXTS: OnceLock<Mutex<HashMap<tokio::task::Id, Bindings>>> = OnceLock::new();
static CONTEXT_EPOCH: AtomicU64 = AtomicU64::new(0);

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only swap in Mutex::default().
fn empty_task_contexts_mutex() -> Mutex<HashMap<tokio::task::Id, Bindings>> {
    Mutex::new(HashMap::new())
}

#[cfg_attr(test, mutants::skip)] // cargo-mutants synthesizes tokio::task::Id::default(), which cannot compile.
fn task_contexts() -> &'static Mutex<HashMap<tokio::task::Id, Bindings>> {
    TASK_CONTEXTS.get_or_init(empty_task_contexts_mutex)
}

fn current_scope_key() -> ContextScopeKey {
    if let Ok(scoped) = SCOPED_CONTEXT.try_with(Arc::clone) {
        return ContextScopeKey::Scoped(scoped);
    }
    tokio::task::try_id()
        .map(ContextScopeKey::Task)
        .unwrap_or(ContextScopeKey::Thread)
}

pub(crate) fn current_bindings() -> Bindings {
    match current_scope_key() {
        ContextScopeKey::Scoped(scoped) => crate::_lock::lock(&scoped).clone(),
        ContextScopeKey::Task(task_id) => crate::_lock::lock(task_contexts())
            .get(&task_id)
            .cloned()
            .unwrap_or_default(),
        ContextScopeKey::Thread => THREAD_CONTEXT.with(|ctx| ctx.borrow().clone()),
    }
}

fn set_snapshot_for_key(key: &ContextScopeKey, snapshot: Bindings) {
    match key {
        ContextScopeKey::Scoped(scoped) => *crate::_lock::lock(scoped) = snapshot,
        ContextScopeKey::Task(task_id) => {
            let mut map = crate::_lock::lock(task_contexts());
            if snapshot == Bindings::default() {
                // Remove the entry when restoring to default to prevent unbounded growth.
                map.remove(task_id);
            } else {
                map.insert(*task_id, snapshot);
            }
        }
        ContextScopeKey::Thread => {
            THREAD_CONTEXT.with(|ctx| {
                *ctx.borrow_mut() = snapshot;
            });
        }
    }
}

pub(crate) fn replace_snapshot(next: Bindings) -> ContextGuard {
    let key = current_scope_key();
    let previous = current_bindings();
    let epoch = CONTEXT_EPOCH.load(Ordering::SeqCst);
    set_snapshot_for_key(&key, next);
    ContextGuard {
        key,
        previous,
        epoch,
    }
}

pub fn get_context() -> BTreeMap<String, Value> {
    current_bindings().snapshot.fields
}

pub fn bind_context<I, K>(fields: I) -> ContextGuard
where
    I: IntoIterator<Item = (K, Value)>,
    K: Into<String>,
{
    let mut next = current_bindings();
    for (key, value) in fields {
        next.snapshot.fields.insert(key.into(), value);
    }
    replace_snapshot(next)
}

pub fn unbind_context(keys: &[&str]) -> ContextGuard {
    let mut next = current_bindings();
    for key in keys {
        next.snapshot.fields.remove(*key);
    }
    replace_snapshot(next)
}

pub fn clear_context() -> ContextGuard {
    let mut next = current_bindings();
    next.snapshot.fields.clear();
    replace_snapshot(next)
}

pub fn bind_session_context(session_id: impl Into<String>) -> ContextGuard {
    let mut next = current_bindings();
    let session_id = session_id.into();
    next.snapshot.session_id = Some(session_id.clone());
    next.snapshot
        .fields
        .insert("session_id".to_string(), Value::String(session_id));
    replace_snapshot(next)
}

pub fn get_session_id() -> Option<String> {
    current_bindings().snapshot.session_id
}

pub fn clear_session_context() -> ContextGuard {
    let mut next = current_bindings();
    next.snapshot.session_id = None;
    next.snapshot.fields.remove("session_id");
    replace_snapshot(next)
}

pub(crate) fn set_trace_context_internal(
    trace_id: Option<String>,
    span_id: Option<String>,
) -> ContextGuard {
    let mut next = current_bindings();
    next.snapshot.trace_id = trace_id;
    next.snapshot.span_id = span_id;
    next.local = false;
    replace_snapshot(next)
}

pub(crate) fn trace_snapshot() -> ContextSnapshot {
    current_bindings().snapshot
}

pub(crate) fn reset_context_for_tests() {
    CONTEXT_EPOCH.fetch_add(1, Ordering::SeqCst);
    THREAD_CONTEXT.with(|ctx| {
        *ctx.borrow_mut() = Bindings::default();
    });
    crate::_lock::lock(task_contexts()).clear();
}

pub(crate) fn reset_trace_context_for_tests() {
    CONTEXT_EPOCH.fetch_add(1, Ordering::SeqCst);
    THREAD_CONTEXT.with(|ctx| {
        ctx.borrow_mut().clear_trace();
    });
    let mut tasks = crate::_lock::lock(task_contexts());
    for bindings in tasks.values_mut() {
        bindings.clear_trace();
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        if CONTEXT_EPOCH.load(Ordering::SeqCst) == self.epoch {
            set_snapshot_for_key(&self.key, std::mem::take(&mut self.previous));
        }
    }
}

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

        assert!(matches!(current_scope_key(), ContextScopeKey::Thread));

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            tokio::spawn(async {
                let task_id = tokio::task::id();
                assert!(matches!(current_scope_key(), ContextScopeKey::Task(id) if id == task_id));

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
                    Bindings {
                        snapshot: ContextSnapshot {
                            trace_id: Some("trace".to_string()),
                            span_id: Some("span".to_string()),
                            ..ContextSnapshot::default()
                        },
                        ..Default::default()
                    },
                );

                reset_trace_context_for_tests();

                let tasks = crate::_lock::lock(task_contexts());
                let snapshot = &tasks
                    .get(&task_id)
                    .expect("task snapshot should still exist")
                    .snapshot;
                assert_eq!(snapshot.trace_id, None);
                assert_eq!(snapshot.span_id, None);
            })
            .await
            .expect("task should complete");
        });
    }
}

/// A snapshot of the SDK and OpenTelemetry context that can cross task and thread boundaries.
#[derive(Clone)]
pub struct CapturedContext {
    bindings: Bindings,
    #[cfg(feature = "otel-plain-http")]
    otel: opentelemetry::Context,
}

/// Capture the current request fields and trace for work spawned elsewhere.
pub fn capture_context() -> CapturedContext {
    CapturedContext {
        bindings: current_bindings(),
        #[cfg(feature = "otel-plain-http")]
        otel: opentelemetry::Context::current(),
    }
}

impl CapturedContext {
    fn into_scope(self) -> Scope {
        Scope {
            context: Arc::new(Mutex::new(self.bindings)),
            #[cfg(feature = "otel-plain-http")]
            otel: self.otel,
        }
    }

    /// Carry the captured context through each poll and through cancellation.
    pub fn scope<F: Future>(self, future: F) -> ContextScope<F> {
        self.scope_with(|| future)
    }

    pub(crate) fn scope_with<F: Future>(self, make: impl FnOnce() -> F) -> ContextScope<F> {
        let scope = self.into_scope();
        let future = Some(Box::pin(scope.enter(make)));
        ContextScope { scope, future }
    }

    /// Run a closure in this context and restore the calling thread afterwards.
    pub fn run<T>(self, callback: impl FnOnce() -> T) -> T {
        self.into_scope().enter(callback)
    }
}

/// Future created by [CapturedContext::scope].
pub struct ContextScope<F> {
    scope: Scope,
    future: Option<Pin<Box<F>>>,
}

impl<F: Future> Future for ContextScope<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        this.scope.enter(|| {
            this.future
                .as_mut()
                .expect("future is present until drop")
                .as_mut()
                .poll(cx)
        })
    }
}

impl<F> Drop for ContextScope<F> {
    fn drop(&mut self) {
        self.scope.enter(|| self.future = None);
    }
}

#[cfg(test)]
#[path = "context_scope_tests.rs"]
mod scope_tests;
