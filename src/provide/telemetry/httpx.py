# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Opt-in HTTPX transports. Install provide-telemetry[httpx] to use them."""

from __future__ import annotations

from collections.abc import Generator
from contextlib import contextmanager
from copy import copy

import httpx

from provide.telemetry._http import Response, request_span
from provide.telemetry.propagation import inject_traceparent


@contextmanager
def _outgoing(request: httpx.Request) -> Generator[tuple[httpx.Request, Response]]:
    if "traceparent" in request.headers:
        yield request, Response()
        return
    url = request.url
    clean = url.copy_with(username=None, password=None, query=None, fragment=None)
    attrs = {
        "url.full": str(clean),
        "server.address": url.host,
        "server.port": url.port if url.port is not None else (443 if url.scheme == "https" else 80),
    }
    with request_span(request.method, server=False, **attrs) as response:
        # HTTPX's pickle protocol detaches the stream. Share it without
        # buffering request bodies or changing how the caller closes them.
        outgoing = copy(request)
        outgoing.stream = request.stream
        outgoing.headers = httpx.Headers(request.headers)
        inject_traceparent(outgoing.headers)
        yield outgoing, response


class TelemetryTransport(httpx.BaseTransport):
    """Wrap a synchronous HTTPX transport and take ownership of its lifecycle."""

    def __init__(self, transport: httpx.BaseTransport | None = None) -> None:
        self.transport = transport if transport is not None else httpx.HTTPTransport()

    def handle_request(self, request: httpx.Request) -> httpx.Response:
        with _outgoing(request) as (outgoing, result):
            response = self.transport.handle_request(outgoing)
            result.status = response.status_code
            return response

    def close(self) -> None:
        self.transport.close()


class AsyncTelemetryTransport(httpx.AsyncBaseTransport):
    """Wrap an asynchronous HTTPX transport."""

    def __init__(self, transport: httpx.AsyncBaseTransport | None = None) -> None:
        self.transport = transport if transport is not None else httpx.AsyncHTTPTransport()

    async def handle_async_request(self, request: httpx.Request) -> httpx.Response:
        with _outgoing(request) as (outgoing, result):
            response = await self.transport.handle_async_request(outgoing)
            result.status = response.status_code
            return response

    async def aclose(self) -> None:
        await self.transport.aclose()
