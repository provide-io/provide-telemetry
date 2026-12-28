// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Request tracing for asynchronous reqwest clients.

use reqwest::{Client, Request, Response};
use std::collections::BTreeMap;

use crate::context::current_bindings;
use crate::http_trace::{method_names, HttpTrace, CLIENT};
use crate::{inject_traceparent, SpanKind, SpanOptions};

fn start(request: &Request) -> HttpTrace {
    let (name, method) = method_names(request.method().as_str());
    let url = request.url();
    // HTTP(S) origins never contain userinfo. Append only the escaped path,
    // so a query or fragment cannot leak into the span even on failure.
    let full = format!("{}{}", url.origin().ascii_serialization(), url.path());
    let options = SpanOptions {
        kind: SpanKind::Client,
        links: Vec::new(),
        attributes: BTreeMap::from([
            ("http.request.method".into(), method.into()),
            ("url.full".into(), full.into()),
            (
                "server.address".into(),
                url.host_str().unwrap_or_default().into(),
            ),
            (
                "server.port".into(),
                url.port_or_known_default().unwrap_or_default().into(),
            ),
        ]),
    };
    HttpTrace::start(name, options, current_bindings(), Some(CLIENT))
}

fn inject(request: &mut Request) {
    let mut headers = BTreeMap::new();
    inject_traceparent(&mut headers);
    if let Some(parent) = headers.remove("traceparent") {
        let target = request.headers_mut();
        target.insert(
            "traceparent",
            parent.parse().expect("validated traceparent"),
        );
        target.remove("tracestate");
        if let Some(state) = headers.remove("tracestate") {
            target.insert("tracestate", state.parse().expect("validated tracestate"));
        }
    }
}

/// Execute an owned request and return reqwest's response or error unchanged.
/// A request already carrying a traceparent is passed through uninstrumented.
pub async fn send(client: &Client, mut request: Request) -> reqwest::Result<Response> {
    if request.headers().contains_key("traceparent") {
        return client.execute(request).await;
    }
    let mut operation = start(&request);
    let result = operation
        .active
        .scope
        .run(async {
            inject(&mut request);
            client.execute(request).await
        })
        .await;
    match &result {
        Ok(response) => operation.status(response.status().as_u16()),
        Err(error) => operation.error(error),
    }
    result
}

#[cfg(test)]
#[path = "http_client_tests.rs"]
mod tests;
