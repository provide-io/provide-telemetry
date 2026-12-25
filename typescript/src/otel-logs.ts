// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/*
 * Peer-dep loading note: all @opentelemetry/* imports below go through
 * dynImportOtel() (src/otel-dynimport.ts) rather than a literal
 * `import('pkg')`. That keeps every OTel peer dep tree-shakeable for
 * bundler users who set otelEnabled:false, AND stops bundlers (esbuild,
 * webpack, rollup) from statically resolving the specifier and failing the
 * build when a consumer hasn't installed the optional peer dep.
 *
 * Mutation-testing note (mirrored in typescript/stryker.config.mjs): this
 * file is still excluded from Stryker's `mutate` array. Routing through
 * dynImportOtel() fixed the old V8-coverage-tracing blind spot, but doing
 * so surfaced pre-existing untested edge cases (attribute truncation
 * boundaries, resilient-exporter signal wiring) that keep the measured
 * score under the 95% break threshold — latent debt, tracked separately
 * from this change.
 */

/**
 * Optional OTEL SDK log wiring — activated when registerOtelProviders() runs.
 *
 * Peer deps required:
 *   @opentelemetry/sdk-logs                  — LoggerProvider, BatchLogRecordProcessor
 *   @opentelemetry/exporter-logs-otlp-http   — OTLPLogExporter
 *
 * The logs API itself (the `logs` global, SeverityNumber) is part of
 * @opentelemetry/api from 1.10 — a hard dependency of this package — so it is
 * imported statically. The separate @opentelemetry/api-logs package it used to
 * live in has no release compatible with the 3.x SDK.
 *
 * Mirrors Python provide.telemetry.logger.core OTLPLogExporter wiring.
 */

import { logs } from '@opentelemetry/api';
import { LogSeverity, parseLevel } from './levels.js';
// Type-only import: erased at compile time, so it adds no runtime edge back to
// logger.ts (which imports emitLogRecord from here).
import type { Callsite } from './logger.js';
import type { TelemetryConfig } from './config.js';
import { getConfig } from './config.js';
import { validateOtlpEndpoint } from './endpoint.js';
import { hardenRecord } from './harden.js';
import { _exportFailuresField, _incrementHealth } from './health.js';
import { pipelineStage } from './pipeline-stages.js';
import { buildOtelResource } from './otel-resource.js';
import { dynImportOtel } from './otel-dynimport.js';
import { wrapResilientExporter } from './resilient-exporter.js';
import type { ShutdownableProvider } from './runtime.js';

/** Pino level number → OTel SeverityNumber (from @opentelemetry/api). */
// Keyed by canonical severity rank now that the record carries a name. The
// OTLP severity_text for CRITICAL stays "FATAL": that is OpenTelemetry's own
// name for severity number 21, and it is what the Rust port already sends.
const SEVERITY_MAP: Record<LogSeverity, number> = {
  [LogSeverity.Trace]: 1,
  [LogSeverity.Debug]: 5,
  [LogSeverity.Info]: 9,
  [LogSeverity.Warn]: 13,
  [LogSeverity.Error]: 17,
  [LogSeverity.Critical]: 21,
};
const SEVERITY_TEXT: Record<LogSeverity, string> = {
  [LogSeverity.Trace]: 'TRACE',
  [LogSeverity.Debug]: 'DEBUG',
  [LogSeverity.Info]: 'INFO',
  [LogSeverity.Warn]: 'WARN',
  [LogSeverity.Error]: 'ERROR',
  [LogSeverity.Critical]: 'FATAL',
};

/** Internal singleton — set by setupOtelLogProvider, read by emitLogRecord. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
let _loggerProvider: any = null;
// eslint-disable-next-line @typescript-eslint/no-explicit-any
let _otelLogger: any = null;

function normalizeEndpoint(endpoint: string | undefined): string | undefined {
  const trimmed = endpoint?.trim();
  return trimmed ? trimmed : undefined;
}

function appendSignalPath(endpoint: string, signalPath: string): string {
  // A loop, not /\/+$/: that regex backtracks quadratically on a long run of
  // slashes that is not at the end.
  let end = endpoint.length;
  while (endpoint.endsWith('/', end)) end--;
  return `${endpoint.slice(0, end)}${signalPath}`;
}

/**
 * Construct an OTLPLogExporter + LoggerProvider and register it globally.
 * Returns a ShutdownableProvider so the caller can flush/shutdown it.
 * Throws if any peer dep is missing (caught by the caller in otel.ts).
 */
export async function setupOtelLogProvider(cfg: TelemetryConfig): Promise<ShutdownableProvider> {
  const headers = cfg.otlpHeaders ?? {};
  const endpoint = normalizeEndpoint(cfg.otlpLogsEndpoint) ?? normalizeEndpoint(cfg.otlpEndpoint);
  if (!endpoint) {
    throw new Error('setupOtelLogProvider called without an OTLP log endpoint configured');
  }

  const sdkLogs = await dynImportOtel('@opentelemetry/sdk-logs');
  const otlpLogs = await dynImportOtel('@opentelemetry/exporter-logs-otlp-http');
  const res = await dynImportOtel('@opentelemetry/resources');

  const { LoggerProvider, BatchLogRecordProcessor } = sdkLogs;
  const { OTLPLogExporter } = otlpLogs;

  const logsEndpoint =
    normalizeEndpoint(cfg.otlpLogsEndpoint) ?? appendSignalPath(endpoint, '/v1/logs');
  validateOtlpEndpoint(logsEndpoint);
  const logsHeaders = cfg.otlpLogsHeaders ?? headers;
  const rawLogExporter = new OTLPLogExporter({
    url: logsEndpoint,
    headers: logsHeaders,
    // Fall back to 10s when the caller supplies a TelemetryConfig without the
    // field set (e.g. tests constructing partial configs). Production callers
    // always receive the DEFAULTS-merged config from setupTelemetry(). 0 means
    // no policy timeout; the exporter rejects it, so it falls back as well.
    timeoutMillis: cfg.exporterLogsTimeoutMs || 10000,
  });
  // Wrap so every batch export applies retry/timeout/circuit-breaker policy.
  const logExporter = wrapResilientExporter('logs', rawLogExporter);
  // Options object, not a positional exporter: @opentelemetry/sdk-logs takes
  // `{ exporter }` here. Passing it positionally leaves `options.exporter`
  // undefined, and the processor then discards every record in silence — no
  // throw, no warning, and `providers.logs` still reports installed. That is
  // exactly how OTLP log export was dead while every other check stayed green.
  const processor = new BatchLogRecordProcessor({ exporter: logExporter });
  const provider = new LoggerProvider({
    resource: buildOtelResource(res, cfg),
    processors: [processor],
  });

  logs.setGlobalLoggerProvider(provider);
  _loggerProvider = provider;
  _otelLogger = logs.getLogger('@provide-io/telemetry');

  return provider as ShutdownableProvider;
}

/**
 * Emit a pino log record to the OTel LoggerProvider.
 * Called from makeWriteHook() on every log line after enrichment and sanitization.
 * No-op when no provider is registered (graceful degradation).
 *
 * `callsite` is supplied by the write hook when logCodeAttributes is on, and is
 * what the `code.*` attributes are built from — deliberately not the record's
 * own filename/lineno fields, which only exist when logIncludeCaller is on.
 */
export function emitLogRecord(o: Record<string, unknown>, callsite?: Callsite): void {
  if (!_otelLogger) return;
  pipelineStage('backend');

  const severity = parseLevel(String(o['level'] ?? ''));
  const body = String(o['message'] ?? o['event'] ?? '');
  // No fallback: parseLevel only ever yields a LogSeverity, and both tables
  // are typed Record<LogSeverity, …> so the compiler requires every rung.
  const severityNumber = SEVERITY_MAP[severity];
  const severityText = SEVERITY_TEXT[severity];

  // Build attributes: everything except the pino-internal fields already
  // represented by body / severity / timestamp.
  const SKIP = new Set(['message', 'level', 'time', 'v']);
  const attributes: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(o)) {
    if (!SKIP.has(k) && v !== undefined) attributes[k] = v;
  }

  // — Security: recursive hardening —
  // Truncation and the attribute-count cap used to be applied here as two
  // top-level-only passes, so a nested object went to the exporter unbounded
  // and a cyclic one reached its serializer. hardenRecord applies the same
  // caps at every level, and collapses cycles and non-JSON composites.
  const cfg = getConfig();
  hardenRecord(attributes, {
    maxValueLength: cfg.securityMaxAttrValueLength,
    maxAttrCount: cfg.securityMaxAttrCount,
    maxDepth: cfg.piiMaxDepth,
  });

  // — Code attributes: publish the callsite under OTel semantic conventions —
  // code.file.path / code.line.number / code.function.name are the current
  // spellings; code.function.name is omitted when the frame resolved no name.
  if (cfg.logCodeAttributes && callsite) {
    attributes['code.file.path'] = callsite.path;
    attributes['code.line.number'] = callsite.lineno;
    if (callsite.functionName) {
      attributes['code.function.name'] = callsite.functionName;
    }
  }

  // Delivery is best-effort: a logger that throws degrades telemetry, it does
  // not fault the application's log call, and the health stage after it must
  // still run. The failure is counted where the C# and Go bridges count it.
  try {
    _otelLogger.emit({
      body,
      severityNumber,
      severityText,
      attributes,
      timestamp: typeof o['time'] === 'number' ? o['time'] : Date.now(),
    });
  } catch {
    _incrementHealth(_exportFailuresField('logs'));
  }
}

/** Exposed for tests and resetTelemetryState(). */
export function _resetOtelLogProviderForTests(): void {
  _loggerProvider = null;
  _otelLogger = null;
}

/** Exposed for integration tests to inspect state. */
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export function _getOtelLogProvider(): any {
  return _loggerProvider;
}
