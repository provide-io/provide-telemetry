# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Observable (callback-reported) instruments.

See prometheus_metrics.observable_instruments and observable_groups in
spec/telemetry-api.yaml. A callback runs at each collection (every scrape for
Prometheus, every export interval for OTLP) and returns the current
observations. Like the synchronous instruments, an observable binds to the
provider live at creation: create it after setup_telemetry(), or its callback
never runs.
"""

from __future__ import annotations

import itertools
import logging
import threading
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Literal

from provide.telemetry.cardinality import guard_attributes
from provide.telemetry.health import increment_emitted
from provide.telemetry.metrics.provider import _load_otel_metrics_api, get_meter

__all__ = [
    "ObservableInstrument",
    "ObservableSpec",
    "Observation",
    "observable_counter",
    "observable_gauge",
    "observable_group",
    "observable_up_down_counter",
]

_logger = logging.getLogger(__name__)


@dataclass(frozen=True, slots=True)
class Observation:
    """One value an observable instrument's callback reports."""

    value: float
    attributes: Mapping[str, str] | None = None


ObservableCallback = Callable[[], Iterable[Observation]]


ObservableKind = Literal["counter", "gauge", "up_down_counter"]

_FACTORIES: dict[str, str] = {
    "counter": "create_observable_counter",
    "gauge": "create_observable_gauge",
    "up_down_counter": "create_observable_up_down_counter",
}


@dataclass(frozen=True, slots=True)
class ObservableSpec:
    """One instrument of an observable_group()."""

    name: str
    kind: ObservableKind
    description: str | None = None
    unit: str | None = None


GroupCallback = Callable[[], Mapping[str, Iterable[Observation]]]


class ObservableInstrument:
    """A registered observable, or a group of them; unregister() stops its callback."""

    def __init__(self, name: str) -> None:
        self.name = name
        self._registered = False
        self._warned: set[str] = set()
        self._lock = threading.Lock()

    @property
    def registered(self) -> bool:
        """Whether the callback is attached to a provider and not unregistered."""
        return self._registered

    def unregister(self) -> None:
        """Stop the callback. Calling it again, or on an unattached instrument, is a no-op."""
        self._registered = False

    def _warn_once(self, event: str, *, exc_info: bool = False, **extra: Any) -> None:
        with self._lock:
            first = event not in self._warned
            self._warned.add(event)
        if first:
            _logger.warning(event, exc_info=exc_info, extra={"instrument": self.name, **extra})


def _metrics_allowed() -> bool:
    """The collection-time metrics gates: the runtime enabled flag and consent."""
    from provide.telemetry._lifecycle import coordinator
    from provide.telemetry.consent import should_allow

    config = coordinator.peek().config
    if config is not None and not config.metrics.enabled:
        return False
    return should_allow("metrics")


class _Group:
    """One callback behind several OTel instruments, run once per collection.

    OTel calls each instrument's callback in turn, in the thread that collects,
    and never says when a collection starts. So the first instrument to ask runs
    the callback, its result is kept for that thread until every instrument has
    taken its share, and an instrument asking again means a new collection has
    started. Readers collecting in different threads never see each other's.
    """

    def __init__(
        self,
        handle: ObservableInstrument,
        names: Sequence[str],
        callback: GroupCallback,
        make: Callable[[float, dict[str, str]], Any],
    ) -> None:
        self._handle = handle
        self._names = names
        self._callback = callback
        self._make = make
        self._local = threading.local()

    def collector(self, index: int) -> Callable[[Any], list[Any]]:
        """The OTel callback of the instrument at index in the group."""

        def collect(options: Any) -> list[Any]:
            del options  # OTel's CallbackOptions carries only a timeout this collector has no use for
            return self._take(index) if self._handle.registered else []

        return collect

    def _take(self, index: int) -> list[Any]:
        pending: tuple[dict[str, list[Any]], set[int]] | None = getattr(self._local, "pending", None)
        if pending is None or index in pending[1]:
            pending = (self._run(), set())
        result, taken = pending
        taken.add(index)
        self._local.pending = pending if len(taken) < len(self._names) else None
        return result.get(self._names[index], [])

    def _run(self) -> dict[str, list[Any]]:
        """Gates, runs the callback, and guards and converts everything it reported."""
        if not _metrics_allowed():
            return {}
        try:
            reported = self._callback()
            result = {
                name: [self._make(float(o.value), guard_attributes(dict(o.attributes or {}))) for o in reported[name]]
                for name in self._names
                if name in reported
            }
            undeclared = sorted(reported.keys() - result.keys())
        except Exception:
            self._handle._warn_once("metrics.observable_callback_failed", exc_info=True)
            return {}
        if undeclared:
            self._handle._warn_once("metrics.observable_group.unknown_instrument", undeclared=undeclared)
        for _ in itertools.chain.from_iterable(result.values()):
            increment_emitted("metrics")
        return result


def _create(meter: Any, spec: ObservableSpec, collect: Callable[[Any], list[Any]]) -> bool:
    try:
        getattr(meter, _FACTORIES[spec.kind])(
            spec.name, callbacks=[collect], description=spec.description or "", unit=spec.unit or ""
        )
    except Exception:
        _logger.warning("metrics.observable.create_failed", exc_info=True, extra={"instrument": spec.name})
        return False
    return True


def observable_group(specs: Iterable[ObservableSpec], callback: GroupCallback) -> ObservableInstrument:
    """Register several instruments that all report from one run of callback.

    callback returns the observations of each instrument by name, so a host
    whose metrics come from one snapshot takes it once per collection rather
    than once per metric. An instrument missing from the result reports nothing.
    """
    group = list(specs)
    handle = ObservableInstrument(", ".join(spec.name for spec in group))
    meter = get_meter()
    otel_metrics = _load_otel_metrics_api()
    if meter is None or otel_metrics is None:
        return handle
    state = _Group(handle, [spec.name for spec in group], callback, otel_metrics.Observation)
    created = [_create(meter, spec, state.collector(index)) for index, spec in enumerate(group)]
    handle._registered = any(created)
    return handle


def _observable(
    kind: ObservableKind, name: str, callback: ObservableCallback, description: str | None, unit: str | None
) -> ObservableInstrument:
    """A single instrument is a group of one."""
    return observable_group([ObservableSpec(name, kind, description, unit)], lambda: {name: callback()})


def observable_counter(
    name: str, callback: ObservableCallback, description: str | None = None, unit: str | None = None
) -> ObservableInstrument:
    """Register callback as a monotonic counter reporting cumulative totals."""
    return _observable("counter", name, callback, description, unit)


def observable_gauge(
    name: str, callback: ObservableCallback, description: str | None = None, unit: str | None = None
) -> ObservableInstrument:
    """Register callback as a gauge; a series it stops reporting disappears from the next collection."""
    return _observable("gauge", name, callback, description, unit)


def observable_up_down_counter(
    name: str, callback: ObservableCallback, description: str | None = None, unit: str | None = None
) -> ObservableInstrument:
    """Register callback as a non-monotonic sum."""
    return _observable("up_down_counter", name, callback, description, unit)
