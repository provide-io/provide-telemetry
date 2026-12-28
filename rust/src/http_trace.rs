// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;
use std::time::Instant;

use crate::context::Bindings;
use crate::tracer::ActiveTrace;
use crate::{histogram, SpanOptions};

pub const CLIENT: &str = "http.client.request.duration";
#[cfg(feature = "tower")]
pub const SERVER: &str = "http.server.request.duration";
const BOUNDARIES: &[f64] = &[
    0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1., 2.5, 5., 7.5, 10.,
];

pub fn method_names(method: &str) -> (&str, &str) {
    match method {
        "CONNECT" | "DELETE" | "GET" | "HEAD" | "OPTIONS" | "PATCH" | "POST" | "PUT" | "TRACE" => {
            (method, method)
        }
        _ => ("HTTP", "_OTHER"),
    }
}

/// Independent of trace admission. Ending the operation on drop covers
/// handler errors, unwinding, cancelled futures and dropped response bodies.
pub struct HttpTrace {
    pub active: ActiveTrace,
    started: Instant,
    metric: Option<&'static str>,
    labels: BTreeMap<String, String>,
    status: Option<u16>,
    exception: Option<&'static str>,
}

impl HttpTrace {
    pub fn start(
        name: &str,
        options: SpanOptions,
        bindings: Bindings,
        metric: Option<&'static str>,
    ) -> Self {
        let started = Instant::now();
        let labels = options
            .attributes
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "url.path" | "url.full"))
            .map(|(key, value)| {
                (
                    key.clone(),
                    match value {
                        serde_json::Value::String(text) => text.clone(),
                        other => other.to_string(),
                    },
                )
            })
            .collect();
        let active = if metric.is_some() {
            ActiveTrace::start(name, options, bindings)
        } else {
            ActiveTrace::passthrough(bindings)
        };
        Self {
            active,
            started,
            metric,
            labels,
            status: None,
            exception: None,
        }
    }

    pub fn status(&mut self, code: u16) {
        self.status = Some(code);
    }

    pub fn error<E>(&mut self, _: &E) {
        self.exception = Some(std::any::type_name::<E>());
    }

    #[cfg(feature = "otel-plain-http")]
    fn finish_span(&self) {
        use opentelemetry::{
            trace::{Status, TraceContextExt},
            KeyValue,
        };
        if !self.active.owns_span {
            return;
        }
        let span = self.active.scope.otel.span();
        if let Some(code) = self.status {
            span.set_attribute(KeyValue::new("http.response.status_code", i64::from(code)));
        }
        if let Some(error) = self.labels.get("error.type") {
            span.set_attribute(KeyValue::new("error.type", error.clone()));
            span.set_status(Status::error(""));
        }
        if let Some(kind) = self.exception {
            span.add_event("exception", vec![KeyValue::new("exception.type", kind)]);
        }
    }
}

impl Drop for HttpTrace {
    fn drop(&mut self) {
        let Some(metric) = self.metric else { return };
        let elapsed = self.started.elapsed().as_secs_f64();
        if std::thread::panicking() {
            self.exception = Some("panic");
        }
        if let Some(code) = self.status {
            self.labels
                .insert("http.response.status_code".into(), code.to_string());
            if (500..600).contains(&code) || (metric == CLIENT && (400..500).contains(&code)) {
                self.labels.insert("error.type".into(), code.to_string());
            }
        }
        if let Some(kind) = self.exception {
            self.labels.insert("error.type".into(), kind.to_owned());
        }
        #[cfg(feature = "otel-plain-http")]
        self.finish_span();
        histogram(metric, None, Some("s"))
            .with_boundaries(BOUNDARIES)
            .record(elapsed, Some(std::mem::take(&mut self.labels)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_are_case_sensitive_and_bounded() {
        for name in [
            "CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE",
        ] {
            assert_eq!(method_names(name), (name, name));
        }
        for name in ["get", "Other", "BREW"] {
            assert_eq!(method_names(name), ("HTTP", "_OTHER"));
        }
    }
}
