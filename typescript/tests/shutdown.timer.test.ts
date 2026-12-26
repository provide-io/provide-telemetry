// SPDX-FileCopyrightText: Copyright (c) 2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/**
 * A drain that beats its deadline clears the deadline timer. Left behind, one
 * timer per provider per flush stays pending until the deadline, which adds up
 * for a caller that flushes on every request.
 */

import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { _resetConfig, setupTelemetry } from '../src/config.js';
import { _resetRuntimeForTests, _storeRegisteredProviders } from '../src/runtime.js';
import { flushTelemetry, shutdownTelemetry } from '../src/shutdown.js';

beforeEach(() => {
  _resetConfig();
  _resetRuntimeForTests();
  setupTelemetry({ serviceName: 'drain-timer' });
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
  _resetRuntimeForTests();
  _resetConfig();
});

it.each([
  ['flushTelemetry', flushTelemetry],
  ['shutdownTelemetry', shutdownTelemetry],
])('%s leaves no timer pending once the provider has settled', async (_name, drain) => {
  const settle = vi.fn().mockResolvedValue(undefined);
  _storeRegisteredProviders([{ forceFlush: settle, shutdown: settle }], ['traces']);

  await drain(5_000);

  expect(settle).toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});
