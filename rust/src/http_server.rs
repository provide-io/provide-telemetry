// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Tower middleware for Axum. Apply it to the completed router with
//! `Router::layer` so the matched route template is available on entry.

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::MatchedPath;
use axum::http::{Request, Response};
use http_body::{Frame, SizeHint};
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use tower::{Layer, Service};

use crate::context::current_bindings;
use crate::http_trace::{method_names, HttpTrace, SERVER};
use crate::propagation::{bind_parent, extract_w3c_context, parse_baggage};
use crate::{SpanKind, SpanOptions};

/// Continue incoming traces by default. Disable trust at a public boundary
/// to ignore traceparent, tracestate and baggage while keeping explicit IDs.
#[derive(Clone, Copy, Debug)]
pub struct TelemetryLayer {
    pub trust_incoming_trace: bool,
}

impl Default for TelemetryLayer {
    fn default() -> Self {
        Self {
            trust_incoming_trace: true,
        }
    }
}

impl<S> Layer<S> for TelemetryLayer {
    type Service = TelemetryService<S>;

    fn layer(&self, inner: S) -> Self::Service {
        TelemetryService {
            inner,
            options: *self,
        }
    }
}

#[derive(Clone, Debug)]
pub struct TelemetryService<S> {
    inner: S,
    options: TelemetryLayer,
}

fn start<B>(req: &Request<B>, options: TelemetryLayer) -> HttpTrace {
    let header = |name: &str| {
        req.headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .filter(|s| !s.is_empty())
    };
    let incoming = if options.trust_incoming_trace {
        extract_w3c_context(
            header("traceparent"),
            header("tracestate"),
            header("baggage"),
        )
    } else {
        Default::default()
    };
    let mut bindings = current_bindings();
    let snapshot = &mut bindings.snapshot;
    snapshot.fields.retain(|key, _| {
        !matches!(key.as_str(), "traceparent" | "tracestate" | "baggage")
            && !key.starts_with("baggage.")
    });
    let request_id = header("x-request-id")
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    snapshot
        .fields
        .insert("request_id".into(), request_id.into());
    snapshot.session_id = header("x-session-id")
        .map(str::to_owned)
        .or_else(|| parse_baggage(incoming.baggage.as_deref()?).remove("session_id"));
    snapshot.fields.remove("session_id");
    if let Some(id) = &snapshot.session_id {
        snapshot
            .fields
            .insert("session_id".into(), id.clone().into());
    }
    // Keep raw headers out of log fields. An existing local span owns the
    // request even when it was installed directly through the OTel API.
    #[cfg(feature = "otel-plain-http")]
    let _clear_remote = match crate::propagation::live_span() {
        // The host may already have extracted a remote parent. Only headers
        // accepted by this layer can select the remote parent of a request.
        Some(sc) if sc.is_remote() => Some(opentelemetry::Context::new().attach()),
        Some(local) => {
            snapshot.trace_id = Some(local.trace_id().to_string());
            snapshot.span_id = Some(local.span_id().to_string());
            bindings.local = true;
            None
        }
        None => None,
    };
    if bindings.local {
        return HttpTrace::start("", SpanOptions::default(), bindings, None);
    }
    bind_parent(&mut bindings, &incoming);
    let (name, method) = method_names(req.method().as_str());
    let mut attributes = BTreeMap::from([
        ("http.request.method".into(), method.into()),
        (
            "url.scheme".into(),
            req.uri().scheme_str().unwrap_or("http").into(),
        ),
        ("url.path".into(), req.uri().path().into()),
    ]);
    let name = if let Some(route) = req.extensions().get::<MatchedPath>() {
        attributes.insert("http.route".into(), route.as_str().into());
        format!("{name} {}", route.as_str())
    } else {
        name.to_owned()
    };
    let options = SpanOptions {
        kind: SpanKind::Server,
        attributes,
        links: Vec::new(),
    };
    HttpTrace::start(&name, options, bindings, Some(SERVER))
}

impl<S, B> Service<Request<B>> for TelemetryService<S>
where
    S: Service<Request<B>, Response = Response<Body>>,
    S::Future: Send + 'static,
{
    type Response = Response<Body>;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: Request<B>) -> Self::Future {
        let mut operation = start(&req, self.options);
        let future = operation.active.scope.enter(|| self.inner.call(req));
        Box::pin(async move {
            match operation.active.scope.run(future).await {
                Ok(response) => {
                    operation.status(response.status().as_u16());
                    Ok(response.map(|body| {
                        if body.is_end_stream() {
                            body
                        } else {
                            Body::new(ResponseBody {
                                body,
                                operation: Some(operation),
                            })
                        }
                    }))
                }
                Err(error) => {
                    operation.error(&error);
                    Err(error)
                }
            }
        })
    }
}

struct ResponseBody {
    body: Body,
    operation: Option<HttpTrace>,
}

impl HttpBody for ResponseBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        let Some(op) = &mut this.operation else {
            return Poll::Ready(None);
        };
        let frame = op
            .active
            .scope
            .enter(|| Pin::new(&mut this.body).poll_frame(cx));
        match &frame {
            Poll::Ready(Some(Err(error))) => op.error(error),
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Some(Ok(_))) if !this.body.is_end_stream() => return frame,
            _ => {}
        }
        this.operation.take();
        frame
    }

    fn is_end_stream(&self) -> bool {
        self.operation.is_none()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
#[path = "http_server_tests.rs"]
mod tests;
