// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The example service end to end, in one process: a request with a
//! `traceparent` goes in, the upstream sees a child of it, `/metrics` serves
//! the request series with labels and buckets, and an OTLP receiver on plain
//! HTTP gets traces, metrics and logs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::routing::{get, post};
use axum::Router;

use async_service_example::{router, AppState};
use provide_telemetry::{flush_telemetry, setup_telemetry, shutdown_telemetry, TelemetryConfig};

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const CALLER_SPAN_ID: &str = "00f067aa0ba902b7";

type Received = Arc<Mutex<Vec<(String, Vec<u8>)>>>;

async fn serve(app: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let address = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await.expect("serve") });
    format!("http://{address}")
}

/// An OTLP/HTTP receiver that keeps what it is sent, by signal.
fn otlp_receiver(received: Received) -> Router {
    async fn accept(
        State(received): State<Received>,
        Path(signal): Path<String>,
        body: Bytes,
    ) -> &'static str {
        received.lock().expect("lock").push((signal, body.to_vec()));
        ""
    }
    Router::new()
        .route("/v1/{signal}", post(accept))
        .with_state(received)
}

/// An upstream that answers with the `traceparent` it was called with.
fn upstream() -> Router {
    async fn price(headers: HeaderMap) -> String {
        headers
            .get("traceparent")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string()
    }
    Router::new().route("/price/{id}", get(price))
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_is_traced_measured_and_exported() {
    let received: Received = Arc::default();
    let collector = serve(otlp_receiver(Arc::clone(&received))).await;
    let upstream_url = serve(upstream()).await;

    let env = HashMap::from([
        ("PROVIDE_TELEMETRY_SERVICE_NAME", "async-service-example"),
        ("OTEL_METRICS_EXPORTER", "prometheus,otlp"),
        ("OTEL_EXPORTER_OTLP_ENDPOINT", collector.as_str()),
        ("PROVIDE_LOG_FORMAT", "json"),
    ])
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    setup_telemetry(Some(TelemetryConfig::from_map(&env).expect("config"))).expect("setup");

    let client = reqwest::Client::new();
    let service = serve(router(AppState {
        upstream_url,
        client: client.clone(),
    }))
    .await;

    // Two requests on one connection, the second without a caller's trace.
    let traced: serde_json::Value = serde_json::from_str(
        &client
            .get(format!("{service}/items/17"))
            .header("traceparent", format!("00-{TRACE_ID}-{CALLER_SPAN_ID}-01"))
            .header("tracestate", "vendor=value")
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
    )
    .expect("json");
    let untraced: serde_json::Value = serde_json::from_str(
        &client
            .get(format!("{service}/items/18"))
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
    )
    .expect("json");

    // The handler ran inside the caller's trace.
    assert_eq!(traced["trace_id"], TRACE_ID);
    // The upstream was called with a child of it: same trace, another span, sampled.
    let outgoing = traced["upstream"].as_str().expect("upstream traceparent");
    let parts: Vec<&str> = outgoing.split('-').collect();
    assert_eq!(parts.len(), 4, "{outgoing}");
    assert_eq!(
        (parts[0], parts[1], parts[3]),
        ("00", TRACE_ID, "01"),
        "{outgoing}"
    );
    assert_ne!(parts[2], CALLER_SPAN_ID, "{outgoing}");
    // Nothing of the first request is left for the second one.
    let other_trace = untraced["trace_id"].as_str().expect("trace id");
    assert_eq!(other_trace.len(), 32, "{untraced}");
    assert_ne!(other_trace, TRACE_ID);

    // The pull endpoint has the request series, by route template, with buckets.
    let scrape = client
        .get(format!("{service}/metrics"))
        .send()
        .await
        .expect("scrape");
    assert_eq!(scrape.status().as_u16(), 200);
    let metrics = scrape.text().await.expect("metrics");
    let requests = metrics
        .lines()
        .find(|line| line.starts_with("http_requests_total{"))
        .unwrap_or_else(|| panic!("no request counter in:\n{metrics}"));
    assert!(requests.contains(r#"route="/items/{id}""#), "{requests}");
    assert!(requests.contains(r#"method="GET""#), "{requests}");
    assert!(requests.contains(r#"status_code="200""#), "{requests}");
    assert!(requests.ends_with(" 2"), "{requests}");
    assert!(
        metrics.lines().any(|line| {
            line.starts_with("http_request_duration_ms_milliseconds_bucket{")
                && line.contains(r#"route="/items/{id}""#)
                && line.contains(r#"le="+Inf""#)
        }),
        "no duration buckets in:\n{metrics}"
    );
    assert!(!metrics.contains("/items/17"), "raw path became a label");

    // The collector got all three signals over plain HTTP.
    tokio::task::spawn_blocking(|| flush_telemetry(Some(10.0)))
        .await
        .expect("join")
        .expect("flush");
    let batches = received.lock().expect("lock").clone();
    for signal in ["traces", "metrics", "logs"] {
        assert!(
            batches
                .iter()
                .any(|(name, body)| name == signal && !body.is_empty()),
            "no {signal} batch; got {:?}",
            batches.iter().map(|(name, _)| name).collect::<Vec<_>>()
        );
    }
    let trace_id = hex_bytes(TRACE_ID);
    let caller = hex_bytes(CALLER_SPAN_ID);
    let spans: Vec<&Vec<u8>> = batches
        .iter()
        .filter(|(name, _)| name == "traces")
        .map(|(_, body)| body)
        .collect();
    assert!(
        spans.iter().any(|body| contains(body, &trace_id)),
        "no exported span carries the caller's trace id"
    );
    assert!(
        spans.iter().any(|body| contains(body, &caller)),
        "no exported span names the caller's span as its parent"
    );
    for name in ["http.request", "upstream.get_price", "items.audit"] {
        assert!(
            spans.iter().any(|body| contains(body, name.as_bytes())),
            "span {name} was not exported"
        );
    }
    let logs: Vec<&Vec<u8>> = batches
        .iter()
        .filter(|(name, _)| name == "logs")
        .map(|(_, body)| body)
        .collect();
    for event in ["items.get.ok", "items.checksum.done", "items.audit.done"] {
        assert!(
            logs.iter().any(|body| contains(body, event.as_bytes())),
            "log record {event} was not exported"
        );
    }

    tokio::task::spawn_blocking(|| shutdown_telemetry(Some(5.0)))
        .await
        .expect("join")
        .expect("shutdown");
}
