# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Metric instrument factory functions."""

from __future__ import annotations

import itertools
import logging
import math
from collections.abc import Sequence

from provide.telemetry.metrics.fallback import Counter, Gauge, Histogram, boundary_advice
from provide.telemetry.metrics.provider import get_meter

__all__ = ["counter", "gauge", "histogram"]

_logger = logging.getLogger(__name__)


def counter(name: str, description: str | None = None, unit: str | None = None) -> Counter:
    desc = "" if description is None else description
    metric_unit = "" if unit is None else unit
    meter = get_meter()
    if meter is not None:
        try:
            return Counter(name, meter.create_counter(name=name, description=desc, unit=metric_unit))
        except Exception:
            _logger.warning(
                "metrics.counter.create_failed", exc_info=True
            )  # pragma: no mutate — warning log string is non-semantic; behaviour lives in the fallback Counter(name) return
            return Counter(name)
    return Counter(name)


def gauge(name: str, description: str | None = None, unit: str | None = None) -> Gauge:
    desc = "" if description is None else description
    metric_unit = "" if unit is None else unit
    meter = get_meter()
    if meter is not None:
        try:
            return Gauge(name, meter.create_gauge(name=name, description=desc, unit=metric_unit))
        except Exception:
            _logger.warning(
                "metrics.gauge.create_failed", exc_info=True
            )  # pragma: no mutate — warning log string is non-semantic; behaviour lives in the fallback Gauge(name) return
            return Gauge(name)
    return Gauge(name)


def _valid_boundaries(name: str, boundaries: Sequence[float] | None) -> list[float] | None:
    """The boundaries to use, or None for the default buckets when there are none or they are unusable."""
    if not boundaries:
        return None
    values = [float(b) for b in boundaries]
    ascending = all(low < high for low, high in itertools.pairwise(values))
    if ascending and all(math.isfinite(b) for b in values):
        return values
    _logger.warning("metrics.histogram.invalid_boundaries", extra={"instrument": name, "boundaries": str(values)})
    return None


def histogram(
    name: str,
    description: str | None = None,
    unit: str | None = None,
    boundaries: Sequence[float] | None = None,
) -> Histogram:
    """Create a histogram.

    boundaries are the upper bounds of the finite buckets, ascending; the +Inf
    bucket is always added. Without them, or if they are not strictly
    increasing and finite (which logs a warning), the default buckets apply.
    """
    bounds = _valid_boundaries(name, boundaries)
    desc = "" if description is None else description
    metric_unit = "" if unit is None else unit
    meter = get_meter()
    if meter is not None:
        try:
            created = meter.create_histogram(name=name, description=desc, unit=metric_unit, **boundary_advice(bounds))
            return Histogram(name, created)
        except Exception:
            _logger.warning(
                "metrics.histogram.create_failed", exc_info=True
            )  # pragma: no mutate — warning log string is non-semantic; behaviour lives in the fallback Histogram(name) return
            return Histogram(name, boundaries=bounds)
    return Histogram(name, boundaries=bounds)
