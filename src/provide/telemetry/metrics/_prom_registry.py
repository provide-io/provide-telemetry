# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Families gathered from a prometheus_client registry, for the SDK's pull endpoint.

See prometheus_metrics.attached_registries and runtime_series in
spec/telemetry-api.yaml. Only runtime_source() imports prometheus_client, which
stays optional: a host that attaches a registry has it installed.
"""

from __future__ import annotations

import logging
import re
import threading
from typing import Any

from provide.telemetry.metrics._prom_render import Family

_logger = logging.getLogger(__name__)

# How prometheus_client writes its OpenMetrics types in the text format.
_TEXT_KINDS = {"info": "gauge", "stateset": "gauge", "unknown": "untyped", "gaugehistogram": "histogram"}
# The client's family name leaves out these suffixes; the text format's has them.
_NAME_SUFFIXES = {"counter": "_total", "info": "_info"}
# The samples a text-format family can hold, by what follows the family name.
_SAMPLE_SUFFIXES = ("", "_bucket", "_sum", "_count")
# OpenMetrics samples the text format has no place for, each served as a gauge.
_GAUGE_SUFFIXES = ("_created", "_gsum", "_gcount")

_NOT_LEGACY_NAME = re.compile(r"^[0-9]|[^a-zA-Z0-9_:]")
_NOT_LEGACY_LABEL = re.compile(r"^[0-9]|[^a-zA-Z0-9_]")


def _escape(invalid: re.Pattern[str], name: str, utf8: bool) -> str:
    """A name as the registry has it, or as the client escapes it for a scraper without UTF-8 names."""
    return name if utf8 else invalid.sub("_", name)


def _families_of(metric: Any, utf8: bool) -> list[Family]:
    """One client metric as text-format families: its own, and one per sample name that does not fit in it."""
    main = metric.name + _NAME_SUFFIXES.get(metric.type, "")
    kind = _TEXT_KINDS.get(metric.type, metric.type)
    families: dict[str, Family] = {}

    def family(name: str, family_kind: str) -> Family:
        return families.setdefault(
            name, Family(_escape(_NOT_LEGACY_NAME, name, utf8), family_kind, metric.documentation)
        )

    if not metric.samples:
        family(main, kind)  # a labelled metric nothing was recorded on yet
    for sample in metric.samples:
        if getattr(sample, "native_histogram", None):
            continue  # the text format has none
        suffix = sample.name.removeprefix(main)
        if suffix in _SAMPLE_SUFFIXES:
            target = family(main, kind)
        else:
            is_gauge = sample.name.removeprefix(metric.name) in _GAUGE_SUFFIXES
            target, suffix = family(sample.name, "gauge" if is_gauge else kind), ""
        labels = {_escape(_NOT_LEGACY_LABEL, key, utf8): str(value) for key, value in sample.labels.items()}
        target.samples.append((suffix, labels, float(sample.value)))
    return list(families.values())


class RegistrySource:
    """A registry the endpoint serves after the SDK's own families."""

    def __init__(self, registry: Any) -> None:
        self.registry = registry
        self._failures = 0
        self._lock = threading.Lock()

    def gather(self, utf8: bool) -> list[Family]:
        """Everything the registry holds now, or nothing, with one warning, if it fails."""
        try:
            return [family for metric in self.registry.collect() for family in _families_of(metric, utf8)]
        except Exception:
            with self._lock:
                self._failures += 1
                first = self._failures == 1
            if first:
                _logger.warning(
                    "metrics.prometheus.registry_failed", exc_info=True, extra={"registry": repr(self.registry)}
                )
            return []


def runtime_source() -> RegistrySource | None:
    """prometheus_client's process, platform and GC series, or None with a warning if it is not installed."""
    try:
        from prometheus_client import CollectorRegistry, GCCollector, PlatformCollector, ProcessCollector
    except ImportError:
        _logger.warning("metrics.prometheus.runtime_unavailable")
        return None
    registry = CollectorRegistry()
    ProcessCollector(registry=registry)
    PlatformCollector(registry=registry)
    GCCollector(registry=registry)
    return RegistrySource(registry)
