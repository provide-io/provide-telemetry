// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** A series an observable's callback stops reporting is gone from the next scrape. */

import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getConfig, setupTelemetry } from '../src/config.js';
import { resetConsentForTests, setConsentLevel } from '../src/consent.js';
import { counter, getMeter } from '../src/metrics.js';
import {
  _retainObserved,
  observableCounter,
  observableGauge,
  observableUpDownCounter,
  type Observation,
  type ObservableInstrument,
} from '../src/metrics-observable.js';
import { registerOtelProviders } from '../src/otel.js';
import { renderPrometheus } from '../src/prom-pull.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';

const PER_VM = [
  { value: 1, attributes: { vm: 'a', zone: 'x' } },
  { value: 2, attributes: { vm: 'b', zone: 'x' } },
];

async function setup(): Promise<void> {
  setupTelemetry({ consoleOutput: false, metricsEnabled: true, metricsExporters: ['prometheus'] });
  await registerOtelProviders(getConfig());
}

async function scrape(): Promise<string[]> {
  const { body } = await renderPrometheus();
  return body.split('\n').filter((line) => line.startsWith('app_'));
}

beforeEach(async () => {
  resetTelemetryState();
  await setup();
});

afterEach(async () => {
  await shutdownTelemetry();
  resetConsentForTests();
  resetTelemetryState();
  vi.restoreAllMocks();
});

it.each([
  ['counter', observableCounter, 'app_vm_total'],
  ['gauge', observableGauge, 'app_vm'],
  ['up-down counter', observableUpDownCounter, 'app_vm'],
])('a %s drops the series and brings it back', async (_kind, create, name) => {
  let current = PER_VM;
  create('app.vm', () => current);
  const both = [`${name}{vm="a",zone="x"} 1`, `${name}{vm="b",zone="x"} 2`];
  expect(await scrape()).toEqual(both);
  current = PER_VM.slice(0, 1);
  expect(await scrape()).toEqual(both.slice(0, 1));
  current = PER_VM;
  expect(await scrape()).toEqual(both);
});

it('matches a series whatever order its attributes are given in', async () => {
  let attributes: Record<string, string> = { vm: 'a', zone: 'x' };
  observableGauge('app.vm', () => [{ value: 1, attributes }]);
  await scrape();
  attributes = { zone: 'x', vm: 'a' };
  expect(await scrape()).toEqual(['app_vm{vm="a",zone="x"} 1']);
});

it('tells apart series that differ only in a value', async () => {
  let vm = 'a';
  observableGauge('app.vm', () => [{ value: 1, attributes: { vm } }]);
  await scrape();
  vm = 'b';
  expect(await scrape()).toEqual(['app_vm{vm="b"} 1']);
});

it('keeps what another observable of the same name still reports', async () => {
  let first: Observation[] = [{ value: 1, attributes: { vm: 'a' } }];
  observableGauge('app.vm', () => first);
  const second = observableGauge('app.vm', () => [{ value: 2 }]);
  expect(await scrape()).toEqual(['app_vm{vm="a"} 1', 'app_vm 2']);
  first = [];
  expect(await scrape()).toEqual(['app_vm 2']);
  second.unregister();
  expect(await scrape()).toEqual([]);
});

it('drops every series when the callback fails or consent is withdrawn', async () => {
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  let fail = false;
  observableGauge('app.vm', () => {
    if (fail) throw new Error('broken');
    return [{ value: 1 }];
  });
  expect(await scrape()).toEqual(['app_vm 1']);
  fail = true;
  expect(await scrape()).toEqual([]);
  fail = false;
  expect(await scrape()).toEqual(['app_vm 1']);
  setConsentLevel('NONE');
  expect(await scrape()).toEqual([]);
});

it('keeps the last outcome while another run of the callback is still going', async () => {
  const release: (() => void)[] = [];
  let slow = false;
  observableGauge('app.vm', async () => {
    if (slow) await new Promise<void>((resolve) => release.push(resolve));
    return [{ value: 1 }];
  });
  await scrape();
  slow = true;
  const pending = scrape();
  await vi.waitFor(() => expect(release).toHaveLength(1));
  const collected = {
    resource: { attributes: {} },
    scopeMetrics: [
      {
        scope: { name: '@provide-io/telemetry' },
        metrics: [
          {
            descriptor: { name: 'app.vm', description: '', unit: '' },
            dataPointType: 2,
            dataPoints: [{ attributes: {}, value: 1 }],
          },
        ],
      },
    ],
  };
  _retainObserved(collected);
  expect(collected.scopeMetrics[0].metrics[0].dataPoints).toHaveLength(1);
  release[0]();
  await pending;
});

it('stays dropped when unregistered while its callback is running', async () => {
  const handle: ObservableInstrument = observableGauge('app.vm', () => {
    handle.unregister();
    return [{ value: 1 }];
  });
  expect(await scrape()).toEqual([]);
  expect(await scrape()).toEqual([]);
});

it('leaves synchronous instruments and other meters alone', async () => {
  observableGauge('app.vm', () => []);
  counter('app.jobs').add(1);
  getMeter('host').createCounter('app.vm').add(3);
  await scrape();
  expect((await scrape()).sort()).toEqual(['app_jobs_total 1', 'app_vm_total 3']);
});

it('forgets the old provider after a shutdown', async () => {
  const old = observableCounter('app.vm', () => [{ value: 1 }]);
  await scrape();
  await shutdownTelemetry();
  old.unregister();
  resetTelemetryState();
  await setup();
  counter('app.vm').add(5);
  expect(await scrape()).toEqual(['app_vm_total 5']);
});
