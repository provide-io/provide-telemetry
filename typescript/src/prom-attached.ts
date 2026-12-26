// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

/**
 * prom-client registries served from the SDK's own pull endpoint.
 *
 * See prometheus_metrics.attached_registries in spec/telemetry-api.yaml: the
 * opposite of registerHealthMetrics(), so a host can scrape one endpoint while
 * it moves its metrics over one at a time. prom-client is never imported; a
 * registry's getMetricsAsJSON() is all this needs.
 */

import { family, type Family, type Labels } from './prom-render.js';

/** The part of a prom-client Registry this needs. */
export interface PrometheusRegistry {
  getMetricsAsJSON(): Promise<unknown[]>;
  readonly contentType?: string;
}

/** One element of getMetricsAsJSON(). */
interface MetricJson {
  name: string;
  help: string;
  type: Family['kind'];
  values: { value: number; labels: Record<string, unknown>; metricName?: string }[];
}

const attached = new Set<PrometheusRegistry>();
/** The registries and family names already warned about. */
let failed = new WeakSet<PrometheusRegistry>();
const duplicates = new Set<string>();

/**
 * Serve registry's metrics from metricsHandler(), renderPrometheus() and the
 * listener too, after the SDK's own and under the names the registry gives them.
 *
 * It can be called before setupTelemetry(), and the registry stays attached
 * after shutdown: while the SDK has nothing to serve, the endpoint serves the
 * registry alone. Attaching it twice is a no-op.
 */
export function attachPrometheusRegistry(registry: PrometheusRegistry): void {
  attached.add(registry);
}

/** Undo attachPrometheusRegistry(); a no-op for a registry that is not attached. */
export function detachPrometheusRegistry(registry: PrometheusRegistry): void {
  attached.delete(registry);
}

/** @internal The attached registries, in order. */
export function _attachedRegistries(): PrometheusRegistry[] {
  return [...attached];
}

async function gather(registry: PrometheusRegistry): Promise<Family[]> {
  const openMetrics = registry.contentType?.startsWith('application/openmetrics-text');
  const gathered = (await registry.getMetricsAsJSON()) as MetricJson[];
  return gathered.map(({ name, help, type, values }) => {
    // An OpenMetrics registry serves a counter's samples with _total, and drops
    // it from the metric's own name the first time it is scraped itself.
    const served =
      openMetrics && type === 'counter' ? `${name.replace(/_total$/, '')}_total` : name;
    const fam = family(served, type, help);
    for (const { value, labels, metricName = name } of values) {
      const text: Labels = {};
      for (const [label, labelValue] of Object.entries(labels)) text[label] = String(labelValue);
      fam.samples.push([metricName.slice(name.length), text, value]);
    }
    return fam;
  });
}

/**
 * @internal Append the families of registries to families, in order.
 *
 * A registry that cannot be read is left out, and so is a family whose name is
 * already there: a scrape must not carry one twice.
 */
export async function addRegistryFamilies(
  families: Family[],
  registries: PrometheusRegistry[],
): Promise<void> {
  const served = new Set(families.map((fam) => fam.name));
  const gathered = await Promise.all(
    registries.map((registry) =>
      gather(registry).catch((err: unknown): Family[] => {
        if (!failed.has(registry)) {
          failed.add(registry);
          console.warn(`[provide/telemetry] metrics.prometheus.registry_failed: ${String(err)}`);
        }
        return [];
      }),
    ),
  );
  for (const fam of gathered.flat()) {
    if (!served.has(fam.name)) {
      served.add(fam.name);
      families.push(fam);
    } else if (!duplicates.has(fam.name)) {
      duplicates.add(fam.name);
      console.warn(`[provide/telemetry] metrics.prometheus.duplicate_family: ${fam.name}`);
    }
  }
}

/** Detach every registry and forget the warnings; for resetTelemetryState(). */
export function _resetAttachedForTests(): void {
  attached.clear();
  duplicates.clear();
  failed = new WeakSet();
}
