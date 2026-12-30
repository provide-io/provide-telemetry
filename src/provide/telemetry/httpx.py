# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Opt-in HTTPX transports. Install provide-telemetry[httpx] to use them."""

from __future__ import annotations

from contextlib import AbstractContextManager

import httpx

from provide.telemetry._http import Response, client_request


def _outgoing(request: httpx.Request) -> AbstractContextManager[tuple[httpx.Request, Response]]:
    return client_request(request, httpx.Headers)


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
