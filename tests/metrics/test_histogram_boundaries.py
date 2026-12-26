# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Histogram bucket boundaries: validation, hand-over to OpenTelemetry, and the shared fixture cases."""

from __future__ import annotations

import logging
import re
from pathlib import Path
from typing import Any
from unittest.mock import Mock

import pytest
import yaml

from provide.telemetry import histogram
from provide.telemetry.metrics import _prom_render as render
from provide.telemetry.metrics import api, provider
from provide.telemetry.metrics import prometheus as prom

_ROOT = next(p for p in Path(__file__).resolve().parents if (p / "VERSION").exists())
_CASES: list[dict[str, Any]] = yaml.safe_load(
    (_ROOT / "spec" / "prometheus_fixtures.yaml").read_text(encoding="utf-8")
)["histogram_boundaries"]


class _Meter:
    """The meter both creation and later resolution see; None until OpenTelemetry is set up."""

    current: Any = None


@pytest.fixture(autouse=True)
def meter(monkeypatch: pytest.MonkeyPatch) -> Any:
    holder = _Meter()
    monkeypatch.setattr(api, "get_meter", lambda: holder.current)
    monkeypatch.setattr(provider, "get_meter", lambda: holder.current)
    yield holder
    prom.set_status(prom.NOT_SET_UP)


def _warnings(caplog: pytest.LogCaptureFixture) -> list[logging.LogRecord]:
    return [r for r in caplog.records if r.getMessage() == "metrics.histogram.invalid_boundaries"]


@pytest.mark.parametrize("before_setup", [False, True])
def test_boundaries_reach_opentelemetry_whenever_the_meter_arrives(before_setup: bool, meter: _Meter) -> None:
    otel = Mock()
    if not before_setup:
        meter.current = otel
    created = histogram("h", "desc", "ms", boundaries=(1, 2.5))
    meter.current = otel
    created.record(1.0)
    (call,) = otel.create_histogram.call_args_list
    assert call.kwargs["explicit_bucket_boundaries_advisory"] == [1.0, 2.5]
    assert call.kwargs["name"] == "h"


def test_boundaries_survive_a_failed_creation(meter: _Meter) -> None:
    meter.current = Mock()
    meter.current.create_histogram.side_effect = [RuntimeError("no"), Mock()]
    histogram("h", boundaries=[3]).record(1.0)
    assert meter.current.create_histogram.call_args.kwargs == {
        "name": "h",
        "explicit_bucket_boundaries_advisory": [3.0],
    }


@pytest.mark.parametrize("bad", [[2, 1], [1, 1], [float("nan")], [1, float("inf")], [float("-inf"), 1]])
def test_unusable_boundaries_warn_once_and_are_dropped(
    bad: list[float], meter: _Meter, caplog: pytest.LogCaptureFixture
) -> None:
    meter.current = Mock()
    histogram("h", boundaries=bad)
    assert meter.current.create_histogram.call_args.kwargs == {"name": "h", "description": "", "unit": ""}
    (record,) = _warnings(caplog)
    assert record.__dict__["instrument"] == "h"
    assert record.__dict__["boundaries"] == str([float(b) for b in bad])


@pytest.mark.parametrize("none", [None, []])
def test_no_boundaries_is_not_a_mistake(none: list[float] | None, caplog: pytest.LogCaptureFixture) -> None:
    histogram("h", boundaries=none)
    assert _warnings(caplog) == []


@pytest.mark.otel
@pytest.mark.parametrize("case", _CASES, ids=[c["id"] for c in _CASES])
def test_fixture_buckets_in_a_scrape(case: dict[str, Any], meter: _Meter, caplog: pytest.LogCaptureFixture) -> None:
    sdk = pytest.importorskip("opentelemetry.sdk.metrics")
    export = pytest.importorskip("opentelemetry.sdk.metrics.export")
    # A provider of its own: OpenTelemetry allows one global one per process.
    reader = prom.pull_reader_class(export.MetricReader)()
    meter.current = sdk.MeterProvider(metric_readers=[reader]).get_meter("test")
    prom.mark_ready(reader, render.RenderOptions("UnderscoreEscapingWithSuffixes"))
    created = histogram("app.sizes", boundaries=case["boundaries"])
    for value in case["records"]:
        created.record(value)
    body = prom.render_prometheus()[0].decode()
    buckets = [[le, int(float(n))] for le, n in re.findall(r'app_sizes_bucket\{le="([^"]+)"\} (\S+)', body)]
    if "expected_buckets" in case:
        assert buckets == case["expected_buckets"]
    else:
        assert [le for le, _ in buckets[:2]] == ["0", "5"]
    assert len(_warnings(caplog)) == int(case.get("warns", False))
