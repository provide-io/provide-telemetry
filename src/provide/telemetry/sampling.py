# SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
# SPDX-License-Identifier: Apache-2.0
# SPDX-Comment: Part of provide-telemetry.
#

"""Runtime sampling policy controls."""

from __future__ import annotations

__all__ = [
    "SamplingPolicy",
    "get_sampling_policy",
    "set_sampling_policy",
    "should_sample",
]

import logging
import random
import threading
from dataclasses import dataclass, field

from provide.telemetry.health import increment_dropped

_logger = logging.getLogger(__name__)

Signal = str


@dataclass(frozen=True, slots=True)
class SamplingPolicy:
    default_rate: float = 1.0
    overrides: dict[str, float] = field(default_factory=dict)
    follow_trace: bool = False


_lock = threading.Lock()
_policies: dict[Signal, SamplingPolicy] = {
    "logs": SamplingPolicy(),
    "traces": SamplingPolicy(),
    "metrics": SamplingPolicy(),
}
_VALID_SIGNALS = frozenset(_policies)


def _validate_signal(signal: Signal) -> Signal:
    if signal not in _VALID_SIGNALS:
        raise ValueError(f"unknown signal {signal!r}, expected one of {sorted(_VALID_SIGNALS)}")
    return signal


def _normalize_rate(rate: float) -> float:
    clamped = max(0.0, min(1.0, rate))
    if clamped != rate:
        _logger.warning(
            "sampling.rate.clamped.warning"
        )  # pragma: no mutate — warning log string is non-semantic; clamp behavior asserted by rate-bounds tests
    return clamped


def set_sampling_policy(signal: Signal, policy: SamplingPolicy) -> None:
    sig = _validate_signal(signal)
    normalized = SamplingPolicy(
        default_rate=_normalize_rate(policy.default_rate),
        follow_trace=policy.follow_trace,
        overrides={k: _normalize_rate(v) for k, v in policy.overrides.items()},
    )
    with _lock:
        _policies[sig] = normalized


def get_sampling_policy(signal: Signal) -> SamplingPolicy:
    sig = _validate_signal(signal)
    with _lock:
        stored = _policies[sig]
        return SamplingPolicy(
            default_rate=stored.default_rate, overrides=dict(stored.overrides), follow_trace=stored.follow_trace
        )


def should_sample(signal: Signal, key: str | None = None) -> bool:
    sig = _validate_signal(signal)
    return _should_sample_unchecked(sig, key)


def _should_sample_unchecked(sig: Signal, key: str | None = None) -> bool:
    """Hot-path sampling check — caller must pass a validated signal."""
    # Snapshot the policy under the lock so the read is correct under
    # free-threaded CPython (3.13+ `--disable-gil`), where dict reads are
    # no longer implicitly atomic.  SamplingPolicy is a frozen dataclass, so
    # once we have the reference the rest of the hot path is safe and fast.
    with _lock:
        policy = _policies.get(sig)
    if policy is None:  # pragma: no cover — _validate_signal guards this path
        return True
    if sig == "logs" and policy.follow_trace:
        from provide.telemetry.propagation import _trace_sampled

        decision = _trace_sampled()
        if decision is not None:
            if not decision:
                increment_dropped(sig)
            return decision
    rate = policy.default_rate
    if key is not None and key in policy.overrides:
        rate = policy.overrides[key]
    # Fast path: rates stored via set_sampling_policy are already normalized,
    # so skip _normalize_rate and test the common 1.0/0.0 cases first.
    if (
        rate >= 1.0
    ):  # pragma: no mutate — boundary fast-path; ">1.0" is normalised upstream so >= and > are equivalent here
        return True
    if (
        rate <= 0.0
    ):  # pragma: no mutate — boundary fast-path; "<0.0" is normalised upstream so <= and < are equivalent here
        increment_dropped(sig)
        return False
    keep = random.random() < rate  # noqa: S311 - non-crypto telemetry sampling.
    if not keep:
        increment_dropped(sig)
    return keep


def reset_sampling_for_tests() -> None:
    with _lock:
        for signal in ("logs", "traces", "metrics"):
            _policies[signal] = SamplingPolicy()
