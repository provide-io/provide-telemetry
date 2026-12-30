# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Shared request cases against a recording tracer, including the no-SDK path."""

from __future__ import annotations

import asyncio
from collections.abc import Iterator
from contextlib import nullcontext
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest.mock import AsyncMock, Mock
from urllib.parse import urlsplit

import httpx
import httpx2
import pytest
import yaml

from provide.telemetry import (
    TelemetryConfig,
    _http,
    _otel,
    client_span,
    linked_span,
    propagation,
    server_span,
    set_trace_context,
)
from provide.telemetry import httpx as for_httpx
from provide.telemetry import httpx2 as for_httpx2
from provide.telemetry.asgi import middleware
from provide.telemetry.asgi.middleware import TelemetryMiddleware, _route_template
from provide.telemetry.logger.context import bind_context, clear_context, get_context
from provide.telemetry.sampling import (
    SamplingPolicy,
    get_sampling_policy,
    reset_sampling_for_tests,
    set_sampling_policy,
    should_sample,
)
from provide.telemetry.tracing import decorators

CASES = yaml.safe_load((Path(__file__).parents[2] / "spec/request_tracing_fixtures.yaml").read_text(encoding="utf-8"))
PARENT = CASES["injection"][0]["traceparent"]
BOUNDS = [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10]


@pytest.fixture(autouse=True)
def clean() -> Iterator[None]:
    clear_context()
    set_trace_context(None, None)
    reset_sampling_for_tests()
    yield
    clear_context()
    set_trace_context(None, None)
    reset_sampling_for_tests()


@pytest.fixture(params=[(httpx, for_httpx), (httpx2, for_httpx2)], ids=["httpx", "httpx2"])
def web(request: pytest.FixtureRequest) -> Any:
    """A client library and the transports that trace it."""
    lib, transports = request.param
    return SimpleNamespace(lib=lib, sync=transports.TelemetryTransport, asynchronous=transports.AsyncTelemetryTransport)


@pytest.fixture
def recorder(monkeypatch: pytest.MonkeyPatch) -> Any:
    rec = Mock()
    rec.api.SpanKind.SERVER = 1
    rec.api.SpanKind.CLIENT = 2
    rec.api.StatusCode.ERROR = 2
    rec.ctx.is_valid = False
    rec.ctx.trace_id = 0xFF
    rec.ctx.span_id = 0xEF
    rec.ctx.is_remote = False
    rec.api.get_current_span.return_value.get_span_context.return_value = rec.ctx
    rec.tracer.start_as_current_span.return_value = nullcontext(rec.span)
    monkeypatch.setattr(decorators, "get_tracer", lambda _: rec.tracer)
    monkeypatch.setattr(_otel, "load_otel_trace_api", lambda: rec.api)
    monkeypatch.setattr(decorators, "_sync_otel_trace_context", lambda: None)
    monkeypatch.setattr(_http, "histogram", rec.histogram)
    monkeypatch.setattr(_http, "time", SimpleNamespace(perf_counter=Mock(side_effect=[1.0, 1.125])))
    return rec


@pytest.mark.parametrize("case", CASES["injection"], ids=lambda x: x["id"])
def test_inject(case: dict[str, Any], monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(propagation, "inject_w3c_context", lambda _: False)
    scope = {"headers": [(k, case[k]) for k in ("traceparent", "tracestate") if case[k]]}
    propagation.bind_propagation_context(propagation.extract_w3c_context(scope))
    try:
        assert propagation.inject_traceparent({}) == {k: v for k, v in case["expected"].items() if v}
    finally:
        propagation.clear_propagation_context()


def test_replace_and_flags(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(propagation, "inject_w3c_context", lambda _: False)
    headers = {"TraceParent": "old", "Tracestate": "old", "other": "stay"}
    assert propagation.inject_traceparent(headers) == {"TraceParent": "old", "Tracestate": "old", "other": "stay"}
    bind_context(traceparent=PARENT[:-2] + "AB")
    assert not propagation._bound_flags(None)
    set_trace_context(PARENT.split("-")[1], "d" * 16)
    assert propagation.inject_traceparent(headers) == {"traceparent": PARENT[:36] + "d" * 16 + "-ab", "other": "stay"}
    set_trace_context("a" * 32, "b" * 16)
    assert propagation.inject_traceparent({})["traceparent"].endswith("-01")
    for state in ["v=" + "y" * 510, ",".join(f"v{i}=1" for i in range(32))]:
        bind_context(tracestate=state)
        assert propagation.inject_traceparent({})["tracestate"] == state
        bind_context(tracestate=state + ",z=3")
        assert "tracestate" not in propagation.inject_traceparent({})
    for i in (0, 1, 2, 3):
        fields = PARENT.split("-")
        fields[i] = "+" + fields[i][1:]
        assert propagation._parse_traceparent("-".join(fields)) == (None, None)


def check_case(rec: Any, case: dict[str, Any], kind: str) -> None:
    attrs = {k: v for k, v in case["span_attributes"].items() if v is not None}
    assert dict(c.args for c in rec.span.set_attribute.call_args_list) == attrs
    rec.tracer.start_as_current_span.assert_called_once_with(
        case["span_name"].split()[0],
        kind=1 if kind == "server" else 2,
        record_exception=False,
        set_status_on_exception=False,
    )
    if case.get("route"):
        rec.span.update_name.assert_called_once_with(case["span_name"])
    else:
        rec.span.update_name.assert_not_called()
    if case["error_status"]:
        rec.span.set_status.assert_called_once_with(2)
    else:
        rec.span.set_status.assert_not_called()
    rec.span.add_event.assert_not_called()
    rec.histogram.assert_called_once_with(f"http.{kind}.request.duration", unit="s", boundaries=tuple(BOUNDS))
    labels = {k: v for k, v in attrs.items() if k not in {"url.path", "url.full"}}
    rec.histogram.return_value.record.assert_called_once_with(0.125, labels)


@pytest.mark.parametrize("case", CASES["server"], ids=lambda x: x["id"])
async def test_server(case: dict[str, Any], recorder: Any) -> None:
    async def app(scope: dict[str, Any], recv: Any, send: Any) -> None:
        if case["route"]:
            scope["route"] = SimpleNamespace(path=case["route"])
        assert get_context()["request_id"] == "req"
        assert get_context()["session_id"] == "session"
        assert get_context()["traceparent"] == PARENT
        await send({"type": "http.response.start", "status": case["status"]})

    url = urlsplit(case["url"])
    headers = [("x-request-id", "req"), ("baggage", "session_id=session"), ("traceparent", PARENT)]
    await TelemetryMiddleware(app)(
        {"type": "http", "method": case["method"], "scheme": url.scheme, "path": url.path, "headers": headers},
        AsyncMock(),
        AsyncMock(),
    )
    assert not get_context()
    check_case(recorder, case, "server")


def test_starlette_route() -> None:
    candidate = Mock(endpoint="yes", path="/users/{id}")
    candidate.matches.return_value = (SimpleNamespace(value=2), {})
    # Mounted sub-applications need not expose an endpoint on the route.
    router = SimpleNamespace(routes=[SimpleNamespace(), Mock(endpoint="no"), candidate])
    scope = {"endpoint": "yes", "router": router}
    assert _route_template(scope) == "/users/{id}"
    candidate.matches.assert_called_with(scope)
    candidate.matches.return_value = (SimpleNamespace(value=1), {})
    assert _route_template(scope) is None
    assert _route_template({"endpoint": object()}) is None


@pytest.mark.parametrize("case", CASES["client"], ids=lambda x: x["id"])
def test_client(case: dict[str, Any], recorder: Any, web: Any) -> None:
    request = web.lib.Request(case["method"], case["url"], content=iter([b"secret"]))
    response = web.lib.Response(case["status"])

    def handle(out: web.lib.Request) -> web.lib.Response:
        assert out.headers["traceparent"] == PARENT
        assert out.url == request.url
        assert out.content == b"secret"
        return response

    set_trace_context(*PARENT.split("-")[1:3])
    with web.sync(web.lib.MockTransport(handle)) as transport:
        assert transport.handle_request(request) is response
    assert "traceparent" not in request.headers
    check_case(recorder, case, "client")


async def test_async_client(recorder: Any, web: Any) -> None:
    case = CASES["client"][1]
    request = web.lib.Request(case["method"], case["url"])
    response = web.lib.Response(case["status"])
    transport = AsyncMock(spec=web.lib.AsyncBaseTransport)
    transport.handle_async_request.return_value = response
    set_trace_context(*PARENT.split("-")[1:3])
    async with web.asynchronous(transport) as client:
        assert await client.handle_async_request(request) is response
    sent = transport.handle_async_request.await_args.args[0]
    assert sent.url == request.url
    assert sent.headers["traceparent"] == PARENT
    assert "traceparent" not in request.headers
    transport.aclose.assert_awaited_once_with()
    check_case(recorder, case, "client")


async def test_transport_defaults_and_close(web: Any) -> None:
    transport = web.sync()
    assert isinstance(transport.transport, web.lib.HTTPTransport)
    transport.close()
    client = web.asynchronous()
    assert isinstance(client.transport, web.lib.AsyncHTTPTransport)
    await client.aclose()
    inner = Mock(spec=web.lib.BaseTransport)
    web.sync(inner).close()
    inner.close.assert_called_once_with()


async def test_duplicates(recorder: Any, monkeypatch: pytest.MonkeyPatch, web: Any) -> None:
    request = web.lib.Request("GET", "https://example.com", headers={"TraceParent": "existing"})
    inner = Mock(spec=web.lib.BaseTransport)
    web.sync(inner).handle_request(request)
    inner.handle_request.assert_called_once_with(request)
    recorder.ctx.is_valid = True
    receive = AsyncMock()
    bind = Mock(wraps=propagation.bind_propagation_context)
    detach = Mock()
    monkeypatch.setattr(middleware, "bind_propagation_context", bind)
    monkeypatch.setattr(_otel, "detach_w3c_context", detach)

    async def app(scope: dict[str, Any], recv: Any, send: Any) -> None:
        assert recv is receive
        assert get_context()["session_id"] == "x"
        assert "traceparent" not in get_context()
        assert "tracestate" not in get_context()
        assert get_context()["request_id"]

    headers = [("traceparent", PARENT), ("tracestate", "v=a"), ("baggage", "session_id=x")]
    await TelemetryMiddleware(app)({"type": "http", "headers": headers}, receive, AsyncMock())
    bound = bind.call_args.args[0]
    assert bound.trace_id is None and bound.span_id is None
    detach.assert_called_once_with(None)
    recorder.histogram.assert_not_called()
    recorder.tracer.start_as_current_span.assert_not_called()


@pytest.mark.parametrize(("scheme", "expected"), [(None, "http"), ("https", "https")])
async def test_untrusted_and_error(
    recorder: Any, monkeypatch: pytest.MonkeyPatch, scheme: str | None, expected: str
) -> None:
    recorder.ctx.is_valid = True
    recorder.ctx.is_remote = True
    attach, detach = Mock(), Mock()
    start = Mock(wraps=_http.request_span)
    monkeypatch.setattr(_otel, "attach_w3c_context", attach)
    monkeypatch.setattr(_otel, "detach_w3c_context", detach)
    monkeypatch.setattr(middleware, "request_span", start)
    error = asyncio.CancelledError("sensitive")

    async def app(scope: dict[str, Any], recv: Any, send: Any) -> None:
        assert get_context() == {"request_id": "x", "session_id": "safe"}
        await send({"type": "http.response.start", "status": 500})
        raise error

    headers = [
        ("traceparent", PARENT),
        ("tracestate", "v=1"),
        ("baggage", "bad=y"),
        ("x-request-id", "x"),
        ("x-session-id", "safe"),
    ]
    scope: dict[str, Any] = {"type": "http", "headers": headers}
    if scheme is not None:
        scope["scheme"] = scheme
    with pytest.raises(asyncio.CancelledError) as caught:
        await TelemetryMiddleware(app, trust_incoming_trace=False)(scope, AsyncMock(), AsyncMock())
    start.assert_called_once_with("", server=True, **{"url.scheme": expected, "url.path": ""})
    attach.assert_called_once_with("", None)
    detach.assert_called_once_with(attach.return_value)
    assert caught.value is error
    assert not get_context()
    recorder.span.add_event.assert_called_once_with("exception", {"exception.type": "CancelledError"})
    recorder.span.set_status.assert_called_once_with(2)
    assert recorder.histogram.return_value.record.call_args.args[1] == {
        "error.type": "CancelledError",
        "http.response.status_code": 500,
        "http.request.method": "_OTHER",
        "url.scheme": expected,
    }


def test_client_error(recorder: Any, web: Any) -> None:
    error = ValueError("https://u:p@test/?sensitive")
    inner = Mock(spec=web.lib.BaseTransport)
    inner.handle_request.side_effect = error
    with pytest.raises(ValueError) as caught:
        web.sync(inner).handle_request(web.lib.Request("GET", "https://example.org"))
    assert caught.value is error
    recorder.span.add_event.assert_called_once_with("exception", {"exception.type": "ValueError"})
    assert recorder.histogram.return_value.record.call_args.args[1] == {
        "error.type": "ValueError",
        "http.request.method": "GET",
        "server.address": "example.org",
        "server.port": 443,
    }


def test_client_keeps_the_request_extensions(recorder: Any, web: Any) -> None:
    """The traced copy still carries the caller's timeout and other extensions."""
    inner = Mock(spec=web.lib.BaseTransport)
    inner.handle_request.return_value.status_code = 200
    extensions = {"timeout": {"read": 0.3}, "sni_hostname": "example.org"}
    request = web.lib.Request("GET", "https://example.org", extensions=extensions)
    web.sync(inner).handle_request(request)
    sent = inner.handle_request.call_args.args[0]
    assert sent is not request
    assert sent.extensions == extensions


def test_kinds_links(recorder: Any) -> None:
    for context, kind in [(server_span, 1), (client_span, 2)]:
        with context("operation", kind="attribute") as sp:
            assert sp is recorder.span
        recorder.tracer.start_as_current_span.assert_called_with("operation", kind=kind)
        recorder.span.set_attribute.assert_called_with("kind", "attribute")
    with linked_span("batch", [PARENT, "malformed"], size=3) as sp:
        assert sp is recorder.span
    recorder.api.TraceFlags.assert_called_once_with(1)
    recorder.api.SpanContext.assert_called_once_with(
        trace_id=int(PARENT.split("-")[1], 16),
        span_id=int(PARENT.split("-")[2], 16),
        is_remote=True,
        trace_flags=recorder.api.TraceFlags.return_value,
    )
    recorder.api.Link.assert_called_once_with(recorder.api.SpanContext.return_value)
    recorder.tracer.start_as_current_span.assert_called_with("batch", links=[recorder.api.Link.return_value])
    recorder.span.set_attribute.assert_called_with("size", 3)


def test_no_sdk(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(_otel, "load_otel_trace_api", lambda: None)
    monkeypatch.setattr(propagation, "inject_w3c_context", lambda _: False)
    assert not _http.local_span_active()
    ctx = propagation.extract_w3c_context({"headers": [("traceparent", PARENT)]})
    propagation.bind_propagation_context(ctx)
    try:
        with server_span("request"), linked_span("batch", [PARENT]), client_span("call"):
            assert propagation.inject_traceparent({}) == {"traceparent": PARENT}
        with _http.request_span("GET", server=True) as response:
            response.status = 500
            response.route = "/"
    finally:
        propagation.clear_propagation_context()


@pytest.mark.parametrize(
    "server,code,expected",
    [
        (True, 499, False),
        (True, 500, True),
        (False, 399, False),
        (False, 400, True),
        (False, 599, True),
        (True, 600, False),
    ],
)
def test_status_boundary(server: bool, code: int, expected: bool, recorder: Any) -> None:
    with _http.request_span("GET", server=server) as response:
        response.status = code
    assert recorder.span.set_status.called is expected


@pytest.mark.parametrize(
    "method", ["GET", "POST", "CONNECT", "PUT", "DELETE", "HEAD", "OPTIONS", "PATCH", "TRACE", "get"]
)
def test_methods(method: str, recorder: Any) -> None:
    with _http.request_span(method, server=True):
        pass
    assert recorder.tracer.start_as_current_span.call_args.args == (("HTTP" if method == "get" else method),)
    assert recorder.histogram.return_value.record.call_args.args[1] == {
        "http.request.method": "_OTHER" if method == "get" else method
    }


def test_lazy_logger_follows_trace_without_setup(monkeypatch: pytest.MonkeyPatch) -> None:
    from provide.telemetry.logger import core

    monkeypatch.setattr(core, "_configured", False)
    monkeypatch.setattr(core, "_configure_logging_lazily", Mock())
    monkeypatch.setenv("PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE", "true")
    core.get_logger("test")
    assert get_sampling_policy("logs").follow_trace is True


def test_follow_trace(monkeypatch: pytest.MonkeyPatch) -> None:
    from provide.telemetry._runtime_policies import apply_policies

    monkeypatch.setattr(propagation, "inject_w3c_context", lambda _: False)
    assert not TelemetryConfig.from_env({}).sampling.logs_follow_trace
    cfg = TelemetryConfig.from_env({"PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE": "true", "PROVIDE_SAMPLING_LOGS_RATE": "0"})
    assert cfg.sampling.logs_follow_trace
    apply_policies(cfg)
    assert get_sampling_policy("logs").follow_trace
    assert not should_sample("logs")
    set_trace_context(*PARENT.split("-")[1:3])
    bind_context(traceparent=PARENT)
    assert should_sample("logs")
    set_sampling_policy("logs", SamplingPolicy(default_rate=0))
    assert not should_sample("logs")
    set_sampling_policy("logs", SamplingPolicy(follow_trace=True))
    dropped = Mock()
    monkeypatch.setattr("provide.telemetry.sampling.increment_dropped", dropped)
    for flags in ("00", "02", "03", "ff", "10"):
        dropped.reset_mock()
        bind_context(traceparent=PARENT[:-2] + flags)
        sampled = bool(int(flags, 16) & 1)
        assert should_sample("logs") is sampled
        if sampled:
            dropped.assert_not_called()
        else:
            dropped.assert_called_once_with("logs")
        assert should_sample("metrics")

    def inject(carrier: dict[str, str]) -> bool:
        carrier["traceparent"] = PARENT
        return True

    monkeypatch.setattr(propagation, "inject_w3c_context", inject)
    assert should_sample("logs")


async def test_covered_auto_slo_preserves_status(recorder: Any, monkeypatch: pytest.MonkeyPatch) -> None:
    recorder.ctx.is_valid = True
    red = Mock()
    monkeypatch.setattr(
        "provide.telemetry.asgi.middleware.time", SimpleNamespace(perf_counter=Mock(side_effect=[1.0, 1.125]))
    )
    monkeypatch.setattr("provide.telemetry.asgi.middleware.record_red_metrics", red)

    async def app(scope: dict[str, Any], recv: Any, send: Any) -> None:
        await send({"type": "http.response.start", "status": 204})

    await TelemetryMiddleware(app, auto_slo=True)({"type": "http", "method": "HEAD"}, AsyncMock(), AsyncMock())
    recorder.histogram.assert_not_called()
    red.assert_called_once_with(route="unknown", method="HEAD", status_code=204, duration_ms=125.0)


def test_transport_error_no_sdk(monkeypatch: pytest.MonkeyPatch) -> None:
    monkeypatch.setattr(_otel, "load_otel_trace_api", lambda: None)
    with pytest.raises(RuntimeError, match="preserved"), _http.request_span("POST", server=False):
        raise RuntimeError("preserved")


async def test_header_privacy_and_restore(monkeypatch: pytest.MonkeyPatch) -> None:
    from provide.telemetry.logger.processors import merge_runtime_context
    from provide.telemetry.tracing import get_trace_context

    monkeypatch.setattr(_otel, "load_otel_trace_api", lambda: None)
    monkeypatch.setattr(propagation, "inject_w3c_context", lambda _: False)
    outer = {"baggage": "before", "baggage.foo": "old", "session_id": "old", "tenant": "keep"}
    bind_context(**outer)
    set_trace_context("a" * 32, "b" * 16)

    async def app(scope: dict[str, Any], recv: Any, send: Any) -> None:
        fields = merge_runtime_context(None, "info", {})
        assert fields.pop("request_id") == "req"
        fields.pop("trace_id", None)
        fields.pop("span_id", None)
        assert fields == {"tenant": "keep"}
        assert "session_id" not in get_context()
        assert (
            get_context().get("baggage.foo") == "secret" if scope["trusted"] else not propagation.inject_traceparent({})
        )

    for trust in (True, False):
        await TelemetryMiddleware(app, trust_incoming_trace=trust)(
            {
                "type": "http",
                "headers": [
                    ("x-request-id", "req"),
                    ("baggage", "foo=secret"),
                    ("traceparent", PARENT),
                    ("tracestate", "v=private"),
                ],
                "trusted": trust,
            },
            AsyncMock(),
            AsyncMock(),
        )
        assert get_context() == outer
        assert get_trace_context() == {"trace_id": "a" * 32, "span_id": "b" * 16}
    assert merge_runtime_context(None, "info", {})["baggage.foo"] == "old"
