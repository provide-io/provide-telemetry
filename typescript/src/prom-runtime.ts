// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

/**
 * PROVIDE_METRICS_PROMETHEUS_RUNTIME: prom-client's default process_* and
 * nodejs_* metrics, on a registry of the SDK's own.
 *
 * See prometheus_metrics.runtime_series in spec/telemetry-api.yaml. prom-client
 * is an optional peer, loaded only when the setting asks for it.
 */

import { dynImportOtel } from './otel-dynimport.js';
import type { PrometheusRegistry } from './prom-attached.js';

/**
 * Kept for the life of the process. collectDefaultMetrics() starts an event
 * loop delay monitor and a GC observer that prom-client gives no way to stop,
 * so a registry per setup would leak a pair of them each time. Neither keeps
 * the process alive, and nothing reads the registry after shutdown.
 */
let registry: PrometheusRegistry | undefined;

/** The registry with the runtime series, or undefined, with a warning, without prom-client. */
export async function runtimeRegistry(): Promise<PrometheusRegistry | undefined> {
  if (registry !== undefined) return registry;
  try {
    const { Registry, collectDefaultMetrics } = await dynImportOtel('prom-client');
    const created = new Registry();
    collectDefaultMetrics({ register: created });
    registry = created;
  } catch (err) {
    console.warn(
      `[provide/telemetry] metrics.prometheus.runtime_unavailable: cannot use prom-client: ${String(err)}`,
    );
  }
  return registry;
}
