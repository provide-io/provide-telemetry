# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""prometheus_metrics.exact_names: NoTranslation serves metric names as they were written."""

from __future__ import annotations

from types import SimpleNamespace
from typing import Any

import pytest

from provide.telemetry.metrics import _prom_render as render


def _metric(name: str, unit: str, data: Any) -> Any:
    return SimpleNamespace(name=name, unit=unit, description="", data=data)


def _data(kind: str, point: Any, **fields: Any) -> Any:
    return type(kind, (), {"data_points": [point], **fields})()


def _render(*metrics: Any, utf8: bool) -> list[str]:
    scope = SimpleNamespace(scope=SimpleNamespace(name="s", version=None), metrics=list(metrics))
    resource = SimpleNamespace(resource=SimpleNamespace(attributes={}), scope_metrics=[scope])
    options = render.RenderOptions("NoTranslation", utf8=utf8)
    return render.render(render.families_from(SimpleNamespace(resource_metrics=[resource]), options)).splitlines()


@pytest.mark.parametrize("utf8", [False, True], ids=["legacy", "utf8"])
def test_names_from_a_prometheus_client_are_served_unchanged(utf8: bool) -> None:
    value = SimpleNamespace(value=1, attributes={"vm_id": "a"})
    buckets = SimpleNamespace(attributes={}, explicit_bounds=[1.0], bucket_counts=[2, 1], count=3, sum=4.5)
    assert _render(
        _metric("a_requests", "1", _data("Sum", value, is_monotonic=True)),
        _metric("b_sent_total", "By", _data("Sum", value, is_monotonic=True)),
        _metric("c_in__flight", "s", _data("Sum", value, is_monotonic=False)),
        _metric("d_load", "1", _data("Gauge", value)),
        _metric("e__wait_", "ms", _data("Histogram", buckets)),
        utf8=utf8,
    ) == [
        "# TYPE a_requests counter",
        'a_requests{vm_id="a"} 1',
        "# TYPE b_sent_total counter",
        'b_sent_total{vm_id="a"} 1',
        "# TYPE c_in__flight gauge",
        'c_in__flight{vm_id="a"} 1',
        "# TYPE d_load gauge",
        'd_load{vm_id="a"} 1',
        "# TYPE e__wait_ histogram",
        'e__wait__bucket{le="1"} 2',
        'e__wait__bucket{le="+Inf"} 3',
        "e__wait__sum 4.5",
        "e__wait__count 3",
    ]
