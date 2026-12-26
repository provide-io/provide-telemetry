// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** PROVIDE_METRICS_PROMETHEUS_RUNTIME: prom-client's default metrics on the pull endpoint. */

import { metrics, type MeterProvider } from '@opentelemetry/api';
import { collectDefaultMetrics, Registry } from 'prom-client';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { liveMeterProvider } from './fixtures/live-providers.js';

const loads: string[] = [];
let missing = false;

vi.mock('../src/otel-dynimport.js', () => ({
  dynImportOtel: (pkg: string) => {
    loads.push(pkg);
    return missing && pkg === 'prom-client'
      ? Promise.reject(new Error(`Cannot find package '${pkg}'`))
      : import(pkg);
  },
}));

const { attachPrometheusRegistry, renderPrometheus } = await import('../src/prometheus.js');
const { shutdownTelemetry } = await import('../src/shutdown.js');
const { resetTelemetryState } = await import('../src/testing.js');
const { setupPull } = await import('./support/pull.js');

beforeEach(() => {
  resetTelemetryState();
  loads.length = 0;
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  missing = false;
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

async function typeLines(): Promise<string[]> {
  const { body } = await renderPrometheus();
  return body.split('\n').filter((line) => line.startsWith('# TYPE'));
}
const isRuntime = (line: string): boolean => /^# TYPE (process|nodejs)_/.test(line);

// First, while no earlier test has loaded prom-client.
it('without prom-client logs one warning per setup and serves the rest', async () => {
  missing = true;
  await setupPull({ prometheusRuntime: true });
  expect(vi.mocked(console.warn).mock.calls).toEqual([
    [
      "[provide/telemetry] metrics.prometheus.runtime_unavailable: cannot use prom-client: Error: Cannot find package 'prom-client'",
    ],
  ]);
  const lines = await typeLines();
  expect(lines.length).toBeGreaterThan(0);
  expect(lines.filter(isRuntime)).toEqual([]);
});

it('is off by default, and loads nothing when there is no reader of ours to serve it', async () => {
  await setupPull();
  expect((await typeLines()).filter(isRuntime)).toEqual([]);
  await shutdownTelemetry();
  await setupPull({
    prometheusRuntime: true,
    metricsExporters: ['otlp'],
    otlpMetricsEndpoint: 'http://127.0.0.1:9/v1/metrics',
  });
  await shutdownTelemetry();
  metrics.setGlobalMeterProvider(liveMeterProvider() as MeterProvider);
  await setupPull({ prometheusRuntime: true });
  expect(loads).toContain('@opentelemetry/sdk-metrics');
  expect(loads).not.toContain('prom-client');
});

it("serves prom-client's own series after the SDK's and before an attached registry's", async () => {
  const host = new Registry();
  collectDefaultMetrics({ register: host });
  new (await import('prom-client')).Gauge({ name: 'app_level', help: 'h', registers: [host] });
  attachPrometheusRegistry(host);
  await setupPull({ prometheusRuntime: true });
  const lines = await typeLines();
  const names = lines.map((line) => line.split(' ')[2] as string);
  expect(new Set(names).size).toBe(names.length);
  expect(names).toEqual(
    expect.arrayContaining([
      'process_cpu_seconds_total',
      'process_start_time_seconds',
      'nodejs_heap_size_used_bytes',
      'nodejs_version_info',
    ]),
  );
  const first = lines.findIndex(isRuntime);
  expect(names[first - 1]).toMatch(/^provide_telemetry_/);
  expect(lines.slice(first, -1).every(isRuntime)).toBe(true);
  expect(names[names.length - 1]).toBe('app_level');
  // All of the host's copies were left out in favour of the SDK's.
  expect(vi.mocked(console.warn).mock.calls).toHaveLength(names.length - 1 - first);
});

it('is gone after shutdown, and a new setup starts no second set of collectors', async () => {
  await setupPull({ prometheusRuntime: true });
  expect((await typeLines()).some(isRuntime)).toBe(true);
  await shutdownTelemetry();
  await expect(renderPrometheus()).rejects.toThrow('shut down');
  loads.length = 0;
  await setupPull({ prometheusRuntime: true });
  expect((await typeLines()).some(isRuntime)).toBe(true);
  expect(loads).not.toContain('prom-client');
});
