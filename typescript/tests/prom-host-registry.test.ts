// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** registerHealthMetrics(): the health series in a prom-client Registry the host owns. */

import { Registry, type OpenMetricsContentType } from 'prom-client';
import { beforeEach, expect, it } from 'vitest';
import { getHealthSnapshot, setSetupError } from '../src/health.js';
import { counter } from '../src/metrics.js';
import { healthFamilies } from '../src/prom-pull.js';
import { render } from '../src/prom-render.js';
import { registerHealthMetrics } from '../src/prometheus.js';
import { resetTelemetryState } from '../src/testing.js';

beforeEach(() => {
  resetTelemetryState();
});

const pick = (text: string, keep: (line: string) => boolean): string[] =>
  text.split('\n').filter((line) => line !== '' && keep(line));
const series = (text: string): string[] => pick(text, (line) => !line.startsWith('#'));
const types = (text: string): string[] => pick(text, (line) => line.startsWith('# TYPE'));

it.each(['', 'myapp_'])('serves what the handler serves, prefixed with "%s"', async (prefix) => {
  const registry = new Registry();
  registerHealthMetrics(registry, prefix);
  // Changes after registration show: each scrape reads a fresh snapshot.
  counter('c').add(1);
  setSetupError('boom');

  const host = await registry.metrics();
  const handler = render(healthFamilies(getHealthSnapshot()));
  expect(series(host)).toEqual(series(handler).map((line) => prefix + line));
  expect(types(host)).toEqual(
    types(handler).map((line) => line.replace('provide', `${prefix}provide`)),
  );
  expect(host).toContain(`${prefix}provide_telemetry_emitted_total{signal="metrics"} 1`);
  expect(host).toContain(`${prefix}provide_telemetry_setup_error 1`);
  expect(host).toContain(
    `# HELP ${prefix}provide_telemetry_setup_error provide_telemetry_setup_error`,
  );
});

it('is served by an OpenMetrics registry with the same sample names', async () => {
  const registry = new Registry<OpenMetricsContentType>();
  registry.setContentType(Registry.OPENMETRICS_CONTENT_TYPE);
  registerHealthMetrics(registry);
  for (let scrape = 0; scrape < 2; scrape++) {
    const body = await registry.metrics();
    expect(body).toContain('# TYPE provide_telemetry_emitted counter');
    expect(body).toContain('\nprovide_telemetry_emitted_total{signal="logs"} 0');
  }
});

it('tells a cluster how to combine workers and survives resetMetrics', async () => {
  const registry = new Registry();
  registerHealthMetrics(registry);
  counter('c').add(1);
  registry.resetMetrics();
  const json = (await registry.getMetricsAsJSON()) as { name: string; aggregator: string }[];
  const aggregators = Object.fromEntries(json.map((m) => [m.name, m.aggregator]));
  expect(aggregators['provide_telemetry_emitted_total']).toBe('sum');
  expect(aggregators['provide_telemetry_circuit_state']).toBe('max');
  expect(await registry.metrics()).toContain('emitted_total{signal="metrics"} 1');
});

it("throws the registry's own error for a duplicate, but not for another prefix", () => {
  const registry = new Registry();
  registerHealthMetrics(registry);
  expect(() => {
    registerHealthMetrics(registry);
  }).toThrow('already been registered');
  registerHealthMetrics(registry, 'other_');
});
