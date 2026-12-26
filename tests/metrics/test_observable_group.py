# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""observable_group: one callback run per collection, shared by every instrument of the group."""

from __future__ import annotations

import logging
import weakref
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from typing import Any, cast

import pytest

from provide.telemetry import ObservableSpec, Observation, observable_gauge, observable_group
from provide.telemetry.cardinality import OVERFLOW_VALUE, register_cardinality_limit
from provide.telemetry.consent import ConsentLevel, set_consent_level
from provide.telemetry.health import get_health_snapshot, reset_health_for_tests
from provide.telemetry.metrics import observable as obs
from provide.telemetry.metrics import provider as provider_mod
from provide.telemetry.metrics.provider import _set_meter_for_test


class _Point:
    def __init__(self, value: float, attributes: dict[str, str]) -> None:
        self.value, self.attributes = value, attributes


class _OtelMetrics:
    Observation = _Point


class _Meter:
    """Records what is created; ask(i) is the SDK asking the i-th instrument for its observations."""

    def __init__(self, failing: str = "") -> None:
        self.created: list[tuple[str, str, dict[str, Any]]] = []
        self.failing = failing

    def __getattr__(self, factory: str) -> Any:
        def create(name: str, **kwargs: Any) -> None:
            if name == self.failing:
                raise RuntimeError("no instrument for you")
            self.created.append((factory, name, kwargs))

        return create

    def ask(self, index: int) -> list[tuple[float, dict[str, str]]]:
        (callback,) = self.created[index][2]["callbacks"]
        return [(p.value, p.attributes) for p in callback(None)]

    def collect(self) -> list[list[tuple[float, dict[str, str]]]]:
        return [self.ask(i) for i in range(len(self.created))]


def _use(monkeypatch: pytest.MonkeyPatch, meter: _Meter) -> _Meter:
    monkeypatch.setattr(obs, "get_meter", lambda: meter)
    monkeypatch.setattr(obs, "_load_otel_metrics_api", lambda: _OtelMetrics)
    return meter


@pytest.fixture
def meter(monkeypatch: pytest.MonkeyPatch) -> _Meter:
    return _use(monkeypatch, _Meter())


@pytest.fixture(autouse=True)
def _clean() -> Iterator[None]:
    reset_health_for_tests()
    yield
    set_consent_level(ConsentLevel.FULL)
    _set_meter_for_test(None)


SPECS = [
    ObservableSpec("vms.running", "gauge", "Running VMs", "{vm}"),
    ObservableSpec("vms.started", "counter"),
    ObservableSpec("slots.free", "up_down_counter"),
]


def _counting(runs: list[int]) -> Callable[[], dict[str, list[Observation]]]:
    """A callback reporting how many times it has run, under every declared name."""

    def callback() -> dict[str, list[Observation]]:
        runs.append(1)
        return {spec.name: [Observation(len(runs))] for spec in SPECS}

    return callback


def test_each_spec_becomes_its_instrument_with_its_own_observations(meter: _Meter) -> None:
    handle = observable_group(
        SPECS,
        lambda: {
            "vms.started": [Observation(9)],
            "vms.running": [Observation(3, {"host": "a"}), Observation(4, {"host": "b"})],
        },
    )
    assert handle.registered is True
    assert handle.name == "vms.running, vms.started, slots.free"
    assert [(factory, name, kw["description"], kw["unit"]) for factory, name, kw in meter.created] == [
        ("create_observable_gauge", "vms.running", "Running VMs", "{vm}"),
        ("create_observable_counter", "vms.started", "", ""),
        ("create_observable_up_down_counter", "slots.free", "", ""),
    ]
    # slots.free is missing from the result, so it reports nothing.
    assert meter.collect() == [[(3.0, {"host": "a"}), (4.0, {"host": "b"})], [(9.0, {})], []]
    assert get_health_snapshot().emitted_metrics == 3


def test_the_callback_runs_once_per_collection(meter: _Meter) -> None:
    observable_group(SPECS, _counting([]))
    assert meter.collect() == [[(1.0, {})]] * 3
    assert meter.collect() == [[(2.0, {})]] * 3


def test_an_instrument_asking_again_starts_a_new_collection(meter: _Meter) -> None:
    """A collection that timed out part-way leaves instruments that never asked."""
    observable_group(SPECS, _counting([]))
    assert (meter.ask(0), meter.ask(1)) == ([(1.0, {})], [(1.0, {})])
    assert meter.collect() == [[(2.0, {})]] * 3


def test_concurrent_readers_get_a_result_each(meter: _Meter) -> None:
    observable_group(SPECS, _counting([]))
    with ThreadPoolExecutor(1) as first, ThreadPoolExecutor(1) as second:
        interleaved = [
            (first.submit(meter.ask, i).result(), second.submit(meter.ask, i).result()) for i in range(len(SPECS))
        ]
    assert interleaved == [([(1.0, {})], [(2.0, {})])] * 3


def test_a_result_is_let_go_once_every_instrument_has_it(meter: _Meter) -> None:
    observable_group(SPECS[:2], lambda: {"vms.running": [Observation(1)]})
    (callback,) = meter.created[0][2]["callbacks"]
    ref = weakref.ref(callback(None)[0])
    assert ref() is not None
    meter.ask(1)
    assert ref() is None


def test_unregister_stops_the_whole_group(meter: _Meter) -> None:
    runs: list[int] = []
    handle = observable_group(SPECS, _counting(runs))
    meter.ask(0)
    handle.unregister()
    handle.unregister()
    assert handle.registered is False
    assert meter.collect() == [[], [], []] and runs == [1]


def test_consent_is_read_once_per_collection(meter: _Meter) -> None:
    observable_group(SPECS, _counting([]))
    set_consent_level(ConsentLevel.NONE)
    assert meter.ask(0) == []
    set_consent_level(ConsentLevel.FULL)
    # The rest of a denied collection stays empty rather than starting a run half-way.
    assert (meter.ask(1), meter.ask(2)) == ([], [])
    assert meter.collect() == [[(1.0, {})]] * 3


def test_a_failing_callback_silences_every_instrument_and_warns_once(
    meter: _Meter, caplog: pytest.LogCaptureFixture
) -> None:
    results: list[Any] = [None, {"vms.running": [Observation(1)], "vms.started": [Observation(cast(Any, "x"))]}]
    observable_group(SPECS[:2], lambda: results.pop(0))
    with caplog.at_level(logging.WARNING, logger=obs.__name__):
        assert meter.collect() == [[], []]
        assert meter.collect() == [[], []]
    assert results == []
    (record,) = caplog.records
    assert record.message == "metrics.observable_callback_failed"
    assert record.__dict__["instrument"] == "vms.running, vms.started"
    assert record.exc_info
    assert get_health_snapshot().emitted_metrics == 0


def test_undeclared_names_are_ignored_with_one_warning(meter: _Meter, caplog: pytest.LogCaptureFixture) -> None:
    observable_group(SPECS[:1], lambda: {"vms.running": [Observation(1)], "z": [Observation(2)], "a": []})
    with caplog.at_level(logging.WARNING, logger=obs.__name__):
        assert meter.collect() == meter.collect() == [[(1.0, {})]]
    (record,) = caplog.records
    assert record.message == "metrics.observable_group.unknown_instrument"
    assert record.__dict__["instrument"] == "vms.running"
    assert record.__dict__["undeclared"] == ["a", "z"]
    assert not record.exc_info
    assert get_health_snapshot().emitted_metrics == 2


def test_cardinality_limits_apply_to_callbacks(meter: _Meter) -> None:
    register_cardinality_limit("vm", 1)
    observable_group(SPECS[:1], lambda: {"vms.running": [Observation(1, {"vm": "a"}), Observation(2, {"vm": "b"})]})
    observable_gauge("g", lambda: [Observation(3, {"vm": "c", "os": "x"})])
    assert meter.collect() == [
        [(1.0, {"vm": "a"}), (2.0, {"vm": OVERFLOW_VALUE})],
        [(3.0, {"vm": OVERFLOW_VALUE, "os": "x"})],
    ]


def test_an_instrument_that_cannot_be_created_leaves_the_rest(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    meter = _use(monkeypatch, _Meter(failing="vms.running"))
    with caplog.at_level(logging.WARNING, logger=obs.__name__):
        handle = observable_group(SPECS, _counting([]))
        assert observable_group(SPECS[:1], _counting([])).registered is False
    assert handle.registered is True
    assert meter.collect() == [[(1.0, {})]] * 2
    assert meter.collect() == [[(2.0, {})]] * 2
    assert [(r.message, r.__dict__["instrument"]) for r in caplog.records] == [
        ("metrics.observable.create_failed", "vms.running")
    ] * 2


def test_without_a_provider_or_specs_the_group_is_inert(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(obs, "get_meter", lambda: None)
    handle = observable_group(iter(SPECS), lambda: pytest.fail("never called"))
    assert handle.registered is False
    handle.unregister()
    _use(monkeypatch, _Meter())
    assert observable_group([], dict).registered is False


@pytest.mark.otel
def test_two_real_readers_see_one_run_each() -> None:
    pytest.importorskip("opentelemetry.sdk.metrics")
    from opentelemetry.sdk.metrics import MeterProvider
    from opentelemetry.sdk.metrics.export import InMemoryMetricReader

    readers = [InMemoryMetricReader(), InMemoryMetricReader()]
    _set_meter_for_test(MeterProvider(metric_readers=readers).get_meter("provide.telemetry"))
    provider_mod._meter_provider = object()  # get_meter() serves the cached meter only with a provider
    try:
        observable_group(SPECS, _counting([]))
        for run, reader in enumerate([*readers, readers[0]], start=1):
            data = reader.get_metrics_data()
            assert data is not None
            values = {
                m.name: [cast(Any, p).value for p in m.data.data_points]
                for rm in data.resource_metrics
                for sm in rm.scope_metrics
                for m in sm.metrics
            }
            assert values == {spec.name: [run] for spec in SPECS}
    finally:
        provider_mod._meter_provider = None


@pytest.mark.otel
def test_observations_the_limits_make_identical_are_merged() -> None:
    """The SDK does the merging: it adds up sums and keeps the last of a gauge, per collection."""
    pytest.importorskip("opentelemetry.sdk.metrics")
    from opentelemetry.sdk.metrics import MeterProvider
    from opentelemetry.sdk.metrics.export import InMemoryMetricReader

    reader = InMemoryMetricReader()
    _set_meter_for_test(MeterProvider(metric_readers=[reader]).get_meter("provide.telemetry"))
    provider_mod._meter_provider = object()  # get_meter() serves the cached meter only with a provider
    register_cardinality_limit("vm", 1)

    def report() -> list[Observation]:
        return [Observation(v, {"vm": vm}) for vm, v in (("a", 1), ("b", 20), ("c", 3))]

    try:
        obs.observable_counter("one.counter", report)
        obs.observable_gauge("one.gauge", report)
        obs.observable_up_down_counter("one.up_down_counter", report)
        kinds: list[obs.ObservableKind] = ["counter", "gauge", "up_down_counter"]
        observable_group(
            [ObservableSpec(f"group.{kind}", kind) for kind in kinds],
            lambda: {f"group.{kind}": report() for kind in kinds},
        )
        merged = {"counter": 23, "gauge": 3, "up_down_counter": 23}
        for _ in range(2):  # the second collection starts from zero again
            data = reader.get_metrics_data()
            assert data is not None
            values = {
                m.name: {cast(Any, p).attributes["vm"]: cast(Any, p).value for p in m.data.data_points}
                for rm in data.resource_metrics
                for sm in rm.scope_metrics
                for m in sm.metrics
            }
            assert values == {
                f"{prefix}.{kind}": {"a": 1, OVERFLOW_VALUE: value}
                for prefix in ("one", "group")
                for kind, value in merged.items()
            }
    finally:
        provider_mod._meter_provider = None
