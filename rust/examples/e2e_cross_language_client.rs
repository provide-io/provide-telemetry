// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

#[cfg(feature = "otel-plain-http")]
use std::collections::HashMap;
#[cfg(feature = "otel-plain-http")]
use std::env;
#[cfg(feature = "otel-plain-http")]
use std::io::{Read, Write};
#[cfg(feature = "otel-plain-http")]
use std::net::TcpStream;

#[cfg(feature = "otel-plain-http")]
use opentelemetry::global;
#[cfg(feature = "otel-plain-http")]
use opentelemetry::trace::{Span, TraceContextExt, Tracer as _, TracerProvider as _};

#[cfg(feature = "otel-plain-http")]
#[path = "support/e2e_shared.rs"]
mod e2e_shared;

#[cfg(feature = "otel-plain-http")]
fn main() {
    if let Err(message) = run() {
        eprintln!("[rust-e2e-client] fatal: {message}");
        std::process::exit(1);
    }
}

#[cfg(not(feature = "otel-plain-http"))]
fn main() {}

#[cfg(feature = "otel-plain-http")]
fn run() -> Result<(), String> {
    let backend_url =
        env::var("E2E_BACKEND_URL").map_err(|_| "E2E_BACKEND_URL is required".to_string())?;
    let provider = e2e_shared::init_tracer_provider("rust-e2e-client")?;
    let tracer = provider.tracer("rust.e2e.client");

    let span = tracer.start("rust.e2e.cross_language_request");
    let trace_id = span.span_context().trace_id().to_string();
    let cx = opentelemetry::Context::current_with_span(span);

    let mut headers = HashMap::new();
    global::get_text_map_propagator(|propagator| {
        propagator.inject_context(&cx, &mut e2e_shared::HeaderInjector::new(&mut headers));
    });

    send_get(&backend_url, "/traced", headers)?;

    cx.span().end();
    provider
        .force_flush()
        .map_err(|err| format!("force flush failed: {err}"))?;
    provider
        .shutdown()
        .map_err(|err| format!("shutdown failed: {err}"))?;

    println!("TRACE_ID={trace_id}");
    Ok(())
}

#[cfg(feature = "otel-plain-http")]
fn send_get(backend_url: &str, path: &str, headers: HashMap<String, String>) -> Result<(), String> {
    let authority = backend_url
        .strip_prefix("http://")
        .ok_or_else(|| "only http:// backend URLs are supported".to_string())?;
    let mut stream = TcpStream::connect(authority)
        .map_err(|err| format!("failed to connect to backend: {err}"))?;
    let mut request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n");
    for (key, value) in headers {
        request.push_str(&format!("{key}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .map_err(|err| format!("failed to write request: {err}"))?;

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|err| format!("failed to read response: {err}"))?;
    if !response.starts_with("HTTP/1.1 200") && !response.starts_with("HTTP/1.0 200") {
        let status = response.lines().next().unwrap_or("unknown response");
        return Err(format!("backend returned {status}"));
    }
    Ok(())
}
