// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

/**
 * registerOtelProviders() checks each signal's endpoint before building its
 * exporter. The OpenTelemetry exporters accept both endpoints used here, so
 * without the check the signal would install and lose every batch.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { getConfig, setupTelemetry } from '../src/config.js';
import { registerOtelProviders } from '../src/otel.js';
import { _getProvidersBySignal } from '../src/provider-registry.js';
import { shutdownTelemetry } from '../src/shutdown.js';
import { resetTelemetryState } from '../src/testing.js';

const GOOD = 'http://127.0.0.1:9';
const SIGNALS = ['logs', 'traces', 'metrics'] as const;
const ENDPOINT_FIELD = {
  logs: 'otlpLogsEndpoint',
  traces: 'otlpTracesEndpoint',
  metrics: 'otlpMetricsEndpoint',
} as const;

beforeEach(() => {
  resetTelemetryState();
  vi.spyOn(console, 'warn').mockImplementation(() => {});
});

afterEach(async () => {
  await shutdownTelemetry();
  resetTelemetryState();
  vi.restoreAllMocks();
});

describe.each(SIGNALS)('a refused %s endpoint', (refused) => {
  it.each(['ftp://127.0.0.1:4318', 'http://127.0.0.1:0'])(
    '%s installs the other two signals only',
    async (endpoint) => {
      setupTelemetry({
        consoleOutput: false,
        otelEnabled: true,
        tracingEnabled: true,
        metricsEnabled: true,
        otlpEndpoint: GOOD,
        [ENDPOINT_FIELD[refused]]: endpoint,
      });
      await registerOtelProviders(getConfig());

      const installed = SIGNALS.filter((s) => _getProvidersBySignal()[s] !== undefined);
      expect(installed).toEqual(SIGNALS.filter((s) => s !== refused));
    },
  );
});
