// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

/**
 * The health series in a prom-client Registry the host owns.
 *
 * See prometheus_metrics.host_registry in spec/telemetry-api.yaml. prom-client
 * is never imported: a registry reads a metric's name and awaits its get(), so
 * plain objects of that shape are enough. Mirrors Python register_health_metrics().
 */

import { getHealthSnapshot } from './health.js';
import { healthFamilies } from './prom-pull.js';

/** The part of a prom-client Registry this needs. */
export interface HostRegistry {
  // `never` accepts the registry of any prom-client version: each types its
  // parameter as its own Metric classes, which these objects stand in for.
  registerMetric(metric: never): void;
}

/**
 * Serve the provide_telemetry_* health series from the host's registry, for a
 * host that scrapes its own prom-client Registry rather than metricsHandler().
 *
 * prefix goes in front of every name verbatim, so include the separator
 * ("myapp_"). The series are read from a fresh health snapshot at each scrape,
 * whether or not setupTelemetry() has run. Throws the registry's own error if
 * the names are already registered.
 */
export function registerHealthMetrics(registry: HostRegistry, prefix = ''): void {
  healthFamilies(getHealthSnapshot()).forEach(({ name, kind }, index) => {
    const metric = {
      name: prefix + name,
      help: name,
      type: kind,
      // How a cluster-mode parent combines workers.
      aggregator: kind === 'counter' ? 'sum' : 'max',
      get() {
        // Families come back in a fixed order. An OpenMetrics registry renames
        // the metric before reading it, so report the current name.
        const { samples } = healthFamilies(getHealthSnapshot())[index];
        return Promise.resolve({
          name: this.name,
          help: this.help,
          type: this.type,
          aggregator: this.aggregator,
          values: samples.map(([, labels, value]) => ({ labels, value })),
        });
      },
      // The counts belong to the SDK, so registry.resetMetrics() leaves them.
      reset() {},
    };
    registry.registerMetric(metric as never);
  });
}
