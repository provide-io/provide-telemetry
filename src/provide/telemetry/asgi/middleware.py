# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""ASGI middleware for telemetry context propagation."""

from __future__ import annotations

import re
import time
import uuid
from collections.abc import Awaitable, Callable
from dataclasses import replace
from typing import Any

from provide.telemetry import _otel
from provide.telemetry._http import Response, local_span_active, request_span
from provide.telemetry.cardinality import register_cardinality_limit
from provide.telemetry.headers import get_header
from provide.telemetry.logger.context import (
    _http_request,
    _without_headers,
    bind_context,
    bind_session_context,
    get_context,
    reset_context,
    restore_context,
    save_context,
)
from provide.telemetry.logger.core import get_logger
from provide.telemetry.propagation import (
    bind_propagation_context,
    clear_propagation_context,
    extract_w3c_context,
    parse_baggage,
)
from provide.telemetry.schema.events import event_name
from provide.telemetry.slo import record_red_metrics
from provide.telemetry.tracing.context import set_trace_context
from provide.telemetry.tracing.provider import _sync_otel_trace_context

Scope = dict[str, Any]
Receive = Callable[[], Awaitable[dict[str, Any]]]
Send = Callable[[dict[str, Any]], Awaitable[None]]


class TelemetryMiddleware:
    def __init__(
        self,
        app: Callable[[Scope, Receive, Send], Awaitable[None]],
        *,
        trust_incoming_trace: bool = True,
        auto_slo: bool = False,  # pragma: no mutate — default sentinel; all call sites pass explicitly
    ) -> None:
        self.app = app
        self.trust_incoming_trace = trust_incoming_trace
        self.auto_slo = auto_slo
        self._logger = get_logger("provide.asgi") if auto_slo else None
        if auto_slo:
            register_cardinality_limit("route", max_values=200)

    async def __call__(self, scope: Scope, receive: Receive, send: Send) -> None:
        if scope.get("type") not in {"http", "websocket"}:
            await self.app(scope, receive, send)
            return

        http = scope["type"] == "http"
        covered = http and local_span_active()
        w3c_context = extract_w3c_context(scope if self.trust_incoming_trace else {})
        if covered:
            # Preserve the already-active server span, including its parentage.
            w3c_context = replace(w3c_context, traceparent=None, tracestate=None, trace_id=None, span_id=None)
        request_id = _extract_header(scope, b"x-request-id") or uuid.uuid4().hex
        session_id = _extract_header(scope, b"x-session-id")
        # Also check W3C baggage for session_id propagation — through the
        # guarded context, never the raw header: extract_w3c_context enforces
        # the 8 KiB baggage cap and parse_baggage enforces token keys and
        # strips control characters. Scanning the raw header here would let an
        # oversized hostile baggage buy an unbounded split before the guard.
        if session_id is None and w3c_context.baggage is not None:
            session_id = parse_baggage(w3c_context.baggage).get("session_id") or None
        ctx_token = save_context()
        marker = _http_request.set(http)
        if http:
            fields = _without_headers(get_context())
            fields.pop("session_id", None)
            restore_context(fields)
        bind_context(request_id=request_id)
        if session_id is not None:
            bind_session_context(session_id)
        bind_propagation_context(w3c_context)
        reset_parent = None
        try:
            if covered:
                _sync_otel_trace_context()
            elif http and not w3c_context.traceparent:
                set_trace_context(None, None)
                # A host may have already extracted an untrusted remote
                # parent. Attach an empty W3C context for this request only.
                reset_parent = _otel.attach_w3c_context("", None)
            if http and not covered:
                with request_span(
                    scope.get("method", ""),
                    server=True,
                    **{"url.scheme": scope.get("scheme", "http"), "url.path": scope.get("path", "")},
                ) as response:
                    try:
                        await self._dispatch(scope, receive, send, response)
                    finally:
                        response.route = _route_template(scope)
            else:
                await self._dispatch(scope, receive, send, None)
        finally:
            _otel.detach_w3c_context(reset_parent)
            clear_propagation_context()
            _http_request.reset(marker)
            reset_context(ctx_token)

    async def _dispatch(self, scope: Scope, receive: Receive, send: Send, response: Response | None) -> None:
        status_code = 500
        started = time.perf_counter()

        async def _wrapped_send(message: dict[str, Any]) -> None:
            nonlocal status_code
            if message.get("type") == "http.response.start":
                status = message.get("status")
                if isinstance(status, int):
                    status_code = status
                    if response is not None:
                        response.status = status
            elif message.get("type") == "websocket.accept":
                status_code = 101
            elif message.get("type") == "websocket.close":
                code = message.get("code")
                if isinstance(code, int):
                    status_code = code
            await send(message)

        try:
            await self.app(scope, receive, _wrapped_send if self.auto_slo or response is not None else send)
        except Exception as exc:
            if self.auto_slo and self._logger is not None:
                # The entry guard checked "type" at request start, but the ASGI
                # scope is a mutable dict the app can alter before raising — a
                # KeyError here would bury the app's real exception under ours.
                scope_type = str(scope.get("type", "http"))
                self._logger.error(
                    event_name(scope_type, "request", "unhandled_exception"),
                    exc_info=True,
                    exc_name=exc.__class__.__name__,
                    path=str(scope.get("path", "unknown")),
                )
            raise
        finally:
            if self.auto_slo:
                duration_ms = (
                    (time.perf_counter() - started) * 1000.0
                )  # pragma: no mutate — arithmetic constant 1000.0 converts seconds to milliseconds; tests assert magnitude not exact float
                route = _resolve_route(scope)
                method = str(scope.get("method", "UNKNOWN")) if scope.get("type") == "http" else "WS"
                record_red_metrics(route=route, method=method, status_code=status_code, duration_ms=duration_ms)


def _route_template(scope: Scope) -> str | None:
    route = scope.get("route")
    path = getattr(route, "path", None)
    if isinstance(path, str):
        return path
    # Starlette exposes the endpoint and router. A single endpoint can
    # serve several templates, so check the match as well.
    if "endpoint" in scope:
        for candidate in getattr(scope.get("router"), "routes", ()):
            if getattr(candidate, "endpoint", None) is scope["endpoint"] and candidate.matches(scope)[0].value == 2:
                return str(candidate.path)
    return None


_DYNAMIC_SEGMENT = re.compile(
    r"/(?:"
    r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"  # UUID
    r"|[0-9a-fA-F]{24,32}"  # hex object IDs
    r"|[0-9]+"  # numeric IDs
    r")(?=/|$)"
)


def _normalize_path(raw: str) -> str:
    return _DYNAMIC_SEGMENT.sub("/{id}", raw)


def _resolve_route(scope: Scope) -> str:
    route = scope.get("route")
    if route is not None:
        path = getattr(route, "path", None)
        if isinstance(path, str):
            return path
    return _normalize_path(str(scope.get("path", "unknown")))


def _extract_header(scope: Scope, key: bytes) -> str | None:
    return get_header(scope, key)
