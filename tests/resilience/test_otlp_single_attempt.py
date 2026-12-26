# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""PROVIDE_EXPORTER_*_RETRIES is the only thing that makes an OTLP export resend."""

from __future__ import annotations

import builtins
import enum
import os
import subprocess
import sys
import threading
from collections.abc import Generator
from http.server import BaseHTTPRequestHandler, HTTPServer
from importlib.metadata import EntryPoint
from types import SimpleNamespace
from typing import Any

import pytest

from provide.telemetry import _otlp_session as mod
from provide.telemetry.health import get_health_snapshot
from provide.telemetry.resilience import ExporterPolicy, reset_resilience_for_tests, set_exporter_policy
from provide.telemetry.resilient_exporter import ExporterReportedFailureError, ResilientExporter, wrap_exporter

requests = pytest.importorskip("requests")

GENERIC_ENV = "OTEL_PYTHON_EXPORTER_OTLP_HTTP_CREDENTIAL_PROVIDER"
TRACES_ENV = "OTEL_PYTHON_EXPORTER_OTLP_HTTP_TRACES_CREDENTIAL_PROVIDER"

_EMIT_AND_FLUSH = """
from provide.telemetry import counter, flush_telemetry, get_logger, setup_telemetry, trace

setup_telemetry()

@trace("zero.timeout.span")
def work():
    get_logger("zero").info("zero.timeout.log")
    counter("zero.timeout.total").add(1)

work()
flush_telemetry()
"""


class _Result(enum.Enum):
    SUCCESS = 0
    FAILURE = 1


@pytest.fixture(autouse=True)
def _reset(monkeypatch: pytest.MonkeyPatch) -> Generator[None, None, None]:
    monkeypatch.delenv(GENERIC_ENV, raising=False)
    monkeypatch.delenv(TRACES_ENV, raising=False)
    reset_resilience_for_tests()
    yield
    reset_resilience_for_tests()


class _Collector:
    def __init__(self) -> None:
        self.status = 503
        self.paths: list[str] = []
        collector = self

        class _Handler(BaseHTTPRequestHandler):
            def do_POST(self) -> None:
                collector.paths.append(self.path)
                self.rfile.read(int(self.headers["Content-Length"]))
                self.send_response(collector.status)
                self.send_header("Content-Length", "0")
                self.end_headers()

            def log_message(self, format: str, *args: Any) -> None:
                """Keep the test output clean."""

        self.server = HTTPServer(("127.0.0.1", 0), _Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/v1/x"


@pytest.fixture
def collector() -> Generator[_Collector, None, None]:
    instance = _Collector()
    thread = threading.Thread(target=instance.server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True)
    thread.start()
    yield instance
    instance.server.shutdown()
    instance.server.server_close()
    thread.join()


def _stub_session(send: Any) -> Any:
    session = requests.Session()
    session.request = send
    return session


def _use_provider(monkeypatch: pytest.MonkeyPatch, session: Any) -> list[dict[str, str]]:
    """Install a credential provider that yields *session*; return the lookups made."""
    lookups: list[dict[str, str]] = []

    def _entry_points(**query: str) -> list[Any]:
        lookups.append(query)
        return [SimpleNamespace(load=lambda: lambda: session)] if query["name"] == "corp" else []

    monkeypatch.setattr(mod, "entry_points", _entry_points)
    return lookups


@pytest.mark.parametrize("status", [429, 502, 503, 504])
def test_transient_status_is_final(monkeypatch: pytest.MonkeyPatch, status: int) -> None:
    session = _stub_session(lambda **_kw: SimpleNamespace(status_code=status, reason="Later"))
    _use_provider(monkeypatch, session)
    monkeypatch.setenv(GENERIC_ENV, "corp")

    wrapped = mod.single_attempt_session("traces")

    assert wrapped is session
    with pytest.raises(mod.OTLPRequestError, match=f"^HTTP {status} Later$"):
        wrapped.request(method="POST")


@pytest.mark.parametrize("status", [200, 400, 500])
def test_other_statuses_reach_the_exporter(monkeypatch: pytest.MonkeyPatch, status: int) -> None:
    seen: list[tuple[tuple[Any, ...], dict[str, Any]]] = []
    response = SimpleNamespace(status_code=status, reason="x")

    def _send(*args: Any, **kwargs: Any) -> Any:
        seen.append((args, kwargs))
        return response

    _use_provider(monkeypatch, _stub_session(_send))
    monkeypatch.setenv(TRACES_ENV, "corp")

    assert mod.single_attempt_session("traces").request("POST", url="u") is response
    assert seen == [(("POST",), {"url": "u"})]


def test_connection_error_is_final_and_keeps_its_cause(monkeypatch: pytest.MonkeyPatch) -> None:
    cause = requests.ConnectionError("refused")

    def _send(**_kw: Any) -> Any:
        raise cause

    _use_provider(monkeypatch, _stub_session(_send))
    monkeypatch.setenv(TRACES_ENV, "corp")

    with pytest.raises(mod.OTLPRequestError, match=r"^refused$") as caught:
        mod.single_attempt_session("traces").request()
    assert caught.value.__cause__ is cause
    # The exporter resends on requests' own connection errors.
    assert not isinstance(caught.value, requests.RequestException)


def test_generic_credential_provider_wins_over_the_signal_one(monkeypatch: pytest.MonkeyPatch) -> None:
    lookups = _use_provider(monkeypatch, _stub_session(None))
    monkeypatch.setenv(GENERIC_ENV, "corp")
    monkeypatch.setenv(TRACES_ENV, "other")
    mod.single_attempt_session("traces")
    assert lookups == [{"group": "opentelemetry_otlp_credential_provider", "name": "corp"}]


def test_credential_provider_is_looked_up_per_signal(monkeypatch: pytest.MonkeyPatch) -> None:
    lookups = _use_provider(monkeypatch, _stub_session(None))
    monkeypatch.setenv(TRACES_ENV, "corp")
    assert isinstance(mod.single_attempt_session("logs"), requests.Session)
    assert lookups == []


def test_missing_credential_provider_is_an_error(monkeypatch: pytest.MonkeyPatch) -> None:
    _use_provider(monkeypatch, None)
    monkeypatch.setenv(TRACES_ENV, "absent")
    expected = (
        r"^OTLP credential provider 'absent' is not installed "
        r"\(entry point group opentelemetry_otlp_credential_provider\)$"
    )
    with pytest.raises(RuntimeError, match=expected):
        mod.single_attempt_session("traces")


def test_no_requests_leaves_the_exporter_to_itself(monkeypatch: pytest.MonkeyPatch) -> None:
    real_import = builtins.__import__

    def _import(name: str, *args: Any, **kwargs: Any) -> Any:
        if name == "requests":
            raise ImportError(name)
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", _import)
    assert mod.single_attempt_session("logs") is None


def test_entry_point_shape_matches_the_standard_library() -> None:
    """The stand-in above must offer what a real entry point offers."""
    assert callable(EntryPoint("corp", "requests:Session", mod._CREDENTIAL_GROUP).load())


def test_returned_failure_is_retried_and_counted() -> None:
    set_exporter_policy("logs", ExporterPolicy(retries=2, backoff_seconds=0.0, timeout_seconds=0.0, fail_open=True))
    results = [_Result.FAILURE, _Result.FAILURE, _Result.SUCCESS]
    before = get_health_snapshot().export_failures_logs
    exporter = ResilientExporter("logs", SimpleNamespace(export=lambda _batch: results.pop(0)))

    assert exporter.export(["x"]) is _Result.SUCCESS
    assert results == []
    assert get_health_snapshot().export_failures_logs == before + 2


def test_returned_failure_raises_under_fail_closed() -> None:
    set_exporter_policy("traces", ExporterPolicy(retries=0, timeout_seconds=0.0, fail_open=False))
    exporter = ResilientExporter("traces", SimpleNamespace(export=lambda _batch: _Result.FAILURE))
    with pytest.raises(ExporterReportedFailureError, match=r"^traces exporter reported FAILURE$"):
        exporter.export(["x"])


def _real_export(signal: str, url: str) -> Any:
    """Send one batch through the real OTLP exporter for *signal*, under the policy."""
    session = mod.single_attempt_session(signal)
    if signal == "logs":
        from opentelemetry.exporter.otlp.proto.http.log_exporter import OTLPLogExporter

        return wrap_exporter(signal, OTLPLogExporter(endpoint=url, session=session)).export([])
    if signal == "traces":
        from opentelemetry.exporter.otlp.proto.http.trace_exporter import OTLPSpanExporter

        return wrap_exporter(signal, OTLPSpanExporter(endpoint=url, session=session)).export([])
    from opentelemetry.exporter.otlp.proto.http.metric_exporter import OTLPMetricExporter
    from opentelemetry.sdk.metrics.export import MetricsData

    data = MetricsData(resource_metrics=[])
    return wrap_exporter(signal, OTLPMetricExporter(endpoint=url, session=session)).export(data)


@pytest.mark.otel
@pytest.mark.parametrize("signal", ["logs", "traces", "metrics"])
@pytest.mark.parametrize("retries", [0, 2])
def test_real_exporter_sends_one_request_per_attempt(collector: _Collector, signal: Any, retries: int) -> None:
    pytest.importorskip("opentelemetry.exporter.otlp.proto.http")
    set_exporter_policy(signal, ExporterPolicy(retries=retries, backoff_seconds=0.0, timeout_seconds=5.0))
    failures = f"export_failures_{signal}"
    before = getattr(get_health_snapshot(), failures)

    assert _real_export(signal, collector.url).name == "FAILURE"

    assert len(collector.paths) == retries + 1
    assert getattr(get_health_snapshot(), failures) == before + retries + 1


@pytest.mark.otel
@pytest.mark.parametrize("signal", ["logs", "traces", "metrics"])
def test_real_exporter_still_succeeds(collector: _Collector, signal: str) -> None:
    pytest.importorskip("opentelemetry.exporter.otlp.proto.http")
    collector.status = 200
    assert _real_export(signal, collector.url).name == "SUCCESS"
    assert len(collector.paths) == 1


@pytest.mark.otel
def test_zero_timeout_still_exports_every_signal(collector: _Collector) -> None:
    """0 turns the policy timeout off; passed on literally, it fails every request."""
    pytest.importorskip("opentelemetry.exporter.otlp.proto.http")
    env = {
        **os.environ,
        "OTEL_EXPORTER_OTLP_ENDPOINT": collector.url.removesuffix("/v1/x"),
        "PROVIDE_TRACE_ENABLED": "true",
        "PROVIDE_METRICS_ENABLED": "true",
        "PROVIDE_EXPORTER_LOGS_TIMEOUT_SECONDS": "0",
        "PROVIDE_EXPORTER_TRACES_TIMEOUT_SECONDS": "0",
        "PROVIDE_EXPORTER_METRICS_TIMEOUT_SECONDS": "0",
    }
    collector.status = 200
    # OTel installs its global providers once per process, so another test's
    # would receive these signals. A child process has its own.
    subprocess.run([sys.executable, "-c", _EMIT_AND_FLUSH], env=env, check=True, timeout=60)
    assert set(collector.paths) == {"/v1/logs", "/v1/traces", "/v1/metrics"}
