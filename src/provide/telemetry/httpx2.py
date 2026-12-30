# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Opt-in HTTPX2 transports. Install provide-telemetry[httpx2] to use them."""

from __future__ import annotations

from contextlib import AbstractContextManager

import httpx2

from provide.telemetry._http import Response, client_request


def _outgoing(request: httpx2.Request) -> AbstractContextManager[tuple[httpx2.Request, Response]]:
    return client_request(request, httpx2.Headers)


class TelemetryTransport(httpx2.BaseTransport):
    """Wrap a synchronous HTTPX2 transport and take ownership of its lifecycle."""

    def __init__(self, transport: httpx2.BaseTransport | None = None) -> None:
        self.transport = transport if transport is not None else httpx2.HTTPTransport()

    def handle_request(self, request: httpx2.Request) -> httpx2.Response:
        with _outgoing(request) as (outgoing, result):
            response = self.transport.handle_request(outgoing)
            result.status = response.status_code
            return response

    def close(self) -> None:
        self.transport.close()


class AsyncTelemetryTransport(httpx2.AsyncBaseTransport):
    """Wrap an asynchronous HTTPX2 transport."""

    def __init__(self, transport: httpx2.AsyncBaseTransport | None = None) -> None:
        self.transport = transport if transport is not None else httpx2.AsyncHTTPTransport()

    async def handle_async_request(self, request: httpx2.Request) -> httpx2.Response:
        with _outgoing(request) as (outgoing, result):
            response = await self.transport.handle_async_request(outgoing)
            result.status = response.status_code
            return response

    async def aclose(self) -> None:
        await self.transport.aclose()
