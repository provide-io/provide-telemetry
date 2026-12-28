# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""attach_prometheus_registry() and the runtime series on the SDK's pull endpoint."""

from __future__ import annotations

import logging
import sys
from collections.abc import Iterator
from types import SimpleNamespace
from typing import Any

import pytest
from prometheus_client import CollectorRegistry, Counter, Enum, Gauge, Histogram, Info, Summary
from prometheus_client.core import GaugeHistogramMetricFamily, Metric, UnknownMetricFamily

from provide.telemetry import (
    TelemetryConfig,
    TelemetryError,
    attach_prometheus_registry,
    detach_prometheus_registry,
    register_health_metrics,
    render_prometheus,
)
from provide.telemetry import _otel as otel_helpers
from provide.telemetry.metrics import _prom_registry as registry_mod
from provide.telemetry.metrics import _prom_render as render
from provide.telemetry.metrics import prometheus as prom
from provide.telemetry.metrics import provider as provider_mod
from provide.telemetry.metrics.provider import _set_meter_for_test, setup_metrics, shutdown_metrics

UTF8 = "text/plain;version=1.0.0;escaping=allow-utf-8"


@pytest.fixture(autouse=True)
def _reset() -> Iterator[None]:
    _set_meter_for_test(None)
    yield
    _set_meter_for_test(None)


class _Registry:
    """A registry gathering the given metrics, or failing part-way through."""

    def __init__(self, *metrics: Any, error: Exception | None = None) -> None:
        self.metrics, self.error = metrics, error

    def __repr__(self) -> str:
        return "<host registry>"

    def collect(self) -> Iterator[Any]:
        yield from self.metrics
        if self.error:
            raise self.error


def _gauge_registry(name: str, value: float = 1) -> CollectorRegistry:
    registry = CollectorRegistry()
    Gauge(name, "", registry=registry).set(value)
    return registry


def _metric(name: str, kind: str, *samples: tuple[str, dict[str, str], float]) -> Metric:
    metric = Metric(name, "doc", kind)
    for sample in samples:
        metric.add_sample(*sample)
    return metric


def _served(accept: str | None = None) -> str:
    return render_prometheus(accept)[0].decode()


def _families(text: str) -> list[str]:
    return [line.split(" ")[2] for line in text.splitlines() if line.startswith("# TYPE ")]


class _Base:
    """Stands in for the SDK's MetricReader, with nothing to collect."""

    def collect(self) -> None:
        pass


def _ready(runtime: registry_mod.RegistrySource | None = None) -> None:
    reader = prom.pull_reader_class(_Base)()
    prom.mark_ready(reader, render.RenderOptions("UnderscoreEscapingWithSuffixes"), runtime)


# ── attaching ───────────────────────────────────────────────────────────────


def test_an_attached_registry_answers_whatever_the_sdk_status() -> None:
    first, second = _gauge_registry("z_first"), _gauge_registry("a_second")
    attach_prometheus_registry(first)
    attach_prometheus_registry(second)
    attach_prometheus_registry(first)
    assert _families(_served()) == ["z_first", "a_second"]
    status, _, body = prom.response_for("GET", None)
    assert (status, body.decode()) == (200, _served())

    _ready()
    families = _families(_served())
    assert families[0].startswith("provide_telemetry_") and families[-2:] == ["z_first", "a_second"]
    shutdown_metrics()
    assert _families(_served()) == ["z_first", "a_second"]

    detach_prometheus_registry(first)
    detach_prometheus_registry(first)
    assert _families(_served()) == ["a_second"]
    detach_prometheus_registry(second)
    with pytest.raises(TelemetryError, match="shut down"):
        render_prometheus()


def test_each_scrape_reads_the_registry_afresh() -> None:
    registry = CollectorRegistry()
    gauge = Gauge("depth", "", registry=registry)
    attach_prometheus_registry(registry)
    gauge.set(1)
    assert "depth 1\n" in _served()
    gauge.set(2)
    assert "depth 2\n" in _served()


def test_a_name_already_served_is_left_out_with_one_warning(caplog: pytest.LogCaptureFixture) -> None:
    host = _gauge_registry("mine", 1)
    register_health_metrics(host)
    later = _Registry(
        _metric("mine", "gauge", ("mine", {}, 2)),
        _metric("twice", "gauge", ("twice", {}, 3)),
        _metric("twice", "gauge", ("twice", {}, 4)),
        _metric("last", "gauge", ("last", {}, 5)),
    )
    _ready()
    attach_prometheus_registry(host)
    attach_prometheus_registry(later)
    with caplog.at_level(logging.WARNING, logger=prom.__name__):
        text = _served()
        assert _served() == text
    families = _families(text)
    assert len(families) == len(set(families))
    assert families[-3:] == ["mine", "twice", "last"]
    assert "\nmine 1\n" in text and "\ntwice 3\n" in text
    assert {r.message for r in caplog.records} == {"metrics.prometheus.duplicate_family"}
    warned = [r.__dict__["family"] for r in caplog.records]
    assert sorted(warned) == sorted({"mine", "twice"} | prom.HEALTH_METRIC_NAMES)


def test_a_failing_registry_is_left_out_with_one_warning(caplog: pytest.LogCaptureFixture) -> None:
    broken = _Registry(_metric("partial", "gauge", ("partial", {}, 1)), error=RuntimeError("boom"))
    attach_prometheus_registry(broken)
    attach_prometheus_registry(_gauge_registry("fine"))
    with caplog.at_level(logging.WARNING, logger=registry_mod.__name__):
        assert _families(_served()) == ["fine"]
        (record,) = caplog.records
        assert _families(_served()) == ["fine"]
    assert caplog.records == [record]
    assert record.message == "metrics.prometheus.registry_failed"
    assert record.__dict__["registry"] == "<host registry>"
    assert record.exc_info and "boom" in str(record.exc_info[1])
    # Left out of the scrapes that failed, not for good.
    broken.error = None
    assert _families(_served()) == ["partial", "fine"]


def test_reset_forgets_registries_and_warnings(caplog: pytest.LogCaptureFixture) -> None:
    for _ in range(2):
        attach_prometheus_registry(_gauge_registry("x"))
        attach_prometheus_registry(_gauge_registry("x"))
        with caplog.at_level(logging.WARNING, logger=prom.__name__):
            _served()
        prom.reset_for_tests()
    assert len(caplog.records) == 2
    with pytest.raises(TelemetryError, match="not set up"):
        render_prometheus()


# ── conversion ──────────────────────────────────────────────────────────────


def test_every_client_type_in_the_text_format() -> None:
    registry = CollectorRegistry()
    jobs = Counter("jobs", 'Jobs "done"\nso far', ["queue"], registry=registry)
    jobs.labels('a"b').inc(2, exemplar={"trace_id": "t"})
    Counter("idle", "Never touched", ["queue"], registry=registry)
    Histogram("wait_seconds", "Wait", buckets=[1], registry=registry).observe(0.5)
    Summary("size__bytes", "Size", registry=registry).observe(3)
    Info("build", "Build", registry=registry).info({"version": "1"})
    Enum("mode", "Mode", states=["off", "on"], registry=registry).state("on")
    attach_prometheus_registry(registry)
    attach_prometheus_registry(
        _Registry(
            UnknownMetricFamily("odd", "Odd", value=7),
            GaugeHistogramMetricFamily("gh", "GH", [("+Inf", 2)], gsum_value=5),
        )
    )
    clock = ("jobs_created{", "wait_seconds_created ", "size__bytes_created ")  # samples holding the time
    lines = [line for line in _served().splitlines() if not line.startswith(clock)]
    assert lines == [
        '# HELP jobs_total Jobs "done"\\nso far',
        "# TYPE jobs_total counter",
        'jobs_total{queue="a\\"b"} 2',
        '# HELP jobs_created Jobs "done"\\nso far',
        "# TYPE jobs_created gauge",
        "# HELP idle_total Never touched",
        "# TYPE idle_total counter",
        "# HELP wait_seconds Wait",
        "# TYPE wait_seconds histogram",
        'wait_seconds_bucket{le="1.0"} 1',
        'wait_seconds_bucket{le="+Inf"} 1',
        "wait_seconds_count 1",
        "wait_seconds_sum 0.5",
        "# HELP wait_seconds_created Wait",
        "# TYPE wait_seconds_created gauge",
        "# HELP size__bytes Size",
        "# TYPE size__bytes summary",
        "size__bytes_count 1",
        "size__bytes_sum 3",
        "# HELP size__bytes_created Size",
        "# TYPE size__bytes_created gauge",
        "# HELP build_info Build",
        "# TYPE build_info gauge",
        'build_info{version="1"} 1',
        "# HELP mode Mode",
        "# TYPE mode gauge",
        'mode{mode="off"} 0',
        'mode{mode="on"} 1',
        "# HELP odd Odd",
        "# TYPE odd untyped",
        "odd 7",
        "# HELP gh GH",
        "# TYPE gh histogram",
        'gh_bucket{le="+Inf"} 2',
        "# HELP gh_gcount GH",
        "# TYPE gh_gcount gauge",
        "gh_gcount 2",
        "# HELP gh_gsum GH",
        "# TYPE gh_gsum gauge",
        "gh_gsum 5",
    ]


def test_created_samples_are_grouped_after_their_family() -> None:
    samples = [(f"n_{suffix}", {"k": key}, 1.0) for key in "ab" for suffix in ("total", "created")]
    attach_prometheus_registry(_Registry(_metric("n", "counter", *samples)))
    assert [line for line in _served().splitlines() if not line.startswith("# HELP")] == [
        "# TYPE n_total counter",
        'n_total{k="a"} 1',
        'n_total{k="b"} 1',
        "# TYPE n_created gauge",
        'n_created{k="a"} 1',
        'n_created{k="b"} 1',
    ]


def test_a_sample_named_unlike_its_family_keeps_its_name_and_type() -> None:
    """A custom collector may put "_total" in the family name, which the client then doubles."""
    attach_prometheus_registry(_Registry(_metric("old_total", "counter", ("old_total", {}, 4))))
    assert _served() == "# HELP old_total doc\n# TYPE old_total counter\nold_total 4\n"


def test_timestamps_native_histograms_and_older_samples() -> None:
    timed = _metric("timed", "gauge")
    timed.add_sample("timed", {}, 1, timestamp=1234)
    native = SimpleNamespace(name="nh", labels={}, value=0, native_histogram=object())
    # prometheus_client before native histograms: the sample has no such field.
    older = SimpleNamespace(name="nh_count", labels={"n": 1}, value=2)
    metric = SimpleNamespace(name="nh", type="histogram", documentation="", samples=[native, older])
    attach_prometheus_registry(_Registry(timed, metric))
    assert _served() == '# HELP timed doc\n# TYPE timed gauge\ntimed 1\n# TYPE nh histogram\nnh_count{n="1"} 2\n'


def test_utf8_names_are_escaped_only_for_a_scraper_that_cannot_read_them() -> None:
    sample = SimpleNamespace(name="1.a:b", labels={"2.x:y": "v", "a__b": "w"}, value=1)
    attach_prometheus_registry(
        _Registry(SimpleNamespace(name="1.a:b", type="gauge", documentation="", samples=[sample]))
    )
    assert _served() == '# TYPE __a:b gauge\n__a:b{__x_y="v",a__b="w"} 1\n'
    assert _served(UTF8) == '# TYPE "1.a:b" gauge\n{"1.a:b","2.x:y"="v",a__b="w"} 1\n'


# ── runtime series ──────────────────────────────────────────────────────────


def _setup(monkeypatch: pytest.MonkeyPatch, **env: str) -> None:
    otel = SimpleNamespace(
        set_meter_provider=lambda p: None, get_meter=lambda name: "meter", get_meter_provider=lambda: None
    )
    provider = SimpleNamespace(shutdown=lambda **kwargs: None)
    monkeypatch.setattr(provider_mod, "_HAS_OTEL_METRICS", True)
    monkeypatch.setattr(provider_mod, "_load_otel_metrics_api", lambda: otel)
    components = (lambda **kwargs: provider, SimpleNamespace(create=lambda attrs: "res"), None, None)
    monkeypatch.setattr(provider_mod, "_load_otel_metrics_components", lambda: components)
    monkeypatch.setattr(otel_helpers, "is_live_provider", lambda p: False)
    monkeypatch.setattr(otel_helpers, "load_metric_reader_base", lambda: _Base)
    setup_metrics(TelemetryConfig.from_env({"PROVIDE_METRICS_PROMETHEUS_RUNTIME": "true", **env}))


def test_runtime_series_sit_between_the_sdk_and_attached_registries(monkeypatch: pytest.MonkeyPatch) -> None:
    attach_prometheus_registry(_gauge_registry("host_gauge"))
    _setup(monkeypatch, OTEL_METRICS_EXPORTER="prometheus")
    families = _families(_served())
    runtime = [f for f in families if f.startswith(("python_", "process_"))]
    assert {"python_info", "python_gc_objects_collected_total", "python_gc_collections_total"} <= set(runtime)
    if sys.platform == "linux":
        assert {"process_cpu_seconds_total", "process_resident_memory_bytes"} <= set(runtime)
    first = families.index(runtime[0])
    assert all(f.startswith("provide_telemetry_") for f in families[:first])
    assert families[first:] == [*runtime, "host_gauge"]
    shutdown_metrics()
    assert _families(_served()) == ["host_gauge"]


def test_process_series_use_the_runtime_registry(monkeypatch: pytest.MonkeyPatch) -> None:
    # The real process collector emits no samples on hosts without /proc.
    def process_collector(*, registry: CollectorRegistry) -> None:
        Gauge("process_probe", "Process collector registration", registry=registry).set(1)

    monkeypatch.setattr("prometheus_client.ProcessCollector", process_collector)
    source = registry_mod.runtime_source()
    assert source is not None
    assert source.registry.get_sample_value("process_probe") == 1


def test_runtime_series_need_the_setting(monkeypatch: pytest.MonkeyPatch) -> None:
    _setup(monkeypatch, OTEL_METRICS_EXPORTER="prometheus", PROVIDE_METRICS_PROMETHEUS_RUNTIME="false")
    assert "python_" not in _served()


def test_runtime_series_without_the_client_library_warn_once(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    monkeypatch.setitem(sys.modules, "prometheus_client", None)
    with caplog.at_level(logging.WARNING, logger=registry_mod.__name__):
        _setup(monkeypatch)  # no reader, so nothing is missing
        assert caplog.records == []
        _set_meter_for_test(None)
        _setup(monkeypatch, OTEL_METRICS_EXPORTER="prometheus")
        text = _served()
        assert _served() == text
    assert "python_" not in text and "provide_telemetry_" in text
    assert [r.message for r in caplog.records] == ["metrics.prometheus.runtime_unavailable"]
