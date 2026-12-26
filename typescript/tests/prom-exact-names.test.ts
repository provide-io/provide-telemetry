// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/** NoTranslation serves every name exactly as written (prometheus_metrics.exact_names). */

import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { counter, gauge, histogram } from '../src/metrics.js';
import { observableCounter, observableGroup } from '../src/metrics-observable.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';
import { scrape, setupPull } from './support/pull.js';

beforeEach(async () => {
  resetTelemetryState();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  await setupPull({ prometheusTranslation: 'NoTranslation' });
});

afterEach(async () => {
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

// A name that is already a Prometheus one is the same for either kind of scraper.
it.each([undefined, 'text/plain;escaping=allow-utf-8'])(
  'adds no suffix and collapses nothing (accept: %s)',
  async (accept) => {
    counter('app_jobs', { unit: 'By' }).add(1);
    counter('app_done_total', { unit: 's' }).add(2);
    gauge('app__double__under', { unit: '1' }).set(3);
    histogram('app_wait', { unit: 'ms', boundaries: [5] }).record(4);
    observableCounter('app_seen', () => [{ value: 5 }], { unit: 'By' });
    observableGroup([{ name: 'app__grouped', kind: 'counter', unit: 's' }], () => ({
      app__grouped: [{ value: 6 }],
    }));
    expect(await scrape('app_', accept)).toEqual([
      'app__double__under 3',
      'app__grouped 6',
      'app_done_total 2',
      'app_jobs 1',
      'app_seen 5',
      'app_wait_bucket{le="5"} 1',
      'app_wait_bucket{le="+Inf"} 1',
      'app_wait_sum 4',
      'app_wait_count 1',
    ]);
  },
);
