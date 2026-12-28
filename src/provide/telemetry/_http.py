# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Shared instrumentation for inbound and outbound HTTP operations."""

from __future__ import annotations

import time
from collections.abc import Generator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Any, cast

from provide.telemetry import _otel
from provide.telemetry.metrics.api import histogram
from provide.telemetry.tracing.span import _kind_span, set_attrs

_BOUNDARIES = (0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10)
_METHODS = frozenset({"CONNECT", "DELETE", "GET", "HEAD", "OPTIONS", "PATCH", "POST", "PUT", "TRACE"})


def local_span_active() -> bool:
    api = _otel.load_otel_trace_api()
    if api is None:
        return False
    ctx = api.get_current_span().get_span_context()
    return bool(ctx.is_valid and not ctx.is_remote)


@dataclass(slots=True)
class Response:
    status: int | None = None
    route: str | None = None
    error: str | None = None


@contextmanager
def request_span(method: str, *, server: bool, **attrs: Any) -> Generator[Response]:
    """Record only the type of failures. Transport errors can include the original URL."""
    name = method if method in _METHODS else "HTTP"
    attrs["http.request.method"] = method if method in _METHODS else "_OTHER"
    kind = "SERVER" if server else "CLIENT"
    response = Response()
    started = time.perf_counter()
    with _kind_span(name, kind, attrs, record_exception=False, set_status_on_exception=False) as sp:
        try:
            yield response
        except BaseException as exc:
            response.error = type(exc).__name__
            if hasattr(sp, "add_event"):
                sp.add_event("exception", {"exception.type": response.error})
            raise
        finally:
            duration = time.perf_counter() - started
            if response.route:
                attrs["http.route"] = response.route
                if hasattr(sp, "update_name"):
                    sp.update_name(f"{name} {response.route}")
            if response.status is not None:
                attrs["http.response.status_code"] = response.status
                if not response.error and (500 if server else 400) <= response.status < 600:
                    response.error = str(response.status)
            if response.error:
                attrs["error.type"] = response.error
                api = _otel.load_otel_trace_api()
                if api is not None and hasattr(sp, "set_status"):
                    sp.set_status(api.StatusCode.ERROR)
            set_attrs(sp, **attrs)
            attrs.pop("url.path" if server else "url.full", None)
            instrument = histogram(f"http.{kind.lower()}.request.duration", unit="s", boundaries=_BOUNDARIES)
            instrument.record(duration, cast(dict[str, str], attrs))
