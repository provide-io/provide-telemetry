// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! TracerProvider lifecycle + span helpers.
//!
//! Only compiled under the `otel` cargo feature. Implements the
//! "OTel SDK behind our policy gates" architecture: callers continue
//! to go through `tracer::trace()` (which gates on consent / sampling /
//! backpressure first); when a tracer provider is present
//! the span lifecycle in `crate::span` calls [`start_span_under`] from this
//! module instead of producing a fallback span.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use std::str::FromStr;

use opentelemetry::global;
use opentelemetry::trace::{
    Span, SpanContext, SpanId, Status, TraceContextExt, TraceFlags, TraceId, TraceState, Tracer,
};
use opentelemetry::{Context, KeyValue};
#[cfg(feature = "otel-grpc")]
use opentelemetry_otlp::WithTonicConfig;
use opentelemetry_otlp::{Protocol, RetryPolicy, SpanExporter, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::trace::span_processor_with_async_runtime::BatchSpanProcessor;
use opentelemetry_sdk::trace::{Sampler, SdkTracerProvider};
use opentelemetry_sdk::Resource;

use crate::config::TelemetryConfig;
use crate::context::ContextSnapshot;
use crate::errors::TelemetryError;
use crate::propagation::{bound_sampled, is_w3c_id};

use super::async_runtime::ProvideTokioRuntime;
use super::endpoint::{resolve_protocol, validate_optional_endpoint, OtlpProtocol};
#[cfg(feature = "otel-grpc")]
use super::grpc::metadata_from_headers;
use super::map_exporter_build;
use super::resilient::ResilientSpanExporter;
#[cfg(feature = "otel-grpc")]
use super::tls::tonic_tls;
use super::tls::{exporter_tls, http_client};

#[derive(Clone)]
pub(super) struct InstalledTracerProvider {
    pub(super) provider: Arc<SdkTracerProvider>,
    runtime: ProvideTokioRuntime,
}

static TRACER_PROVIDER: OnceLock<Mutex<Option<InstalledTracerProvider>>> = OnceLock::new();

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only swap in Mutex::default().
fn empty_tracer_provider_mutex() -> Mutex<Option<InstalledTracerProvider>> {
    Mutex::new(None)
}

pub(super) fn tracer_provider_slot() -> &'static Mutex<Option<InstalledTracerProvider>> {
    TRACER_PROVIDER.get_or_init(empty_tracer_provider_mutex)
}

#[cfg(test)]
pub(super) fn install_tracer_provider_for_tests(provider: SdkTracerProvider) {
    *crate::_lock::lock(tracer_provider_slot()) = Some(InstalledTracerProvider {
        provider: Arc::new(provider),
        runtime: ProvideTokioRuntime::test(),
    });
}

/// Build the OTLP `SpanExporter` from `cfg.tracing` settings.
fn build_exporter(cfg: &TelemetryConfig) -> Result<SpanExporter, TelemetryError> {
    let protocol = resolve_protocol(&cfg.tracing.otlp_protocol)?;
    let timeout = Duration::from_secs_f64(cfg.exporter.traces_timeout_seconds);

    match protocol {
        OtlpProtocol::HttpProtobuf | OtlpProtocol::HttpJson => {
            let http_protocol = http_protocol_for(protocol);
            let mut builder = SpanExporter::builder()
                .with_http()
                .with_protocol(http_protocol)
                .with_timeout(timeout)
                // Retries belong to the SDK's resilience policy; the exporter's own would stack on them.
                .with_retry_policy(RetryPolicy::disabled());
            let endpoint = validate_optional_endpoint(cfg.tracing.otlp_endpoint.as_ref())?;
            if let Some(endpoint) = endpoint {
                builder = builder.with_endpoint(endpoint);
            }
            if trace_headers_configured(cfg) {
                builder = builder.with_headers(cfg.tracing.otlp_headers.clone());
            }
            if let Some(tls) = exporter_tls("TRACES")? {
                builder = builder.with_http_client(http_client(&tls, timeout)?);
            }
            map_exporter_build(builder.build(), "traces")
        }
        #[cfg(feature = "otel-grpc")]
        OtlpProtocol::Grpc => {
            let mut builder = SpanExporter::builder()
                .with_tonic()
                .with_timeout(timeout)
                .with_retry_policy(RetryPolicy::disabled());
            let endpoint = validate_optional_endpoint(cfg.tracing.otlp_endpoint.as_ref())?;
            if let Some(endpoint) = endpoint {
                builder = builder.with_endpoint(endpoint);
            }
            if trace_headers_configured(cfg) {
                builder = builder.with_metadata(metadata_from_headers(&cfg.tracing.otlp_headers)?);
            }
            if let Some(tls) = exporter_tls("TRACES")? {
                builder = builder.with_tls_config(tonic_tls(&tls));
            }
            map_exporter_build(builder.build(), "traces")
        }
    }
}

fn http_protocol_for(protocol: OtlpProtocol) -> Protocol {
    if protocol == OtlpProtocol::HttpJson {
        Protocol::HttpJson
    } else {
        Protocol::HttpBinary
    }
}

fn trace_headers_configured(cfg: &TelemetryConfig) -> bool {
    !cfg.tracing.otlp_headers.is_empty()
}

/// Build the ParentBased(TraceIdRatioBased) sampler for the effective rate.
pub(crate) fn sdk_trace_sampler(rate: f64) -> Sampler {
    let rate = rate.clamp(0.0, 1.0);
    let root = if rate <= 0.0 {
        Sampler::AlwaysOff
    } else if rate >= 1.0 {
        Sampler::AlwaysOn
    } else {
        Sampler::TraceIdRatioBased(rate)
    };
    Sampler::ParentBased(Box::new(root))
}

/// Build and register the SDK `TracerProvider`. After this returns
/// `Ok`, [`start_span_under`] produces real OTel spans backed by the
/// installed batch processor.
///
/// Honours `cfg.exporter.traces_fail_open`: if exporter construction
/// fails and `fail_open` is true, logs to stderr and returns Ok so
/// telemetry emission silently degrades to noop instead of crashing
/// the host process.
pub(super) fn install_tracer_provider(
    cfg: &TelemetryConfig,
    resource: Resource,
) -> Result<bool, TelemetryError> {
    if !cfg.tracing.enabled {
        shutdown_tracer_provider(None);
        return Ok(false);
    }
    if cfg.tracing.otlp_endpoint.is_none() {
        shutdown_tracer_provider(None);
        return Ok(false);
    }

    // TLS files that cannot be loaded leave the exporter unbuilt without
    // failing setup; setup reports them as setup_error.
    if !super::tls::ready("TRACES") {
        return Ok(false);
    }
    let exporter_result = build_exporter(cfg);
    let exporter = match exporter_result {
        Ok(e) => e,
        Err(err) => {
            crate::health::set_setup_error(Some(err.message.clone()));
            if cfg.exporter.traces_fail_open {
                eprintln!("provide_telemetry: traces exporter init failed (fail_open=true): {err}");
                return Ok(false);
            }
            return Err(err);
        }
    };

    let runtime = ProvideTokioRuntime::traces();
    let processor =
        BatchSpanProcessor::builder(ResilientSpanExporter::new(exporter), runtime).build();
    // SDK sampler is the single sampling authority for live OTel spans.
    // Facade tracer::trace() skips ShouldSample when a provider is installed.
    let sampler = sdk_trace_sampler(cfg.sampling.traces_rate.min(cfg.tracing.sample_rate));
    let provider = SdkTracerProvider::builder()
        .with_resource(resource)
        .with_span_processor(processor)
        .with_sampler(sampler)
        .build();

    let arc = Arc::new(provider);
    global::set_tracer_provider(arc.as_ref().clone());
    *crate::_lock::lock(tracer_provider_slot()) = Some(InstalledTracerProvider {
        provider: arc,
        runtime,
    });
    Ok(true)
}

/// Shut down the installed `TracerProvider`. Safe to
/// call when no provider has been installed (no-op).
///
/// `timeout_seconds` is the caller's remaining budget; `None` uses the
/// configured one. `SdkTracerProvider::shutdown` takes no timeout of its own, so
/// without the bound an unreachable collector holds the caller for the SDK's
/// 30s batch-worker join.
pub(super) fn shutdown_tracer_provider(timeout_seconds: Option<f64>) {
    let mut guard = crate::_lock::lock(tracer_provider_slot());
    let provider = guard.take();
    drop(guard);
    if let Some(installed) = provider {
        super::bounded_teardown("traces", timeout_seconds, move || {
            do_shutdown_tracer_provider(installed);
        });
    }
}

fn do_shutdown_tracer_provider(installed: InstalledTracerProvider) {
    installed.runtime.quiesce();
    let _ = installed.provider.force_flush();
    if let Err(err) = installed.provider.shutdown() {
        eprintln!("provide_telemetry: traces shutdown failed: {err:?}");
    }
    installed.runtime.quiesce();
}

pub(crate) fn tracer_provider_installed() -> bool {
    crate::_lock::lock(tracer_provider_slot()).is_some()
}

/// A span the SDK started, inside the context that makes it current.
pub(crate) struct StartedSpan {
    pub context: Context,
    pub trace_id: String,
    pub span_id: String,
}

/// The remote parent the bound trace ids describe, when they are W3C ids. The
/// sampled flag and the tracestate come from the bound inbound headers.
fn bound_span_context(snapshot: &ContextSnapshot) -> Option<SpanContext> {
    let trace_id = snapshot
        .trace_id
        .as_deref()
        .filter(|id| is_w3c_id(id, 32))?;
    let span_id = snapshot.span_id.as_deref().filter(|id| is_w3c_id(id, 16))?;
    let flags = if bound_sampled(snapshot, trace_id) {
        TraceFlags::SAMPLED
    } else {
        TraceFlags::NOT_SAMPLED
    };
    let trace_state = snapshot
        .fields
        .get("tracestate")
        .and_then(serde_json::Value::as_str)
        .and_then(|header| TraceState::from_str(header).ok())
        .unwrap_or_default();
    Some(SpanContext::new(
        TraceId::from_hex(trace_id).expect("validated trace id"),
        SpanId::from_hex(span_id).expect("validated span id"),
        flags,
        true,
        trace_state,
    ))
}

/// The context a new span is a child of.
///
/// The bound trace ids decide, because they are what log records are stamped
/// with. When they name the span OpenTelemetry has as current, that span is
/// the parent. When they name another one (bound from inbound headers, or set
/// by hand) it becomes a remote parent. When there are none, whatever
/// OpenTelemetry has as current is the parent.
fn parent_context(snapshot: &ContextSnapshot) -> Context {
    let current = Context::current();
    let Some(bound) = bound_span_context(snapshot) else {
        return current;
    };
    let is_current = {
        let active = current.span();
        let active = active.span_context();
        active.trace_id() == bound.trace_id() && active.span_id() == bound.span_id()
    };
    if is_current {
        return current;
    }
    current.with_remote_span_context(bound)
}

/// Start a span via the global `TracerProvider`, as a child of what
/// `snapshot` and the current OpenTelemetry context make current.
pub(crate) fn start_span_under(name: &str, snapshot: &ContextSnapshot) -> StartedSpan {
    let parent = parent_context(snapshot);
    let tracer = global::tracer("provide.telemetry");
    let span = tracer.start_with_context(name.to_string(), &parent);
    let trace_id = span.span_context().trace_id().to_string();
    let span_id = span.span_context().span_id().to_string();
    StartedSpan {
        context: parent.with_span(span),
        trace_id,
        span_id,
    }
}

pub(crate) fn set_span_attributes(context: &Context, attributes: Vec<(String, String)>) {
    let span = context.span();
    for (key, value) in attributes {
        span.set_attribute(KeyValue::new(key, value));
    }
}

pub(crate) fn record_span_error(context: &Context, message: String) {
    let span = context.span();
    span.add_event(
        "exception",
        vec![KeyValue::new("exception.message", message.clone())],
    );
    span.set_status(Status::error(message));
}

/// End the span. Clones of the context may outlive it; the span does not.
pub(crate) fn end_span(context: &Context) {
    context.span().end();
}

/// Whether the span OpenTelemetry has as current is sampled, when it is the
/// span these ids name.
pub(crate) fn active_span_sampled(trace_id: &str, span_id: &str) -> Option<bool> {
    let current = Context::current();
    let active = current.span();
    let active = active.span_context();
    (active.trace_id().to_string() == trace_id && active.span_id().to_string() == span_id)
        .then(|| active.is_sampled())
}

#[cfg(test)]
#[path = "traces_tests.rs"]
mod tests;
