// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

/**
 * Observable (callback-reported) instruments.
 *
 * See prometheus_metrics.observable_instruments in spec/telemetry-api.yaml. A
 * callback runs at each collection (every scrape for Prometheus, every export
 * interval for OTLP) and returns the current observations. Like the
 * synchronous instruments, an observable binds to the provider live at
 * creation: create it after registerOtelProviders(), or its callback never
 * runs. Mirrors Python provide.telemetry.metrics.observable.
 */

import {
  metrics,
  type Attributes,
  type BatchObservableCallback,
  type Observable,
} from '@opentelemetry/api';
import { guardAttributes } from './cardinality.js';
import { getConfig } from './config.js';
import { shouldAllow } from './consent.js';
import { _emittedField, _incrementHealth } from './health.js';
import { _canonicalAttrsKey, type MetricOptions } from './metrics.js';
import { _isLiveMeterProviderInstalled } from './otel-probe.js';
import type { ResourceMetricsLike } from './prom-render.js';

// Stryker disable next-line StringLiteral: meter name not observable through the API's no-op meter
const METER_NAME = '@provide-io/telemetry';

/** One value an observable instrument's callback reports. */
export interface Observation {
  value: number;
  attributes?: Attributes;
}

/** Reports the current observations; may be async. */
export type ObservableCallback = () => Iterable<Observation> | Promise<Iterable<Observation>>;

/** What an observable instrument is, as spelled in an ObservableSpec. */
export type ObservableKind = 'counter' | 'gauge' | 'up_down_counter';

/** One instrument of an observableGroup(). */
export interface ObservableSpec extends MetricOptions {
  name: string;
  kind: ObservableKind;
}

/** What a group's callback reports: each instrument's observations, by its name. */
export type ObservableGroupResult = Record<string, Iterable<Observation>>;

/** Reports the current observations of a whole group; may be async. */
export type ObservableGroupCallback = () => ObservableGroupResult | Promise<ObservableGroupResult>;

const FACTORIES = {
  counter: 'createObservableCounter',
  gauge: 'createObservableGauge',
  up_down_counter: 'createObservableUpDownCounter',
} as const;

/** A registered observable, or group of them; unregister() stops its callback. */
export class ObservableInstrument {
  readonly name: string;
  private _detach: (() => void) | undefined;
  private _failures = 0;

  constructor(name: string) {
    this.name = name;
  }

  /** Whether the callback is attached to a provider and not unregistered. */
  get registered(): boolean {
    return this._detach !== undefined;
  }

  /** How many collections the callback has failed in. */
  get failures(): number {
    return this._failures;
  }

  /** Stop the callback. Calling it again, or on an unattached instrument, is a no-op. */
  unregister(): void {
    const detach = this._detach;
    this._detach = undefined;
    if (detach) detach();
  }

  /** @internal */
  _attach(detach: () => void): void {
    this._detach = detach;
  }

  /** @internal Count a failed collection, warning on the first only. */
  _failed(err: unknown): void {
    this._failures += 1;
    if (this._failures === 1) {
      console.warn(
        `[provide/telemetry] metrics.observable_callback_failed: ${this.name}: ${String(err)}`,
      );
    }
  }
}

/** An observation as handed to OpenTelemetry: within the cardinality limits. */
type Reported = Required<Observation>;

/**
 * Instrument name -> what each registered observable of that name last reported.
 *
 * The SDK keeps every series an observable ever reported in a cumulative
 * collection, while the contract says a series its callback stops reporting
 * disappears from the next one. So each callback run records its attribute
 * sets, and the pull reader drops the rest (_retainObserved).
 */
const _reported = new Map<string, Map<ObservableInstrument, Set<string>>>();

/**
 * Called once a run's outcome is known, never at its start: an OTLP export can
 * run the callback while a scrape is still collecting.
 */
function recordReported(
  name: string,
  handle: ObservableInstrument,
  observations: Reported[],
): void {
  if (!handle.registered) return; // unregistered while its callback was running
  const series = new Set(observations.map((o) => _canonicalAttrsKey(o.attributes)));
  const byHandle = _reported.get(name) ?? new Map<ObservableInstrument, Set<string>>();
  _reported.set(name, byHandle.set(handle, series));
}

/** @internal Drop the series of our observables that their latest callback run did not report. */
export function _retainObserved(collected: ResourceMetricsLike | undefined): void {
  if (collected === undefined) return;
  for (const { scope, metrics: scopeMetrics } of collected.scopeMetrics) {
    if (scope.name !== METER_NAME) continue;
    for (const metric of scopeMetrics) {
      const byHandle = _reported.get(metric.descriptor.name);
      if (byHandle === undefined) continue;
      const live = [...byHandle.values()];
      metric.dataPoints = metric.dataPoints.filter((point) =>
        live.some((series) => series.has(_canonicalAttrsKey(point.attributes as Attributes))),
      );
    }
  }
}

/** @internal Forget what observables reported; their provider is gone. */
export function _clearObserved(): void {
  _reported.clear();
}

/** The collection-time metrics gates: the enabled flag and consent. */
function metricsAllowed(): boolean {
  // Stryker disable next-line StringLiteral: 'metrics' vs '' is equivalent — shouldAllow treats any non-'logs'/non-'context' signal identically across all consent levels
  return getConfig().metricsEnabled && shouldAllow('metrics');
}

/**
 * Apply the cardinality limits, and count what is reported.
 *
 * Observations the limits turn into one series are added up, since
 * OpenTelemetry would keep only the last; a gauge has no sum, so there it does.
 */
function limited(kind: ObservableKind, observations: Iterable<Observation>): Reported[] {
  const series = new Map<string, Reported>();
  for (const o of observations) {
    const attributes = guardAttributes(o.attributes ?? {});
    const key = _canonicalAttrsKey(attributes);
    const merged = kind === 'gauge' ? undefined : series.get(key);
    series.set(key, { value: merged ? merged.value + o.value : o.value, attributes });
    _incrementHealth(_emittedField('metrics'));
  }
  return [...series.values()];
}

type Members = Map<string, { kind: ObservableKind; observable: Observable }>;

function collector(
  handle: ObservableInstrument,
  members: Members,
  callback: ObservableGroupCallback,
): BatchObservableCallback {
  let warned = false;

  /** One run of the callback, read to the end so that a late failure reports nothing at all. */
  async function run(): Promise<Map<string, Reported[]>> {
    const result = new Map(
      Object.entries(await callback()).map(([name, found]) => [name, Array.from(found)]),
    );
    const reported = new Map<string, Reported[]>();
    for (const [name, observations] of result) {
      const member = members.get(name);
      if (member) {
        reported.set(name, limited(member.kind, observations));
      } else if (!warned) {
        warned = true;
        console.warn(
          `[provide/telemetry] metrics.observable_group.unknown_instrument: ${name} is not in the group ${handle.name}`,
        );
      }
    }
    return reported;
  }

  return async (result) => {
    let reported = new Map<string, Reported[]>();
    if (metricsAllowed()) {
      try {
        reported = await run();
      } catch (err) {
        handle._failed(err);
      }
    }
    for (const [name, { observable }] of members) {
      const observations = reported.get(name) ?? [];
      recordReported(name, handle, observations);
      for (const o of observations) result.observe(observable, o.value, o.attributes);
    }
  };
}

/**
 * Register one callback that reports several observable instruments from one
 * snapshot, keyed by instrument name, so a host takes its lock or runs its
 * query once per collection rather than once per metric.
 *
 * A declared name the callback leaves out reports nothing in that collection;
 * a name that was not declared is ignored with one warning. unregister() on the
 * returned handle stops the callback for the whole group.
 */
export function observableGroup(
  specs: readonly ObservableSpec[],
  callback: ObservableGroupCallback,
): ObservableInstrument {
  const label = specs.map((spec) => spec.name).join(',');
  const handle = new ObservableInstrument(label);
  if (!_isLiveMeterProviderInstalled()) return handle;
  const meter = metrics.getMeter(METER_NAME);
  const members: Members = new Map();
  try {
    for (const { name, kind, ...options } of specs) {
      members.set(name, { kind, observable: meter[FACTORIES[kind]](name, options) });
    }
  } catch (err) {
    console.warn(`[provide/telemetry] metrics.observable.create_failed: ${label}: ${String(err)}`);
    return handle;
  }
  const observables = [...members.values()].map((member) => member.observable);
  const otelCallback = collector(handle, members, callback);
  // OpenTelemetry runs a batch callback once per collection by one reader.
  meter.addBatchObservableCallback(otelCallback, observables);
  handle._attach(() => {
    meter.removeBatchObservableCallback(otelCallback, observables);
    for (const name of members.keys()) _reported.get(name)?.delete(handle);
  });
  for (const name of members.keys()) recordReported(name, handle, []);
  return handle;
}

/** A single observable is a group of one. */
function register(
  kind: ObservableKind,
  name: string,
  callback: ObservableCallback,
  options?: MetricOptions,
): ObservableInstrument {
  return observableGroup([{ ...options, name, kind }], async () => ({ [name]: await callback() }));
}

/** Register callback as a monotonic counter reporting cumulative totals. */
export function observableCounter(
  name: string,
  callback: ObservableCallback,
  options?: MetricOptions,
): ObservableInstrument {
  return register('counter', name, callback, options);
}

/** Register callback as a gauge; a series it stops reporting disappears from the next collection. */
export function observableGauge(
  name: string,
  callback: ObservableCallback,
  options?: MetricOptions,
): ObservableInstrument {
  return register('gauge', name, callback, options);
}

/** Register callback as a non-monotonic sum. */
export function observableUpDownCounter(
  name: string,
  callback: ObservableCallback,
  options?: MetricOptions,
): ObservableInstrument {
  return register('up_down_counter', name, callback, options);
}
