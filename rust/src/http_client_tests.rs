// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;
use crate::request_tests::{run, PARENT, UNSAMPLED};
use crate::{bind_propagation_context, extract_w3c_context, get_health_snapshot};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::time::Duration;

fn client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
}

fn local_server(status: u16) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://{}/items?token=secret",
        listener.local_addr().unwrap()
    );
    let worker = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let request = BufReader::new(&stream)
            .lines()
            .map(Result::unwrap)
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        write!(
            stream,
            "HTTP/1.1 {status} Response\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
        )
        .unwrap();
        request
    });
    (url, worker)
}

#[test]
fn preinstrumented_requests_pass_through_and_refused_spans_propagate() {
    run(async {
        let client = client();
        let (url, worker) = local_server(200);
        let request = client
            .get(url)
            .header("TraceParent", PARENT)
            .header("TraceState", "old=keep")
            .build()
            .unwrap();
        let _bound = bind_propagation_context(extract_w3c_context(Some(UNSAMPLED), None, None));
        let response = send(&client, request).await.unwrap();
        assert_eq!(response.text().await.unwrap(), "ok");
        let sent = worker.join().unwrap();
        assert!(sent.contains(&format!("traceparent: {PARENT}")));
        assert!(sent.contains("tracestate: old=keep"));
        assert_eq!(get_health_snapshot().emitted_traces, 0);
        assert_eq!(get_health_snapshot().emitted_metrics, 0);

        crate::set_sampling_policy(
            crate::Signal::Traces,
            crate::SamplingPolicy {
                default_rate: 0.,
                ..Default::default()
            },
        )
        .unwrap();
        let (url, worker) = local_server(200);
        let request = client
            .get(url)
            .header("TRACESTATE", "old=stale")
            .build()
            .unwrap();
        send(&client, request).await.unwrap();
        let sent = worker.join().unwrap();
        assert!(sent.contains(&format!("traceparent: {UNSAMPLED}")));
        assert!(!sent.contains("tracestate"));
        assert_eq!(get_health_snapshot().emitted_traces, 0);
        assert_eq!(get_health_snapshot().emitted_metrics, 1);
        drop(_bound);

        let mut no_context = client.get("http://example.org/").build().unwrap();
        inject(&mut no_context);
        assert!(no_context.headers().is_empty());
    });
}

#[cfg(feature = "otel-plain-http")]
mod sdk {
    use super::*;
    use crate::request_tests::{fixtures, http::*, sdk::Capture, TRACE};
    use opentelemetry::trace::{SpanKind, Status};
    use reqwest::Method;

    #[test]
    fn shared_client_cases_match_exported_spans_and_histogram() {
        run(async {
            setup_metrics();
            let capture = Capture::start(1.);
            let cases = fixtures("client");
            for case in &cases {
                let method =
                    Method::from_bytes(case["method"].as_str().unwrap().as_bytes()).unwrap();
                let url = case["url"].as_str().unwrap().parse().unwrap();
                let mut operation = start(&Request::new(method, url));
                operation.status(case["status"].as_u64().unwrap() as u16);
                drop(operation);
                let spans = capture.take();
                assert_eq!(spans.len(), 1);
                assert_eq!(spans[0].span_kind, SpanKind::Client);
                assert_case(&spans[0], case);
            }
            let text = assert_metric("client");
            assert!(text.contains("server_address=\"api.example\""));
            assert!(text.contains("server_port=\"443\""));
            assert!(text.contains("error_type=\"404\""));
            assert_eq!(get_health_snapshot().emitted_metrics, cases.len() as u64);
        });
    }

    #[test]
    fn sends_child_span_headers_and_returns_error_status_unchanged() {
        run(async {
            let capture = Capture::start(1.);
            let client = client();
            let (url, worker) = local_server(404);
            let request = client
                .get(url)
                .header("tracestate", "old=bad")
                .build()
                .unwrap();
            let _bound = bind_propagation_context(extract_w3c_context(
                Some(PARENT),
                Some("vendor=ok"),
                None,
            ));
            let response = send(&client, request).await.unwrap();
            assert_eq!(response.status(), 404);
            assert_eq!(response.text().await.unwrap(), "ok");
            let sent = worker.join().unwrap();
            let spans = capture.take();
            assert_eq!(spans.len(), 1);
            let span = &spans[0];
            assert_eq!(span.span_kind, SpanKind::Client);
            assert_eq!(span.parent_span_id.to_string(), "00f067aa0ba902b7");
            assert_eq!(span.span_context.trace_id().to_string(), TRACE);
            assert!(matches!(span.status, Status::Error { .. }));
            assert!(span.events.is_empty());
            assert!(!format!("{span:?}").contains("secret"));
            assert!(sent.contains(&format!(
                "traceparent: 00-{TRACE}-{}-01",
                span.span_context.span_id()
            )));
            assert!(sent.contains("tracestate: vendor=ok"));
            assert!(!sent.contains("old=bad"));
            assert!(sent.contains("/items?token=secret"));
        });
    }

    #[test]
    fn reqwest_error_includes_url_only_for_the_caller() {
        run(async {
            let capture = Capture::start(1.);
            let client = client();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!(
                "http://{}/items?token=secret",
                listener.local_addr().unwrap()
            );
            drop(listener);
            let request = client.get(&url).build().unwrap();
            let error = send(&client, request).await.unwrap_err();
            assert!(error.is_connect());
            assert_eq!(error.url().unwrap().as_str(), url);
            let spans = capture.take();
            assert_eq!(spans.len(), 1);
            let span = &spans[0];
            assert!(matches!(span.status, Status::Error { .. }));
            assert_eq!(span.events.len(), 1);
            assert_eq!(
                span.events[0].attributes[0].value.to_string(),
                std::any::type_name::<reqwest::Error>()
            );
            assert!(!format!("{span:?}").contains("secret"));
            assert_eq!(get_health_snapshot().emitted_metrics, 1);
        });
    }
}
