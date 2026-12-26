// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** Histogram bucket boundaries, against the shared histogram_boundaries cases. */

import { metrics } from '@opentelemetry/api';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { getConfig, setupTelemetry } from '../src/config.js';
import { histogram } from '../src/metrics.js';
import { registerOtelProviders } from '../src/otel.js';
import { renderPrometheus } from '../src/prom-pull.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';
import { promFixtures } from './support/prometheus-fixtures.js';

interface Case {
  id: string;
  boundaries: number[];
  records: number[];
  expected_buckets?: [string, number][];
  warns?: boolean;
}

let warn: ReturnType<typeof vi.spyOn>;

beforeEach(async () => {
  resetTelemetryState();
  setupTelemetry({ consoleOutput: false, metricsEnabled: true, metricsExporters: ['prometheus'] });
  await registerOtelProviders(getConfig());
  warn = vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

it.each(promFixtures['histogram_boundaries'] as Case[])('fixture $id', async (c) => {
  const created = histogram('app.sizes', { boundaries: c.boundaries });
  for (const value of c.records) created.record(value);
  const { body } = await renderPrometheus();
  const buckets = [...body.matchAll(/^app_sizes_bucket\{le="([^"]+)"\} (\S+)$/gm)].map(
    ([, le, count]) => [le, Number(count)],
  );
  if (c.expected_buckets) expect(buckets).toEqual(c.expected_buckets);
  else expect(buckets.slice(0, 2).map(([le]) => le)).toEqual(['0', '5']);
  expect(warn).toHaveBeenCalledTimes(c.warns ? 1 : 0);
});

it.each([[[NaN]], [[1, Infinity]], [[-Infinity, 1]], [[3, 2, 4]]])(
  'refuses %j and names the instrument',
  (boundaries) => {
    histogram('app.bad', { boundaries });
    expect(warn).toHaveBeenCalledExactlyOnceWith(
      `[provide/telemetry] metrics.histogram.invalid_boundaries: instrument=app.bad boundaries=${boundaries.join(', ')}`,
    );
  },
);

it('passes the other options on, and OpenTelemetry advice when there are no boundaries', () => {
  const createHistogram = vi.fn();
  vi.spyOn(metrics, 'getMeter').mockReturnValue({ createHistogram } as never);
  const advice = { explicitBucketBoundaries: [7] };
  histogram('h', { unit: 'ms', advice, boundaries: [1] } as never);
  histogram('h', { unit: 'ms', advice } as never);
  histogram('h');
  expect(createHistogram.mock.calls).toEqual([
    ['h', { unit: 'ms', advice: { explicitBucketBoundaries: [1] } }],
    ['h', { unit: 'ms', advice }],
    ['h', {}],
  ]);
  expect(warn).not.toHaveBeenCalled();
});
