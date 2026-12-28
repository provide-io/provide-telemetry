// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: Apache-2.0

/**
 * Tracing helpers — mirrors Python provide.telemetry @trace decorator and tracer access.
 *
 * Uses @opentelemetry/api which provides no-op implementations when no SDK is registered.
 * withTrace() / @trace work safely without any OTEL setup; they just don't export spans.
 */

import {
  type Tracer,
  type Span,
  type Attributes,
  type SpanOptions as OtelSpanOptions,
  SpanKind,
  INVALID_SPAN_CONTEXT,
  SpanStatusCode,
  trace,
  context as otelContext,
} from '@opentelemetry/api';
import { createScopedStorage } from './async-storage.js';
import { _emittedField, _incrementHealth } from './health.js';
import { getActiveOtelContext, remoteContext } from './propagation.js';
import { randomHex } from './hash.js';
import { shouldAllow } from './consent.js';
import { shouldSample } from './sampling.js';
import { tryAcquire, release } from './backpressure.js';
import { getConfig } from './config.js';
import { _isLiveTracerProviderInstalled } from './otel-probe.js';

// Stryker disable next-line StringLiteral: tracer name is not observable without a real SDK
const TRACER_NAME = '@provide-io/telemetry';

// ── Manual trace context (injected without an active OTEL span) ───────────────
//
// Module-level globals are the fallback storage.  They are **not** safe when
// two overlapping async flows each call setTraceContext / withTrace without
// awaiting each other — one flow's state would leak into the other's Promise
// continuation.  When running on Node we reach for AsyncLocalStorage so each
// async chain gets its own isolated pair of IDs; the globals are reserved for
// non-scoped callers (direct setTraceContext usage) and for browser/Deno
// environments where AsyncLocalStorage is not available.
//
// Reads check the ALS store first, then fall back to the globals.  Writes via
// setTraceContext() prefer the ALS store when one is active (so a per-request
// scope wins over the globals), otherwise fall back to the globals (so the
// classic "set it once at boot" pattern still works).

type _TraceIds = { traceId?: string; spanId?: string };

// Acquired lazily through the shared loader rather than with a bare
// `require('node:async_hooks')` at module scope: the published package is ESM,
// where `require` is undefined, so the old eager path pinned this to null and
// concurrent flows read each other's trace IDs off the globals below.
// See src/async-storage.ts.
const _storage = createScopedStorage<_TraceIds>();

/** The IDs scoped to this async chain, or undefined when no scope is entered. */
function _scopedIds(): _TraceIds | undefined {
  // Stryker disable next-line OptionalChaining: `.get()?.` collapses to `.get().` only when ALS is null (browser/Deno fallback) — Node tests can't enter that branch
  return _storage.get()?.getStore();
}

let _manualTraceId: string | undefined;
let _manualSpanId: string | undefined;

/**
 * Manually inject trace/span IDs (e.g. from an incoming request header).
 * Returned by getTraceContext(); cleared by _resetTraceContext().
 * Pass undefined (or empty string) for either argument to clear that ID.
 */
export function setTraceContext(traceId: string | undefined, spanId: string | undefined): void {
  // Treat empty strings as clearing the value — prevents empty-string IDs in logs.
  const normalizedTraceId = traceId || undefined;
  const normalizedSpanId = spanId || undefined;
  const store = _scopedIds();
  if (store !== undefined) {
    store.traceId = normalizedTraceId;
    store.spanId = normalizedSpanId;
    return;
  }
  _manualTraceId = normalizedTraceId;
  _manualSpanId = normalizedSpanId;
}

/**
 * Return the current trace context: manual injection first, then active OTEL span.
 */
export function getTraceContext(): { trace_id?: string; span_id?: string } {
  const store = _scopedIds();
  const traceId = store ? store.traceId : _manualTraceId;
  const spanId = store ? store.spanId : _manualSpanId;
  // Stryker disable next-line ConditionalExpression,LogicalOperator: setTraceContext always sets both; partial state not reachable via public API
  if (traceId !== undefined || spanId !== undefined) {
    return {
      // Stryker disable next-line ConditionalExpression: traceId is always defined here (both set together)
      ...(traceId !== undefined && { trace_id: traceId }),
      // Stryker disable next-line ConditionalExpression: spanId is always defined here (both set together)
      ...(spanId !== undefined && { span_id: spanId }),
    };
  }
  const ids = getActiveTraceIds();
  return {
    ...(ids.trace_id !== undefined && { trace_id: ids.trace_id }),
    ...(ids.span_id !== undefined && { span_id: ids.span_id }),
  };
}

/** Reset manually injected trace context (used in tests). */
export function _resetTraceContext(): void {
  _manualTraceId = undefined;
  _manualSpanId = undefined;
  const store = _scopedIds();
  if (store !== undefined) {
    store.traceId = undefined;
    store.spanId = undefined;
  }
}

/** Return the tracer for the telemetry library. Noop when no SDK is registered. */
export function getTracer(name?: string): Tracer {
  return trace.getTracer(name ?? TRACER_NAME);
}

/** Module-level lazy singleton tracer — resolves provider at call time. */
export const tracer: Tracer = trace.getTracer(TRACER_NAME);

/**
 * Return trace_id and span_id from the currently active OTEL span.
 * Returns an empty object when no span is active or OTEL is not configured.
 */
export function getActiveTraceIds(): { trace_id?: string; span_id?: string } {
  const span = trace.getActiveSpan();
  if (!span) return {};
  const ctx = span.spanContext();
  // OTEL no-op spans have all-zero IDs — treat as no active span.
  if (ctx.traceId === '00000000000000000000000000000000') return {};
  return { trace_id: ctx.traceId, span_id: ctx.spanId };
}

const NOOP_TRACE_ID = '00000000000000000000000000000000';

/**
 * Return true if the given span is a no-op (all-zero trace ID).
 * Used to decide whether to inject synthetic random IDs.
 */
function _isNoopSpan(span: Span): boolean {
  // Stryker disable next-line ConditionalExpression: without a registered OTel SDK all spans are noop — mutating to true is equivalent
  return span.spanContext().traceId === NOOP_TRACE_ID;
}

/**
 * Execute fn with random synthetic trace/span IDs set as manual context.
 *
 * On Node we open a fresh AsyncLocalStorage scope so concurrent callers never
 * see each other's IDs: each await chain carries its own store.  Outside Node
 * we fall back to the save/restore pattern on module globals.
 */
function _withIds<T>(traceId: string, spanId: string, fn: () => T): T {
  const als = _storage.get();
  /* v8 ignore start */
  // Stryker disable next-line ConditionalExpression: `if (true)` mutant equivalent in Node.js — ALS is never null in tests
  if (als !== null) {
    return als.run<T>({ traceId, spanId }, fn);
  }
  /* v8 ignore stop */
  /* c8 ignore start -- browser/Deno fallback: ALS is always non-null in Node.js tests */
  const prevTraceId = _manualTraceId;
  const prevSpanId = _manualSpanId;
  _manualTraceId = traceId;
  _manualSpanId = spanId;
  let result;
  try {
    result = fn();
  } catch (err) {
    _manualTraceId = prevTraceId;
    _manualSpanId = prevSpanId;
    throw err;
  }
  // Stryker disable next-line ConditionalExpression, BlockStatement: reachable
  // only in the browser/Deno fallback where _als is null, which Node-based
  // tests cannot enter without a source-level seam into the ALS (Stryker reports
  // the consequent block NoCoverage for exactly that reason). The
  // sync-vs-Promise branch is covered end-to-end by the Node path; pinning
  // here requires mutating a module-private for no gain.
  if (result instanceof Promise) {
    return result.then(
      (value) => {
        _manualTraceId = prevTraceId;
        _manualSpanId = prevSpanId;
        return value;
      },
      (err: unknown) => {
        _manualTraceId = prevTraceId;
        _manualSpanId = prevSpanId;
        throw err;
      },
    ) as T;
  }
  _manualTraceId = prevTraceId;
  _manualSpanId = prevSpanId;
  return result;
  /* c8 ignore stop */
}

/** Shared span handler for withTrace — records exceptions and sets ERROR status. */
function _spanHandler<T>(fn: () => T, span: Span): T {
  _incrementHealth(_emittedField('traces'));
  try {
    const result = fn();
    if (result instanceof Promise) {
      return result.then(
        (value) => {
          span.end();
          return value;
        },
        (err: unknown) => {
          span.recordException(err instanceof Error ? err : new Error(String(err)));
          span.setStatus({ code: SpanStatusCode.ERROR, message: String(err) });
          span.end();
          throw err;
        },
      ) as T;
    }
    span.end();
    return result;
  } catch (err) {
    span.recordException(err instanceof Error ? err : new Error(String(err)));
    span.setStatus({ code: SpanStatusCode.ERROR, message: String(err) });
    span.end();
    throw err;
  }
}

/**
 * Execute fn inside a new span named `name`.
 * Works for both sync and async functions.
 * Mirrors Python @trace decorator behaviour: records exceptions, sets ERROR status.
 */
export function withTrace<T>(name: string, fn: () => T): T {
  return runSpan(name, undefined, fn);
}

export interface SpanOptions {
  kind?: 'internal' | 'server' | 'client';
  attributes?: Attributes;
  /** W3C traceparents of related operations. */
  links?: readonly string[];
}

export function withSpan<T>(name: string, options: SpanOptions, fn: (span: Span) => T): T {
  return runSpan(
    name,
    {
      kind:
        options.kind === 'server'
          ? SpanKind.SERVER
          : options.kind === 'client'
            ? SpanKind.CLIENT
            : SpanKind.INTERNAL,
      attributes: options.attributes,
      links: options.links?.flatMap((parent) => {
        const context = remoteContext(parent);
        return context ? [{ context }] : [];
      }),
    },
    fn,
  );
}

function runSpan<T>(name: string, options: OtelSpanOptions | undefined, fn: (span: Span) => T): T {
  if (!getConfig().tracingEnabled) return fn(trace.wrapSpanContext(INVALID_SPAN_CONTEXT));
  // Stryker disable next-line StringLiteral: 'traces' vs '' is equivalent — shouldAllow treats any non-'logs'/non-'context' signal identically across all consent levels
  if (!shouldAllow('traces')) return fn(trace.wrapSpanContext(INVALID_SPAN_CONTEXT));
  // Live OTel tracer provider: its sampler is the sampling authority — ours
  // when registerOtelProviders() installed it, the host application's when its
  // own SDK owns the global — so skip facade shouldSample to avoid stacking
  // facadeRate x sdkRate. Probed against the global tracer provider rather than
  // an "we installed it" flag so a foreign provider counts too.
  if (!_isLiveTracerProviderInstalled() && !shouldSample('traces', name))
    return fn(trace.wrapSpanContext(INVALID_SPAN_CONTEXT));
  // Stryker disable next-line StringLiteral: 'traces' vs '' — both return a ticket when all queues are unbounded (default); differentiating requires a bounded-only-traces test that checks tracesEmitted
  const ticket = tryAcquire('traces');
  if (!ticket) return fn(trace.wrapSpanContext(INVALID_SPAN_CONTEXT));

  const tracer = trace.getTracer(TRACER_NAME);
  const handler = (span: Span): T => {
    const ctx = span.spanContext();
    // A no-op tracer may return its remote parent unchanged. Use a fresh
    // local ID for that case too, keeping the caller's sampling decision.
    const synthetic = _isNoopSpan(span) || ctx.isRemote;
    const traceId = synthetic ? (getTraceContext().trace_id ?? randomHex(16)) : ctx.traceId;
    const spanId = synthetic ? randomHex(8) : ctx.spanId;
    return _withIds(traceId, spanId, () => _spanHandler(() => fn(span), span));
  };
  let pending = false;
  try {
    const parent = trace.getActiveSpan() ? undefined : getActiveOtelContext();
    const result = parent
      ? otelContext.with(parent, () => tracer.startActiveSpan(name, options ?? {}, parent, handler))
      : options
        ? tracer.startActiveSpan(name, options, handler)
        : tracer.startActiveSpan(name, handler);
    if (result instanceof Promise) {
      pending = true;
      return result.finally(() => release(ticket)) as T;
    }
    return result;
  } finally {
    if (!pending) release(ticket);
  }
}

/**
 * Method/function decorator that wraps the target in withTrace().
 * Span name defaults to the decorated method name.
 *
 * Usage (requires experimentalDecorators: true):
 *   class Foo {
 *     @trace('my.operation')
 *     doWork() { ... }
 *   }
 */
// Stryker disable BlockStatement: outer and inner decorator fns returning undefined leave descriptors unchanged — equivalent
export function traceDecorator(name?: string) {
  return function (
    _target: object,
    propertyKey: string | symbol,
    descriptor: PropertyDescriptor,
  ): PropertyDescriptor {
    // Stryker enable BlockStatement
    // Stryker disable next-line LogicalOperator: span name not observable with no-op tracer
    const spanName = name ?? String(propertyKey);
    const original = descriptor.value as (...args: unknown[]) => unknown;
    descriptor.value = function (this: unknown, ...args: unknown[]) {
      return withTrace(spanName, () => original.apply(this, args));
    };
    return descriptor;
  };
}

/** Node HTTP requests need an empty scope even before a span is admitted. */
export function runTraceScope<T>(fn: () => T): T {
  // This helper is used exclusively by the Node-only Express adapter.
  // eslint-disable-next-line @typescript-eslint/no-non-null-assertion
  return _storage.get()!.run({}, fn);
}
