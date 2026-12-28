// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! An axum service instrumented with provide-telemetry.
//!
//! One middleware does the per-request work: it binds the caller's trace
//! context, opens the request span, and records the RED metrics under the
//! route template. Handlers add child spans, carry the context into spawned
//! tasks and blocking threads, and send trace headers on outgoing calls.

use std::collections::BTreeMap;
use std::time::Instant;

use axum::body::Body;
use axum::extract::{MatchedPath, Path, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::json;

use provide_telemetry::{
    bind_context, bind_propagation_context, capture_context, extract_w3c_context, get_logger,
    get_trace_context, inject_traceparent, metrics_handler, record_red_metrics, trace_async,
};

/// What the handlers share: where the upstream service is, and a client for it.
#[derive(Clone)]
pub struct AppState {
    pub upstream_url: String,
    pub client: reqwest::Client,
}

/// The service's routes, with the telemetry middleware around the API ones.
/// `/metrics` is outside it, so scrapes are not counted as requests.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/items/{id}", get(get_item))
        .route_layer(middleware::from_fn(request_telemetry))
        .route("/metrics", get(metrics))
        .with_state(state)
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// One request: the caller's trace context, a span, RED metrics.
async fn request_telemetry(request: Request, next: Next) -> Response {
    // The route template, not the path: `/items/{id}` is one series, while
    // `/items/17`, `/items/18`, ... would be one series each.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map_or("unmatched", MatchedPath::as_str)
        .to_string();
    let method = request.method().as_str().to_string();
    let headers = request.headers();
    let inbound = extract_w3c_context(
        header_text(headers, "traceparent"),
        header_text(headers, "tracestate"),
        header_text(headers, "baggage"),
    );
    let started = Instant::now();

    // A scope of its own: what is bound for this request is gone when the
    // request is, even though the connection's task goes on to serve the next.
    let span_route = route.clone();
    let span_method = method.clone();
    let response = capture_context()
        .scope(async move {
            let _caller = bind_propagation_context(inbound);
            let _fields = bind_context([("http.route", json!(span_route.clone()))]);
            trace_async("http.request", |span| async move {
                span.set_attribute("http.route", &span_route);
                span.set_attribute("http.request.method", &span_method);
                let response = next.run(request).await;
                let status = response.status();
                span.set_attribute("http.response.status_code", status.as_str());
                if status.is_server_error() {
                    span.record_error(&format!("HTTP {status}"));
                }
                response
            })
            .await
        })
        .await;

    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    record_red_metrics(&route, &method, response.status().as_u16(), elapsed_ms);
    response
}

fn checksum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0_u32, |sum, byte| {
        sum.wrapping_mul(31).wrapping_add(u32::from(*byte))
    })
}

async fn get_item(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    let log = get_logger(Some("items"));
    let trace_id = get_trace_context()
        .get("trace_id")
        .cloned()
        .flatten()
        .unwrap_or_default();

    // A child span around the outgoing call. The headers name this span, so
    // the upstream's spans become its children.
    let upstream = trace_async("upstream.get_price", |span| async move {
        let mut trace_headers: Vec<(String, String)> = Vec::new();
        inject_traceparent(&mut trace_headers);
        let mut call = state
            .client
            .get(format!("{}/price/{id}", state.upstream_url));
        for (name, value) in trace_headers {
            call = call.header(name, value);
        }
        match call.send().await {
            Ok(reply) => reply.text().await.unwrap_or_default(),
            Err(error) => {
                span.record_error(&error.to_string());
                String::new()
            }
        }
    })
    .await;

    // CPU-bound work on the blocking pool, inside the request's context: the
    // log line it writes carries the request's trace id.
    let context = capture_context();
    let payload = upstream.clone().into_bytes();
    let sum = tokio::task::spawn_blocking(move || {
        context.run(|| {
            let sum = checksum(&payload);
            get_logger(Some("items")).info_fields(
                "items.checksum.done",
                &BTreeMap::from([("checksum".to_string(), json!(sum))]),
            );
            sum
        })
    })
    .await
    .unwrap_or_default();

    // Work that outlives the response, also inside the request's context.
    tokio::spawn(
        capture_context().scope(trace_async("items.audit", |_span| async {
            tokio::task::yield_now().await;
            get_logger(Some("items")).info("items.audit.done");
        })),
    );

    log.info_fields(
        "items.get.ok",
        &BTreeMap::from([("upstream_bytes".to_string(), json!(upstream.len()))]),
    );
    let body = json!({ "trace_id": trace_id, "upstream": upstream, "checksum": sum });
    (
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

/// `GET /metrics`: the crate's framework-neutral handler behind an axum route.
async fn metrics(request: Request) -> Response {
    let accept = header_text(request.headers(), "accept");
    let reply = metrics_handler(request.method().as_str(), accept);
    let mut response = Response::new(Body::from(reply.body));
    *response.status_mut() =
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in reply.headers {
        if let Ok(value) = value.parse() {
            response.headers_mut().insert(name, value);
        }
    }
    response
}

/// Resolves on SIGINT, and on SIGTERM where there is one.
pub async fn shutdown_signal() {
    let interrupt = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => tokio::select! {
                _ = interrupt => {}
                _ = terminate.recv() => {}
            },
            Err(_) => {
                let _ = interrupt.await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = interrupt.await;
    }
}
