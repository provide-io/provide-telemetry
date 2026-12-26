# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""The logs loader needs a stdlib handler as well as the SDK.

``LoggingHandler`` lives only in ``opentelemetry-instrumentation-logging``.
"""

from __future__ import annotations

import logging
from types import SimpleNamespace

import pytest

from provide.telemetry import _otel


def test_no_logging_handler_reports_logs_unavailable(
    monkeypatch: pytest.MonkeyPatch, caplog: pytest.LogCaptureFixture
) -> None:
    """The SDK without opentelemetry-instrumentation-logging.

    Nothing could feed a log provider, so none is offered, and the reason is a
    warning an operator can find rather than a TypeError out of setup.
    """

    def _import(name: str) -> object:
        if name == "opentelemetry.instrumentation.logging.handler":
            raise ImportError(name)
        return SimpleNamespace(Resource=object(), OTLPLogExporter=object())

    monkeypatch.setattr(_otel, "_import_module", _import)

    with caplog.at_level(logging.DEBUG, logger=_otel.__name__):
        assert _otel.load_otel_logs_components() is None

    warnings = [r.getMessage() for r in caplog.records if r.levelno == logging.WARNING]
    assert warnings == ["otel.logs.handler_unavailable"]
