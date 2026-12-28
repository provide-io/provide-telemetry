// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/**
 * TelemetryConfig — mirrors Python provide.telemetry TelemetryConfig.
 *
 * Env vars (same names as Python package):
 *   PROVIDE_TELEMETRY_SERVICE_NAME, PROVIDE_TELEMETRY_ENV (fallback: PROVIDE_ENV),
 *   PROVIDE_TELEMETRY_VERSION (fallback: PROVIDE_VERSION),
 *   PROVIDE_LOG_LEVEL, PROVIDE_LOG_FORMAT, PROVIDE_TRACE_ENABLED,
 *   PROVIDE_TELEMETRY_STRICT_SCHEMA,
 *   OTEL_EXPORTER_OTLP_ENDPOINT, OTEL_EXPORTER_OTLP_HEADERS
 */

import { setSamplingPolicy } from './sampling.js';
import { setQueuePolicy } from './backpressure.js';
import { MAX_EXPORT_ATTEMPTS, setExporterPolicy } from './resilience.js';
import { ConfigurationError } from './exceptions.js';
import { loadConsentFromEnv } from './consent.js';
import { setSetupError } from './health.js';
import { awaitPropagationInit, isFallbackMode, isPropagationInitDone } from './propagation.js';
import { _setActiveConfig } from './runtime.js';
import { configFromEnv } from './config-env.js';
import {
  DEFAULT_HOST,
  DEFAULT_PATH,
  DEFAULT_PORT,
  DEFAULT_TRANSLATION,
  EXPORTER_OTLP,
  reportExporterWarnings,
  validatePrometheusSettings,
} from './config-prometheus.js';
export { configFromEnv } from './config-env.js';
export { parseOtlpHeaders, redactConfig } from './config-redact.js';
export interface TelemetryConfig {
  /** Service name injected into every log record. */
  serviceName: string;
  /** Deployment environment (e.g. "development", "production"). */
  environment: string;
  /** Application version injected into every log record. */
  version: string;
  /** Pino log level: trace | debug | info | warn | error. */
  logLevel: string;
  /** Output format: "json" (default), "pretty", or "console" (alias for pretty). */
  logFormat: 'json' | 'pretty' | 'console';
  /** When true, registerOtelProviders() will install OTEL SDK providers. setupTelemetry() stores this flag but does not register providers itself. */
  otelEnabled: boolean;
  /** Enable tracing decorators/instrumentation and trace-provider setup. */
  tracingEnabled: boolean;
  /** OTLP export endpoint (e.g. "http://localhost:4318"). */
  otlpEndpoint?: string;
  /** OTLP headers as key=value pairs. */
  otlpHeaders?: Record<string, string>;
  /** Per-signal OTLP endpoints (override shared otlpEndpoint). */
  otlpLogsEndpoint?: string;
  otlpTracesEndpoint?: string;
  otlpMetricsEndpoint?: string;
  /** Kill switch for OTLP log export, independent of trace/metrics flags. Env: `PROVIDE_LOG_OTLP_ENABLED`. */
  otlpLogsEnabled: boolean;
  /** Per-signal OTLP headers (override shared otlpHeaders). */
  otlpLogsHeaders?: Record<string, string>;
  otlpTracesHeaders?: Record<string, string>;
  otlpMetricsHeaders?: Record<string, string>;
  /** Fields whose values are replaced with "[REDACTED]". */
  sanitizeFields: string[];
  /** Push every log object into window.__pinoLogs (browser only). */
  captureToWindow: boolean;
  /**
   * Emit rendered records through console.debug/log/warn/error.
   *
   * Default **true**, in both `defaultConfig` and the environment path. The
   * doc here said false while the code said true, which is the wrong half to
   * believe: this is the switch that decides whether anything is printed at
   * all, in Node as well as in a browser. Set it false to route records only
   * through OTLP export, or through `captureToWindow` + `window.__pinoLogs`.
   */
  consoleOutput: boolean;
  /** Master schema strictness switch. */
  strictSchema: boolean;
  /** Enforce strict event-name validation even when strictSchema is false. */
  strictEventName: boolean;
  /**
   * Fail config parsing on a value that would otherwise be warned about and
   * ignored. Today that is OTEL_METRICS_EXPORTER only; it applies when the
   * environment is parsed. Env: `PROVIDE_TELEMETRY_STRICT_CONFIG`.
   */
  strictConfig: boolean;
  /** Keys required on every log record. */
  requiredLogKeys: string[];

  /** Include timestamp in log output. */
  logIncludeTimestamp: boolean;
  /** Add filename / lineno fields to each log record. */
  logIncludeCaller: boolean;
  /** Enable PII/secret sanitization in logs. */
  logSanitize: boolean;
  /**
   * Attach code.file.path / code.line.number / code.function.name attributes to
   * exported log records. Independent of logIncludeCaller.
   */
  logCodeAttributes: boolean;
  /** Per-module log level overrides (e.g. {"provide.server": "DEBUG"}). */
  logModuleLevels: Record<string, string>;
  /** Named ANSI color for pretty-rendered attribute keys. Empty string disables key color. */
  logPrettyKeyColor: string;
  /** Named ANSI color for pretty-rendered attribute values. Empty string disables value color. */
  logPrettyValueColor: string;
  /** Optional allow-list of pretty-rendered key=value fields. Empty means render all. */
  logPrettyFields: string[];

  /** Trace sampling rate (0.0–1.0). */
  traceSampleRate: number;

  /** Enable metrics collection. */
  metricsEnabled: boolean;
  /** Metric exporters: otlp and/or prometheus; empty means none. Env: `OTEL_METRICS_EXPORTER`. */
  metricsExporters: string[];
  /**
   * What OTEL_METRICS_EXPORTER asked for that was ignored, one message each;
   * setupTelemetry() logs them and reports them as setupError.
   */
  metricsExporterWarnings: string[];
  /** Also export the health metrics over OTLP (parsed; not yet acted on). Env: `PROVIDE_METRICS_HEALTH_OTLP`. */
  metricsHealthOtlp: boolean;
  /** Start the Tier 3 listener: 'false', 'true' or 'auto'. Env: `PROVIDE_METRICS_PROMETHEUS_LISTEN`. */
  prometheusListen: string;
  /** Tier 3 bind host. Env: `OTEL_EXPORTER_PROMETHEUS_HOST`. */
  prometheusHost: string;
  /** Tier 3 bind port; 0 picks a free one. Env: `OTEL_EXPORTER_PROMETHEUS_PORT`. */
  prometheusPort: number;
  /** Tier 3 path. Env: `PROVIDE_METRICS_PROMETHEUS_PATH`. */
  prometheusPath: string;
  /** Metric and label name translation strategy. Env: `PROVIDE_METRICS_PROMETHEUS_TRANSLATION`. */
  prometheusTranslation: string;
  /** Add otel_scope_name / otel_scope_version labels. Env: `PROVIDE_METRICS_PROMETHEUS_SCOPE_LABELS`. */
  prometheusScopeLabels: boolean;
  /** Emit the target_info series. Env: `PROVIDE_METRICS_PROMETHEUS_TARGET_INFO`. */
  prometheusTargetInfo: boolean;
  /** Serve the process_* and nodejs_* series too; needs prom-client. Env: `PROVIDE_METRICS_PROMETHEUS_RUNTIME`. */
  prometheusRuntime: boolean;
  /** Prometheus web config file securing the listener; '' means plain HTTP. Env: `PROVIDE_METRICS_PROMETHEUS_WEB_CONFIG`. */
  prometheusWebConfig: string;

  /** Probabilistic sampling rate for logs (0.0–1.0). */
  samplingLogsRate: number;
  samplingLogsFollowTrace?: boolean;
  /** Probabilistic sampling rate for traces (0.0–1.0). */
  samplingTracesRate: number;
  /** Probabilistic sampling rate for metrics (0.0–1.0). */
  samplingMetricsRate: number;

  /** Max queue size for log export (0 = unbounded). */
  backpressureLogsMaxsize: number;
  /** Max queue size for trace export (0 = unbounded). */
  backpressureTracesMaxsize: number;
  /** Max queue size for metric export (0 = unbounded). */
  backpressureMetricsMaxsize: number;

  /** Max retries for log export. */
  exporterLogsRetries: number;
  /** Backoff between log export retries (ms). */
  exporterLogsBackoffMs: number;
  /** Timeout for log export (ms). */
  exporterLogsTimeoutMs: number;
  /** Per-provider deadline for shutdownTelemetry's flush+shutdown sequence (ms). Env: `PROVIDE_EXPORTER_LOGS_SHUTDOWN_TIMEOUT_SECONDS`. */
  exporterLogsShutdownTimeoutMs: number;
  /** If true, drop telemetry on export failure instead of crashing. */
  exporterLogsFailOpen: boolean;
  /** Max retries for trace export. */
  exporterTracesRetries: number;
  /** Backoff between trace export retries (ms). */
  exporterTracesBackoffMs: number;
  /** Timeout for trace export (ms). */
  exporterTracesTimeoutMs: number;
  /** If true, drop telemetry on export failure instead of crashing. */
  exporterTracesFailOpen: boolean;
  /** Max retries for metric export. */
  exporterMetricsRetries: number;
  /** Backoff between metric export retries (ms). */
  exporterMetricsBackoffMs: number;
  /** Timeout for metric export (ms). */
  exporterMetricsTimeoutMs: number;
  /** If true, drop telemetry on export failure instead of crashing. */
  exporterMetricsFailOpen: boolean;

  /** Enable RED (Rate/Error/Duration) metrics. */
  sloEnableRedMetrics: boolean;
  /** Enable USE (Utilization/Saturation/Errors) metrics. */
  sloEnableUseMetrics: boolean;

  /** Maximum recursion depth for PII sanitization of nested objects. */
  piiMaxDepth: number;

  /** Max length for any single attribute value. */
  securityMaxAttrValueLength: number;
  /** Max number of attributes on a single span/log/metric point. */
  securityMaxAttrCount: number;
}

/**
 * Hot-reloadable logging subset of `RuntimeOverrides.logging`. Mirrors
 * Python `LoggingConfig` field coverage (level, format, include-timestamp,
 * include-caller, sanitize, code-attributes, module-levels). OTLP endpoint
 * and headers are intentionally excluded — they require a cold reconfigure.
 */
export interface LoggingOverrides {
  logLevel?: string;
  logFormat?: 'json' | 'pretty' | 'console';
  logIncludeTimestamp?: boolean;
  logIncludeCaller?: boolean;
  logSanitize?: boolean;
  logCodeAttributes?: boolean;
  logModuleLevels?: Record<string, string>;
  logPrettyKeyColor?: string;
  logPrettyValueColor?: string;
  logPrettyFields?: string[];
}

/**
 * Hot-reloadable config subset. Only fields that can be changed at runtime
 * without restarting providers. All fields are optional.
 */
export interface RuntimeOverrides {
  samplingLogsRate?: number;
  samplingLogsFollowTrace?: boolean;
  samplingTracesRate?: number;
  samplingMetricsRate?: number;

  backpressureLogsMaxsize?: number;
  backpressureTracesMaxsize?: number;
  backpressureMetricsMaxsize?: number;

  exporterLogsRetries?: number;
  exporterLogsBackoffMs?: number;
  exporterLogsTimeoutMs?: number;
  exporterLogsFailOpen?: boolean;
  exporterTracesRetries?: number;
  exporterTracesBackoffMs?: number;
  exporterTracesTimeoutMs?: number;
  exporterTracesFailOpen?: boolean;
  exporterMetricsRetries?: number;
  exporterMetricsBackoffMs?: number;
  exporterMetricsTimeoutMs?: number;
  exporterMetricsFailOpen?: boolean;

  securityMaxAttrValueLength?: number;
  securityMaxAttrCount?: number;

  sloEnableRedMetrics?: boolean;
  sloEnableUseMetrics?: boolean;

  piiMaxDepth?: number;

  strictSchema?: boolean;
  strictEventName?: boolean;

  /** Hot-reloadable logging subset. Mirrors Python `RuntimeOverrides.logging`. */
  logging?: LoggingOverrides;
}

export const DEFAULTS: TelemetryConfig = {
  serviceName: 'provide-service',
  environment: 'dev',
  version: '0.0.0',
  logLevel: 'info',
  logFormat: 'console',
  otelEnabled: true,
  otlpLogsEnabled: true,
  sanitizeFields: [],
  captureToWindow: true,
  consoleOutput: true,
  strictSchema: false,
  strictEventName: false,
  strictConfig: false,
  requiredLogKeys: [],
  logIncludeTimestamp: true,
  logIncludeCaller: true,
  logSanitize: true,
  logCodeAttributes: false,
  logModuleLevels: {},
  logPrettyKeyColor: 'dim',
  logPrettyValueColor: '',
  logPrettyFields: [],
  traceSampleRate: 1.0,
  tracingEnabled: true,
  metricsEnabled: true,
  metricsExporters: [EXPORTER_OTLP],
  metricsExporterWarnings: [],
  metricsHealthOtlp: false,
  prometheusListen: 'false',
  prometheusHost: DEFAULT_HOST,
  prometheusPort: DEFAULT_PORT,
  prometheusPath: DEFAULT_PATH,
  prometheusTranslation: DEFAULT_TRANSLATION,
  prometheusScopeLabels: false,
  prometheusTargetInfo: true,
  prometheusRuntime: false,
  prometheusWebConfig: '',
  samplingLogsRate: 1.0,
  samplingLogsFollowTrace: false,
  samplingTracesRate: 1.0,
  samplingMetricsRate: 1.0,
  backpressureLogsMaxsize: 0,
  backpressureTracesMaxsize: 0,
  backpressureMetricsMaxsize: 0,
  exporterLogsRetries: 0,
  exporterLogsBackoffMs: 0,
  exporterLogsTimeoutMs: 10000,
  exporterLogsShutdownTimeoutMs: 5000,
  exporterLogsFailOpen: true,
  exporterTracesRetries: 0,
  exporterTracesBackoffMs: 0,
  exporterTracesTimeoutMs: 10000,
  exporterTracesFailOpen: true,
  exporterMetricsRetries: 0,
  exporterMetricsBackoffMs: 0,
  exporterMetricsTimeoutMs: 10000,
  exporterMetricsFailOpen: true,
  sloEnableRedMetrics: false,
  sloEnableUseMetrics: false,
  piiMaxDepth: 8,
  securityMaxAttrValueLength: 1024,
  securityMaxAttrCount: 64,
};

let _config: TelemetryConfig = { ...DEFAULTS, metricsExporters: [...DEFAULTS.metricsExporters] };

/** Incremented on every setupTelemetry() call so getRootLogger() knows to rebuild. */
let _configVersion = 0;

/** Return the current config version (used by logger to detect stale root). */
export function _getConfigVersion(): number {
  return _configVersion;
}

/** Return the active TelemetryConfig. */
export function getConfig(): TelemetryConfig {
  return _config;
}

/**
 * Apply parsed config fields to the runtime policy engines (sampling, backpressure, resilience).
 * Mirrors Python provide.telemetry.runtime.apply_runtime_config.
 */
export function applyConfigPolicies(cfg: TelemetryConfig): void {
  // Sampling
  setSamplingPolicy('logs', {
    defaultRate: cfg.samplingLogsRate,
    followTrace: cfg.samplingLogsFollowTrace,
  });
  setSamplingPolicy('traces', {
    defaultRate: Math.min(cfg.samplingTracesRate, cfg.traceSampleRate),
  });
  setSamplingPolicy('metrics', { defaultRate: cfg.samplingMetricsRate });

  // Backpressure
  setQueuePolicy({
    maxLogs: cfg.backpressureLogsMaxsize,
    maxTraces: cfg.backpressureTracesMaxsize,
    maxMetrics: cfg.backpressureMetricsMaxsize,
  });

  // Exporter resilience (per-signal)
  setExporterPolicy('logs', {
    retries: cfg.exporterLogsRetries,
    backoffMs: cfg.exporterLogsBackoffMs,
    timeoutMs: cfg.exporterLogsTimeoutMs,
    failOpen: cfg.exporterLogsFailOpen,
  });
  setExporterPolicy('traces', {
    retries: cfg.exporterTracesRetries,
    backoffMs: cfg.exporterTracesBackoffMs,
    timeoutMs: cfg.exporterTracesTimeoutMs,
    failOpen: cfg.exporterTracesFailOpen,
  });
  setExporterPolicy('metrics', {
    retries: cfg.exporterMetricsRetries,
    backoffMs: cfg.exporterMetricsBackoffMs,
    timeoutMs: cfg.exporterMetricsTimeoutMs,
    failOpen: cfg.exporterMetricsFailOpen,
  });
}

const _FALLBACK_MESSAGE =
  'AsyncLocalStorage unavailable in a Node.js environment — concurrent requests would share propagation context. Check that node:async_hooks is not excluded from your bundler config.';

// Exported for otel.ts's context-manager installer so there is one runtime
// predicate rather than two. Internal: not re-exported from index.ts.
export function _isNodeLike(): boolean {
  // Only the host-presence half is suppressed, and only for
  // ConditionalExpression: `process` is defined and `process.versions` is a
  // real object in every environment this suite runs in (only `.node` is ever
  // stubbed away, in config.mutants.test.ts), so forcing these lines true or
  // false is unobservable. StringLiteral on `'undefined'` is the same class:
  // `typeof process` is `'object'` here, so it compares unequal to any
  // replacement string and the check stays true. The literal sits on its own
  // line so the suppression cannot reach the `'object'` and `'string'`
  // literals below, which stay live — they and the `.node` check all change
  // what _isNodeLike reports, and config.mutants2.test.ts asserts both
  // directions.
  // Stryker disable next-line ConditionalExpression, StringLiteral
  const processDefined = typeof process !== 'undefined';
  // Stryker disable next-line ConditionalExpression
  const hasProcess = processDefined && typeof process.versions === 'object';
  return hasProcess && typeof (process.versions as Record<string, unknown>).node === 'string';
}

function _applySetupBody(overrides?: Partial<TelemetryConfig>): void {
  // Validate the candidate before publishing it. Assigning `_config` first left
  // `getConfig()` returning the rejected values after setupTelemetry threw, so a
  // caller that caught the error kept emitting under a config it had been told
  // was invalid.
  const candidate = { ...configFromEnv(), ...overrides };
  // An exporter list given in code replaces the environment's, so the
  // environment's complaints about it no longer apply.
  if (
    overrides?.metricsExporters !== undefined &&
    overrides.metricsExporterWarnings === undefined
  ) {
    candidate.metricsExporterWarnings = [];
  }
  _validateConfig(candidate);
  _config = candidate;
  _configVersion++;
  _setActiveConfig(_config);
  reportExporterWarnings(_config.metricsExporterWarnings);
  // Consent comes from the environment at setup time, like every other SDK:
  // PROVIDE_CONSENT_LEVEL=NONE must silence a process that calls setup, and
  // an unset variable leaves a programmatic setConsentLevel() alone.
  loadConsentFromEnv();
  try {
    applyConfigPolicies(_config);
  } catch (err: unknown) {
    const message = err instanceof Error ? err.message : String(err);
    setSetupError(message);
    console.warn(`setupTelemetry: applyConfigPolicies failed: ${message}`);
  }
}

/**
 * Configure telemetry. Merges explicit values over env-derived defaults.
 * Best-effort ALS check: defers a warning when init is still racing.
 * Prefer `setupTelemetryAsync` from ESM entry points that need a hard
 * "safe or throws" guarantee.
 */
export function setupTelemetry(overrides?: Partial<TelemetryConfig>): void {
  const isNode = _isNodeLike();
  if (isNode && isFallbackMode()) {
    if (isPropagationInitDone()) {
      // Init has settled and ALS is genuinely unavailable — fail loud as before.
      throw new ConfigurationError(_FALLBACK_MESSAGE);
    }
    // Init still racing (typical of tsx/ESM Node where propagation.ts loads
    // node:async_hooks via fire-and-forget `await import`). Defer the check
    // to after init resolves; record + warn instead of throwing because the
    // call site has already returned by the time we know the verdict.
    void awaitPropagationInit().then(() => {
      if (isFallbackMode()) {
        setSetupError(_FALLBACK_MESSAGE);
        console.warn(`[provide-telemetry] ${_FALLBACK_MESSAGE}`);
      }
    });
  }
  _applySetupBody(overrides);
}

/**
 * Async variant of `setupTelemetry` that awaits AsyncLocalStorage init
 * before returning. Use this from ESM entry points (e.g. servers starting
 * at module scope) so you get an "either safe or throws" contract rather
 * than the best-effort deferred warning of the sync variant. Throws
 * `ConfigurationError` when ALS is genuinely unavailable on a Node runtime.
 */
export async function setupTelemetryAsync(overrides?: Partial<TelemetryConfig>): Promise<void> {
  _applySetupBody(overrides);
  if (!_isNodeLike()) return;
  await awaitPropagationInit();
  if (isFallbackMode()) {
    setSetupError(_FALLBACK_MESSAGE);
    throw new ConfigurationError(_FALLBACK_MESSAGE);
  }
}

/** Validate config values — reject out-of-range instead of silently clamping (fail-fast contract). */
function _validateConfig(cfg: TelemetryConfig): void {
  const requireRate = (name: string, v: number): void => {
    if (!Number.isFinite(v) || v < 0 || v > 1) {
      throw new ConfigurationError(`${name} must be in [0, 1], got ${String(v)}`);
    }
  };
  const requireNonNegInt = (name: string, v: number): void => {
    if (!Number.isInteger(v) || v < 0) {
      throw new ConfigurationError(`${name} must be a non-negative integer, got ${String(v)}`);
    }
  };
  requireRate('samplingLogsRate', cfg.samplingLogsRate);
  requireRate('samplingTracesRate', cfg.samplingTracesRate);
  requireRate('samplingMetricsRate', cfg.samplingMetricsRate);
  requireRate('traceSampleRate', cfg.traceSampleRate);
  requireNonNegInt('backpressureLogsMaxsize', cfg.backpressureLogsMaxsize);
  requireNonNegInt('backpressureTracesMaxsize', cfg.backpressureTracesMaxsize);
  requireNonNegInt('backpressureMetricsMaxsize', cfg.backpressureMetricsMaxsize);
  // Retries get a ceiling as well as a floor: runWithResilience builds a
  // retries+1 index array per export call, so an unbounded value costs memory
  // on every healthy export, not only on a failing one.
  const requireRetries = (name: string, v: number): void => {
    requireNonNegInt(name, v);
    if (v > MAX_EXPORT_ATTEMPTS - 1) {
      throw new ConfigurationError(
        `${name} must be at most ${String(MAX_EXPORT_ATTEMPTS - 1)}, got ${String(v)}`,
      );
    }
  };
  requireRetries('exporterLogsRetries', cfg.exporterLogsRetries);
  requireRetries('exporterTracesRetries', cfg.exporterTracesRetries);
  requireRetries('exporterMetricsRetries', cfg.exporterMetricsRetries);
  requireNonNegInt('securityMaxAttrValueLength', cfg.securityMaxAttrValueLength);
  requireNonNegInt('securityMaxAttrCount', cfg.securityMaxAttrCount);
  requireNonNegInt('piiMaxDepth', cfg.piiMaxDepth);
  validatePrometheusSettings(cfg);
}

/** Reset to defaults (used in tests). */
export function _resetConfig(): void {
  _config = { ...DEFAULTS, metricsExporters: [...DEFAULTS.metricsExporters] };
  _configVersion = 0;
}

/** Package version — mirrors Python __version__. */
export const version = '0.13.0';
export const __version__ = version;
