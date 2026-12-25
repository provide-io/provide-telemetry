# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""An HTTP session that makes one OTLP export equal one request.

The upstream OTLP/HTTP exporters retry inside a single ``export()`` call: up to
six attempts with exponential backoff on 429/502/503/504, plus an immediate
resend on any connection error. They have no option to turn that off, so a
policy of ``PROVIDE_EXPORTER_*_RETRIES=0`` still retried, and the hidden backoff
used up the flush deadline and hid the failures from health and the breaker.

``run_with_resilience`` is the only owner of retries. The exporters do accept a
``session``, and they retry only what that session reports as transient, so this
session reports those outcomes as final.
"""

from __future__ import annotations

__all__ = ["OTLPRequestError", "single_attempt_session"]

import functools
import os
from collections.abc import Callable
from importlib.metadata import entry_points
from typing import Any

_RETRYABLE_STATUS = frozenset({429, 502, 503, 504})
_CREDENTIAL_GROUP = "opentelemetry_otlp_credential_provider"
_CREDENTIAL_ENV = "OTEL_PYTHON_EXPORTER_OTLP_HTTP_CREDENTIAL_PROVIDER"
_SIGNAL_CREDENTIAL_ENV = "OTEL_PYTHON_EXPORTER_OTLP_HTTP_{}_CREDENTIAL_PROVIDER"


class OTLPRequestError(Exception):
    """One OTLP request failed; the exporter must not resend it itself."""


def _request_once(send: Callable[..., Any], transient: type[Exception], *args: Any, **kwargs: Any) -> Any:
    try:
        response = send(*args, **kwargs)
    except transient as exc:
        raise OTLPRequestError(str(exc)) from exc
    if response.status_code in _RETRYABLE_STATUS:
        raise OTLPRequestError(f"HTTP {response.status_code} {response.reason}")
    return response


def _credential_session(signal: str) -> Any:
    """Return the session of the credential provider upstream would have loaded.

    Passing ``session=`` makes the exporter skip its own lookup, so it is done
    here. ``None`` means none was requested.
    """
    signal_env = _SIGNAL_CREDENTIAL_ENV.format(signal.upper())
    name = os.environ.get(_CREDENTIAL_ENV) or os.environ.get(signal_env)
    if not name:
        return None
    for entry_point in entry_points(group=_CREDENTIAL_GROUP, name=name):
        return entry_point.load()()
    raise RuntimeError(f"OTLP credential provider {name!r} is not installed (entry point group {_CREDENTIAL_GROUP})")


def single_attempt_session(signal: str) -> Any:
    """Return the ``requests`` session for *signal*'s OTLP exporter.

    ``None`` when ``requests`` is absent, which leaves the exporter to its own
    transport.
    """
    try:
        import requests
    except ImportError:
        return None
    session: Any = _credential_session(signal) or requests.Session()
    session.request = functools.partial(_request_once, session.request, requests.RequestException)
    return session
