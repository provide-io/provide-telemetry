// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** observableGroup(): several instruments reported by one callback. */

import { metrics } from '@opentelemetry/api';
import { MeterProvider, MetricReader } from '@opentelemetry/sdk-metrics';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { resetConsentForTests, setConsentLevel } from '../src/consent.js';
import { getHealthSnapshot } from '../src/health.js';
import { observableGroup, type ObservableGroupResult, type ObservableSpec } from '../src/index.js';
import { renderPrometheus } from '../src/prom-pull.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';
import { scrape, setupPull } from './support/pull.js';

const SPECS: ObservableSpec[] = [
  { name: 'app.jobs', kind: 'counter', description: 'Jobs done' },
  { name: 'app.heat', kind: 'gauge', unit: 'Cel' },
  { name: 'app.depth', kind: 'up_down_counter' },
];
const FULL: ObservableGroupResult = {
  'app.jobs': [{ value: 7 }],
  'app.heat': [
    { value: 1, attributes: { vm: 'a' } },
    { value: 2, attributes: { vm: 'b' } },
  ],
  'app.depth': new Set([{ value: -2 }]),
};
const FULL_LINES = [
  'app_depth -2',
  'app_heat_celsius{vm="a"} 1',
  'app_heat_celsius{vm="b"} 2',
  'app_jobs_total 7',
];

beforeEach(async () => {
  resetTelemetryState();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  await setupPull();
});

afterEach(async () => {
  await shutdownTelemetry();
  resetConsentForTests();
  resetTelemetryState();
  vi.restoreAllMocks();
});

it('reports every instrument from one run of the callback', async () => {
  const callback = vi.fn(async () => FULL);
  const group = observableGroup(SPECS, callback);
  expect([group.registered, group.name]).toEqual([true, 'app.jobs,app.heat,app.depth']);
  const { body } = await renderPrometheus();
  expect(callback).toHaveBeenCalledTimes(1);
  expect(body.split('\n').filter((line) => line.startsWith('app_'))).toEqual(FULL_LINES);
  expect(body).toContain('# HELP app_jobs_total Jobs done\n# TYPE app_jobs_total counter\n');
  expect(body).toContain('# TYPE app_heat_celsius gauge\n');
  expect(body).toContain('# TYPE app_depth gauge\n');
  expect(getHealthSnapshot().metricsEmitted).toBe(4);
});

it('drops what the latest run left out and brings it back', async () => {
  let current = FULL;
  observableGroup(SPECS, () => current);
  await scrape();
  current = { 'app.heat': [{ value: 1, attributes: { vm: 'a' } }] };
  expect(await scrape()).toEqual(['app_heat_celsius{vm="a"} 1']);
  current = FULL;
  expect(await scrape()).toEqual(FULL_LINES);
  expect(console.warn).not.toHaveBeenCalled();
});

it('ignores undeclared names, warning once per group', async () => {
  observableGroup(SPECS.slice(0, 1), () => FULL);
  expect(await scrape()).toEqual(['app_jobs_total 7']);
  expect(await scrape()).toEqual(['app_jobs_total 7']);
  expect(vi.mocked(console.warn).mock.calls).toEqual([
    [
      '[provide/telemetry] metrics.observable_group.unknown_instrument: app.heat is not in the group app.jobs',
    ],
  ]);
});

it('a failure anywhere empties the whole group, warning once', async () => {
  let fail = false;
  const group = observableGroup(SPECS, () => ({
    ...FULL,
    'app.depth': (function* () {
      yield { value: 1 };
      if (fail) throw new Error('late');
    })(),
  }));
  expect(await scrape()).toHaveLength(4);
  const emitted = getHealthSnapshot().metricsEmitted;
  fail = true;
  expect(await scrape()).toEqual([]);
  expect(await scrape()).toEqual([]);
  expect(group.failures).toBe(2);
  expect(getHealthSnapshot().metricsEmitted).toBe(emitted);
  expect(vi.mocked(console.warn).mock.calls).toEqual([
    [
      '[provide/telemetry] metrics.observable_callback_failed: app.jobs,app.heat,app.depth: Error: late',
    ],
  ]);
});

it('does not run without consent', async () => {
  const callback = vi.fn(() => FULL);
  observableGroup(SPECS, callback);
  setConsentLevel('NONE');
  expect(await scrape()).toEqual([]);
  expect(callback).not.toHaveBeenCalled();
});

it('unregister stops the whole group, twice over', async () => {
  const callback = vi.fn(() => FULL);
  const group = observableGroup(SPECS, callback);
  await scrape();
  group.unregister();
  group.unregister();
  expect(group.registered).toBe(false);
  expect(await scrape()).toEqual([]);
  expect(callback).toHaveBeenCalledTimes(1);
});

it('is inert when created before setup or with an instrument that cannot be created', async () => {
  const callback = vi.fn(() => FULL);
  const unknown = [...SPECS, { name: 'app.x', kind: 'summary' as never }];
  expect(observableGroup(unknown, callback).registered).toBe(false);
  expect(console.warn).toHaveBeenCalledWith(
    expect.stringMatching(
      /^\[provide\/telemetry\] metrics\.observable\.create_failed: app\.jobs,app\.heat,app\.depth,app\.x: TypeError/,
    ),
  );
  expect(await scrape()).toEqual([]);
  await shutdownTelemetry();
  const early = observableGroup(SPECS, callback);
  expect(early.registered).toBe(false);
  early.unregister();
  await setupPull();
  expect(await scrape()).toEqual([]);
  expect(callback).not.toHaveBeenCalled();
});

it('runs once for each reader that collects', async () => {
  class TestReader extends MetricReader {
    protected async onForceFlush(): Promise<void> {}
    protected async onShutdown(): Promise<void> {}
  }
  await shutdownTelemetry();
  const readers = [new TestReader(), new TestReader()];
  const provider = new MeterProvider({ readers });
  metrics.setGlobalMeterProvider(provider);
  let run = 0;
  observableGroup(SPECS, () => ({ 'app.jobs': [{ value: ++run }] }));
  const results = await Promise.all(readers.map((reader) => reader.collect()));
  expect(run).toBe(2);
  for (const { resourceMetrics } of results) {
    const jobs = resourceMetrics.scopeMetrics[0]?.metrics[0];
    expect(jobs?.descriptor.name).toBe('app.jobs');
    expect(jobs?.dataPoints).toHaveLength(1);
  }
  await provider.shutdown();
});
