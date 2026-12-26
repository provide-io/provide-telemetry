# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""register_health_metrics(): the health series in a prometheus_client registry the host owns."""

from __future__ import annotations

from collections.abc import Iterator

import pytest
from prometheus_client import CollectorRegistry, generate_latest

from provide.telemetry import register_health_metrics
from provide.telemetry.health import get_health_snapshot, increment_emitted, reset_health_for_tests, set_setup_error
from provide.telemetry.metrics import _prom_render as render
from provide.telemetry.metrics.prometheus import health_families


@pytest.fixture(autouse=True)
def _reset() -> Iterator[None]:
    reset_health_for_tests()
    yield
    reset_health_for_tests()


def _series(text: str) -> dict[str, float]:
    pairs = (line.rsplit(" ", 1) for line in text.splitlines() if line and not line.startswith("#"))
    return {name: float(value) for name, value in pairs}


def _types(text: str) -> set[str]:
    return {line for line in text.splitlines() if line.startswith("# TYPE ")}


@pytest.mark.parametrize("prefix", ["", "myapp_"])
def test_the_host_registry_serves_what_the_handler_serves(prefix: str) -> None:
    registry = CollectorRegistry()
    register_health_metrics(registry, prefix)
    # Changes after registration show: each scrape reads a fresh snapshot.
    increment_emitted("logs", 7)
    set_setup_error("boom")

    host = generate_latest(registry).decode()
    handler = render.render(health_families(get_health_snapshot()))
    assert _series(host) == {prefix + name: value for name, value in _series(handler).items()}
    assert _types(host) == {line.replace("provide_", f"{prefix}provide_") for line in _types(handler)}
    assert _series(host)[f'{prefix}provide_telemetry_emitted_total{{signal="logs"}}'] == 7
    assert _series(host)[f"{prefix}provide_telemetry_setup_error"] == 1
    assert f"# HELP {prefix}provide_telemetry_setup_error \n" in host


def test_the_prefix_defaults_to_none_and_a_duplicate_is_the_registrys_error() -> None:
    registry = CollectorRegistry()
    register_health_metrics(registry)
    assert registry.get_sample_value("provide_telemetry_receipt_failures_total") == 0
    with pytest.raises(ValueError, match="Duplicated"):
        register_health_metrics(registry, "")
    register_health_metrics(registry, "other_")
