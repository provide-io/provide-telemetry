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
 * so surfaced pre-existing untested edge cases (endpoint normalization,
 * provider-signal bookkeeping) that keep the measured score under the 95%
 * break threshold — latent debt, tracked separately from this change.
 */

/**
 * Optional OTEL SDK wiring — only activated when setupTelemetry({ otelEnabled: true }) is called.
 *
 * All imports are dynamic so this module adds zero bundle overhead when OTEL is unused.
 * Peer deps required:
 *   @opentelemetry/sdk-trace        — TracerProvider, span processors/exporters
 *   @opentelemetry/sdk-metrics      — MeterProvider, metric readers
 *   @opentelemetry/resources        — resourceFromAttributes
 *   @opentelemetry/exporter-trace-otlp-http   — OTLPTraceExporter
 *   @opentelemetry/exporter-metrics-otlp-http — OTLPMetricExporter
 *
 * Mirrors Python provide.telemetry _otel.py lazy-load approach.
 */

import type { TelemetryConfig } from './config.js';
import { validateOtlpEndpoint } from './endpoint.js';
import { buildOtelResource } from './otel-resource.js';
import { setupOtelLogProvider } from './otel-logs.js';
import { dynImportOtel } from './otel-dynimport.js';
import { installContextManager } from './otel-context-manager.js';
import { _isNodeLike } from './config.js';
import { getHealthSnapshot, setSetupError } from './health.js';
import { wrapResilientExporter } from './resilient-exporter.js';
import { prometheusReaderEnabled } from './config-prometheus.js';
import { recordPullStatusWithoutProvider, setupOtelMeterProvider } from './otel-metrics.js';
import { syncPrometheusListener } from './prom-setup.js';
import { beginTlsChecks, SEPARATOR, takeTlsProblems, tlsReady } from './otlp-tls.js';

// No default endpoint — when otlpEndpoint is unset, OTLP export is skipped
// entirely (safe no-export path per docs/internal/architecture.md).
import {
  type ShutdownableProvider,
  _areProvidersRegistered,
  _markProvidersRegistered,
  _setLogsProviderInstalled,
  _storeRegisteredProviders,
  type SignalName,
} from './runtime.js';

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
 * Register OTEL TracerProvider and MeterProvider using OTLP HTTP exporters,
 * plus the Prometheus pull reader and listener when the config asks for them.
 * Safe to call multiple times — subsequent calls are no-ops if already
 * registered, except that the Prometheus listener is brought in line with cfg.
 */
export async function registerOtelProviders(cfg: TelemetryConfig): Promise<void> {
  // Clearing the TLS problems leaves the ignored exporter entries, which
  // setupTelemetry() reported and which still describe this config.
  beginTlsChecks(
    () => getHealthSnapshot().setupError,
    () => setSetupError(cfg.metricsExporterWarnings.join(SEPARATOR) || null),
  );
  await registerProviders(cfg);
  // An unreadable OTLP TLS file kept that signal's exporter unbuilt; say which.
  const tlsProblems = takeTlsProblems(cfg.metricsExporterWarnings);
  if (tlsProblems !== null) setSetupError(tlsProblems);
  // After the providers, so the listener serves the reader just attached; on
  // every path, since a listener with nothing to serve still answers 503s.
  await syncPrometheusListener(cfg);
}

async function registerProviders(cfg: TelemetryConfig): Promise<void> {
  if (!cfg.otelEnabled) {
    recordPullStatusWithoutProvider(cfg);
    return;
  }
  if (_areProvidersRegistered()) return;

  const headers = cfg.otlpHeaders ?? {};
  const sharedEndpoint = normalizeEndpoint(cfg.otlpEndpoint);
  // Resolved the way setupOtelLogProvider resolves it, and deliberately without
  // the /v1/logs suffix: the logs URL is composed and validated in there, so a
  // second copy of it here would be duplicate work whose only consumers are two
  // truthiness checks. Composing it anyway made the suffix unobservable, which
  // is a mutation-report survivor and, worse, an invitation to edit one copy.
  const logsEndpoint = normalizeEndpoint(cfg.otlpLogsEndpoint) ?? sharedEndpoint;
  const tracesEndpoint =
    normalizeEndpoint(cfg.otlpTracesEndpoint) ??
    (sharedEndpoint ? appendSignalPath(sharedEndpoint, '/v1/traces') : undefined);
  const metricsEndpoint =
    normalizeEndpoint(cfg.otlpMetricsEndpoint) ??
    (sharedEndpoint ? appendSignalPath(sharedEndpoint, '/v1/metrics') : undefined);
  const hasAnyEndpoint =
    logsEndpoint !== undefined || tracesEndpoint !== undefined || metricsEndpoint !== undefined;
  if (!hasAnyEndpoint && !prometheusReaderEnabled(cfg)) {
    recordPullStatusWithoutProvider(cfg);
    // No OTLP endpoint configured for any signal — skip export entirely
    // (safe no-export path).
    // Do NOT mark providers as registered: no real providers exist, so
    // reconfigureTelemetry() should remain free to install them later
    // when an endpoint is provided.
    return;
  }
  const registered: ShutdownableProvider[] = [];
  // Parallel to `registered`: names the signal each provider drains, so the
  // facade's flush() can report them separately instead of as one aggregate.
  const signals: SignalName[] = [];

  // ── Context manager ──────────────────────────────────────────────────────────
  // Install AsyncLocalStorageContextManager so startActiveSpan propagates spans
  // through async boundaries in Node.js. Must happen before TracerProvider setup.
  //
  // Failure is reported through setSetupError rather than swallowed: a browser
  // build wanting no context manager and a Node process missing the peer
  // dependency are different situations, and only the first should be silent.
  // See otel-context-manager.ts. Export stays fail-open either way.
  await installContextManager({
    isNode: _isNodeLike,
    importHooks: () => dynImportOtel('@opentelemetry/context-async-hooks'),
    importApi: () => import('@opentelemetry/api'),
    // console.warn passed directly, not wrapped in an arrow: a wrapper is a
    // function this call site never invokes on the success path, so it shows up
    // as an uncovered function and fails the 100% threshold.
    warn: console.warn,
    setSetupError,
    readSetupError: () => getHealthSnapshot().setupError,
  });

  // ── Tracing ──────────────────────────────────────────────────────────────────
  if (cfg.tracingEnabled) {
    try {
      const sdkTrace = await dynImportOtel('@opentelemetry/sdk-trace');
      const otlpTrace = await dynImportOtel('@opentelemetry/exporter-trace-otlp-http');
      const res = await dynImportOtel('@opentelemetry/resources');
      const { trace } = await import('@opentelemetry/api');

      const {
        TracerProvider,
        BatchSpanProcessor,
        ParentBasedSampler,
        TraceIdRatioBasedSampler,
        AlwaysOffSampler,
      } = sdkTrace;
      const { OTLPTraceExporter } = otlpTrace;

      if (tracesEndpoint && (await tlsReady('traces'))) {
        validateOtlpEndpoint(tracesEndpoint);
        const traceHeaders = cfg.otlpTracesHeaders ?? headers;
        const rawTraceExporter = new OTLPTraceExporter({
          url: tracesEndpoint,
          headers: traceHeaders,
          // 0 means no policy timeout; the exporter rejects it, so use its default.
          timeoutMillis: cfg.exporterTracesTimeoutMs || undefined,
        });
        // Wrap so every batch export applies retry/timeout/circuit-breaker policy.
        const traceExporter = wrapResilientExporter('traces', rawTraceExporter);

        // SDK sampler is authoritative for live OTel spans (global tracer,
        // instrumentations, withTrace). withTrace probes the global tracer
        // provider and skips facade shouldSample once this is installed, so the
        // rate is applied here exactly once.
        const rate = Math.min(cfg.samplingTracesRate, cfg.traceSampleRate);
        const rootSampler = rate <= 0 ? new AlwaysOffSampler() : new TraceIdRatioBasedSampler(rate);
        const sampler = new ParentBasedSampler({ root: rootSampler });

        const provider = new TracerProvider({
          resource: buildOtelResource(res, cfg),
          // Options object, not a positional exporter: @opentelemetry/sdk-trace
          // 3.x takes `{ exporter }` here, as sdk-logs does. A positional
          // exporter leaves `options.exporter` undefined and no span is exported.
          spanProcessors: [new BatchSpanProcessor({ exporter: traceExporter })],
          sampler,
        });
        trace.setGlobalTracerProvider(provider);
        registered.push(provider as ShutdownableProvider);
        signals.push('traces');
      }
    } catch (err) {
      console.warn('[provide/telemetry] OTEL trace setup failed (missing peer deps?):', err);
    }
  }

  // ── Metrics ──────────────────────────────────────────────────────────────────
  // OTLP push and/or the Prometheus pull reader; see otel-metrics.ts.
  const meterProvider = await setupOtelMeterProvider(cfg, metricsEndpoint, headers);
  if (meterProvider !== undefined) {
    registered.push(meterProvider);
    signals.push('metrics');
  }

  // ── Logs ─────────────────────────────────────────────────────────────────────
  // PROVIDE_LOG_OTLP_ENABLED gates the logs OTLP provider independently of
  // the trace/metrics flags. When disabled, no OTLP log handler is attached
  // even if the endpoint is configured — useful to escape shutdown hangs
  // against unreachable collectors without unsetting OTEL_EXPORTER_OTLP_ENDPOINT.
  if (logsEndpoint && cfg.otlpLogsEnabled && (await tlsReady('logs'))) {
    try {
      registered.push(await setupOtelLogProvider(cfg));
      signals.push('logs');
      _setLogsProviderInstalled(true);
    } catch (err) {
      console.warn('[provide/telemetry] OTEL logs setup failed (missing peer deps?):', err);
    }
  }

  _storeRegisteredProviders(registered, signals);
  if (registered.length > 0) {
    _markProvidersRegistered();
  }
}
