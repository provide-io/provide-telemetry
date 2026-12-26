# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Kill surviving mutants in ``logger/core.py`` for the OTLP logs setup path.

Targets ``_build_handlers`` and ``_make_otel_logging_handler``. The tests run
the real code path end-to-end with fake OTel components whose constructors
capture every argument they receive, so each mutation (argument swap, keyword
rename, dict-key text mutation, etc.) is detectable as a concrete assertion
failure.
"""

from __future__ import annotations

import logging
from typing import Any, cast

import pytest

from provide.telemetry.config import TelemetryConfig
from provide.telemetry.logger import core as core_mod
from provide.telemetry.logger.core import _reset_logging_for_tests


@pytest.fixture(autouse=True)
def _reset_state() -> None:
    """Reset module-level singletons so one test can't leak into another."""
    _reset_logging_for_tests()


# _make_otel_logging_handler — every kwarg.
# ─────────────────────────────────────────────────────────────────────────────


class TestMakeOtelLoggingHandlerInstrumentationBranch:
    """Kill mutants targeting the instrumentation-handler construction block.

    * mutmut_3: level=None in ctor kwargs           → handler.level ends up 0/None
    * mutmut_4: logger_provider=None                → handler.logger_provider is None
    * mutmut_5: log_code_attributes=None            → handler.log_code_attributes is None
    * mutmut_6/7/8: kwarg omitted entirely          → TypeError or missing attribute
    """

    def _build_handler_cls(self) -> type[logging.Handler]:
        class _InstrumentationHandler(logging.Handler):
            def __init__(
                self,
                *,
                level: int,
                logger_provider: object,
                log_code_attributes: bool,
            ) -> None:
                # Strict kwargs — omitting any raises TypeError, which kills
                # the "missing kwarg" mutants (mutmut_6/7/8).
                super().__init__(level=level)
                self.logger_provider = logger_provider
                self.log_code_attributes = log_code_attributes

        return _InstrumentationHandler

    def test_instrumentation_branch_propagates_all_three_kwargs(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """Kills mutmut_1, 3, 4, 5, 6, 7, 8."""
        handler_cls = self._build_handler_cls()
        monkeypatch.setattr(core_mod, "_load_instrumentation_logging_handler", lambda: handler_cls)

        cfg = TelemetryConfig.from_env({"PROVIDE_LOG_CODE_ATTRIBUTES": "true"})
        provider = object()

        raw = core_mod._make_otel_logging_handler(provider, logging.WARNING, cfg)
        assert isinstance(raw, handler_cls)
        # level=level (kills mutmut_3 level=None)
        assert raw.level == logging.WARNING
        # logger_provider=provider (kills mutmut_4 logger_provider=None)
        assert getattr(raw, "logger_provider") is provider  # noqa: B009
        # log_code_attributes=config.logging.log_code_attributes (kills mutmut_5)
        assert getattr(raw, "log_code_attributes") is True  # noqa: B009

    def test_instrumentation_branch_propagates_false_log_code_attributes(self, monkeypatch: pytest.MonkeyPatch) -> None:
        """Ensure the log_code_attributes=None mutation (mutmut_5) is detected
        when the config value is False — ``None`` and ``False`` are both falsy
        under ``is`` only one way, so we check both truthy and falsy cases.
        """
        handler_cls = self._build_handler_cls()
        monkeypatch.setattr(core_mod, "_load_instrumentation_logging_handler", lambda: handler_cls)
        cfg = TelemetryConfig()  # defaults: log_code_attributes=False
        handler = cast(
            Any,
            core_mod._make_otel_logging_handler(object(), logging.INFO, cfg),
        )
        assert handler.log_code_attributes is False, "log_code_attributes must be the real False, not None"
