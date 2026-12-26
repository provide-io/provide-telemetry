# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Metrics provider setup."""

from __future__ import annotations

import threading
import warnings
from typing import Any

from provide.telemetry import _otel
from provide.telemetry._endpoint import validate_otlp_endpoint
from provide.telemetry._otlp_session import single_attempt_session
from provide.telemetry._otlp_tls import tls_ready
from provide.telemetry._resource import build_resource
from provide.telemetry.config import TelemetryConfig
from provide.telemetry.metrics import _health_otlp, _prom_registry
from provide.telemetry.metrics import prometheus as _prometheus
from provide.telemetry.resilience import run_with_resilience
from provide.telemetry.resilient_exporter import wrap_exporter


def _has_otel_metrics() -> bool:
    return _otel.has_otel()


_HAS_OTEL_METRICS = _has_otel_metrics()
_meters: dict[str, Any] = {}
_meter_provider: Any | None = None
_meter_lock = threading.Lock()
_meter_global_set: bool = False  # True once we called set_meter_provider()
_setup_generation: int = 0
_metrics_explicitly_disabled: bool = False


def _load_otel_metrics_api() -> Any | None:
    if not _HAS_OTEL_METRICS:
        return None
    return _otel.load_otel_metrics_api()


def _load_otel_metrics_components() -> tuple[Any, Any, Any, Any] | None:
    if not _HAS_OTEL_METRICS:
        return None
    return _otel.load_otel_metrics_components()


def _refresh_otel_metrics() -> None:
    global _HAS_OTEL_METRICS
    _HAS_OTEL_METRICS = _has_otel_metrics()


def _has_meter_provider() -> bool:
    """Return True if a meter provider is installed or was ever installed (thread-safe)."""
    with _meter_lock:
        return _meter_provider is not None or _meter_global_set


def _has_live_meter_provider() -> bool:
    """Return True if a live meter provider is currently installed."""
    with _meter_lock:
        return _meter_provider is not None


def _has_effective_meter_provider() -> bool:
    """Return True if an instrument created now would reach a real meter provider.

    Distinct from :func:`_has_live_meter_provider`, which answers "did *we*
    install one" — the question reconfiguration safety turns on. This answers
    "is one in play", which includes a provider a host application installed
    itself: such a provider owns the OTel global, so ``get_meter()`` resolves it
    and measurements are recorded through it.

    Gates on ``_metrics_explicitly_disabled`` first and then delegates to the
    same predicate ``get_meter()`` gates on — in that order, because that is the
    order ``get_meter()`` uses. Skipping the disablement check would report a
    provider for a signal the caller switched off, and ``get_meter()`` would
    then hand back nothing.
    """
    if _metrics_explicitly_disabled:
        return False
    if _has_live_meter_provider():
        return True
    otel_metrics = _load_otel_metrics_api()
    if otel_metrics is None:
        return False
    with _meter_lock:
        return _has_real_meter_provider(otel_metrics)


def setup_metrics(config: TelemetryConfig) -> None:
    global _meter_provider, _meter_global_set
    global _metrics_explicitly_disabled
    if not config.metrics.enabled:
        _metrics_explicitly_disabled = True
        _prometheus.set_status(_prometheus.METRICS_DISABLED)
        return
    _metrics_explicitly_disabled = False
    from provide.telemetry.resilience import _is_running_in_event_loop

    if (
        _is_running_in_event_loop()
    ):  # pragma: no mutate — event-loop guard; both branches exercised by asyncio-specific tests
        warnings.warn(  # pragma: no mutate — best-effort warning emission; exact wording is non-semantic
            "setup_metrics() called from an active event loop; "  # pragma: no mutate — warning message string is non-semantic
            "provider initialization may stall the event loop. "  # pragma: no mutate — warning message string is non-semantic
            "Call setup_telemetry() before starting the event loop.",  # pragma: no mutate — warning message string is non-semantic
            RuntimeWarning,  # pragma: no mutate — warning category; any subclass of Warning is equivalent for the catch-all tests
            stacklevel=2,  # pragma: no mutate — stacklevel tuning; any small positive int surfaces the caller frame
        )  # pragma: no mutate — closing paren line for multi-line call; trivial
    if not _HAS_OTEL_METRICS:
        _prometheus.set_status(
            _prometheus.OTEL_MISSING if config.metrics.prometheus_reader_enabled else _prometheus.NOT_SELECTED
        )
        return

    with _meter_lock:
        if _meter_provider is not None:
            return
        gen = _setup_generation  # snapshot before releasing the lock

    # Build exporter outside the lock to avoid blocking concurrent
    # get_meter()/shutdown_metrics() callers during slow network I/O.
    components = _load_otel_metrics_components()
    otel_metrics = _load_otel_metrics_api()
    if components is None or otel_metrics is None:
        return

    provider_cls, resource_cls, reader_cls, exporter_cls = components
    readers: list[Any] = []
    if config.metrics.otlp_endpoint and config.metrics.otlp_reader_enabled and tls_ready("metrics"):
        raw_exporter = run_with_resilience(
            "metrics",
            lambda: exporter_cls(
                endpoint=validate_otlp_endpoint(config.metrics.otlp_endpoint),
                headers=config.metrics.otlp_headers,
                timeout=config.exporter.metrics_timeout_seconds or None,
                session=single_attempt_session("metrics"),
            ),
        )
        if raw_exporter is None:
            _prometheus.set_status(_prometheus.SETUP_FAILED)
            return
        # Wrap so every export() call applies retry/timeout/circuit-breaker policy.
        readers.append(reader_cls(wrap_exporter("metrics", raw_exporter)))

    pull_reader, pull_status = _prometheus_reader(config, otel_metrics)
    runtime_series = None
    if pull_reader is not None:
        readers.append(pull_reader)
        if config.metrics.prometheus.runtime:
            runtime_series = _prom_registry.runtime_source()
    resource = build_resource(config, resource_cls)
    provider = provider_cls(resource=resource, metric_readers=readers)

    with _meter_lock:
        if _meter_provider is not None or _setup_generation != gen:
            # Another thread won the race OR shutdown happened mid-build — discard ours.
            shutdown = getattr(provider, "shutdown", None)
            if callable(shutdown):
                shutdown()
            return
        otel_metrics.set_meter_provider(provider)
        if pull_reader is not None:
            _prometheus.mark_ready(pull_reader, _prometheus.options_for(config), runtime_series)
        else:
            _prometheus.set_status(pull_status)
        _meter_provider = provider
        _meter_global_set = True  # pragma: no mutate — latched True after successful provider install; boolean toggle asserted by shutdown tests
        # Clear stale meters cached before provider was set up so
        # subsequent get_meter() calls return meters from the real provider.
        _meters.clear()
        _meters["provide.telemetry"] = otel_metrics.get_meter("provide.telemetry")
    if config.metrics.health_otlp:
        _health_otlp.register(provider.get_meter("provide.telemetry"), otel_metrics.Observation)


def _prometheus_reader(config: TelemetryConfig, otel_metrics: Any) -> tuple[Any | None, str]:
    """The pull reader to attach, or None and the endpoint status to record instead.

    A live provider already on the OTel global means ours will not become
    global (OpenTelemetry sets it once per process), so instruments would never
    reach a reader on ours. It is the host's, or one an earlier setup of ours
    installed before a shutdown.
    """
    if not config.metrics.prometheus_reader_enabled:
        return None, _prometheus.NOT_SELECTED
    if _otel.is_live_provider(otel_metrics.get_meter_provider()):
        return None, _prometheus.PROCESS_LOCKED if _meter_global_set else _prometheus.HOST_PROVIDER
    base = _otel.load_metric_reader_base()
    if base is None:
        return None, _prometheus.OTEL_MISSING
    return _prometheus.pull_reader_class(base)(), _prometheus.READY


def _has_real_meter_provider(otel_metrics: Any) -> bool:
    """Return True if a usable (non-placeholder) OTel meter provider is globally available."""
    if _meter_provider is not None:
        return True
    if _meter_global_set:
        # We installed a provider but it was shut down; don't use the stale global.
        return False
    # Whatever owns the global now — ours is gone, so a live provider here is a
    # host application's, whether it was installed before or after our setup.
    return _otel.is_live_provider(
        otel_metrics.get_meter_provider()
    )  # pragma: no mutate — identity check against captured baseline; asserted by provider-swap tests


def get_meter(name: str | None = None) -> Any | None:
    if _metrics_explicitly_disabled:
        return None
    otel_metrics = _load_otel_metrics_api()
    if otel_metrics is None:
        return None
    if not _has_real_meter_provider(otel_metrics):
        return None
    meter_name = "provide.telemetry" if name is None else name
    if _meter_provider is not None:
        with _meter_lock:
            cached = _meters.get(meter_name)
            if cached is not None:
                return cached
    meter = otel_metrics.get_meter(meter_name)
    if _meter_provider is not None:
        with _meter_lock:
            _meters[meter_name] = meter
    return meter


def _set_meter_for_test(meter: Any | None) -> None:
    global _meter_provider, _meter_global_set, _setup_generation
    global _metrics_explicitly_disabled
    _meters.clear()
    if meter is not None:
        _meters["provide.telemetry"] = meter
    _meter_provider = None
    _meter_global_set = False
    _setup_generation = 0
    _metrics_explicitly_disabled = False
    _prometheus.reset_for_tests()


def shutdown_metrics(timeout_seconds: float | None = None) -> None:
    """Tear the meter provider down under a bounded deadline.

    *timeout_seconds* defaults to the configured bounded-shutdown deadline.
    See :func:`provide.telemetry.tracing.provider.shutdown_tracing` for why the
    bound is not optional.
    """
    from provide.telemetry._provider_drain import dispose_detached_provider
    from provide.telemetry.metrics import _prom_listener

    _prom_listener.stop()  # nothing is left to serve once shutdown starts
    global _meter_provider, _setup_generation
    with _meter_lock:
        _setup_generation += 1
        provider = _meter_provider
        # Detached before the drain — see shutdown_tracing for why holding the
        # lock across a bounded teardown is what made readers wait it out.
        _meters.clear()
        _meter_provider = None
    _prometheus.set_status(_prometheus.SHUT_DOWN)
    if provider is None:
        return
    dispose_detached_provider(provider, timeout_seconds)
