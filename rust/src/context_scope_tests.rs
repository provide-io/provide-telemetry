// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;

use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};

use serde_json::json;

use crate::testing::{acquire_test_state_lock, reset_telemetry_state};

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

/// What the context API reports: the `who` field and the trace id.
type Seen = (Option<Value>, Option<String>);

fn seen() -> Seen {
    (get_context().get("who").cloned(), trace_snapshot().trace_id)
}

/// Guards restore in the reverse of the order they were made, and a tuple drops
/// its first element first, so the later guard goes first.
fn bind_who(who: &str) -> (ContextGuard, ContextGuard) {
    let trace =
        set_trace_context_internal(Some(format!("trace-{who}")), Some(format!("span-{who}")));
    (bind_context([("who", json!(who))]), trace)
}

fn captured_as(who: &str) -> CapturedContext {
    let _bound = bind_who(who);
    capture_context()
}

fn expected(who: &str) -> Seen {
    (Some(json!(who)), Some(format!("trace-{who}")))
}

/// Records what the context API reports at the moment it is dropped.
struct SeenOnDrop(Arc<Mutex<Vec<Seen>>>);

impl Drop for SeenOnDrop {
    fn drop(&mut self) {
        crate::_lock::lock(&self.0).push(seen());
    }
}

#[test]
fn context_scope_test_a_scope_in_a_task_does_not_use_the_shared_task_table() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let scoped = captured_as("scoped");
    runtime.block_on(async {
        tokio::spawn(scoped.scope(async {
            assert_eq!(seen(), expected("scoped"));
            let _inner = bind_context([("step", json!(1))]);
            tokio::task::yield_now().await;
            assert_eq!(seen(), expected("scoped"));
            assert_eq!(get_context().get("step"), Some(&json!(1)));
            // Every read and bind above stayed on the polling thread.
            assert!(crate::_lock::lock(task_contexts()).is_empty());
        }))
        .await
        .expect("task");
    });
    assert!(crate::_lock::lock(task_contexts()).is_empty());
    assert_eq!(seen(), (None, None));
}

#[test]
fn context_scope_test_a_guard_from_outside_restores_the_task_not_the_scope() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    let scoped = captured_as("scoped");
    runtime.block_on(async {
        tokio::spawn(async {
            let outer = bind_who("task");
            scoped
                .scope(async move {
                    // Made in the task, dropped in the scope: it undoes the
                    // task's binding and leaves the scope's context alone.
                    drop(outer);
                    assert_eq!(seen(), expected("scoped"));
                })
                .await;
            assert_eq!(seen(), (None, None));
        })
        .await
        .expect("task");
    });
}

#[test]
fn context_scope_test_scope_follows_the_future_across_threads() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut scoped = Box::pin(captured_as("request").scope(async {
        let first = (seen(), std::thread::current().id());
        YieldOnce(false).await;
        (first, (seen(), std::thread::current().id()))
    }));
    assert_eq!(seen(), (None, None), "capturing binds nothing by itself");

    let mut scoped = std::thread::spawn(move || {
        assert!(poll_once(&mut scoped).is_pending());
        assert_eq!(seen(), (None, None), "the polling thread keeps its own");
        scoped
    })
    .join()
    .expect("first poll");
    let (first, second) = std::thread::spawn(move || {
        let Poll::Ready(output) = poll_once(&mut scoped) else {
            panic!("second poll must finish");
        };
        assert_eq!(seen(), (None, None), "the polling thread keeps its own");
        output
    })
    .join()
    .expect("second poll");

    assert_eq!(first.0, expected("request"));
    assert_eq!(second.0, expected("request"));
    assert_ne!(first.1, second.1, "the two polls ran on different threads");
}

#[test]
fn context_scope_test_ambient_context_is_put_back_after_every_poll() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut scoped = Box::pin(captured_as("scoped").scope(async {
        YieldOnce(false).await;
        seen()
    }));
    let _ambient = bind_who("ambient");

    assert!(poll_once(&mut scoped).is_pending());
    assert_eq!(seen(), expected("ambient"));
    assert_eq!(poll_once(&mut scoped), Poll::Ready(expected("scoped")));
    assert_eq!(seen(), expected("ambient"));
}

#[test]
fn context_scope_test_bindings_made_inside_stay_inside_and_survive_an_await() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut scoped = Box::pin(captured_as("scoped").scope(async {
        let _inner = bind_context([("step", json!("one"))]);
        YieldOnce(false).await;
        (seen(), get_context().get("step").cloned())
    }));

    assert!(poll_once(&mut scoped).is_pending());
    assert!(get_context().is_empty(), "the binding must not leak out");
    assert_eq!(
        poll_once(&mut scoped),
        Poll::Ready((expected("scoped"), Some(json!("one"))))
    );
    assert!(get_context().is_empty());
}

#[test]
fn context_scope_test_dropping_mid_await_drops_the_future_inside_its_context() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let at_drop = Arc::new(Mutex::new(Vec::new()));
    let probe = SeenOnDrop(Arc::clone(&at_drop));
    let mut scoped = Box::pin(captured_as("scoped").scope(async move {
        let _probe = probe;
        let _inner = bind_context([("step", json!("one"))]);
        YieldOnce(false).await;
    }));
    let _ambient = bind_who("ambient");

    assert!(poll_once(&mut scoped).is_pending());
    drop(scoped);

    assert_eq!(*crate::_lock::lock(&at_drop), vec![expected("scoped")]);
    assert_eq!(seen(), expected("ambient"));
    assert!(!get_context().contains_key("step"));
}

#[test]
fn context_scope_test_a_panic_inside_puts_the_ambient_context_back() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let mut scoped = Box::pin(captured_as("scoped").scope(async {
        assert_eq!(seen(), expected("scoped"));
        panic!("boom inside the scope");
    }));
    let _ambient = bind_who("ambient");

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let _ = poll_once(&mut scoped);
    }));

    assert!(outcome.is_err());
    assert_eq!(seen(), expected("ambient"));
    drop(scoped);
    assert_eq!(seen(), expected("ambient"));
}

#[test]
fn context_scope_test_run_calls_the_closure_inside_the_captured_context() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let captured = captured_as("scoped");
    let _ambient = bind_who("ambient");

    assert_eq!(captured.clone().run(seen), expected("scoped"));
    assert_eq!(seen(), expected("ambient"));

    let outcome = catch_unwind(AssertUnwindSafe(|| {
        captured.run(|| panic!("boom inside run"));
    }));
    assert!(outcome.is_err());
    assert_eq!(seen(), expected("ambient"));
}

#[test]
fn context_scope_test_run_carries_context_into_spawn_blocking() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .expect("runtime");
    let captured = captured_as("request");
    let (without, with) = runtime.block_on(async {
        let without = tokio::task::spawn_blocking(seen).await.expect("blocking");
        let with = tokio::task::spawn_blocking(move || captured.run(seen))
            .await
            .expect("blocking");
        (without, with)
    });

    assert_eq!(without, (None, None), "nothing is carried implicitly");
    assert_eq!(with, expected("request"));
}

#[test]
fn context_scope_test_concurrent_tasks_never_see_each_other() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let tasks: Vec<_> = (0..8)
            .map(|index| {
                let who = format!("task-{index}");
                let captured = captured_as(&who);
                tokio::spawn(captured.scope(async move {
                    let mut threads = std::collections::BTreeSet::new();
                    for _ in 0..200 {
                        assert_eq!(seen(), expected(&who));
                        threads.insert(format!("{:?}", std::thread::current().id()));
                        tokio::task::yield_now().await;
                    }
                    threads.len()
                }))
            })
            .collect();
        for task in tasks {
            task.await.expect("task must not observe a foreign context");
        }
    });
}

#[test]
fn context_scope_test_siblings_joined_in_one_task_are_isolated() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .expect("runtime");
    let sibling = |who: &'static str| {
        captured_as(who).scope(async move {
            let _step = bind_context([("step", json!(who))]);
            let mut all = Vec::new();
            for _ in 0..5 {
                all.push((seen(), get_context().get("step").cloned()));
                tokio::task::yield_now().await;
            }
            all
        })
    };
    let (left, right) = runtime.block_on(async {
        tokio::spawn(async move { tokio::join!(sibling("left"), sibling("right")) })
            .await
            .expect("joined task")
    });

    assert_eq!(left, vec![(expected("left"), Some(json!("left"))); 5]);
    assert_eq!(right, vec![(expected("right"), Some(json!("right"))); 5]);
}

#[cfg(feature = "otel-plain-http")]
#[test]
fn context_scope_test_scope_and_run_attach_the_captured_otel_context() {
    use opentelemetry::Context as OtelContext;

    #[derive(Clone, Debug, PartialEq)]
    struct Marker(&'static str);

    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let marker = || OtelContext::current().get::<Marker>().cloned();

    let captured = {
        let _attached = OtelContext::current_with_value(Marker("request")).attach();
        capture_context()
    };
    assert_eq!(marker(), None);

    assert_eq!(captured.clone().run(marker), Some(Marker("request")));
    let mut scoped = Box::pin(captured.scope(async move {
        YieldOnce(false).await;
        marker()
    }));
    assert!(poll_once(&mut scoped).is_pending());
    assert_eq!(marker(), None, "detached again between polls");
    assert_eq!(
        std::thread::spawn(move || poll_once(&mut scoped))
            .join()
            .expect("second poll"),
        Poll::Ready(Some(Marker("request")))
    );
}
