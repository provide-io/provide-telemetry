// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use crate::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::future::Future;

pub const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
pub const UNSAMPLED: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00";
pub const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

pub fn fixtures(section: &str) -> Vec<Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../spec/request_tracing_fixtures.yaml"
    );
    let all: Value = serde_saphyr::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = all[section].as_array().unwrap();
    assert!(!cases.is_empty());
    cases.clone()
}

pub fn run(future: impl std::future::Future<Output = ()>) {
    let _lock = testing::acquire_test_state_lock();
    testing::reset_telemetry_state();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future);
    testing::reset_telemetry_state();
}

pub fn injected() -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    inject_traceparent(&mut headers);
    headers
}

#[test]
fn injection_contract() {
    run(async {
        for case in fixtures("injection") {
            let _guard = bind_propagation_context(extract_w3c_context(
                case["traceparent"].as_str(),
                case["tracestate"].as_str(),
                None,
            ));
            let headers = injected();
            for key in ["traceparent", "tracestate"] {
                assert_eq!(
                    headers.get(key).map(String::as_str),
                    case["expected"][key].as_str(),
                    "{case}"
                );
            }
        }
    });
}

#[test]
fn injection_replaces_case_variants_and_only_for_valid_lowercase_ids() {
    run(async {
        let mut headers = BTreeMap::from([
            ("TraceParent".into(), "old".into()),
            ("TRACEPARENT".into(), "another".into()),
            ("TraceState".into(), "stale=bad".into()),
            ("other".into(), "keep".into()),
        ]);
        let before = headers.clone();
        let valid = "a".repeat(16);
        for (trace, span) in [
            (TRACE.to_uppercase(), valid.clone()),
            ("0".repeat(32), valid.clone()),
            ("g".repeat(32), valid.clone()),
            (TRACE[..31].to_owned(), valid.clone()),
            (TRACE.into(), "0".repeat(16)),
            (TRACE.into(), "A".repeat(16)),
            (TRACE.into(), "a".repeat(17)),
        ] {
            let _ids = set_trace_context(Some(trace), Some(span));
            inject_traceparent(&mut headers);
            assert_eq!(headers, before);
        }
        let _bound =
            bind_propagation_context(extract_w3c_context(Some(UNSAMPLED), Some("a=b"), None));
        {
            let _bound = bind_propagation_context(PropagationContext {
                traceparent: Some(PARENT.into()),
                tracestate: Some("invalid=\nvalue".into()),
                ..Default::default()
            });
            inject_traceparent(&mut headers);
            assert_eq!(
                headers,
                BTreeMap::from([
                    ("traceparent".into(), PARENT.into()),
                    ("other".into(), "keep".into())
                ])
            );
        }
        {
            let _manual = set_trace_context(Some("1".repeat(32)), Some(valid));
            assert_eq!(
                injected(),
                BTreeMap::from([(
                    "traceparent".into(),
                    "00-11111111111111111111111111111111-aaaaaaaaaaaaaaaa-01".into()
                )])
            );
        }
        assert_eq!(injected()["tracestate"], "a=b");
    });
}

#[test]
fn fallback_nested_spans_keep_remote_trace_and_flags_and_restore_on_drop() {
    run(async {
        let _parent =
            bind_propagation_context(extract_w3c_context(Some(UNSAMPLED), Some("k=v"), None));
        let outer = get_tracer(None).start_span("fallback");
        assert_eq!(outer.trace_id(), TRACE);
        let outer_header = format!("00-{TRACE}-{}-00", outer.span_id());
        trace("child", || {
            let headers = injected();
            assert!(headers["traceparent"].starts_with(&format!("00-{TRACE}-")));
            assert!(headers["traceparent"].ends_with("-00"));
            assert_ne!(headers["traceparent"], outer_header);
            assert_eq!(headers["tracestate"], "k=v");
        });
        assert_eq!(injected()["traceparent"], outer_header);
        drop(outer);
        assert_eq!(injected()["traceparent"], UNSAMPLED);
    });
}

#[test]
fn concurrent_futures_restore_scope_on_every_poll_and_cancellation() {
    run(async {
        async fn work(id: &str) -> String {
            let _user = bind_context([("user", json!(id))]);
            let ids = injected();
            tokio::task::yield_now().await;
            assert_eq!(context::get_context()["user"], id);
            assert_eq!(injected(), ids);
            ids["traceparent"].clone()
        }
        let (a, b) = tokio::join!(
            trace_future("first", SpanOptions::default(), work("first")),
            trace_future("second", SpanOptions::default(), work("second"))
        );
        assert_ne!(a, b);
        set_queue_policy(QueuePolicy {
            traces_maxsize: 1,
            ..Default::default()
        });
        let mut f = Box::pin(trace_future(
            "cancel",
            SpanOptions::default(),
            std::future::pending::<()>(),
        ));
        std::future::poll_fn(|cx| {
            assert!(f.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert!(try_acquire(Signal::Traces).is_none());
        drop(f);
        assert!(try_acquire(Signal::Traces).is_some());
        assert!(injected().is_empty());
        assert!(context::get_context().is_empty());
    });
}

#[cfg(feature = "otel-plain-http")]
pub mod sdk {
    use super::*;
    use opentelemetry_sdk::trace::{SdkTracerProvider, SpanData, SpanExporter};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Debug, Default)]
    pub struct Capture(Arc<Mutex<Vec<SpanData>>>);

    impl SpanExporter for Capture {
        async fn export(&self, batch: Vec<SpanData>) -> opentelemetry_sdk::error::OTelSdkResult {
            self.0.lock().unwrap().extend(batch);
            Ok(())
        }
    }

    impl Capture {
        pub fn start(rate: f64) -> Self {
            let capture = Self::default();
            let provider = SdkTracerProvider::builder()
                .with_sampler(crate::otel::traces::sdk_trace_sampler(rate))
                .with_simple_exporter(capture.clone())
                .build();
            opentelemetry::global::set_tracer_provider(provider);
            adopt_global_providers(AdoptedProviders {
                traces: true,
                metrics: false,
            });
            capture
        }
        pub fn take(&self) -> Vec<SpanData> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    #[test]
    fn sdk_parent_chain_flags_kinds_state_and_attributes() {
        run(async {
            let capture = Capture::start(0.0);
            {
                let _bound = bind_propagation_context(extract_w3c_context(
                    Some(PARENT),
                    Some("vendor=a"),
                    None,
                ));
                let options = SpanOptions {
                    kind: SpanKind::Server,
                    links: Vec::new(),
                    attributes: BTreeMap::from([
                        ("one".into(), json!(1)),
                        ("bool".into(), json!(true)),
                        ("float".into(), json!(0.5)),
                        ("text".into(), json!("text")),
                        ("list".into(), json!([1, 2])),
                    ]),
                };
                trace_future("server", options, async {
                    let active = injected();
                    assert_ne!(active["traceparent"], PARENT);
                    assert_eq!(active["tracestate"], "vendor=a");
                    tokio::task::yield_now().await;
                    trace_with(
                        "client",
                        SpanOptions {
                            kind: SpanKind::Client,
                            ..Default::default()
                        },
                        || {
                            trace("internal", || {});
                        },
                    );
                    assert_eq!(injected(), active);
                })
                .await;
                assert_eq!(injected()["traceparent"], PARENT);
            }
            trace("after", || {
                assert!(injected()["traceparent"].ends_with("-00"))
            });
            let spans = capture.take();
            let [internal, client, server] = spans.as_slice() else {
                panic!("{spans:#?}")
            };
            use opentelemetry::trace::SpanKind as Kind;
            assert_eq!(internal.span_kind, Kind::Internal);
            assert_eq!(internal.parent_span_id, client.span_context.span_id());
            assert_eq!(client.span_kind, Kind::Client);
            assert_eq!(client.parent_span_id, server.span_context.span_id());
            assert!(!client.parent_span_is_remote);
            assert_eq!(server.span_kind, Kind::Server);
            assert!(server.parent_span_is_remote);
            assert_eq!(server.parent_span_id.to_string(), "00f067aa0ba902b7");
            assert_eq!(server.span_context.trace_id().to_string(), TRACE);
            assert_eq!(server.span_context.trace_state().header(), "vendor=a");
            assert_eq!(server.attributes.len(), 5);
            assert!(injected().is_empty());
        });
    }

    #[test]
    fn valid_links_are_exported_without_changing_parentage_or_sampling() {
        run(async {
            let capture = Capture::start(1.);
            let options = SpanOptions {
                links: vec![
                    UNSAMPLED.into(),
                    "bad".into(),
                    PARENT.into(),
                    "00-00000000000000000000000000000000-00f067aa0ba902b7-01".into(),
                ],
                ..Default::default()
            };
            trace_with("linked-root", options.clone(), || {});
            let remote = PARENT.replace(TRACE, &"3".repeat(32));
            let _bound = bind_propagation_context(extract_w3c_context(Some(&remote), None, None));
            trace_future("linked-child", options, async {}).await;
            let spans = capture.take();
            assert_eq!(spans.len(), 2);
            assert_eq!(spans[0].parent_span_id, opentelemetry::SpanId::INVALID);
            assert_ne!(spans[0].span_context.trace_id().to_string(), TRACE);
            assert_eq!(spans[1].parent_span_id.to_string(), "00f067aa0ba902b7");
            assert_eq!(spans[1].span_context.trace_id().to_string(), "3".repeat(32));
            for span in spans {
                assert_eq!(span.links.len(), 2);
                for (link, sampled) in span.links.iter().zip([false, true]) {
                    assert_eq!(link.span_context.trace_id().to_string(), TRACE);
                    assert_eq!(link.span_context.span_id().to_string(), "00f067aa0ba902b7");
                    assert_eq!(link.span_context.is_sampled(), sampled);
                    assert!(link.span_context.is_remote());
                }
            }
        });
    }

    #[test]
    fn logs_use_the_live_sdk_decision_before_an_independent_draw() {
        run(async {
            set_logs_follow_trace(true);
            let _capture = Capture::start(0.);
            trace("off", || assert!(!crate::sampling::sample_log(None)));
            assert_eq!(get_health_snapshot().dropped_logs, 1);
            let _capture = Capture::start(1.);
            set_sampling_policy(
                Signal::Logs,
                SamplingPolicy {
                    default_rate: 0.,
                    ..Default::default()
                },
            )
            .unwrap();
            trace("on", || assert!(crate::sampling::sample_log(None)));
            assert_eq!(get_health_snapshot().dropped_logs, 1);
        });
    }

    #[test]
    fn sdk_remote_drop_decision_overrides_sampler_and_releases_span() {
        run(async {
            let capture = Capture::start(1.0);
            {
                let _parent =
                    bind_propagation_context(extract_w3c_context(Some(UNSAMPLED), None, None));
                trace("dropped", || {
                    let ids = injected();
                    assert!(ids["traceparent"].starts_with(&format!("00-{TRACE}-")));
                    assert!(ids["traceparent"].ends_with("-00"));
                    assert_ne!(ids["traceparent"], UNSAMPLED);
                });
            }
            let held = trace("kept", opentelemetry::Context::current);
            let spans = capture.take();
            assert_eq!(spans.len(), 1);
            assert_eq!(spans[0].name, "kept");
            drop(held);
        });
    }
}

#[cfg(all(
    feature = "otel-plain-http",
    any(feature = "tower", feature = "reqwest-client")
))]
pub mod http {
    use super::*;
    use opentelemetry::trace::Status;
    use opentelemetry_sdk::trace::SpanData;

    pub fn setup_metrics() {
        let mut config = TelemetryConfig::default();
        config.metrics.exporters = vec!["prometheus".to_string()];
        config.metrics.prometheus.listen = "false".into();
        setup_telemetry(Some(config)).unwrap();
    }

    pub fn assert_metric(side: &str) -> String {
        let text = String::from_utf8(render_prometheus(None).unwrap().0).unwrap();
        let name = format!("http_{side}_request_duration_seconds");
        let buckets = text
            .lines()
            .filter(|l| l.starts_with(&format!("{name}_bucket")))
            .collect::<Vec<_>>();
        assert!(!buckets.is_empty(), "{text}");
        for boundary in [
            "0.005", "0.01", "0.025", "0.05", "0.075", "0.1", "0.25", "0.5", "0.75", "1", "2.5",
            "5", "7.5", "10", "+Inf",
        ] {
            assert!(
                buckets
                    .iter()
                    .any(|l| l.contains(&format!("le=\"{boundary}\""))),
                "{text}"
            );
        }
        assert!(!text.contains("url_path"));
        assert!(!text.contains("url_full"));
        assert!(!text.contains("secret"));
        text
    }

    pub fn assert_case(span: &SpanData, case: &Value) {
        assert_eq!(span.name.as_ref(), case["span_name"].as_str().unwrap());
        assert_eq!(
            matches!(span.status, Status::Error { .. }),
            case["error_status"].as_bool().unwrap()
        );
        assert!(span.events.is_empty());
        let expected = case["span_attributes"].as_object().unwrap();
        assert_eq!(
            span.attributes.len(),
            expected.values().filter(|v| !v.is_null()).count()
        );
        for (key, value) in expected {
            let actual = span
                .attributes
                .iter()
                .find(|a| a.key.as_str() == key)
                .map(|a| &a.value);
            match value {
                Value::Null => assert!(actual.is_none(), "{key}"),
                Value::Number(n) => assert_eq!(
                    actual,
                    Some(&opentelemetry::Value::I64(n.as_i64().unwrap()))
                ),
                text => assert_eq!(actual.unwrap().to_string(), text.as_str().unwrap(), "{key}"),
            }
        }
    }
}
