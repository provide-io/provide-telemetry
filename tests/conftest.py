# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

from __future__ import annotations

import logging
import os
import sys
from collections.abc import Generator
from pathlib import Path

import hypothesis
import pytest
import structlog

from provide.telemetry.backpressure import reset_queues_for_tests
from provide.telemetry.cardinality import clear_cardinality_limits
from provide.telemetry.consent import _reset_consent_for_tests
from provide.telemetry.logger.context import clear_context
from provide.telemetry.logger.core import _reset_logging_for_tests
from provide.telemetry.metrics.provider import _set_meter_for_test
from provide.telemetry.pii import reset_pii_rules_for_tests
from provide.telemetry.resilience import reset_resilience_for_tests
from provide.telemetry.runtime import reset_runtime_for_tests
from provide.telemetry.sampling import reset_sampling_for_tests
from provide.telemetry.setup import _reset_setup_state_for_tests
from provide.telemetry.tracing.context import set_trace_context
from provide.telemetry.tracing.provider import _reset_tracing_for_tests

PROJECT_ROOT = Path(__file__).resolve().parents[1]
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))


# Hypothesis measures how long each example takes and fails the test at 200ms by
# default. That deadline asks a question this suite never runs in a position to
# answer: the property tests execute under coverage in the normal gate and under
# mutmut's trampoline in the mutation gate, where every call is dispatched
# through a wrapper, and a run slow enough to trip the deadline says something
# about the instrumentation rather than about the code.
#
# Left on, it produced a flake with no logic behind it. The mutation gate's
# stats collection failed once on
# test_event_name_property_builds_valid_strict_name — a property that cannot
# fail on any input its strategy can generate, since `[a-z][a-z0-9_]{0,15}` is a
# subset of the strict segment grammar and 3-5 segments is exactly the accepted
# range. Seven full-suite reruns across 3.11 and 3.13 could not reproduce it,
# and no falsifying example was stored, because there was none to store: a
# DeadlineExceeded reports a perfectly valid example and reads like a logic
# failure.
#
# Timing regressions are caught by the performance gates, which measure without
# instrumentation and have baselines to compare against.
hypothesis.settings.register_profile("provide", deadline=None)
hypothesis.settings.load_profile("provide")


@pytest.fixture(autouse=True, scope="session")
def drop_git_hook_environment() -> Generator[None]:
    """Run the suite without the GIT_* variables a git hook exports.

    The pre-commit hook runs this suite with GIT_DIR and GIT_INDEX_FILE pointing
    at the real repository, and every git a test spawns inherits them. `git init`
    in tmp_path then re-initialises the real repository as bare, and `go build`
    fails its VCS stamping with exit status 128. Without them, git finds the
    repository from the working directory, which is what every test expects.
    """
    with pytest.MonkeyPatch.context() as patch:
        for name in [key for key in os.environ if key.startswith("GIT_")]:
            patch.delenv(name)
        yield


@pytest.fixture(autouse=True)
def reset_logger_state() -> None:
    """Reset structlog and logger core state before each test.

    Tests that call configure_logging() directly mutate structlog's global
    pipeline configuration.  Without a reset, a test that installs a local
    helper class as a processor can leave a broken pipeline for the next test
    that runs in the same xdist worker — even though monkeypatch restores the
    *attribute* it was patched on, the already-configured processor list
    retains a reference to the local object.

    Sampling and resilience policies are also reset here. Without that, a test
    that sets a signal's sampling rate to 0.0 would cause apply_sampling to
    drop all events in the next test, and a test that trips the logs circuit
    breaker would cause later logger tests to fail-open and skip OTLP setup.

    setup_telemetry()'s setup latch is also cleared here. Without that,
    a previous test can leave setup marked complete even after conftest resets
    structlog/runtime state, causing later setup_telemetry(config) calls to
    no-op and get_logger() to lazily rebuild logging from env defaults.

    The tracer and meter provider latches go with it. A provider a previous
    test installed makes the next setup_tracing()/setup_metrics() return
    early, so a test that checks what setup builds sees nothing built. Under
    pytest-randomly that depends on the shuffle: test_otlp_tls failed only
    when it landed after a test that set up metrics without tearing down.

    The published lifecycle generation is also cleared: processors that read live config
    (harden_input, sanitize_sensitive_fields, enforce_event_schema) would
    otherwise pick up a previous test's TelemetryConfig and ignore the
    constructor-captured values, breaking property tests that specify tight
    bounds like max_attr_value_length=100.

    Cardinality limits are cleared so a prior test that registered a low
    max_values cap on an attribute key cannot leak into later tests via
    the guarded metric attribute rewrite to '__overflow__'. Under xdist
    this rarely surfaces (each worker has its own process), but mutmut
    runs tests sequentially in one process so state leaks do bite.

    PII rules, custom secret patterns and hooks are cleared because the modules
    that register them clean up before their own tests, not after the last one.
    A leftover `A{20,}` pattern redacted the argument of
    test_secret_assembled_by_formatting_is_redacted when the shuffle ran the two
    back to back.
    """
    structlog.reset_defaults()
    _reset_logging_for_tests()
    # The SDK's fan-out handler outlives the state reset above, and the next
    # lazy configuration attaches another beside it. Two fan-outs on the root
    # is not a state any process reaches, and the second one re-sanitizes what
    # the first already passed through (a receipt line becomes a new receipt).
    # Matched by name: a module reload makes a second class object.
    root = logging.getLogger()
    for handler in list(root.handlers):
        if type(handler).__name__ == "_BackpressureFanoutHandler":
            root.removeHandler(handler)
    _reset_setup_state_for_tests()
    _reset_tracing_for_tests()
    _set_meter_for_test(None)
    reset_sampling_for_tests()
    reset_resilience_for_tests()
    reset_runtime_for_tests()
    reset_queues_for_tests()
    _reset_consent_for_tests()
    clear_cardinality_limits()
    reset_pii_rules_for_tests()
    # Bound log context is a contextvar, so a test that binds request_id or
    # session_id and does not clear it leaks into every later test in the same
    # worker. merge_runtime_context does event_dict.update(get_context()), so
    # the stale value *overwrites* the later test's own field — which is how a
    # macOS CI worker turned request_id="abc" into "rid" four tests later.
    clear_context()


@pytest.fixture(autouse=True)
def reset_trace_context() -> None:
    """Reset trace context before each test.

    Mutmut's stats collection runs without xdist (single process, sequential),
    so contextvar state from one test leaks to the next when a mutant prevents
    cleanup.  This fixture ensures a clean slate for every test.
    """
    set_trace_context(None, None)
