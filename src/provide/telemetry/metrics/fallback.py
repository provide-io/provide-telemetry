# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Local fallback metric instrument implementations."""

from __future__ import annotations

import threading
from typing import Any

from provide.telemetry.backpressure import _try_acquire_unchecked, release
from provide.telemetry.cardinality import guard_attributes
from provide.telemetry.health import increment_emitted
from provide.telemetry.sampling import _should_sample_unchecked
from provide.telemetry.tracing.context import get_span_id, get_trace_id

_SIGNAL = "metrics"
_ATTR_VALUES_MAX = 1000

# Lazy re-binding support: when an instrument is created before
# setup_telemetry(), its _otel_* handle is None.  After provider
# setup clears the meter cache, _resolve_otel re-creates the
# OTel instrument from the real provider on first use.
_RESOLVE_LOCK = threading.Lock()


def _exemplar() -> dict[str, str]:
    trace_id = get_trace_id()
    span_id = get_span_id()
    if trace_id is None or span_id is None:
        return {}
    return {"trace_id": trace_id, "span_id": span_id}


class Counter:
    def __init__(self, name: str, otel_counter: Any | None = None) -> None:
        self.name = name
        self._otel_counter = otel_counter
        self._resolved = otel_counter is not None
        self._lock = threading.Lock()
        self.value = 0

    def _resolve_otel(self) -> Any | None:
        if self._resolved:
            return self._otel_counter
        from provide.telemetry.metrics.provider import get_meter

        meter = get_meter()
        if meter is None:
            # Leave _resolved False so a later call retries after setup_telemetry()
            # installs a real provider.  Otherwise instruments used pre-setup get
            # permanently stuck on the fallback path.
            return None
        with _RESOLVE_LOCK:
            if self._resolved:
                return self._otel_counter
            try:
                self._otel_counter = meter.create_counter(name=self.name)
            except Exception:
                self._otel_counter = None
            self._resolved = True
        return self._otel_counter

    def add(self, amount: int, attributes: dict[str, str] | None = None) -> None:
        from provide.telemetry.consent import should_allow

        if not should_allow("metrics"):
            return
        if not _should_sample_unchecked(_SIGNAL, self.name):
            return
        ticket = _try_acquire_unchecked(_SIGNAL)
        if ticket is None:
            return
        try:
            with self._lock:
                self.value += amount
            increment_emitted("metrics")
            otel_counter = self._resolve_otel()
            if otel_counter is not None:
                attrs = guard_attributes(attributes or {})
                exemplar = _exemplar()
                if exemplar:
                    try:
                        otel_counter.add(amount, attrs, exemplar=exemplar)
                        return
                    except TypeError:
                        pass  # exemplar unsupported; fall through to plain add
                otel_counter.add(amount, attrs)
        finally:
            release(ticket)


class Gauge:
    def __init__(self, name: str, otel_gauge: Any | None = None) -> None:
        self.name = name
        self._otel_gauge = otel_gauge
        self._resolved = otel_gauge is not None
        self._lock = threading.Lock()
        self.value = 0
        # Per-attribute current value. The OTel instrument is a synchronous Gauge,
        # which records absolute values, so add() needs each attribute set's
        # running total to report the new absolute value, and set() needs it to
        # keep self.value (the sum across attribute sets) correct.
        self._attr_values: dict[tuple[tuple[str, str], ...], int] = {}

    def _resolve_otel(self) -> Any | None:
        if self._resolved:
            return self._otel_gauge
        from provide.telemetry.metrics.provider import get_meter

        meter = get_meter()
        if meter is None:
            # Leave _resolved False so a later call retries after setup_telemetry()
            # installs a real provider.  Otherwise instruments used pre-setup get
            # permanently stuck on the fallback path.
            return None
        with _RESOLVE_LOCK:
            if self._resolved:
                return self._otel_gauge
            try:
                self._otel_gauge = meter.create_gauge(name=self.name)
            except Exception:
                self._otel_gauge = None
            self._resolved = True
        return self._otel_gauge

    def add(self, amount: int, attributes: dict[str, str] | None = None) -> None:
        from provide.telemetry.consent import should_allow

        if not should_allow("metrics"):
            return
        if not _should_sample_unchecked(_SIGNAL, self.name):
            return
        ticket = _try_acquire_unchecked(_SIGNAL)
        if ticket is None:
            return
        try:
            otel_gauge = self._resolve_otel()
            attrs = guard_attributes(attributes or {})
            attrs_key = tuple(sorted(attrs.items()))
            with self._lock:
                current = self._attr_values.get(attrs_key, 0) + amount
                self._store_attr_value(attrs_key, current)
                self.value += amount
                if otel_gauge is not None:
                    otel_gauge.set(current, attrs)
            increment_emitted("metrics")
        finally:
            release(ticket)

    def set(self, value: int, attributes: dict[str, str] | None = None) -> None:
        from provide.telemetry.consent import should_allow

        if not should_allow("metrics"):
            return
        if not _should_sample_unchecked(_SIGNAL, self.name):
            return
        ticket = _try_acquire_unchecked(_SIGNAL)
        if ticket is None:
            return
        try:
            otel_gauge = self._resolve_otel()
            attrs = guard_attributes(attributes or {})
            attrs_key = tuple(sorted(attrs.items()))
            with self._lock:
                prev = self._attr_values.get(attrs_key, 0)
                self._store_attr_value(attrs_key, value)
                self.value += value - prev
                if otel_gauge is not None:
                    otel_gauge.set(value, attrs)
            increment_emitted("metrics")
        finally:
            release(ticket)

    def _store_attr_value(self, attrs_key: tuple[tuple[str, str], ...], value: int) -> None:
        """Record an attribute set's value, evicting the oldest half past the cap. Caller holds the lock."""
        self._attr_values[attrs_key] = value
        if len(self._attr_values) > _ATTR_VALUES_MAX:
            # Evict oldest half — dict preserves insertion order (Python 3.7+)
            to_keep = list(self._attr_values.items())[_ATTR_VALUES_MAX // 2 :]
            self._attr_values = dict(to_keep)


def boundary_advice(boundaries: list[float] | None) -> dict[str, list[float]]:
    """create_histogram() arguments for these bucket boundaries; none for the default buckets."""
    return {"explicit_bucket_boundaries_advisory": boundaries} if boundaries else {}


class Histogram:
    def __init__(self, name: str, otel_histogram: Any | None = None, boundaries: list[float] | None = None) -> None:
        self.name = name
        self._boundaries = boundaries
        self._otel_histogram = otel_histogram
        self._resolved = otel_histogram is not None
        self._lock = threading.Lock()
        self.count: int = 0
        self.total: float = 0.0
        # float() parses the sentinel names case-insensitively, so "INF"/"-INF"
        # are the identical value.
        self.min: float = float("inf")  # pragma: no mutate — float parses 'INF' case-insensitively to the same value
        self.max: float = float("-inf")  # pragma: no mutate — float parses '-INF' case-insensitively to the same value

    def _resolve_otel(self) -> Any | None:
        if self._resolved:
            return self._otel_histogram
        from provide.telemetry.metrics.provider import get_meter

        meter = get_meter()
        if meter is None:
            # Leave _resolved False so a later call retries after setup_telemetry()
            # installs a real provider.  Otherwise instruments used pre-setup get
            # permanently stuck on the fallback path.
            return None
        with _RESOLVE_LOCK:
            if self._resolved:
                return self._otel_histogram
            try:
                self._otel_histogram = meter.create_histogram(name=self.name, **boundary_advice(self._boundaries))
            except Exception:
                self._otel_histogram = None
            self._resolved = True
        return self._otel_histogram

    def record(self, value: float, attributes: dict[str, str] | None = None) -> None:
        from provide.telemetry.consent import should_allow

        if not should_allow("metrics"):
            return
        if not _should_sample_unchecked(_SIGNAL, self.name):
            return
        ticket = _try_acquire_unchecked(_SIGNAL)
        if ticket is None:
            return
        try:
            with self._lock:
                self.count += 1
                self.total += value
                # Reassigning an equal value is a no-op, so `<` and `<=` produce
                # the same min for every sequence of records.
                is_new_min = value < self.min  # pragma: no mutate — equal reassign is a no-op; < and <= agree
                if is_new_min:
                    self.min = value
                is_new_max = value > self.max  # pragma: no mutate — equal reassign is a no-op; > and >= agree
                if is_new_max:
                    self.max = value
            increment_emitted("metrics")
            otel_histogram = self._resolve_otel()
            if otel_histogram is not None:
                attrs = guard_attributes(attributes or {})
                exemplar = _exemplar()
                if exemplar:
                    try:
                        otel_histogram.record(value, attrs, exemplar=exemplar)
                        return
                    except TypeError:
                        pass  # exemplar unsupported; fall through to plain record
                otel_histogram.record(value, attrs)
        finally:
            release(ticket)
