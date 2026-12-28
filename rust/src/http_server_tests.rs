// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;
use crate::request_tests::{injected, run, PARENT, TRACE};
use crate::{context::get_context, get_health_snapshot, get_session_id};
use axum::body::to_bytes;
use axum::routing::any;
use axum::Router;
use tower::ServiceExt;

#[test]
fn middleware_forwards_backpressure_and_readiness_failures() {
    struct Inner(Poll<Result<(), &'static str>>);

    impl Service<Request<Body>> for Inner {
        type Response = Response<Body>;
        type Error = &'static str;
        type Future = std::future::Ready<Result<Self::Response, Self::Error>>;

        fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
            self.0
        }

        fn call(&mut self, _: Request<Body>) -> Self::Future {
            panic!("a service without capacity cannot accept the request")
        }
    }

    let mut cx = Context::from_waker(std::task::Waker::noop());
    for readiness in [
        Poll::Pending,
        Poll::Ready(Err("closed")),
        Poll::Ready(Ok(())),
    ] {
        let mut service = TelemetryLayer::default().layer(Inner(readiness));
        assert_eq!(service.poll_ready(&mut cx), readiness);
    }
}

#[test]
fn router_binds_isolated_request_and_session_ids_across_await() {
    run(async {
        let _outer = crate::bind_session_context("original");
        let app = Router::new()
            .route(
                "/items/{id}",
                any(|| async {
                    let request = get_context()["request_id"].as_str().unwrap().to_owned();
                    let session = get_session_id().unwrap();
                    let sent = injected();
                    tokio::task::yield_now().await;
                    assert_eq!(get_context()["request_id"], request);
                    assert_eq!(get_context()["session_id"], session);
                    assert_eq!(injected(), sent);
                    assert_eq!(sent["tracestate"], "k=v");
                    assert!(sent["traceparent"].starts_with(&format!("00-{TRACE}-")));
                    assert!(!get_context().contains_key("baggage"));
                    format!("{request}:{session}")
                }),
            )
            .layer(TelemetryLayer::default());

        let call = |id: &'static str, explicit: bool| {
            let mut req = Request::builder()
                .uri("/items/42?secret=value")
                .header("x-request-id", id)
                .header("baggage", "a=b,session_id=from-bag")
                .header("traceparent", PARENT)
                .header("tracestate", "k=v");
            if explicit {
                req = req.header("x-session-id", "from-header");
            }
            app.clone().oneshot(req.body(Body::empty()).unwrap())
        };
        let (a, b) = tokio::join!(call("one", true), call("two", false));
        assert_eq!(get_session_id().as_deref(), Some("original"));
        assert!(injected().is_empty());
        assert_eq!(
            to_bytes(a.unwrap().into_body(), 100).await.unwrap(),
            "one:from-header"
        );
        assert_eq!(
            to_bytes(b.unwrap().into_body(), 100).await.unwrap(),
            "two:from-bag"
        );
        assert_eq!(get_health_snapshot().emitted_metrics, 2);
        assert_eq!(get_health_snapshot().emitted_traces, 2);
    });
}

#[test]
fn public_boundary_ignores_incoming_context_and_keeps_explicit_ids() {
    run(async {
        let app = Router::new()
            .route(
                "/",
                any(|| async {
                    let request = get_context()["request_id"].as_str().unwrap().to_owned();
                    if request == "from-header" {
                        assert_eq!(get_session_id().as_deref(), Some("also-header"));
                    } else {
                        assert!(crate::propagation::valid_id(&request, 32));
                        assert_eq!(get_session_id(), None);
                    }
                    let headers = injected();
                    assert!(!headers["traceparent"].contains(TRACE));
                    assert!(!headers.contains_key("tracestate"));
                }),
            )
            .layer(TelemetryLayer {
                trust_incoming_trace: false,
            });
        for explicit in [true, false] {
            let mut req = Request::builder()
                .header("traceparent", PARENT)
                .header("tracestate", "a=b")
                .header("baggage", "session_id=bad");
            if explicit {
                req = req
                    .header("x-request-id", "from-header")
                    .header("x-session-id", "also-header");
            }
            app.clone()
                .oneshot(req.body(Body::empty()).unwrap())
                .await
                .unwrap();
        }
    });
}

#[test]
fn existing_local_span_skips_server_but_preserves_request_bindings() {
    run(async {
        let app = Router::new()
            .route(
                "/",
                any(|| async {
                    assert_eq!(get_session_id().as_deref(), Some("request"));
                    assert!(!injected()["traceparent"].contains(TRACE));
                }),
            )
            .layer(TelemetryLayer::default());
        let req = Request::builder()
            .header("traceparent", PARENT)
            .header("x-session-id", "request")
            .body(Body::empty())
            .unwrap();
        crate::trace_future("host", SpanOptions::default(), app.oneshot(req))
            .await
            .unwrap();
        assert_eq!(get_health_snapshot().emitted_metrics, 0);
        assert_eq!(get_health_snapshot().emitted_traces, 1);
        assert!(get_context().is_empty());
    });
}

#[test]
fn refused_server_span_still_runs_request_and_duration() {
    run(async {
        crate::set_sampling_policy(
            crate::Signal::Traces,
            crate::SamplingPolicy {
                default_rate: 0.,
                ..Default::default()
            },
        )
        .unwrap();
        let app = Router::new()
            .route(
                "/",
                any(|| async {
                    assert_eq!(injected()["traceparent"], PARENT);
                }),
            )
            .layer(TelemetryLayer::default());
        let req = Request::builder()
            .header("traceparent", PARENT)
            .body(Body::empty())
            .unwrap();
        app.oneshot(req).await.unwrap();
        assert_eq!(get_health_snapshot().emitted_traces, 0);
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
    });
}

#[test]
fn cancelling_handler_and_disconnecting_during_body_each_finish_once() {
    run(async {
        let app = Router::new()
            .route("/never", any(std::future::pending::<()>))
            .route("/stream", any(|| async { "chunk" }))
            .layer(TelemetryLayer::default());
        let request = |url: &str| Request::builder().uri(url).body(Body::empty()).unwrap();
        let mut future = Box::pin(app.clone().oneshot(request("/never")));
        std::future::poll_fn(|cx| {
            assert!(future.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(get_health_snapshot().emitted_metrics, 0);
        drop(future);
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
        let response = app.oneshot(request("/stream")).await.unwrap();
        assert_eq!(response.body().size_hint().exact(), Some(5));
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
        drop(response);
        assert_eq!(get_health_snapshot().emitted_metrics, 2);
        assert!(injected().is_empty());
        assert!(get_context().is_empty());
    });
}

#[cfg(feature = "otel-plain-http")]
mod sdk {
    use super::*;
    use crate::request_tests::{fixtures, http::*, sdk::Capture};
    use opentelemetry::trace::{SpanKind, Status, TraceContextExt, Tracer};

    #[test]
    fn shared_server_cases_match_exported_spans_and_histogram() {
        run(async {
            setup_metrics();
            let capture = Capture::start(1.);
            let cases = fixtures("server");
            for case in &cases {
                let code = case["status"].as_u64().unwrap() as u16;
                let handler =
                    move || async move { axum::http::StatusCode::from_u16(code).unwrap() };
                let app = match case["route"].as_str() {
                    Some(route) => Router::new().route(route, any(handler)),
                    None => Router::new().fallback(handler),
                }
                .layer(TelemetryLayer::default());
                let request = Request::builder()
                    .method(case["method"].as_str().unwrap())
                    .uri(case["url"].as_str().unwrap())
                    .header("traceparent", PARENT)
                    .body(Body::empty())
                    .unwrap();
                let response = app.oneshot(request).await.unwrap();
                assert_eq!(response.status().as_u16(), code);
                drop(response);
                let spans = capture.take();
                assert_eq!(spans.len(), 1);
                let span = &spans[0];
                assert_eq!(span.span_kind, SpanKind::Server);
                assert!(span.parent_span_is_remote);
                assert_case(span, case);
            }
            let text = assert_metric("server");
            assert!(text.contains("http_route=\"/users/{id}\""));
            assert!(!text.contains("/users/42"));
            assert!(text.contains("error_type=\"503\""));
            assert_eq!(get_health_snapshot().emitted_metrics, cases.len() as u64);
        });
    }

    #[test]
    fn host_instrumentation_skips_duplicate_and_is_not_ended_by_middleware() {
        run(async {
            let capture = Capture::start(1.);
            let span = opentelemetry::global::tracer("host").start("external");
            let cx = opentelemetry::Context::current_with_span(span);
            let attached = cx.clone().attach();
            let app = Router::new()
                .route(
                    "/",
                    any(|| async {
                        let current = crate::get_trace_context();
                        assert_eq!(
                            current["trace_id"].as_deref(),
                            Some(&injected()["traceparent"][3..35])
                        );
                    }),
                )
                .layer(TelemetryLayer::default());
            app.oneshot(Request::new(Body::empty())).await.unwrap();
            assert!(get_context().is_empty());
            assert!(capture.take().is_empty());
            assert_eq!(get_health_snapshot().emitted_metrics, 0);
            drop(attached);
            drop(cx);
            assert_eq!(capture.take().len(), 1);
        });
    }

    #[test]
    fn application_error_and_panic_are_recorded_without_messages() {
        run(async {
            let capture = Capture::start(1.);
            let svc = tower::service_fn(|_: Request<()>| async {
                Err::<Response<Body>, _>(std::io::Error::other("secret"))
            });
            let err = TelemetryLayer::default()
                .layer(svc)
                .oneshot(Request::new(()))
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), "secret");
            let panic = Router::new()
                .route(
                    "/",
                    any(|| async {
                        assert!(get_context().is_empty(), "secret");
                    }),
                )
                .layer(TelemetryLayer::default());
            assert!(tokio::spawn(panic.oneshot(Request::new(Body::empty())))
                .await
                .unwrap_err()
                .is_panic());
            let spans = capture.take();
            assert_eq!(spans.len(), 2);
            for (span, kind) in spans
                .iter()
                .zip([std::any::type_name::<std::io::Error>(), "panic"])
            {
                assert!(matches!(span.status, Status::Error { .. }));
                assert_eq!(span.events.len(), 1);
                assert_eq!(span.events[0].name, "exception");
                assert_eq!(span.events[0].attributes[0].value.to_string(), kind);
                assert!(!format!("{span:?}").contains("secret"));
            }
            assert_eq!(get_health_snapshot().emitted_metrics, 2);
        });
    }
}

#[test]
fn final_data_frame_finishes_telemetry_without_a_second_poll() {
    run(async {
        let app = Router::new()
            .route("/", any(|| async { "last" }))
            .layer(TelemetryLayer::default());
        let response = app.oneshot(Request::new(Body::empty())).await.unwrap();
        let mut body = response.into_body();
        assert!(!body.is_end_stream());
        assert_eq!(get_health_snapshot().emitted_metrics, 0);
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.into_data().unwrap(), "last");
        assert!(body.is_end_stream());
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
    });
}

#[test]
fn streaming_body_scopes_each_poll_and_finishes_on_body_error() {
    struct Chunked(u8);
    impl HttpBody for Chunked {
        type Data = Bytes;
        type Error = std::io::Error;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
            assert_eq!(get_session_id().as_deref(), Some("stream"));
            self.0 += 1;
            match self.0 {
                1 => {
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
                2 => Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"chunk"))))),
                _ => Poll::Ready(Some(Err(std::io::Error::other("private")))),
            }
        }
    }
    run(async {
        #[cfg(feature = "otel-plain-http")]
        let capture = crate::request_tests::sdk::Capture::start(1.);
        let app = Router::new()
            .route("/", any(|| async { Body::new(Chunked(0)) }))
            .layer(TelemetryLayer::default());
        let req = Request::builder()
            .header("x-session-id", "stream")
            .body(Body::empty())
            .unwrap();
        let mut body = app.oneshot(req).await.unwrap().into_body();
        assert!(!body.is_end_stream());
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.into_data().unwrap(), "chunk");
        assert_eq!(get_session_id(), None);
        assert_eq!(get_health_snapshot().emitted_metrics, 0);
        assert!(
            std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                .await
                .unwrap()
                .is_err()
        );
        assert!(body.is_end_stream());
        assert!(
            std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx))
                .await
                .is_none()
        );
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
        #[cfg(feature = "otel-plain-http")]
        {
            let spans = capture.take();
            assert_eq!(spans.len(), 1);
            let span = &spans[0];
            assert!(matches!(
                span.status,
                opentelemetry::trace::Status::Error { .. }
            ));
            assert_eq!(span.events.len(), 1);
            assert_eq!(span.events[0].name, "exception");
            assert_eq!(
                span.events[0].attributes[0].value.to_string(),
                std::any::type_name::<axum::Error>()
            );
            assert!(!format!("{span:?}").contains("private"));
        }
    });
}

#[cfg(feature = "otel-plain-http")]
#[test]
fn public_boundary_clears_even_a_host_extracted_remote_context() {
    use opentelemetry::trace::{SpanContext, TraceContextExt};
    use opentelemetry::{SpanId, TraceFlags, TraceId};
    run(async {
        let capture = crate::request_tests::sdk::Capture::start(1.);
        let _prior = crate::bind_propagation_context(extract_w3c_context(
            Some(PARENT),
            Some("a=b"),
            Some("user=secret"),
        ));
        let remote = SpanContext::new(
            TraceId::from_hex(TRACE).unwrap(),
            SpanId::from(1),
            TraceFlags::NOT_SAMPLED,
            true,
            Default::default(),
        );
        let _guard = opentelemetry::Context::new()
            .with_remote_span_context(remote)
            .attach();
        let app = Router::new()
            .route(
                "/",
                any(|| async {
                    assert!(!injected()["traceparent"].contains(TRACE));
                    assert_eq!(get_context().len(), 1);
                }),
            )
            .layer(TelemetryLayer {
                trust_incoming_trace: false,
            });
        app.oneshot(Request::new(Body::empty())).await.unwrap();
        assert_eq!(get_context()["baggage.user"], "secret");
        let spans = capture.take();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].parent_span_id, SpanId::INVALID);
        assert_ne!(spans[0].span_context.trace_id().to_string(), TRACE);
    });
}
