// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/**
 * PROVIDE_EXPORTER_*_RETRIES is the only thing that makes an OTLP export resend.
 *
 * Runs the real exporters against a real server. The upstream retry loop is
 * removed through private fields, so these are what fail if an OpenTelemetry
 * upgrade moves them.
 */

import { type Server, createServer } from 'node:http';
import type { AddressInfo } from 'node:net';
import { OTLPLogExporter } from '@opentelemetry/exporter-logs-otlp-http';
import { OTLPMetricExporter } from '@opentelemetry/exporter-metrics-otlp-http';
import { OTLPTraceExporter } from '@opentelemetry/exporter-trace-otlp-http';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  counter,
  flushTelemetry,
  getConfig,
  getLogger,
  setupTelemetry,
  shutdownTelemetry,
  withTrace,
} from '../src/index.js';
import { registerOtelProviders } from '../src/otel.js';
import { _resetResilienceForTests, setExporterPolicy } from '../src/resilience.js';
import {
  type ExportResultLike,
  type ResilientExportable,
  wrapResilientExporter,
} from '../src/resilient-exporter.js';

let server: Server;
let url: string;
let status: number;
let paths: string[];

beforeEach(async () => {
  _resetResilienceForTests();
  status = 503;
  paths = [];
  server = createServer((req, res) => {
    paths.push(String(req.url));
    req.resume();
    req.on('end', () => {
      res.statusCode = status;
      res.end();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  url = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1/x`;
});

afterEach(async () => {
  _resetResilienceForTests();
  server.closeAllConnections();
  await new Promise((resolve) => server.close(resolve));
});

const exporters: Record<string, [create: (url: string) => object, batch: unknown]> = {
  logs: [(u) => new OTLPLogExporter({ url: u }), []],
  traces: [(u) => new OTLPTraceExporter({ url: u }), []],
  metrics: [
    (u) => new OTLPMetricExporter({ url: u }),
    { resource: { attributes: {} }, scopeMetrics: [] },
  ],
};

function exportOnce(exporter: ResilientExportable, batch: unknown): Promise<ExportResultLike> {
  return new Promise((resolve) => exporter.export(batch, resolve));
}

describe.each(Object.keys(exporters))('real OTLP %s exporter', (signal) => {
  it.each([0, 2])('sends one request per attempt with retries=%i', async (retries) => {
    setExporterPolicy(signal, { retries, backoffMs: 0, timeoutMs: 4000, failOpen: true });
    const [create, batch] = exporters[signal];
    const exporter = wrapResilientExporter(signal, create(url) as ResilientExportable);
    expect((await exportOnce(exporter, batch)).code).toBe(1);
    expect(paths).toHaveLength(retries + 1);
  });
});

describe('a policy timeout of 0', () => {
  it('still exports every signal', async () => {
    status = 200;
    const config = setupTelemetry({
      serviceName: 'zero-timeout',
      otelEnabled: true,
      tracingEnabled: true,
      metricsEnabled: true,
      otlpEndpoint: url.replace('/v1/x', ''),
      exporterLogsTimeoutMs: 0,
      exporterTracesTimeoutMs: 0,
      exporterMetricsTimeoutMs: 0,
    });
    try {
      await registerOtelProviders(getConfig() ?? config);
      withTrace('zero.timeout.span', () => {
        getLogger('zero').info({ event: 'zero.timeout.log' });
        counter('zero.timeout.total').add(1);
      });
      await flushTelemetry();
      expect(new Set(paths)).toEqual(new Set(['/v1/logs', '/v1/traces', '/v1/metrics']));
    } finally {
      await shutdownTelemetry();
    }
  });
});

describe('exporters without the upstream retry loop', () => {
  const custom = (fields: object) => {
    const exporter = {
      export: (_items: unknown, cb: (r: ExportResultLike) => void) => cb({ code: 0 }),
      shutdown: async () => {},
      ...fields,
    };
    wrapResilientExporter('logs', exporter);
    return exporter;
  };

  it('are left alone when any part of the shape is missing', () => {
    expect(custom({})).not.toHaveProperty('_delegate');
    for (const delegate of [{}, { _transport: {} }, { _transport: { _transport: {} } }]) {
      const before = structuredClone(delegate);
      expect(custom({ _delegate: delegate })).toHaveProperty('_delegate', before);
    }
  });
});
