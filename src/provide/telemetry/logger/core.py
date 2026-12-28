# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Logging setup and accessors."""

from __future__ import annotations

import logging
import sys
import threading
import warnings
from typing import Any, TextIO

import structlog

from provide.telemetry import levels as _levels
from provide.telemetry._endpoint import validate_otlp_endpoint
from provide.telemetry._otlp_tls import tls_ready
from provide.telemetry._resource import build_resource
from provide.telemetry.config import TelemetryConfig
from provide.telemetry.levels import _TABLE as _LEVEL_TABLE
from provide.telemetry.levels import LogSeverity, to_stdlib_level
from provide.telemetry.logger import _otel_logs, _reserved_fields
from provide.telemetry.logger import sink as _sink
from provide.telemetry.logger.console import ansi_supported, structlog_colors, utf8_writer
from provide.telemetry.logger.handlers import _BackpressureFanoutHandler, _HostWriterHandler
from provide.telemetry.logger.pretty import PrettyRenderer
from provide.telemetry.logger.processors import (
    add_error_fingerprint,
    add_standard_fields,
    apply_sampling,
    canonicalize_level,
    enforce_event_schema,
    harden_input,
    inject_das_fields,
    inject_logger_name,
    make_level_filter,
    merge_runtime_context,
    rename_event_to_message,
    render_with_backpressure_extra,
    sanitize_sensitive_fields,
)

# Explicit bindings rather than aliased re-imports: mypy's no_implicit_reexport
# rejects the latter, and a module attribute is what the tests patch.
_InstrumentationLoggingHandlerFactory = _otel_logs.InstrumentationLoggingHandlerFactory
_has_otel_logs = _otel_logs.has_otel_logs
_load_instrumentation_logging_handler = _otel_logs.load_instrumentation_logging_handler
_log_provider_config_key = _otel_logs.log_provider_config_key


def _load_otel_logs_components() -> tuple[Any, Any, Any, Any, Any] | None:
    """Gate the component load on OTel availability.

    The check stays here rather than in _otel_logs so that patching
    core._has_otel_logs — which the tests do — still governs the result.
    """
    if not _has_otel_logs():
        return None
    return _otel_logs.load_otel_logs_components()


_make_handler = _otel_logs.make_otel_logging_handler

# Re-bound as a module attribute rather than imported directly: mypy's
# no_implicit_reexport rejects a bare re-import, and a module attribute is what
# the tests patch. Same reasoning as the OTel bindings above.
TRACE = _levels.TRACE
logging.addLevelName(TRACE, "TRACE")

# Module-name prefixes CallsiteParameterAdder walks past before deciding which
# frame is the callsite. structlog skips its own frames and `logging`'s, but
# knows nothing about the wrappers this module puts between the caller and
# structlog: the `_trace` closure from _make_filtering_bound_logger, and
# _TraceWrapper / _LazyLogger's `trace()` and `log()`. Naming this module keeps
# all five out of the way, so `filename` and `lineno` are the caller's.
#
# Deliberately just this module, not the whole `provide.telemetry` package:
# every wrapper lives here, and a package-wide prefix would also skip
# provide-telemetry's own structlog callers (TelemetryMiddleware), blaming
# their logs on whatever called *them*. __name__ rather than a literal so the
# prefix cannot drift if the module moves.
_CALLSITE_IGNORES: list[str] = [__name__]

# Derived from the one shared table rather than restated. The literal version
# of this dict knew WARNING but not WARN, and nothing kept it in step with the
# near-identical table in processors.py.
_LEVEL_NAME_TO_NUMERIC: dict[str, int] = {name: severity.stdlib_level for name, severity in _LEVEL_TABLE.items()}


# The destination is a module of its own: process-global state with its own lock
# and its own lifecycle, answerable to a host rather than to a config. The two
# bindings below are explicit rather than aliased re-imports, which mypy's
# no_implicit_reexport rejects, and a module attribute is what the tests patch.
set_log_output = _sink.set_log_output
clear_log_output = _sink.clear_log_output
log_output_installed = _sink.log_output_installed


def reapply_log_output() -> None:
    """Rebuild the pipeline after the log destination changed.

    Called by the sink rather than by a host: which records a writer catches is
    decided by when it was installed, never by a caller remembering to
    reconfigure afterwards.

    Nothing to rebuild before the SDK is configured -- the first configuration
    reads the destination on its way past. ``claim_root`` is False because a
    change of destination is not a reason to take the root logger's handler
    list; the reload path reuses the handler already installed and swaps what
    sits behind it.

    The config is taken under the lock that guards it and then used outside,
    because a teardown running concurrently clears it: reading the global twice
    lets a shutdown land between the guard and the call, and configuring with
    the ``None`` it left is an exception the fallback would swallow into an
    emergency pipeline nobody asked for.
    """
    with _lock:
        config = _active_config if _configured else None
    if config is None:
        return
    # ``claim_root=None`` is the same falsy flag as False, so no test can tell the
    # two apart. mutmut anchors an exemption to the statement rather than to one
    # argument of it, so exempting that mutant exempts both flags; what the
    # exemption gives up is pinned by tests in
    # tests/logger/test_log_output_sink_behaviour.py instead -- a rebuild that finds
    # no handler of ours keeps the host's, and a writer installed after setup takes
    # effect at once.
    _configure_logging(config, force=True, claim_root=False)  # pragma: no mutate — equivalent falsy claim_root mutant


def detach_log_writer() -> None:
    """Point the live stream handlers back at the error stream.

    Releasing the writer from the sink's slot decides where the *next* pipeline
    writes; a handler built earlier is still holding the writer itself. A host
    told its writer has been let go is entitled to close it, so the handlers
    have to stop referring to it in the same breath.

    Narrower than a rebuild on purpose: this runs during teardown, and rebuilding
    would reconstruct the OTLP child and its provider on the way out of the call
    dismantling them.
    """
    installed = _installed_fanout()
    if installed is None:
        return
    installed.retarget_stream_children(utf8_writer(sys.stderr))


def _console_handler(installed: TextIO | None) -> logging.StreamHandler:  # type: ignore[type-arg]
    """Default handler, writing UTF-8 whatever the stream's own encoding is.

    A redirected stream on Windows carries the locale encoding — cp1252, not
    UTF-8 — and stderr's ``errors="backslashreplace"`` turns an emoji into the
    literal text ``\U0001f439`` rather than raising. utf8_writer hands back
    sys.stderr itself wherever that is already correct, which is everywhere but
    there.

    A writer installed by the host is taken as given: it is not passed through
    utf8_writer, which exists for the console stream this process did not choose.
    It is wrapped in a handler that refuses a record the writer logs from inside
    itself and counts a writer that raises, both as log export failures.
    """
    if installed is not None:
        return _HostWriterHandler(installed)
    return logging.StreamHandler(utf8_writer(sys.stderr))  # pragma: no mutate — None also defaults to stderr


def _stderr_handler() -> logging.StreamHandler:  # type: ignore[type-arg]
    """The console handler for whatever destination is installed right now.

    A configuration pass resolves the destination once and hands it down, so
    this is for a caller with no pass of its own to inherit from.
    """
    return _console_handler(_sink.installed_writer())


# structlog_level never exceeds CRITICAL, so this entry's `<` test never fires:
# the key is unreachable and every mutation of it is equivalent.
_CRITICAL_KEY = "critical"  # pragma: no mutate — unreachable table key; structlog_level never exceeds CRITICAL


def _iso_timestamper() -> Any:
    """structlog resolves the format name case-insensitively."""
    return structlog.processors.TimeStamper(fmt="iso")  # pragma: no mutate — format name is case-insensitive


def _plain_console_renderer() -> Any:
    """Emergency renderer: colorless, and plain tracebacks only.

    exception_formatter is pinned to plain_traceback because structlog's
    default (RichTracebackFormatter(show_locals=True)) renders local
    variables from every frame in a traceback, which can leak sensitive
    values through logger.error(..., exc_info=True). Both kwargs are held
    by tests/logger/test_console_locals_leak.py. The call takes **kwargs
    because mutmut nulls any literal keyword argument at its call site —
    colors=None is falsy like False, an equivalent mutant no test can
    kill, and a pragma cannot reach a continuation line.
    """
    kwargs: dict[str, Any] = {"colors": False}  # pragma: no mutate — a None value is falsy like False
    kwargs["exception_formatter"] = structlog.dev.plain_traceback
    return structlog.dev.ConsoleRenderer(**kwargs)


def _get_level(level: str) -> int:
    # addLevelName registers TRACE, so the names mapping below holds it anyway —
    # this fast path is a shortcut, making mutations of the literal equivalent.
    is_trace = level == "TRACE"  # pragma: no mutate — shortcut only; the names mapping resolves TRACE anyway
    if is_trace:
        return TRACE
    return logging.getLevelNamesMapping().get(level, logging.INFO)


def _make_filtering_bound_logger(level: int) -> type[structlog.typing.BindableLogger]:
    """Create a FilteringBoundLogger with zero-cost level guards and .trace().

    Extends structlog's FilteringBoundLogger with:
    - ``.trace()`` — routes through ``.debug(_trace=True)`` when TRACE is active
    - ``.is_debug_enabled()`` / ``.is_trace_enabled()`` — O(1) level checks
      for guarding expensive argument construction
    - Permissive no-op — accepts ``log.debug(key=val)`` without event string
    """
    structlog_level = max(level, logging.DEBUG)
    cls = structlog.make_filtering_bound_logger(structlog_level)

    # Permissive no-op for filtered methods (accepts any args/kwargs)
    _standard_levels = {
        "debug": logging.DEBUG,
        "info": logging.INFO,
        "warning": logging.WARNING,
        "error": logging.ERROR,
        _CRITICAL_KEY: logging.CRITICAL,
    }

    def _permissive_nop(*_args: Any, **_kw: Any) -> None:
        return None

    for method_name, method_level in _standard_levels.items():
        if method_level < structlog_level:
            setattr(cls, method_name, _permissive_nop)

    # .trace() — forwards through debug() with _trace marker when TRACE active.
    # *args is not decoration: structlog's bound-logger methods are
    # (event, *args, **kw) and interpolate event % args, so every sibling level
    # accepts log.info("chunk %d", n). Narrowing trace to (event, **kw) made
    # demoting an info call to trace a TypeError instead of a quieter log.
    if level <= TRACE:

        def _trace(self: Any, event: str, *args: Any, **kw: Any) -> None:
            self.debug(event, *args, _trace=True, **kw)
    else:
        _trace = _permissive_nop
    setattr(cls, "trace", _trace)  # noqa: B010  # pragma: no mutate — API name string is load-bearing; mutation would rename the public method

    # .is_debug_enabled() / .is_trace_enabled() — baked in at class creation
    _debug_ok = level <= logging.DEBUG
    _trace_ok = level <= TRACE
    setattr(cls, "is_debug_enabled", lambda _self: _debug_ok)  # noqa: B010  # pragma: no mutate — public attribute name; mutation would break level-check API
    setattr(cls, "is_trace_enabled", lambda _self: _trace_ok)  # noqa: B010  # pragma: no mutate — public attribute name; mutation would break level-check API

    return cls


_configured = False
_lock = threading.Lock()
_active_config: TelemetryConfig | None = None
_otel_log_provider: object | None = None
_otel_log_global_set: bool = False  # True once we called set_logger_provider()


def _can_reuse_otel_log_provider(previous: TelemetryConfig | None, current: TelemetryConfig) -> bool:
    if previous is None or _otel_log_provider is None or not _otel_log_global_set:
        return False
    return _log_provider_config_key(previous) == _log_provider_config_key(current)


def _build_handlers(config: TelemetryConfig, level: int) -> list[logging.Handler]:
    global _otel_log_provider, _otel_log_global_set
    handlers: list[logging.Handler] = [
        _console_handler(_sink.installed_writer())
    ]  # pragma: no mutate — StreamHandler(None) defaults to sys.stderr; the None mutant is behaviorally equivalent and cannot be killed

    if not config.logging.otlp_endpoint or not config.logging.otlp_enabled:
        return handlers

    components = _load_otel_logs_components()
    if components is None:
        return handlers

    from provide.telemetry._otlp_session import single_attempt_session
    from provide.telemetry.resilience import run_with_resilience
    from provide.telemetry.resilient_exporter import wrap_exporter

    logs_api_mod, sdk_logs_mod, sdk_logs_export_mod, resource_cls, otlp_exporter_cls = components
    if _can_reuse_otel_log_provider(_active_config, config):
        handlers.append(_make_otel_logging_handler(_otel_log_provider, level, config))
        return handlers

    # The shared builder, as traces and metrics use, so the identity on exported
    # log records goes through `floor < OTEL_* env < explicit` like every other
    # signal's. Hand-rolling it here dropped deployment.environment and made
    # OTEL_SERVICE_NAME apply to spans but not to logs.
    if not tls_ready("logs"):
        return handlers
    resource = build_resource(config, resource_cls)
    provider = sdk_logs_mod.LoggerProvider(resource=resource)
    raw_exporter = run_with_resilience(
        "logs",
        lambda: otlp_exporter_cls(
            endpoint=validate_otlp_endpoint(config.logging.otlp_endpoint),
            headers=config.logging.otlp_headers,
            timeout=config.exporter.logs_timeout_seconds or None,
            session=single_attempt_session("logs"),
        ),
    )
    if raw_exporter is None:
        return handlers
    # Wrap so every export() call applies retry/timeout/circuit-breaker policy,
    # not just the one-shot construction probe above.
    exporter = wrap_exporter("logs", raw_exporter)
    provider.add_log_record_processor(sdk_logs_export_mod.BatchLogRecordProcessor(exporter))
    logs_api_mod.set_logger_provider(provider)
    handlers.append(_make_otel_logging_handler(provider, level, config))
    # Set both flags together after handler construction succeeds.
    # If construction raises, _otel_log_provider stays None and shutdown_logging()
    # will correctly find no provider to flush, rather than reporting a live
    # provider that was never fully initialised.
    _otel_log_global_set = True  # pragma: no mutate — latched True after successful provider install; boolean toggle asserted by shutdown tests
    _otel_log_provider = provider
    return handlers


def _setup_emergency_fallback(exc: Exception) -> None:
    """Configure minimal stderr-only structlog pipeline when normal setup fails."""
    global _configured, _active_config
    # Annotated list[Any] like the main chain: structlog's Processor alias is
    # MutableMapping-based, and this repo's processors are all dict-typed.
    fallback_processors: list[Any] = [
        structlog.processors.add_log_level,
        canonicalize_level,
        _iso_timestamper(),
        _plain_console_renderer(),
    ]
    structlog.configure(
        processors=fallback_processors,
        wrapper_class=structlog.make_filtering_bound_logger(logging.WARNING),
        logger_factory=structlog.PrintLoggerFactory(file=utf8_writer(sys.stderr)),
        cache_logger_on_first_use=False,
    )
    _configured = True
    _active_config = None
    warnings.warn(  # pragma: no mutate — emergency-path warn() is best-effort; observed via caplog in fallback tests
        f"logging setup failed, using emergency stderr fallback: {exc}",
        RuntimeWarning,
        stacklevel=3,  # pragma: no mutate — stacklevel tuning for warnings origin; semantically equivalent at any small positive int
    )


def configure_logging(
    config: TelemetryConfig, *, force: bool = False
) -> None:  # pragma: no mutate — default force=False; all call sites pass the flag explicitly
    """Configure logging for *config*, taking the root logger's handler list.

    Reached when the host asked for the SDK's pipeline, which is what entitles
    it to the root -- see ``_install_pipeline``.
    """
    _configure_logging(config, force=force, claim_root=True)


def _configure_logging_lazily(config: TelemetryConfig) -> None:
    """Configure logging for ``get_logger()``, leaving the root's handlers alone.

    Separate from ``configure_logging`` rather than a flag on it: which of the
    two applies is decided by how the SDK was entered, never by a caller, so
    there is nothing here for a public parameter to express.
    """
    # Both flags are read for truth only, so a falsy ``None`` in place of either
    # is the same flag. ``force`` is dead here besides: ``get_logger()`` reaches
    # this only while ``_configured`` is False, and the early return the flag
    # feeds needs ``_configured`` True. What the flags are for is asserted in
    # tests/logger/test_lazy_get_logger_leaves_root_alone.py.
    _configure_logging(config, force=False, claim_root=False)  # pragma: no mutate — falsy flags; force unreachable


def _configure_logging(config: TelemetryConfig, *, force: bool, claim_root: bool) -> None:
    global _configured, _active_config
    with _lock:
        if _configured and not force and _active_config == config:
            return

        try:
            _configure_logging_inner(config, claim_root=claim_root)
        except Exception as exc:
            _setup_emergency_fallback(exc)


def _installed_fanout() -> _BackpressureFanoutHandler | None:
    """The SDK's own handler on the root logger, if it is still attached."""
    for handler in logging.getLogger().handlers:
        if isinstance(handler, _BackpressureFanoutHandler):
            return handler
    return None


def _install_pipeline(children: list[logging.Handler], level: int, *, reload: bool, claim_root: bool) -> None:
    """Put *children* behind the root logger at *level*.

    Two paths, and what separates them is whether the SDK has configured
    logging before, not what happens to be attached to the root logger.

    Setting up owns the slate: ``basicConfig(force=True)`` removes and closes
    whatever was there, because a host that had already called
    ``basicConfig()`` would otherwise see every record twice.

    A reload reuses the handler already installed and swaps its children. The
    root's handler list is not rewritten, so a handler the host added after
    setup survives — which it must, since a handler of the host's own is one of
    the two ways records reach somewhere it chose, ``set_log_output`` being the
    other, and that promise was worth nothing if the next config change silently
    revoked it. Reuse also means the handler
    cannot accumulate: one fan-out handler however often config reloads.

    A reload that finds no handler of ours — a host removed it — rebuilds
    through the first path, so the pipeline comes back rather than emitting
    into nothing.

    Without ``claim_root`` the handler is attached beside whatever is already
    there. That is the lazy path behind ``get_logger()``, which a host reaches
    by importing a module rather than by asking for anything: closing handlers
    it never installed is not a liberty a getter has. On a root with no handlers
    -- the ordinary case -- the two paths install the same single handler.
    """
    installed = _installed_fanout() if reload else None
    if installed is not None:
        installed.replace_children(children)
        logging.getLogger().setLevel(level)
        return
    if claim_root:
        logging.basicConfig(
            level=level,
            handlers=[_BackpressureFanoutHandler(children)],
            format="%(message)s",
            force=True,
        )
        return
    root = logging.getLogger()
    root.addHandler(_BackpressureFanoutHandler(children))
    root.setLevel(level)


def _configure_logging_inner(config: TelemetryConfig, *, claim_root: bool) -> None:
    global _configured, _active_config

    level = _get_level(config.logging.level)

    # Compute effective level: min of default + every module-level override.
    # Stdlib's root logger, the handlers, AND structlog's FilteringBoundLogger
    # must all filter at effective_level, otherwise records promoted via
    # module_levels are dropped before the _LevelFilter processor can
    # evaluate them (e.g. global INFO + {"probe.child": "DEBUG"} would drop
    # the DEBUG record at the stdlib root when only `level` was used here).
    effective_level = level
    for module_level_str in config.logging.module_levels.values():
        module_numeric = _LEVEL_NAME_TO_NUMERIC.get(
            module_level_str, logging.INFO
        )  # pragma: no mutate — INFO default only reached for strings already validated upstream
        # Folding to a minimum: reassigning an equal value is a no-op, so `<` and
        # `<=` produce the same effective_level for every input.
        lowers = module_numeric < effective_level  # pragma: no mutate — equal reassign is a no-op; < and <= agree
        if lowers:
            effective_level = module_numeric

    # The handler's stream and the renderer's colour answer each ask the sink,
    # so a host changing destination from another thread can land between the
    # two reads and pair a handler bound to the writer with the colour answer
    # for a terminal. The pairing does not survive: whichever call moved the
    # slot is itself waiting on this pass's lock to rebuild the pipeline, and
    # rebuilds it from one settled answer. Holding the sink's lock across a
    # whole configuration would close the window and deadlock the rebuild.
    destination = _sink.log_destination()

    _install_pipeline(
        _build_handlers(config, effective_level),
        effective_level,
        reload=_configured,
        claim_root=claim_root,
    )

    processors: list[Any] = [
        structlog.contextvars.merge_contextvars,
        merge_runtime_context,
        inject_logger_name,
        inject_das_fields,
        structlog.processors.add_log_level,
        canonicalize_level,
    ]
    if config.logging.include_timestamp:
        processors.append(structlog.processors.TimeStamper(fmt="iso"))

    # Per-module level filter — runs BEFORE apply_sampling so we don't
    # acquire backpressure tickets for records the filter is going to drop,
    # AND so the DropEvent path doesn't strand a ticket between
    # apply_sampling (acquire) and the final renderer/handler boundary. A
    # filtered record is below its level, not refused: it is not a drop.
    if config.logging.module_levels:
        processors.append(make_level_filter(config.logging.level, config.logging.module_levels))

    # The canonical stage order (spec/pipeline_fixtures.yaml): admission —
    # consent, sampling, backpressure — before any payload work, then
    # hardening, then PII and its receipts. Enrichment and schema checks sit
    # between hardening and PII, as they did before admission moved ahead of
    # them: what they add is hardened-input-shaped and still gets sanitized.
    processors.extend(
        [
            apply_sampling,
            harden_input(
                config.security.max_attr_value_length,
                config.security.max_attr_count,
                config.security.max_nesting_depth,
            ),
            add_standard_fields(config),
            add_error_fingerprint,
            # Schema-invalid records are annotated with _schema_error and
            # continue through the pipeline rather than being dropped.
            enforce_event_schema(config),
            sanitize_sensitive_fields(config.logging.sanitize, config.pii_max_depth),
        ]
    )

    if config.logging.include_caller:
        processors.append(
            structlog.processors.CallsiteParameterAdder(
                parameters=[
                    structlog.processors.CallsiteParameter.FILENAME,
                    structlog.processors.CallsiteParameter.LINENO,
                ],
                additional_ignores=_CALLSITE_IGNORES,
            )
        )

    renderer: Any
    if config.logging.fmt == "json":
        # Rename structlog's internal 'event' key to canonical 'message' so that
        # all four language loggers emit the same field name in JSON output.
        processors.append(rename_event_to_message)
        renderer = structlog.processors.JSONRenderer()
    elif config.logging.fmt == "pretty":
        from provide.telemetry.logger.pretty import resolve_color

        renderer = PrettyRenderer(  # pragma: no mutate — renderer constructor; outputs verified via snapshot/console tests
            colors=ansi_supported(destination),
            key_color=resolve_color(
                config.logging.pretty_key_color
            ),  # pragma: no mutate — color resolution is formatting-only
            value_color=resolve_color(
                config.logging.pretty_value_color
            ),  # pragma: no mutate — color resolution is formatting-only
            fields=config.logging.pretty_fields,  # pragma: no mutate — field list plumbing; exact sequence asserted by pretty render tests
        )
    else:
        # exception_formatter pinned to plain_traceback — structlog's default
        # (RichTracebackFormatter(show_locals=True)) renders frame locals,
        # which can leak sensitive values via logger.error(..., exc_info=True).
        # structlog_colors, not isatty: ConsoleRenderer(colors=True) raises
        # SystemError on Windows without colorama — which is not a dependency of
        # this package — and configure_logging catches every exception, so a
        # Windows terminal without it lost the whole pipeline to the emergency
        # fallback rather than merely losing colour.
        renderer = structlog.dev.ConsoleRenderer(
            colors=structlog_colors(destination), exception_formatter=structlog.dev.plain_traceback
        )

    processors.append(render_with_backpressure_extra(renderer))

    structlog.configure(
        processors=processors,
        wrapper_class=_make_filtering_bound_logger(effective_level),
        logger_factory=structlog.stdlib.LoggerFactory(),
        cache_logger_on_first_use=False,
    )
    _active_config = config
    _configured = True


def shutdown_logging(timeout_seconds: float | None = None) -> None:
    """Tear the OTel log provider down; *timeout_seconds* bounds the drain.

    ``None`` uses the logger's own active config. A caller with a termination
    grace period passes what it has left.
    """
    global _configured, _active_config, _otel_log_provider
    # Before the early return below: a host with a writer and no OTel provider
    # is still owed the flush.
    _sink.release_log_output()
    with _lock:
        provider = _otel_log_provider
        active = _active_config
        # Clear in-process state before releasing the lock so concurrent
        # readers (is_debug_enabled, get_logger, configure_logging) see the
        # torn-down state immediately and don't race the bounded shutdown.
        _otel_log_provider = None
        _active_config = None
        _configured = False
    if provider is None:
        return
    from provide.telemetry.resilience import bounded_provider_shutdown

    configured = active.exporter.logs_shutdown_timeout_seconds if active is not None else 5.0
    bounded_provider_shutdown(provider, timeout_seconds if timeout_seconds is not None else configured)


def _reset_logging_for_tests() -> None:
    global _configured, _active_config, _otel_log_provider, _otel_log_global_set
    # The writer is process-global like the rest of this state, so a test that
    # installs one and does not clear it renders every later test in the worker
    # into a buffer nobody reads.
    _sink.release_log_output()
    # Which reserved fields have already been warned about is per process,
    # and every test is a fresh start for it.
    _reserved_fields._reset_reserved_fields_for_tests()
    with _lock:
        _configured = False
        _active_config = None
        _otel_log_provider = None
        _otel_log_global_set = False


def _has_otel_log_provider() -> bool:
    """Return True if an OTel log provider is installed or was ever installed (thread-safe)."""
    with _lock:
        return _otel_log_provider is not None or _otel_log_global_set


def _has_real_otel_log_provider() -> bool:
    """Return True if a live OTel log provider is currently installed."""
    with _lock:
        return _otel_log_provider is not None


def get_logger(name: str | None = None) -> _TraceWrapper:
    if not _configured:
        from provide.telemetry.config import TelemetryConfig
        from provide.telemetry.consent import _load_consent_from_env
        from provide.telemetry.sampling import SamplingPolicy, set_sampling_policy

        # The pre-setup path must honour PROVIDE_CONSENT_LEVEL too: a process
        # that only ever calls get_logger() still gets the operator's opt-out.
        _load_consent_from_env()
        cfg = TelemetryConfig.from_env()
        # Install the logs sampling policy so PROVIDE_SAMPLING_LOGS_RATE takes
        # effect for lazy-init emission.  Narrow on purpose: leave exporter and
        # backpressure policies alone — those belong to setup_telemetry()'s
        # orchestration, and overwriting them here would clobber values set
        # directly by callers that only want logging without full setup.
        set_sampling_policy(
            "logs", SamplingPolicy(default_rate=cfg.sampling.logs_rate, follow_trace=cfg.sampling.logs_follow_trace)
        )
        # A getter does not own the host's root logger: this call is reached by
        # importing a module that holds a module-scope get_logger(), not by the
        # host asking for the SDK's pipeline.
        _configure_logging_lazily(cfg)
    return _TraceWrapper(structlog.get_logger(name or "provide"))


def is_debug_enabled() -> bool:
    """Standalone check if debug-level logging is enabled.

    Use to guard expensive argument construction::

        from provide.telemetry.logger import is_debug_enabled
        if is_debug_enabled():
            logger.debug("result", payload=model.model_dump_json())
    """
    with _lock:
        active = _active_config
    if active is None:
        return True  # unconfigured — let everything through
    return _get_level(active.logging.level) <= logging.DEBUG


def is_trace_enabled() -> bool:
    """Standalone check if trace-level logging is enabled."""
    with _lock:
        active = _active_config
    if active is None:
        return True
    return _get_level(active.logging.level) <= TRACE


class _TraceWrapper:
    """Thin wrapper that forwards to the structlog bound logger.

    The custom FilteringBoundLogger (from ``_make_filtering_bound_logger``)
    already provides ``.trace()``, ``.is_debug_enabled()``, and
    ``.is_trace_enabled()`` — this wrapper just preserves the return type
    on ``.bind()``.
    """

    __slots__ = ("_logger",)

    def __init__(self, logger: Any) -> None:
        self._logger = logger

    def __getattr__(self, item: str) -> Any:
        return getattr(self._logger, item)

    def trace(self, event: str, *args: Any, **kwargs: Any) -> None:
        self._logger.trace(event, *args, **kwargs)

    def log(self, level: LogSeverity | str | int, event: str, *args: Any, **kwargs: Any) -> None:
        """Emit at a level known only at runtime.

        For adapters that receive a level as data. structlog's own ``log()``
        takes a stdlib numeric level, so a level *string* raised TypeError on
        the ``level < min_level`` comparison inside the filtering bound logger
        -- the one thing an adapter holding ``"warn"`` actually wanted to do.
        """
        numeric = to_stdlib_level(level)
        if numeric <= TRACE:
            # structlog's level-to-method map starts at DEBUG, and this
            # pipeline implements TRACE as debug(_trace=True) rather than as a
            # structlog level -- see _make_filtering_bound_logger, which floors
            # structlog at DEBUG. Routing TRACE through log() would compare
            # 5 < 10 and drop the record without a word.
            self.trace(event, *args, **kwargs)
            return
        self._logger.log(numeric, event, *args, **kwargs)

    def is_debug_enabled(self) -> bool:
        return bool(self._logger.is_debug_enabled())

    def is_trace_enabled(self) -> bool:
        return bool(self._logger.is_trace_enabled())

    def bind(self, **kwargs: Any) -> _TraceWrapper:
        return _TraceWrapper(self._logger.bind(**kwargs))


class _LazyLogger:
    def _resolve(self) -> _TraceWrapper:
        return get_logger()

    def __getattr__(self, item: str) -> Any:
        return getattr(self._resolve(), item)

    def trace(self, event: str, *args: Any, **kwargs: Any) -> None:
        self._resolve().trace(event, *args, **kwargs)

    def log(self, level: LogSeverity | str | int, event: str, *args: Any, **kwargs: Any) -> None:
        """See :meth:`_TraceWrapper.log`."""
        self._resolve().log(level, event, *args, **kwargs)

    def is_debug_enabled(self) -> bool:
        return self._resolve().is_debug_enabled()

    def is_trace_enabled(self) -> bool:
        return self._resolve().is_trace_enabled()

    def bind(self, **kwargs: Any) -> _TraceWrapper:
        return self._resolve().bind(**kwargs)


logger = _LazyLogger()


def _make_otel_logging_handler(provider: object, level: int, config: TelemetryConfig) -> logging.Handler:
    """Resolve the instrumentation factory here so tests can patch the lookup."""
    return _make_handler(provider, level, config, _load_instrumentation_logging_handler())
