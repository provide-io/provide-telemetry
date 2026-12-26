// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

/** An installed SDK with the Prometheus pull reader, and its application series. */

import { getConfig, setupTelemetry, type TelemetryConfig } from '../../src/config.js';
import { registerOtelProviders } from '../../src/otel.js';
import { renderPrometheus } from '../../src/prom-pull.js';
import { withEnv } from './prometheus-fixtures.js';

export async function setupPull(overrides: Partial<TelemetryConfig> = {}): Promise<void> {
  withEnv({}, () =>
    setupTelemetry({ consoleOutput: false, metricsExporters: ['prometheus'], ...overrides }),
  );
  await registerOtelProviders(getConfig());
}

/** The sample lines whose name starts with prefix. */
export async function scrape(prefix = 'app_', accept?: string): Promise<string[]> {
  const { body } = await renderPrometheus(accept);
  return body.split('\n').filter((line) => line.startsWith(prefix));
}
