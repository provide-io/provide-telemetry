// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! What an async service pays per request: context reads and binds inside
//! tokio tasks, one structured event, metric updates with labels, a span, and
//! trace-context headers in and out.
//!
//! ```text
//! cargo bench --bench async_service
//! ```
//!
//! Add `-- --quick` for a short run, and `--features otel` to measure with the
//! OpenTelemetry SDK compiled in (no provider is installed either way).
//!
//! The `*_in_tasks/N` benchmarks run N tasks at once on a four-worker runtime
//! and report the wall time for every task to do the operation once, so a
//! number that grows faster than N/4 means the tasks are waiting on each other.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use serde_json::json;

use provide_telemetry::context::get_context;
use provide_telemetry::{
    bind_context, bind_propagation_context, counter, extract_w3c_context, get_logger, histogram,
    set_log_output, setup_telemetry, trace, TelemetryConfig,
};
use provide_telemetry::{capture_context, outgoing_propagation_context, trace_async};

const TRACEPARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .build()
        .expect("runtime")
}

/// Wall time for `tasks` tasks to each run `work` `iters` times.
fn in_tasks<F>(runtime: &tokio::runtime::Runtime, tasks: usize, iters: u64, work: F) -> Duration
where
    F: Fn() + Send + Sync + Copy + 'static,
{
    runtime.block_on(async {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(tasks + 1));
        let handles: Vec<_> = (0..tasks)
            .map(|_| {
                let barrier = std::sync::Arc::clone(&barrier);
                tokio::spawn(async move {
                    let _request = bind_context([
                        ("request_id", json!("req-1")),
                        ("route", json!("/items/{id}")),
                    ]);
                    barrier.wait().await;
                    for _ in 0..iters {
                        work();
                    }
                })
            })
            .collect();
        barrier.wait().await;
        let start = Instant::now();
        for handle in handles {
            handle.await.expect("task");
        }
        start.elapsed()
    })
}

fn in_scoped_tasks<F>(
    runtime: &tokio::runtime::Runtime,
    tasks: usize,
    iters: u64,
    work: F,
) -> Duration
where
    F: Fn() + Send + Sync + Copy + 'static,
{
    runtime.block_on(async {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(tasks + 1));
        let handles: Vec<_> = (0..tasks)
            .map(|_| {
                let barrier = std::sync::Arc::clone(&barrier);
                let _request = bind_context([
                    ("request_id", json!("req-1")),
                    ("route", json!("/items/{id}")),
                ]);
                tokio::spawn(capture_context().scope(async move {
                    barrier.wait().await;
                    for _ in 0..iters {
                        work();
                    }
                }))
            })
            .collect();
        barrier.wait().await;
        let start = Instant::now();
        for handle in handles {
            handle.await.expect("task");
        }
        start.elapsed()
    })
}

fn bench_context(c: &mut Criterion) {
    let runtime = runtime();
    for tasks in [1_usize, 8, 64] {
        c.bench_with_input(
            BenchmarkId::new("context_read_in_tasks", tasks),
            &tasks,
            |b, &tasks| {
                b.iter_custom(|iters| {
                    in_tasks(&runtime, tasks, iters, || {
                        std::hint::black_box(get_context());
                    })
                })
            },
        );
        c.bench_with_input(
            BenchmarkId::new("context_bind_in_tasks", tasks),
            &tasks,
            |b, &tasks| {
                b.iter_custom(|iters| {
                    in_tasks(&runtime, tasks, iters, || {
                        let _bound = bind_context([("step", json!("one"))]);
                    })
                })
            },
        );
        {
            c.bench_with_input(
                BenchmarkId::new("context_read_in_scoped_tasks", tasks),
                &tasks,
                |b, &tasks| {
                    b.iter_custom(|iters| {
                        in_scoped_tasks(&runtime, tasks, iters, || {
                            std::hint::black_box(get_context());
                        })
                    })
                },
            );
            c.bench_with_input(
                BenchmarkId::new("context_bind_in_scoped_tasks", tasks),
                &tasks,
                |b, &tasks| {
                    b.iter_custom(|iters| {
                        in_scoped_tasks(&runtime, tasks, iters, || {
                            let _bound = bind_context([("step", json!("one"))]);
                        })
                    })
                },
            );
        }
    }
}

fn bench_events(c: &mut Criterion) {
    set_log_output(std::io::sink());
    let logger = get_logger(Some("bench"));
    let fields: BTreeMap<String, serde_json::Value> = BTreeMap::from([
        ("route".to_string(), json!("/items/{id}")),
        ("method".to_string(), json!("GET")),
        ("status".to_string(), json!(200)),
        ("duration_ms".to_string(), json!(1.25)),
    ]);
    c.bench_function("event_4_fields_enabled", |b| {
        b.iter(|| logger.info_fields("http.request.ok", &fields))
    });
    c.bench_function("event_4_fields_filtered_by_level", |b| {
        b.iter(|| logger.debug_fields("http.request.ok", &fields))
    });
}

fn bench_metrics(c: &mut Criterion) {
    let requests = counter("bench.requests", None, None);
    let duration = histogram("bench.duration", None, Some("ms"));
    let labels: BTreeMap<String, String> = BTreeMap::from([
        ("route".to_string(), "/items/{id}".to_string()),
        ("method".to_string(), "GET".to_string()),
        ("status_code".to_string(), "200".to_string()),
    ]);
    c.bench_function("counter_add_3_labels", |b| {
        b.iter(|| requests.add(1.0, Some(labels.clone())))
    });
    c.bench_function("histogram_record_3_labels", |b| {
        b.iter(|| duration.record(1.25, Some(labels.clone())))
    });
}

fn bench_spans(c: &mut Criterion) {
    c.bench_function("span_sync_open_close", |b| {
        b.iter(|| trace("bench.sync", || std::hint::black_box(1)))
    });
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        c.bench_function("span_async_open_close", |b| {
            b.iter(|| {
                runtime.block_on(trace_async("bench.async", |_span| async {
                    std::hint::black_box(1)
                }))
            })
        });
        c.bench_function("block_on_empty_future", |b| {
            b.iter(|| runtime.block_on(async { std::hint::black_box(1) }))
        });
    }
}

fn bench_propagation(c: &mut Criterion) {
    c.bench_function("traceparent_extract", |b| {
        b.iter(|| extract_w3c_context(Some(TRACEPARENT), None, None))
    });
    {
        let _bound = bind_propagation_context(extract_w3c_context(Some(TRACEPARENT), None, None));
        c.bench_function("traceparent_inject", |b| {
            b.iter(outgoing_propagation_context)
        });
    }
}

fn setup(_c: &mut Criterion) {
    setup_telemetry(Some(TelemetryConfig::default())).expect("setup");
}

criterion_group!(
    benches,
    setup,
    bench_context,
    bench_events,
    bench_metrics,
    bench_spans,
    bench_propagation
);
criterion_main!(benches);
