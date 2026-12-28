# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Structlog processors."""

from __future__ import annotations

import hashlib
import logging
import re
import sys
import traceback
import types
from typing import Any, cast

import structlog

from provide.telemetry._lifecycle import coordinator
from provide.telemetry._record_marker import PIPELINE_RECORD_KEY, PIPELINE_RECORD_MARKER
from provide.telemetry.config import TelemetryConfig
from provide.telemetry.levels import _TABLE as _LEVEL_TABLE
from provide.telemetry.levels import LogSeverity, parse_level
from provide.telemetry.logger import _reserved_fields
from provide.telemetry.logger.context import _log_fields, get_context
from provide.telemetry.schema.events import EventSchemaError, validate_event_name, validate_required_keys
from provide.telemetry.tracing.context import get_span_id, get_trace_id


def _get_active_config() -> TelemetryConfig | None:
    """Return the published generation's config, or None before the first setup.

    One lock-free attribute load per record: the generation is frozen and
    published by a single reference assignment, so a processor either sees the
    whole of the previous config or the whole of the next one.
    """
    return coordinator.peek().config


_CONTROL_CHAR_RE = re.compile(r"[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]")
# Keys are rendered bare by the console renderer, so unlike values they cannot
# keep TAB/LF/CR: any of the three splits or misaligns the rendered line.
_CONTROL_CHAR_KEY_RE = re.compile(r"[\x00-\x1f\x7f]")


def _key_text(key: object) -> str | None:
    """``str(key)``, or None when the key's own ``__str__`` raises.

    Keys reach here from caller data -- a nested dict, a ``**payload`` -- and
    a key object whose ``__str__`` raises (or returns something that is not a
    string, which ``str()`` turns into a TypeError) must not take the log call
    down with it.
    """
    try:
        return str(key)
    except Exception:
        return None


def _clean_key(text: str | None) -> str:
    """Strip every control character from an attribute key's text.

    A key with no usable text becomes the placeholder.
    """
    if text is None:
        return _HARDENED_PLACEHOLDER
    return _CONTROL_CHAR_KEY_RE.sub("", text)


def _harden_keys(event_dict: dict[str, Any]) -> dict[str, Any]:
    """Rebuild *event_dict* under cleaned keys, resolving collisions safely.

    Cleaning is many-to-one: ``"trace_i\\x00d"`` and ``"trace_id"`` both come out
    as ``"trace_id"``. A plain dict comprehension lets the later one win, and
    structlog's ``merge_contextvars`` always inserts contextvar-bound fields
    (``trace_id``, ``span_id``, ``request_id``, ``session_id``) *before* the
    caller's keyword arguments — so a request payload forwarded as
    ``logger.info(event, **payload)`` with a control-character key could replace
    the real bound value and correlate the record to an attacker-chosen trace.

    So a key that needed cleaning never displaces one already present, and a key
    that needed no cleaning always wins over a sanitized one that got there
    first. Two sanitized keys that collide keep the first, which is arbitrary but
    at least does not lose a genuine field.
    """
    resolved: dict[str, Any] = {}
    verbatim: set[str] = set()
    for key, value in event_dict.items():
        text = _key_text(key)
        name = _clean_key(text)
        untouched = name == text
        if text is None:
            # Its name is the placeholder and its value is masked with it: a
            # value whose key cannot be named is not one to export under
            # another name.
            value = _HARDENED_PLACEHOLDER
        if name in resolved and not (untouched and name not in verbatim):
            continue
        # Re-assigning an existing name keeps its original insertion position,
        # so a verbatim key reclaiming its slot does not reorder the record.
        resolved[name] = value
        if untouched:
            verbatim.add(name)
    return resolved


# Keys that must survive harden_input truncation regardless of insertion order.
# These are structlog/telemetry control fields; losing them silently corrupts
# routing, filtering, and trace correlation downstream.
_HARDEN_PRIORITY_KEYS: frozenset[str] = frozenset(
    {"event", "level", "timestamp", "trace_id", "span_id", "logger", "logger_name"}
)

# What a composite hardening refuses to expand becomes. Same marker the PII
# engine uses for a redacted value (``pii._REDACTED``) and the same one
# TypeScript's harden() emits, so an operator sees one placeholder rather than
# one per subsystem.
_HARDENED_PLACEHOLDER = "***"

# Appended after the length cap when a value was actually truncated, so a
# capped value is distinguishable from one that happened to end at the limit.
# The same three characters Go (piicore.TruncationSuffix), TypeScript and Rust
# append after the same cap.
_TRUNCATION_SUFFIX = "..."

TRACE_LEVEL = 5

# Fast lowercase level → numeric lookup (avoids normalize + getLevelName per
# message). Derived from the one shared table, which is what stops it drifting
# from the near-identical dict in core.py -- this one knew "warning" but not
# "warn", so a caller-supplied "warn" fell to the default rank.
_FAST_LEVEL_LOOKUP: dict[str, int] = {name.lower(): severity.stdlib_level for name, severity in _LEVEL_TABLE.items()}


def canonicalize_level(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Rewrite the level to the canonical spelling the other four ports emit.

    structlog's ``add_log_level`` writes its own method name — ``"warning"``,
    ``"critical"``, lowercase — which is Python-specific vocabulary. The
    canonical ladder is uppercase and spells rank 3 ``WARN``, so a consumer
    querying ``level="WARN"`` silently missed every Python service.

    TRACE needs the special case: this pipeline floors structlog at DEBUG and
    implements ``.trace()`` as ``debug(_trace=True)``, so a trace record
    arrives here claiming to be DEBUG. ``_trace`` is left on the record — it is
    what the filtering and rendering paths key on.
    """
    level = event_dict.get("level")
    if level is None:
        return event_dict
    if event_dict.get("_trace"):
        event_dict["level"] = LogSeverity.TRACE.canonical_name
        return event_dict
    event_dict["level"] = parse_level(str(level)).canonical_name
    return event_dict


def inject_das_fields(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Extract DA(R)S fields from an :class:`Event` instance into the log record."""
    from provide.telemetry.schema.events import Event

    ev = event_dict.get("event")
    if isinstance(ev, Event):
        event_dict["domain"] = ev.domain
        event_dict["action"] = ev.action
        if ev.resource is not None:
            event_dict["resource"] = ev.resource
        event_dict["status"] = ev.status
        event_dict["event"] = str(ev)
    return event_dict


def merge_runtime_context(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Merge bound context, then stamp the live trace and span ids.

    ``trace_id``/``span_id`` are reserved root fields: a live span's ids
    replace whatever the caller passed, and with no live span the caller's
    values stand -- the same rule ``add_standard_fields`` applies to
    ``service``/``env``/``version``.
    """
    event_dict.update(_log_fields(get_context()))
    replaced = []
    for key, live in (("trace_id", get_trace_id()), ("span_id", get_span_id())):
        if live is not None:
            if event_dict.get(key, live) != live:
                replaced.append(key)
            event_dict[key] = live
    _reserved_fields.note_trace_replacements(tuple(replaced))
    return event_dict


def inject_logger_name(logger: Any, _: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Ensure structured JSON output exposes the logger name canonically."""
    name = event_dict.get("logger_name") or event_dict.get("logger")
    if name is None:
        name = getattr(logger, "name", None)
    if name:
        event_dict["logger_name"] = str(name)
    return event_dict


def _compute_error_fingerprint(exc_type: str, tb: types.TracebackType | None) -> str:
    """Generate a stable 12-char hex fingerprint from exception type + top 3 frames."""
    parts = [exc_type.lower()]
    if tb is not None:
        for frame in traceback.extract_tb(tb)[-3:]:
            # No maxsplit, and no `# pragma: no mutate`. Taking [-1] made the
            # maxsplit unobservable, so it only ever produced equivalent mutants
            # — but the bare pragma needed to silence them also hid the
            # separator normalisation and the index, which are not equivalent.
            # Without the argument, split/rsplit are indistinguishable here and
            # every mutation mutmut still generates changes the fingerprint.
            segments = frame.filename.replace("\\", "/").rsplit("/")
            leaf = segments[-1]
            basename = leaf.rsplit(".", 1)[0].lower()
            func = (frame.name or "").lower()
            parts.append(f"{basename}:{func}")
    fingerprint_bytes = ":".join(parts).encode("utf-8")  # pragma: no mutate — codec alias
    return hashlib.sha256(
        fingerprint_bytes
    ).hexdigest()[
        :12
    ]  # pragma: no mutate — 12-char truncation is a deliberate fingerprint-size choice; exact value asserted by fingerprint tests


def add_error_fingerprint(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Structlog processor: add stable error_fingerprint on error events."""
    exc_info = event_dict.get("exc_info")
    if exc_info is True:
        exc_info = sys.exc_info()
    if isinstance(exc_info, tuple) and len(exc_info) == 3 and exc_info[1] is not None:
        exc_type_name = type(exc_info[1]).__name__
        event_dict["error_fingerprint"] = _compute_error_fingerprint(exc_type_name, exc_info[2])
        return event_dict
    if isinstance(exc_info, BaseException):
        event_dict["error_fingerprint"] = _compute_error_fingerprint(type(exc_info).__name__, exc_info.__traceback__)
        return event_dict
    exc_name = event_dict.get("exc_name") or event_dict.get("exception")
    if exc_name:
        event_dict["error_fingerprint"] = _compute_error_fingerprint(str(exc_name), None)
    return event_dict


def harden_input(max_value_length: int, max_attr_count: int, max_depth: int) -> Any:
    """Structlog processor: truncate values, strip control chars, limit attributes."""

    def _processor(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
        live = _get_active_config()
        _max_value_length = live.security.max_attr_value_length if live is not None else max_value_length
        _max_attr_count = live.security.max_attr_count if live is not None else max_attr_count
        _max_depth = live.security.max_nesting_depth if live is not None else max_depth
        # Identity of every composite already traversed *in this record*. A
        # composite reached a second time — a cycle, or a subtree the caller
        # shares between two keys — collapses rather than expanding: a cycle is
        # an infinite serializer and an n-times-shared subtree is an n-fold
        # blowup, and both arrive from caller-supplied data. Matches
        # TypeScript's harden(), which carries the same set in a WeakSet.
        seen: set[int] = set()

        def _clean_value(value: object, depth: int) -> object:
            if isinstance(value, str):
                # Strip first, truncate second, mark last — the cross-SDK
                # order. Cleaning after the cap could shorten a value back
                # under the limit and leave the marker on a value that no
                # longer needed one.
                cleaned = _CONTROL_CHAR_RE.sub("", value)
                if len(cleaned) > _max_value_length:
                    return cleaned[:_max_value_length] + _TRUNCATION_SUFFIX
                return cleaned
            if isinstance(value, dict | list):
                # The ceiling is a refusal, not a stop-recursing-but-emit-anyway.
                # Handing the composite back whole at the limit hardens nothing:
                # the point of the ceiling is that whatever comes out is
                # bounded, and passing the original through lets an arbitrarily
                # deep caller-supplied structure reach the renderer and the OTel
                # exporter untouched. TypeScript, Go and Rust collapse the same
                # way, to the same marker.
                if depth >= _max_depth:
                    return _HARDENED_PLACEHOLDER
                if id(value) in seen:
                    return _HARDENED_PLACEHOLDER
                seen.add(id(value))
                if isinstance(value, dict):
                    # Nested keys are cleaned with the same collision policy as
                    # the top level: Go, TypeScript and Rust harden keys at
                    # every depth, and a nested dirty key would diverge the
                    # exported payload (and any receipt digest) from theirs.
                    # cast: ty narrows the Any-typed value to dict[Unknown, Unknown],
                    # which its invariant-dict rule rejects for the dict[str, Any] param.
                    # Hoisted out of the comprehension so the pragma lands on a whole
                    # one-line statement — mutmut ignores it anywhere else.
                    hardened = _harden_keys(cast("dict[str, Any]", value))  # pragma: no mutate — cast erased at runtime
                    return {k: _clean_value(v, depth + 1) for k, v in hardened.items()}
                return [
                    _clean_value(item, depth + 1) for item in value
                ]  # pragma: no mutate — list-comp traversal; element ordering asserted by nested-list tests
            return value

        # `>=` is equivalent: at exactly the limit the rebuild keeps every key,
        # and dict equality ignores the reordering it introduces.
        # Hardening runs after admission, so the record already holds its
        # backpressure ticket. The ticket is ours, not the caller's: it is set
        # aside so it neither spends the attribute budget nor gets truncated
        # away -- a dropped ticket is queue capacity leaked for good.
        ticket = event_dict.pop(_BACKPRESSURE_TICKET_KEY, None)
        over_budget = _max_attr_count > 0 and len(event_dict) > _max_attr_count  # pragma: no mutate — see above
        if over_budget:
            # Preserve control/telemetry fields first, then fill with user payload.
            # Simple first-N truncation would silently drop level, trace_id, etc.
            # when callers pass many keyword arguments.
            priority = {k: event_dict[k] for k in _HARDEN_PRIORITY_KEYS if k in event_dict}
            remaining = max(0, _max_attr_count - len(priority))
            user_keys = [k for k in event_dict if k not in _HARDEN_PRIORITY_KEYS]
            event_dict = {**priority, **{k: event_dict[k] for k in user_keys[:remaining]}}
        # Keys are hardened as well as values. The console renderer quotes values
        # but emits keys bare, so a control character in a key — which can reach
        # here from an untrusted W3C baggage header — would forge a log record.
        # parse_baggage rejects such keys at the boundary; this is the second line
        # of defence, and also covers keys a caller passes directly. _harden_keys
        # rather than a plain comprehension because cleaning is many-to-one: see
        # its docstring for the trace_id-shadowing vector that opens up otherwise.
        hardened_dict = {k: _clean_value(v, 0) for k, v in _harden_keys(event_dict).items()}
        if ticket is not None:
            hardened_dict[_BACKPRESSURE_TICKET_KEY] = ticket
        return hardened_dict

    return _processor


# Renderers whose output is read by a person at a terminal, who already knows
# which process they started. `service`/`env`/`version` are how a backend tells
# one service's records apart; on a console line they are three constants
# repeated on every line, pushing the message off the right-hand side.
_HUMAN_RENDERERS = frozenset({"console", "pretty"})


def _stamp(event_dict: dict[str, Any], key: str, value: str) -> bool:
    """Stamp a reserved root field: the SDK's value wins over the caller's.

    ``service``/``env``/``version`` say which process wrote the record, and a
    caller passing ``service="billing"`` as an ordinary keyword must not make
    one service's records read as another's. Only a value the SDK actually
    has replaces the caller's: with an empty config value the SDK has nothing
    to say, so a caller-supplied value stands (and an absent one is still
    filled with the empty string, as before). Returns whether a different
    caller value was replaced.
    """
    if not value:
        event_dict.setdefault(key, value)
        return False
    replaced = bool(event_dict.get(key, value) != value)
    event_dict[key] = value
    return replaced


def add_standard_fields(config: TelemetryConfig) -> Any:
    stamp_identity = config.logging.fmt not in _HUMAN_RENDERERS

    def _processor(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
        replaced = set(_reserved_fields.take_trace_replacements())
        if stamp_identity:
            for key, value in (
                ("service", config.service_name),
                ("env", config.environment),
                ("version", config.version),
            ):
                if _stamp(event_dict, key, value):
                    replaced.add(key)
        _reserved_fields.report(replaced)
        live = _get_active_config()
        include_error_taxonomy = (
            live.slo.include_error_taxonomy if live is not None else config.slo.include_error_taxonomy
        )
        if include_error_taxonomy and "error_type" not in event_dict and "exc_name" in event_dict:
            from provide.telemetry.slo import classify_error  # lazy: avoid loading metrics at logging config time

            status_code = event_dict.get("status_code")
            typed_status = status_code if isinstance(status_code, int) else None
            event_dict.update(classify_error(str(event_dict["exc_name"]), typed_status))
        return event_dict

    return _processor


_BACKPRESSURE_TICKET_KEY = "__provide_telemetry_backpressure_ticket__"

# Marks the rendered record as already hardened and sanitized; see _record_marker.
_PIPELINE_RECORD_KEY = PIPELINE_RECORD_KEY
_PIPELINE_RECORD_MARKER = PIPELINE_RECORD_MARKER


def apply_sampling(_: Any, method_name: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Admission: the consent, sampling and backpressure stages, in that order.

    This runs before any payload work (hardening, PII, receipts), so a record
    refused here costs nothing beyond the decision. Every refusal ends the way
    spec/pipeline_fixtures.yaml ends it: the drop is counted (the health
    stage) and then the release stage runs. A refused record never took a
    ticket, so what it releases is None -- a no-op that keeps the stage on
    every path. An admitted record is counted as emitted only at the handler
    boundary, after the local and backend sinks.
    """
    from provide.telemetry.backpressure import release, try_acquire
    from provide.telemetry.consent import should_allow
    from provide.telemetry.health import increment_dropped
    from provide.telemetry.sampling import should_sample

    if not should_allow("logs", method_name):
        # Consent is the one gate that does not count its own drop.
        increment_dropped("logs")
        release(None)
        raise structlog.DropEvent()
    event_name = str(
        event_dict.get("event", "")
    )  # pragma: no mutate — empty-string default is fed into sampler which treats "" as unnamed; cosmetic vs any empty sentinel
    if not should_sample("logs", event_name):
        release(None)  # the sampler already counted the drop
        raise structlog.DropEvent()
    ticket = try_acquire("logs")
    if ticket is None:
        release(None)  # backpressure full; try_acquire already counted the drop
        raise structlog.DropEvent()
    # Stash the ticket. The final renderer processor moves it onto the
    # LogRecord via logging `extra`, and the stdlib handler boundary counts the
    # record emitted and releases it once all child handlers return from emit().
    event_dict[_BACKPRESSURE_TICKET_KEY] = ticket
    return event_dict


def render_with_backpressure_extra(renderer: Any) -> Any:
    """Render the event and attach any stashed ticket to stdlib logging `extra`."""

    def _processor(logger: Any, method_name: str, event_dict: dict[str, Any]) -> tuple[tuple[Any, ...], dict[str, Any]]:
        ticket = event_dict.pop(_BACKPRESSURE_TICKET_KEY, None)
        rendered = renderer(logger, method_name, event_dict)
        extra: dict[str, Any] = {_PIPELINE_RECORD_KEY: _PIPELINE_RECORD_MARKER}
        if ticket is not None:
            extra[_BACKPRESSURE_TICKET_KEY] = ticket
        return (rendered,), {"extra": extra}

    return _processor


def enforce_event_schema(config: TelemetryConfig) -> Any:
    def _processor(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
        live = _get_active_config()
        live_strict = live.strict_schema if live is not None else config.strict_schema
        live_event_schema = live.event_schema if live is not None else config.event_schema
        strict_event_name = True if live_strict else live_event_schema.strict_event_name
        required_keys = live_event_schema.required_keys
        event = str(event_dict.get("event", ""))
        try:
            validate_event_name(event, strict_event_name=strict_event_name)
            validate_required_keys(event_dict, required_keys)
        except EventSchemaError as exc:
            # Annotate instead of dropping — preserves telemetry while flagging
            # the schema violation.  Consumers can filter on _schema_error.
            # This is the cross-language standard (Rust/TypeScript/Go match).
            event_dict["_schema_error"] = str(exc)
        return event_dict

    return _processor


def sanitize_sensitive_fields(
    enabled: bool, max_depth: int = 8
) -> Any:  # pragma: no mutate — default max_depth=8 is overridden by live runtime config at every call; default value is only cosmetic
    from provide.telemetry.pii import sanitize_payload

    def _processor(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
        live = _get_active_config()
        _max_depth = live.pii_max_depth if live is not None else max_depth
        return sanitize_payload(event_dict, enabled, max_depth=_max_depth)

    return _processor


class _LevelFilter:
    """Per-module log level filter.

    FilteringBoundLogger handles the default level at zero cost.  This
    processor handles **module-level overrides** — e.g. ``asyncio=WARNING``
    while the default is ``INFO``.  It drops events whose level is below
    the threshold for their module (matched by longest-prefix).

    Placed late in the processor chain so enrichment processors run first.
    """

    __slots__ = ("_default_numeric", "_module_numerics", "_sorted_prefixes")

    def __init__(self, default_level: str, module_levels: dict[str, str]) -> None:
        self._default_numeric = _FAST_LEVEL_LOOKUP.get(default_level.lower(), logging.INFO)
        self._module_numerics: dict[str, int] = {
            module: _FAST_LEVEL_LOOKUP.get(lvl.lower(), logging.INFO) for module, lvl in module_levels.items()
        }
        # Longest prefix first for correct matching
        self._sorted_prefixes = sorted(self._module_numerics.keys(), key=lambda k: len(k), reverse=True)

    def __call__(self, _: Any, method_name: str, event_dict: dict[str, Any]) -> dict[str, Any]:
        logger_name: str = event_dict.get("logger_name", event_dict.get("logger", ""))
        event_level = _FAST_LEVEL_LOOKUP.get(event_dict.get("level", method_name).lower(), logging.INFO)

        threshold = self._default_numeric
        for prefix in self._sorted_prefixes:
            if prefix == "" or logger_name == prefix or logger_name.startswith(prefix + "."):
                threshold = self._module_numerics[prefix]
                break

        if event_level < threshold:
            raise structlog.DropEvent()
        return event_dict


def make_level_filter(default_level: str, module_levels: dict[str, str]) -> _LevelFilter:
    """Create a _LevelFilter for per-module log level overrides."""
    return _LevelFilter(default_level, module_levels)


def rename_event_to_message(_: Any, __: str, event_dict: dict[str, Any]) -> dict[str, Any]:
    """Rename structlog's 'event' key to canonical 'message' before JSON rendering.

    All four language loggers must emit 'message' as the message field.  structlog
    uses 'event' internally; this processor is inserted immediately before the
    JSONRenderer so the rename only affects the serialised output — all upstream
    processors (schema enforcement, PII sanitization, harden_input, etc.) still
    operate on 'event' as normal.
    """
    if "event" in event_dict:
        event_dict["message"] = event_dict.pop("event")
    return event_dict
