// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/**
 * Runtime sampling policy — mirrors Python provide.telemetry.sampling.
 */

import { traceSampled } from './propagation.js';
import { ConfigurationError } from './exceptions.js';
import { _droppedField, _incrementHealth } from './health.js';

export interface SamplingPolicy {
  defaultRate: number;
  followTrace?: boolean;
  overrides?: Record<string, number>;
}

const DEFAULT_POLICY: SamplingPolicy = { defaultRate: 1.0 };
let _policies: Record<string, SamplingPolicy> = {};

/**
 * The three signal names the sampling API accepts.
 *
 * Spelled as literal comparisons inside the function rather than a module-level
 * `Set`: a Set is built once at import time, before any test has started, so
 * Stryker's per-test coverage attributes a mutation of its members to no test
 * at all and reports the 'metrics' entry as a survivor even though blanking it
 * fails ~130 tests. Inside the function the same literals are re-evaluated on
 * every call, which is honest to the mutation report — and for three entries a
 * chain of `!==` is no slower than a hash lookup.
 */
function _validateSignal(signal: string): void {
  if (signal !== 'logs' && signal !== 'metrics' && signal !== 'traces') {
    throw new ConfigurationError(
      `unknown signal "${signal}", expected one of [logs, metrics, traces]`,
    );
  }
}

function _clamp(rate: number): number {
  return Math.max(0, Math.min(1, rate));
}

export function setSamplingPolicy(signal: string, policy: SamplingPolicy): void {
  _validateSignal(signal);
  _policies[signal] = {
    defaultRate: _clamp(policy.defaultRate),
    followTrace: policy.followTrace,
    overrides: policy.overrides
      ? Object.fromEntries(Object.entries(policy.overrides).map(([k, v]) => [k, _clamp(v)]))
      : undefined,
  };
}

export function getSamplingPolicy(signal: string): SamplingPolicy {
  _validateSignal(signal);
  const _policy = _policies[signal] ?? DEFAULT_POLICY;
  return {
    defaultRate: _policy.defaultRate,
    followTrace: _policy.followTrace,
    overrides: _policy.overrides ? { ..._policy.overrides } : undefined,
  };
}

export function shouldSample(signal: string, key?: string): boolean {
  _validateSignal(signal);
  const _policy = _policies[signal] ?? DEFAULT_POLICY;
  if (signal === 'logs' && _policy.followTrace) {
    const decision = traceSampled();
    if (decision !== undefined) {
      if (!decision) _incrementHealth(_droppedField(signal));
      return decision;
    }
  }
  const overrides = _policy.overrides;
  // Only consult the override map when an explicit non-null key is provided.
  // Using `key ?? signal` would cause any override keyed by signal name (e.g. "logs")
  // to silently apply to all unkeyed shouldSample("logs") calls — a shadow-override hazard.
  // Stryker disable next-line ConditionalExpression: equivalent mutant — `true && overrides && key in overrides` short-circuits identically to `key != null && ...` because null/undefined are never valid string keys in overrides
  const rate = key != null && overrides && key in overrides ? overrides[key] : _policy.defaultRate;
  const clamped = _clamp(rate);
  /* Stryker disable ConditionalExpression,EqualityOperator,BlockStatement: boundary not observable (Math.random [0,1)); health counter updates tested but perTest coverage misattributes */
  if (clamped <= 0) {
    _incrementHealth(_droppedField(signal));
    return false;
  }
  if (clamped >= 1) {
    // Do not increment emitted here — emitted is incremented downstream at the actual
    // emission site (logger, tracer, etc.) to avoid double-counting.
    return true;
  }
  /* Stryker restore ConditionalExpression,EqualityOperator,BlockStatement */
  // Stryker disable next-line EqualityOperator: Math.random() is in [0,1) so < 1.0 and <= 1.0 are equivalent (random never equals 1.0)
  const sampled = Math.random() < clamped;
  if (!sampled) {
    _incrementHealth(_droppedField(signal));
  }
  return sampled;
}

export function _resetSamplingForTests(): void {
  _policies = {};
}
