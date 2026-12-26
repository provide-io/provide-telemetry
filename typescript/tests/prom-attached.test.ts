// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** attachPrometheusRegistry(): a host's prom-client registry on the SDK's endpoint. */

import {
  Counter,
  Gauge,
  Histogram,
  Registry,
  Summary,
  type OpenMetricsContentType,
} from 'prom-client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { counter } from '../src/metrics.js';
import { _attachedRegistries } from '../src/prom-attached.js';
import { markPullReady, responseFor } from '../src/prom-pull.js';
import {
  attachPrometheusRegistry,
  detachPrometheusRegistry,
  registerHealthMetrics,
  renderPrometheus,
} from '../src/prometheus.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';
import { scrape, setupPull } from './support/pull.js';

beforeEach(async () => {
  resetTelemetryState();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

/** A registry with one gauge of that name and value. */
function withGauge(name: string, value: number): Registry {
  const registry = new Registry();
  new Gauge({ name, help: name, registers: [registry] }).set(value);
  return registry;
}

it("serves every prom-client type as the registry's own text does", async () => {
  const registry = new Registry();
  registry.setDefaultLabels({ region: 'eu' });
  const registers = [registry];
  new Counter({ name: 'app__jobs', help: 'Jobs\nand \\ more', labelNames: ['q'], registers }).inc(
    { q: 'a"b' },
    2,
  );
  new Gauge({ name: 'app_level', help: 'Level', labelNames: ['n'], registers }).set({ n: 1 }, -1.5);
  new Histogram({ name: 'app_wait', help: 'Wait', buckets: [1, 5], registers }).observe(3);
  new Summary({ name: 'app_size', help: 'Size', percentiles: [0.5], registers }).observe(7);
  attachPrometheusRegistry(registry);
  const { body } = await renderPrometheus();
  const lines = (text: string): string[] =>
    text
      .split('\n')
      .filter((line) => line !== '')
      .map((line) =>
        line.replace(/\{(.*)\}/, (_, pairs: string) => `{${pairs.split(',').sort()}}`),
      );
  expect(lines(body)).toEqual(lines(await registry.metrics()));
  expect(body).toContain('app__jobs{q="a\\"b",region="eu"} 2\n');
  expect(body).toContain('# TYPE app_size summary\n');
});

it("serves an OpenMetrics registry's counters with _total, before and after its own scrape", async () => {
  const registry = new Registry<OpenMetricsContentType>();
  registry.setContentType(Registry.OPENMETRICS_CONTENT_TYPE);
  const registers = [registry];
  new Counter({ name: 'app_total_jobs_total', help: 'h', registers }).inc();
  new Counter({ name: 'app_bare', help: 'h', registers }).inc();
  new Gauge({ name: 'app_level', help: 'h', registers }).set(1);
  attachPrometheusRegistry(registry);
  const want = ['app_total_jobs_total 1', 'app_bare_total 1', 'app_level 1'];
  expect(await scrape()).toEqual(want);
  await registry.metrics();
  expect(await scrape()).toEqual(want);
});

it("comes after the SDK's families, in the order attached, read afresh, until detached", async () => {
  await setupPull();
  counter('app.own').add(1);
  const first = withGauge('app_b', 1);
  attachPrometheusRegistry(first);
  attachPrometheusRegistry(withGauge('app_a', 2));
  attachPrometheusRegistry(first);
  expect(await scrape()).toEqual(['app_own_total 1', 'app_b 1', 'app_a 2']);
  new Gauge({ name: 'app_c', help: 'c', registers: [first] }).set(3);
  expect(await scrape()).toEqual(['app_own_total 1', 'app_b 1', 'app_c 3', 'app_a 2']);
  detachPrometheusRegistry(first);
  detachPrometheusRegistry(first);
  expect(await scrape()).toEqual(['app_own_total 1', 'app_a 2']);
  const { body } = await renderPrometheus();
  expect(body.indexOf('provide_telemetry_setup_error')).toBeLessThan(body.indexOf('app_a'));
});

it('leaves out a family already served, warning once per name', async () => {
  await setupPull();
  counter('app.own').add(1);
  const first = withGauge('app_own_total', 9);
  registerHealthMetrics(first);
  new Gauge({ name: 'app_level', help: 'h', registers: [first] }).set(1);
  attachPrometheusRegistry(first);
  attachPrometheusRegistry(withGauge('app_level', 2));
  expect(await scrape()).toEqual(['app_own_total 1', 'app_level 1']);
  const { body } = await renderPrometheus();
  const types = body.split('\n').filter((line) => line.startsWith('# TYPE'));
  expect(new Set(types).size).toBe(types.length);
  const warnings = vi.mocked(console.warn).mock.calls.map(([text]) => text as string);
  expect(warnings).toHaveLength(13); // 11 health families and the two above
  expect(new Set(warnings).size).toBe(13);
  expect(warnings).toContain(
    '[provide/telemetry] metrics.prometheus.duplicate_family: app_own_total',
  );
});

it('leaves out a registry that fails to gather, warning once for each', async () => {
  const broken = withGauge('app_ok', 1);
  new Gauge({
    name: 'app_broken',
    help: 'h',
    registers: [broken],
    collect: () => Promise.reject(new Error('nope')),
  });
  const throwing = {
    getMetricsAsJSON: (): Promise<unknown[]> => {
      throw new Error('sync');
    },
  };
  attachPrometheusRegistry(broken);
  attachPrometheusRegistry(throwing);
  attachPrometheusRegistry(withGauge('app_level', 2));
  expect(await scrape()).toEqual(['app_level 2']);
  expect(await scrape()).toEqual(['app_level 2']);
  expect(vi.mocked(console.warn).mock.calls.sort()).toEqual([
    ['[provide/telemetry] metrics.prometheus.registry_failed: Error: nope'],
    ['[provide/telemetry] metrics.prometheus.registry_failed: Error: sync'],
  ]);
});

it('answers 200 with the attached families alone whenever the SDK has nothing', async () => {
  const registry = withGauge('app_level', 2);
  attachPrometheusRegistry(registry);
  const alone = '# HELP app_level app_level\n# TYPE app_level gauge\napp_level 2\n';
  const answer = async (): Promise<[number, string]> => {
    const { status, body } = await responseFor('GET', undefined);
    return [status, body];
  };
  expect(await answer()).toEqual([200, alone]); // before setup
  await setupPull();
  expect((await answer())[1]).toContain('provide_telemetry_');
  await shutdownTelemetry();
  expect(await answer()).toEqual([200, alone]); // attached through a shutdown
  markPullReady(
    { collect: () => Promise.reject(new Error('collection')) },
    { strategy: 'NoTranslation', scopeLabels: false, targetInfo: false },
  );
  expect(await answer()).toEqual([200, alone]);
  detachPrometheusRegistry(registry);
  expect((await answer())[0]).toBe(503);
});

it('resetTelemetryState() detaches and forgets the warnings', async () => {
  const failing = { getMetricsAsJSON: () => Promise.reject(new Error('nope')) };
  for (let round = 1; round <= 2; round++) {
    attachPrometheusRegistry(withGauge('app_level', 1));
    attachPrometheusRegistry(withGauge('app_level', 1));
    attachPrometheusRegistry(failing);
    await scrape();
    expect(console.warn).toHaveBeenCalledTimes(round * 2);
    resetTelemetryState();
    expect(_attachedRegistries()).toEqual([]);
  }
});
