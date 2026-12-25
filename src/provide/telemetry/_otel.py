# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Shared OpenTelemetry import/loading helpers."""

from __future__ import annotations

__all__ = [
    "attach_w3c_context",
    "build_otel_trace_sampler",
    "detach_w3c_context",
    "has_otel",
    "inject_w3c_context",
    "load_otel_logs_components",
    "load_otel_metrics_api",
    "load_otel_metrics_components",
    "load_otel_trace_api",
    "load_otel_tracing_components",
]

import importlib
import logging
from collections.abc import MutableMapping
from typing import Any, Protocol, cast

_logger = logging.getLogger(__name__)


class InstrumentationLoggingHandlerFactory(Protocol):
    def __call__(
        self,
        level: int,
        logger_provider: object | None,
        log_code_attributes: bool,
        **kwargs: object,
    ) -> logging.Handler: ...


def has_otel() -> bool:
    try:
        _import_module("opentelemetry")
        return True
    except ImportError:
        _logger.debug(
            "otel.import.not_installed"
        )  # pragma: no mutate — debug log message is non-semantic; behavior lives in the return below
        return False


def _import_module(name: str) -> Any:
    return importlib.import_module(name)


def load_otel_trace_api() -> Any | None:
    try:
        return _import_module("opentelemetry.trace")
    except ImportError:
        _logger.debug(
            "otel.trace.import_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None


def load_otel_tracing_components() -> tuple[Any, Any, Any, Any] | None:
    try:
        resource_mod = _import_module("opentelemetry.sdk.resources")
        trace_sdk_mod = _import_module("opentelemetry.sdk.trace")
        export_mod = _import_module("opentelemetry.sdk.trace.export")
        otlp_mod = _import_module("opentelemetry.exporter.otlp.proto.http.trace_exporter")
        return (
            resource_mod.Resource,
            trace_sdk_mod.TracerProvider,
            export_mod.BatchSpanProcessor,
            otlp_mod.OTLPSpanExporter,
        )
    except ImportError:
        _logger.debug(
            "otel.trace.sdk_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None


def build_otel_trace_sampler(rate: float) -> Any | None:
    """Return ParentBased(TraceIdRatioBased(rate)) or None if the SDK is unavailable."""
    try:
        sampling_mod = _import_module("opentelemetry.sdk.trace.sampling")
        clamped = max(0.0, min(1.0, rate))
        return sampling_mod.ParentBased(root=sampling_mod.TraceIdRatioBased(clamped))
    except ImportError:
        _logger.debug("otel.trace.sampler_unavailable")  # pragma: no mutate — debug log string is non-semantic
        return None


def load_otel_metrics_api() -> Any | None:
    try:
        return _import_module("opentelemetry.metrics")
    except ImportError:
        _logger.debug(
            "otel.metrics.import_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None


def load_otel_metrics_components() -> tuple[Any, Any, Any, Any] | None:
    try:
        sdk_metrics_mod = _import_module("opentelemetry.sdk.metrics")
        resources_mod = _import_module("opentelemetry.sdk.resources")
        export_mod = _import_module("opentelemetry.sdk.metrics.export")
        otlp_mod = _import_module("opentelemetry.exporter.otlp.proto.http.metric_exporter")
        return (
            sdk_metrics_mod.MeterProvider,
            resources_mod.Resource,
            export_mod.PeriodicExportingMetricReader,
            otlp_mod.OTLPMetricExporter,
        )
    except ImportError:
        _logger.debug(
            "otel.metrics.sdk_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None


def load_metric_reader_base() -> type | None:
    """The SDK's MetricReader base class, for the Prometheus pull reader."""
    try:
        reader_base: type = _import_module("opentelemetry.sdk.metrics.export").MetricReader
    except ImportError:
        return None
    return reader_base


def load_otel_logs_components() -> tuple[Any, Any, Any, Any, Any] | None:
    try:
        logs_api_mod = _import_module("opentelemetry.logs")
        sdk_logs_mod = _import_module("opentelemetry.sdk.logs")
        sdk_logs_export_mod = _import_module("opentelemetry.sdk.logs.export")
        sdk_resources_mod = _import_module("opentelemetry.sdk.resources")
        otlp_logs_mod = _import_module("opentelemetry.exporter.otlp.proto.http.log_exporter")
    except ImportError:
        _logger.debug(
            "otel.logs.sdk_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None
    # A provider needs a stdlib handler to feed it, and the only one is in
    # opentelemetry-instrumentation-logging. Without it, a provider would be
    # installed that no record can reach, so the signal counts as unavailable.
    if load_instrumentation_logging_handler() is None:
        _logger.warning("otel.logs.handler_unavailable")
        return None
    return (
        logs_api_mod,
        sdk_logs_mod,
        sdk_logs_export_mod,
        sdk_resources_mod.Resource,
        otlp_logs_mod.OTLPLogExporter,
    )


def attach_w3c_context(traceparent: str, tracestate: str | None) -> object | None:
    """Extract W3C headers into OTEL context and attach. Returns token or None."""
    try:
        propagator_mod = _import_module("opentelemetry.trace.propagation.tracecontext")
        context_mod = _import_module("opentelemetry.context")
    except ImportError:
        _logger.debug(
            "otel.propagation.attach_skipped"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None
    carrier: dict[str, str] = {"traceparent": traceparent}
    if tracestate is not None:
        carrier["tracestate"] = tracestate
    propagator = propagator_mod.TraceContextTextMapPropagator()
    ctx = propagator.extract(carrier=carrier)
    token: object = context_mod.attach(ctx)
    return token


def inject_w3c_context(carrier: MutableMapping[str, str]) -> bool:
    """Inject the current OTel span context into ``carrier`` as W3C headers.

    Returns ``True`` when the SDK propagator wrote a ``traceparent`` header
    (a valid span context is current); ``False`` when OTel is unavailable or
    there is no current span context to propagate.
    """
    try:
        propagator_mod = _import_module("opentelemetry.trace.propagation.tracecontext")
    except ImportError:
        _logger.debug(
            "otel.propagation.inject_skipped"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return False
    propagator = propagator_mod.TraceContextTextMapPropagator()
    propagator.inject(carrier=carrier)
    return "traceparent" in carrier


def detach_w3c_context(token: object | None) -> None:
    """Detach an OTEL context token."""
    if token is None:
        return
    try:
        context_mod = _import_module("opentelemetry.context")
    except ImportError:
        _logger.debug(
            "otel.propagation.detach_skipped"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return
    context_mod.detach(token)


def load_instrumentation_logging_handler() -> InstrumentationLoggingHandlerFactory | None:
    try:
        handler_mod = _import_module("opentelemetry.instrumentation.logging.handler")
        handler_cls: object | None = getattr(handler_mod, "LoggingHandler", None)
        if handler_cls is None:
            return None
        return cast(
            InstrumentationLoggingHandlerFactory, handler_cls
        )  # pragma: no cover # pragma: no mutate — typing-only cast; runtime value is a protocol-compatible class
    except ImportError:
        _logger.debug(
            "otel.instrumentation.handler_unavailable"
        )  # pragma: no mutate — debug log string is non-semantic; fallback path exercised by otel-off tests
        return None


def is_live_provider(provider: object) -> bool:
    """Return True when *provider* is a real SDK provider, not an API placeholder.

    Duck-typed on the ``force_flush``/``shutdown`` lifecycle pair that every OTel
    SDK provider implements and that neither ``ProxyTracerProvider`` nor the
    no-op providers do.

    Deliberately not an identity check against a baseline captured at setup: a
    host application's auto-instrumentation agent or vendor distro usually
    installs its provider *before* our setup runs, so it would be the baseline
    and would then be mistaken for the placeholder. Deliberately not an
    ``isinstance`` check either — the provider may come from a different
    ``opentelemetry`` distribution than the one we imported.
    """
    return callable(getattr(provider, "force_flush", None)) and callable(getattr(provider, "shutdown", None))
