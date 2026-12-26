# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Prometheus pull support: the reader, its status, and the Tier 2 handler.

See prometheus_metrics in spec/telemetry-api.yaml. setup_metrics() attaches a
pull reader to the provider it builds when OTEL_METRICS_EXPORTER includes
prometheus (or the listener is requested) and records here whether the
endpoint can serve. metrics_handler() and render_prometheus() then render one
collection per request, with the health snapshot as provide_telemetry_* series,
followed by the runtime series and the registries the host attached.
Nothing here imports OpenTelemetry: the reader base class is handed in.
"""

from __future__ import annotations

import dataclasses
import logging
import threading
from collections.abc import Awaitable, Callable, Iterator, MutableMapping
from typing import Any

from provide.telemetry.exceptions import TelemetryError
from provide.telemetry.metrics import _prom_render as render
from provide.telemetry.metrics._prom_registry import RegistrySource

__all__ = [
    "attach_prometheus_registry",
    "detach_prometheus_registry",
    "metrics_handler",
    "register_health_metrics",
    "render_prometheus",
]

_logger = logging.getLogger(__name__)

NOT_SET_UP = "not_set_up"
READY = "ready"
SHUT_DOWN = "shut_down"
METRICS_DISABLED = "metrics_disabled"
HOST_PROVIDER = "host_provider"
NOT_SELECTED = "not_selected"
OTEL_MISSING = "otel_missing"
SETUP_FAILED = "setup_failed"
PROCESS_LOCKED = "process_locked"

REASONS = {
    NOT_SET_UP: "provide-telemetry: metrics are not set up yet",
    SHUT_DOWN: "provide-telemetry: telemetry has been shut down",
    METRICS_DISABLED: "provide-telemetry: metrics are disabled (PROVIDE_METRICS_ENABLED=false)",
    HOST_PROVIDER: "provide-telemetry: the host application owns the MeterProvider; serve its registry instead",
    NOT_SELECTED: "provide-telemetry: the Prometheus reader is not enabled (add prometheus to OTEL_METRICS_EXPORTER)",
    OTEL_MISSING: "provide-telemetry: the OpenTelemetry SDK is not installed (install provide-telemetry[otel])",
    SETUP_FAILED: "provide-telemetry: the metrics provider failed to start",
    PROCESS_LOCKED: (
        "provide-telemetry: OpenTelemetry allows one global MeterProvider per process and an earlier setup "
        "installed it; restart the process to change the metrics setup"
    ),
}

_lock = threading.Lock()
_status = NOT_SET_UP
# (reader, options, runtime series) while READY
_serving: tuple[Any, render.RenderOptions, RegistrySource | None] | None = None
_attached: list[RegistrySource] = []  # the host's registries, in the order attached
_duplicates_warned: set[str] = set()

# The health snapshot fields served per signal, in the spec's
# prometheus_metrics.health_metrics order: (field prefix, metric, type).
_PER_SIGNAL = (
    ("emitted", "provide_telemetry_emitted_total", "counter"),
    ("dropped", "provide_telemetry_dropped_total", "counter"),
    ("export_failures", "provide_telemetry_export_failures_total", "counter"),
    ("retries", "provide_telemetry_export_retries_total", "counter"),
    ("export_latency_ms", "provide_telemetry_export_latency_milliseconds", "gauge"),
    ("async_blocking_risk", "provide_telemetry_async_blocking_risk_total", "counter"),
    ("circuit_state", "provide_telemetry_circuit_state", "gauge"),
    ("circuit_open_count", "provide_telemetry_circuit_open_total", "counter"),
)
_SIGNALS = ("logs", "traces", "metrics")
_SETUP_ERROR = "provide_telemetry_setup_error"
_RECEIPT_FAILURES = "provide_telemetry_receipt_failures_total"
_RESERVED_FIELD_REPLACEMENTS = "provide_telemetry_reserved_field_replacements_total"
# The collector's names. Instruments of these names on the provider (from
# PROVIDE_METRICS_HEALTH_OTLP) are left out of a scrape, which serves the
# collector's copy instead, so each family appears once.
HEALTH_METRIC_NAMES = frozenset(
    {metric for _, metric, _ in _PER_SIGNAL} | {_SETUP_ERROR, _RECEIPT_FAILURES, _RESERVED_FIELD_REPLACEMENTS}
)
_CIRCUIT_STATES = {"closed": 0.0, "half-open": 1.0, "open": 2.0}


def set_status(status: str) -> None:
    """Record a non-ready endpoint status, forgetting any reader."""
    global _status, _serving
    with _lock:
        _status, _serving = status, None


def mark_ready(reader: Any, options: render.RenderOptions, runtime: RegistrySource | None = None) -> None:
    """Record that reader, attached to the installed provider, can serve, with the runtime series if any."""
    global _status, _serving
    with _lock:
        _status, _serving = READY, (reader, options, runtime)


def reset_for_tests() -> None:
    """Forget the endpoint status, the attached registries and the warnings given."""
    set_status(NOT_SET_UP)
    with _lock:
        _attached.clear()
        _duplicates_warned.clear()


def options_for(config: Any) -> render.RenderOptions:
    """The render options a config selects (scrape-time negotiation adds utf8)."""
    p = config.metrics.prometheus
    return render.RenderOptions(
        p.translation, scope_labels=p.scope_labels, target_info=p.target_info, skip=HEALTH_METRIC_NAMES
    )


def pull_reader_class(base: Any) -> type:
    """A pull reader subclassing the SDK's MetricReader, which is passed in as base.

    collect() makes the SDK call _receive_metrics with a fresh MetricsData; the
    reader keeps the latest so snapshot() can hand it to the renderer.
    """

    class PullReader(base):  # type: ignore[misc]
        _latest: Any = None

        def _receive_metrics(self, metrics_data: Any, *args: Any, **kwargs: Any) -> None:
            del args, kwargs  # MetricReader passes a timeout this reader has no use for
            self._latest = metrics_data

        def shutdown(self, *args: Any, **kwargs: Any) -> None:
            del args, kwargs  # as above
            self._latest = None

        def snapshot(self) -> Any:
            self.collect()
            return self._latest

    return PullReader


def _circuit_value(state: str) -> float:
    return _CIRCUIT_STATES.get(state, -1.0)


def health_families(snapshot: Any) -> list[render.Family]:
    """The health snapshot as provide_telemetry_* families."""
    families = []
    for field, metric, kind in _PER_SIGNAL:
        family = render.Family(metric, kind)
        for signal in _SIGNALS:
            raw = getattr(snapshot, f"{field}_{signal}")
            value = _circuit_value(raw) if field == "circuit_state" else float(raw)
            family.samples.append(("", {"signal": signal}, value))
        families.append(family)
    setup_error = render.Family(_SETUP_ERROR, "gauge")
    setup_error.samples.append(("", {}, 1.0 if snapshot.setup_error else 0.0))
    receipts = render.Family(_RECEIPT_FAILURES, "counter")
    receipts.samples.append(("", {}, float(snapshot.receipt_failures)))
    replacements = render.Family(_RESERVED_FIELD_REPLACEMENTS, "counter")
    replacements.samples.append(("", {}, float(snapshot.reserved_field_replacements)))
    return [*families, setup_error, receipts, replacements]


class _HealthCollector:
    """The health families as a prometheus_client collector."""

    def __init__(self, prefix: str) -> None:
        self._prefix = prefix

    def describe(self) -> Iterator[Any]:
        """What registration checks for duplicates; without it the client checks nothing."""
        return self.collect()

    def collect(self) -> Iterator[Any]:
        from prometheus_client.core import CounterMetricFamily, GaugeMetricFamily

        from provide.telemetry.health import get_health_snapshot

        kinds = {"counter": CounterMetricFamily, "gauge": GaugeMetricFamily}
        for family in health_families(get_health_snapshot()):
            # Every sample of a family carries the same label names.
            labels = list(family.samples[0][1])
            metric = kinds[family.kind](self._prefix + family.name, "", labels=labels)
            for _, values, value in family.samples:
                metric.add_metric(list(values.values()), value)
            yield metric


def register_health_metrics(registry: Any, prefix: str = "") -> None:
    """Serve the provide_telemetry_* health series from a registry the host owns.

    For a host that scrapes its own prometheus_client CollectorRegistry rather
    than metrics_handler(). prefix goes in front of every name verbatim, so
    include the separator ("myapp_"). The series are read from a fresh health
    snapshot at each scrape, whether or not setup_telemetry() has run. Raises
    the registry's own ValueError if the names are already registered.
    """
    registry.register(_HealthCollector(prefix))


def attach_prometheus_registry(registry: Any) -> None:
    """Serve a prometheus_client registry the host owns from the SDK's endpoint too.

    Its families follow the SDK's own under the names the registry has, except
    any name already served. This works before setup and after shutdown, when
    the endpoint answers with the attached registries alone. Attaching a
    registry twice is a no-op.
    """
    with _lock:
        if all(source.registry is not registry for source in _attached):
            _attached.append(RegistrySource(registry))


def detach_prometheus_registry(registry: Any) -> None:
    """Stop serving a registry given to attach_prometheus_registry(); a no-op if it is not attached."""
    with _lock:
        _attached[:] = [source for source in _attached if source.registry is not registry]


def _without_duplicates(families: list[render.Family], later: list[render.Family]) -> list[render.Family]:
    """The later families whose names are not served yet, warning once about each name left out."""
    served = {family.name for family in families}
    kept = []
    for family in later:
        if family.name not in served:
            served.add(family.name)
            kept.append(family)
            continue
        with _lock:
            first = family.name not in _duplicates_warned
            _duplicates_warned.add(family.name)
        if first:
            _logger.warning("metrics.prometheus.duplicate_family", extra={"family": family.name})
    return kept


def render_prometheus(accept: str | None = None) -> tuple[bytes, str]:
    """Run one collection and return (body, content_type) in the text format.

    accept is the scraper's Accept header, if any; it decides whether UTF-8
    names are allowed. Raises TelemetryError naming the reason when there is
    nothing to serve: no SDK reader and no attached registry.
    """
    from provide.telemetry.health import get_health_snapshot

    with _lock:
        status, serving, sources = _status, _serving, list(_attached)
    if serving is None and not sources:
        raise TelemetryError(REASONS[status])
    utf8 = render.wants_utf8(accept)
    families: list[render.Family] = []
    if serving is not None:
        reader, options, runtime = serving
        scrape = dataclasses.replace(options, utf8=utf8)
        families = [*render.families_from(reader.snapshot(), scrape), *health_families(get_health_snapshot())]
        if runtime is not None:
            sources.insert(0, runtime)
    for source in sources:
        families += _without_duplicates(families, source.gather(utf8))
    content_type = render.CONTENT_TYPE_UTF8 if utf8 else render.CONTENT_TYPE_TEXT
    return render.render(families).encode(), content_type


Scope = MutableMapping[str, Any]
Receive = Callable[[], Awaitable[MutableMapping[str, Any]]]
Send = Callable[[MutableMapping[str, Any]], Awaitable[None]]


def response_for(method: str, accept: str | None) -> tuple[int, list[tuple[bytes, bytes]], bytes]:
    """(status, headers, body) for one scrape; shared by the ASGI app and the listener."""
    if method not in ("GET", "HEAD"):
        return 405, [(b"allow", b"GET, HEAD"), (b"content-type", b"text/plain; charset=utf-8")], b"method not allowed\n"
    try:
        body, content_type = render_prometheus(accept)
    except TelemetryError as exc:
        return 503, [(b"content-type", b"text/plain; charset=utf-8")], f"{exc}\n".encode()
    return 200, [(b"content-type", content_type.encode())], body if method == "GET" else b""


def metrics_handler() -> Callable[[Scope, Receive, Send], Awaitable[None]]:
    """The Tier 2 pull handler as an ASGI app; mount it wherever the host likes.

    It serves GET and HEAD, answers 405 otherwise, and 503 with a one-line
    reason until setup has attached the Prometheus reader and after shutdown.
    """

    async def app(scope: Scope, receive: Receive, send: Send) -> None:
        del receive  # a scrape has no request body to read
        if scope.get("type") != "http":
            return
        raw_accept = dict(scope.get("headers") or []).get(b"accept")
        accept = str(raw_accept, errors="replace") if raw_accept else None
        status, response_headers, body = response_for(str(scope.get("method", "GET")), accept)
        await send({"type": "http.response.start", "status": status, "headers": response_headers})
        await send({"type": "http.response.body", "body": body})

    return app
