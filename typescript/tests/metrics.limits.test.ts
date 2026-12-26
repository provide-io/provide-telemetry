// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** Cardinality limits apply to every instrument's own attributes. */

import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { registerCardinalityLimit } from '../src/cardinality.js';
import {
  counter,
  CounterInstrument,
  gauge,
  GaugeInstrument,
  histogram,
  HistogramInstrument,
} from '../src/metrics.js';
import {
  observableCounter,
  observableGauge,
  observableGroup,
  observableUpDownCounter,
  type Observation,
} from '../src/metrics-observable.js';
import { setSamplingPolicy } from '../src/sampling.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';
import { scrape, setupPull } from './support/pull.js';

beforeEach(async () => {
  resetTelemetryState();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  await setupPull();
  registerCardinalityLimit('vm', { maxValues: 1, ttlSeconds: 60 });
});

afterEach(async () => {
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

const VMS = ['a', 'b', 'c'];
const observations: Observation[] = VMS.map((vm, i) => ({ value: i + 1, attributes: { vm } }));

it('replaces a value over the limit on the synchronous instruments, still recording', async () => {
  for (const vm of VMS) {
    counter('app.jobs').add(1, { vm, zone: vm });
    histogram('app.wait', { boundaries: [1] }).record(1, { vm });
  }
  expect(await scrape('app_jobs')).toEqual([
    'app_jobs_total{vm="a",zone="a"} 1',
    'app_jobs_total{vm="__overflow__",zone="b"} 1',
    'app_jobs_total{vm="__overflow__",zone="c"} 1',
  ]);
  expect(await scrape('app_wait_count')).toEqual([
    'app_wait_count{vm="a"} 1',
    'app_wait_count{vm="__overflow__"} 2',
  ]);
});

it("a gauge's running total is kept for the series as exported", async () => {
  const g = gauge('app.level');
  for (const vm of VMS) g.add(5, { vm });
  expect(await scrape()).toEqual(['app_level{vm="a"} 5', 'app_level{vm="__overflow__"} 10']);
  g.set(1, { vm: 'd' });
  g.add(2, { vm: 'e' });
  expect(await scrape()).toEqual(['app_level{vm="a"} 5', 'app_level{vm="__overflow__"} 3']);
});

it('passes absent attributes on as they came', () => {
  const inner = { add: vi.fn(), record: vi.fn() };
  new CounterInstrument('c', inner as never).add(1);
  new HistogramInstrument('h', inner as never).record(2);
  new GaugeInstrument('g', inner as never).set(3);
  new GaugeInstrument('g', inner as never).add(4);
  expect(inner.add.mock.calls).toStrictEqual([[1, undefined]]);
  expect(inner.record.mock.calls).toStrictEqual([
    [2, undefined],
    [3, undefined],
    [4, undefined],
  ]);
});

it('a measurement that is not recorded takes up no value', async () => {
  setSamplingPolicy('metrics', { defaultRate: 0 });
  counter('app.jobs').add(1, { vm: 'a' });
  gauge('app.level').set(1, { vm: 'a' });
  gauge('app.level').add(1, { vm: 'a' });
  histogram('app.wait').record(1, { vm: 'a' });
  setSamplingPolicy('metrics', { defaultRate: 1 });
  counter('app.jobs').add(1, { vm: 'b' });
  expect(await scrape()).toEqual(['app_jobs_total{vm="b"} 1']);
});

it.each([
  ['counter', observableCounter, 'app_vm_total', 5],
  ['up-down counter', observableUpDownCounter, 'app_vm', 5],
  ['gauge', observableGauge, 'app_vm', 3],
])('an observable %s keeps its overflowed series, scrape after scrape', async (...args) => {
  const [, create, name, overflow] = args;
  create('app.vm', () => observations);
  const want = [`${name}{vm="a"} 1`, `${name}{vm="__overflow__"} ${overflow}`];
  expect(await scrape()).toEqual(want);
  expect(await scrape()).toEqual(want);
});

it('a group shares the limit between its instruments', async () => {
  observableGroup(
    [
      { name: 'app.cpu', kind: 'gauge' },
      { name: 'app.disk', kind: 'counter' },
    ],
    () => ({
      'app.cpu': [{ value: 1, attributes: { vm: 'a' } }],
      'app.disk': [
        { value: 2, attributes: { vm: 'a' } },
        { value: 3, attributes: { vm: 'b' } },
      ],
    }),
  );
  expect(await scrape()).toEqual([
    'app_cpu{vm="a"} 1',
    'app_disk_total{vm="a"} 2',
    'app_disk_total{vm="__overflow__"} 3',
  ]);
});
