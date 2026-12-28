// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// @vitest-environment node

import { EventEmitter } from 'node:events';
import { readFileSync } from 'node:fs';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { context, trace, SpanKind, SpanStatusCode, type Attributes } from '@opentelemetry/api';
import {
  TracerProvider,
  InMemorySpanExporter,
  SimpleSpanProcessor,
} from '@opentelemetry/sdk-trace';
import { AsyncLocalStorageContextManager } from '@opentelemetry/context-async-hooks';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { parse } from 'yaml';
import { specFixturePath } from './support/spec-fixtures.js';
import { telemetryMiddleware } from '../src/express.js';
import { createTracedFetch } from '../src/fetch.js';
import { getContext, runWithContext } from '../src/context.js';
import { traceHttp } from '../src/http.js';
import * as instruments from '../src/metrics.js';
import { _resetConfig, setupTelemetry, configFromEnv } from '../src/config.js';
import { getSamplingPolicy, setSamplingPolicy, shouldSample } from '../src/sampling.js';
import {
  withTrace,
  withSpan,
  getTraceContext,
  setTraceContext,
  _resetTraceContext,
} from '../src/tracing.js';
import {
  bindPropagationContext,
  clearPropagationContext,
  injectTraceparent,
  traceSampled,
  remoteContext,
  extractW3cContext,
  _resetPropagationForTests,
} from '../src/propagation.js';

interface HttpCase {
  id: string;
  method: string;
  url: string;
  route: string | null;
  status: number;
  span_name: string;
  error_status: boolean;
  span_attributes: Record<string, string | number | null>;
}
interface Injection {
  id: string;
  traceparent: string | null;
  tracestate: string | null;
  expected: Record<string, string | null>;
}
const cases = parse(readFileSync(specFixturePath('request_tracing_fixtures.yaml'), 'utf8')) as {
  injection: Injection[];
  server: HttpCase[];
  client: HttpCase[];
};
const parent = cases.injection[0].traceparent as string;
const id = parent.split('-')[1];
const unsampled = cases.injection[1].traceparent as string;
let exporter: InMemorySpanExporter;
let provider: TracerProvider;
const record = vi.fn();
function setupSdk() {
  context.setGlobalContextManager(new AsyncLocalStorageContextManager().enable());
  exporter = new InMemorySpanExporter();
  provider = new TracerProvider({ spanProcessors: [new SimpleSpanProcessor({ exporter })] });
  trace.setGlobalTracerProvider(provider);
}
beforeEach(() => {
  _resetConfig();
  setupTelemetry({ serviceName: 'requests' });
  setupSdk();
  record.mockClear();
  vi.spyOn(instruments, 'histogram').mockReturnValue({
    record,
  } as unknown as instruments.HistogramInstrument);
});
afterEach(async () => {
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
  _resetPropagationForTests();
  _resetTraceContext();
  await provider.shutdown();
  trace.disable();
  context.disable();
});

it.each(cases.injection)('propagates $id', ({ traceparent, tracestate, expected }) => {
  const carrier = { ...(traceparent && { traceparent }), ...(tracestate && { tracestate }) };
  bindPropagationContext(extractW3cContext(carrier));
  expect(injectTraceparent({})).toEqual(
    Object.fromEntries(Object.entries(expected).filter(([, v]) => v !== null)),
  );
  clearPropagationContext();
  expect(injectTraceparent({})).toEqual({});
});

it('rejects malformed flags, IDs and state and replaces all previous spellings', () => {
  expect(extractW3cContext({ traceparent: parent.slice(0, -2) + 'xx' })).toEqual({});
  expect(remoteContext('bad')).toBeUndefined();
  bindPropagationContext({ traceparent: 'bad' });
  clearPropagationContext();
  const target = { TraceParent: 'a', Tracestate: 'bad', tracestate: 'stale', other: 'keep' };
  for (const [tid, sid] of [
    ['A'.repeat(32), 'a'.repeat(16)],
    [id, 'A'.repeat(16)],
    ['0'.repeat(32), 'a'.repeat(16)],
    [id, '0'.repeat(16)],
    [id, ''],
  ]) {
    setTraceContext(tid, sid);
    expect(injectTraceparent(target)).toBe(target);
    expect(target.TraceParent).toBe('a');
  }
  const bound = extractW3cContext({ traceparent: unsampled });
  for (const tracestate of [
    'a=b\r\nx=bad',
    'a=' + 'b'.repeat(511),
    Array.from({ length: 33 }, (_, i) => 'x' + i + '=1').join(','),
  ]) {
    bindPropagationContext({ ...bound, tracestate });
    expect(injectTraceparent(target)).toEqual({ traceparent: unsampled, other: 'keep' });
    clearPropagationContext();
  }
  bindPropagationContext(bound);
  setTraceContext('a'.repeat(32), 'b'.repeat(16));
  expect(injectTraceparent({}).traceparent).toBe(
    '00-' + 'a'.repeat(32) + '-' + 'b'.repeat(16) + '-01',
  );
  expect(traceSampled()).toBeUndefined();
});

it('uses the live span, nests local children, and links without reparenting', async () => {
  bindPropagationContext(extractW3cContext({ traceparent: parent, tracestate: 'acme=test' }));
  const related = '00-' + 'c'.repeat(32) + '-' + 'd'.repeat(16) + '-00';
  await withSpan('incoming', { kind: 'server', attributes: { tenant: 'test' } }, async (outer) => {
    await Promise.resolve();
    expect(getTraceContext().span_id).toBe(outer.spanContext().spanId);
    withSpan('batch', { links: [related, 'bad'] }, (inner) => {
      expect(injectTraceparent({ TraceParent: 'old', tracestate: 'old' })).toEqual({
        traceparent: `00-${id}-${inner.spanContext().spanId}-01`,
        tracestate: 'acme=test',
      });
      expect(traceSampled()).toBe(true);
    });
  });
  const [batch, server] = exporter.getFinishedSpans();
  expect(server.kind).toBe(SpanKind.SERVER);
  expect(server.attributes).toEqual({ tenant: 'test' });
  expect(server.parentSpanContext).toMatchObject({ isRemote: true, spanId: parent.split('-')[2] });
  expect(batch.kind).toBe(SpanKind.INTERNAL);
  expect(batch.parentSpanContext?.spanId).toBe(server.spanContext().spanId);
  expect(batch.links).toHaveLength(1);
  expect(batch.links[0].context).toMatchObject({ traceId: 'c'.repeat(32), traceFlags: 0 });
});

it('preserves propagated decisions when no SDK is registered', () => {
  trace.disable();
  bindPropagationContext({ traceparent: unsampled });
  expect(injectTraceparent({})).toEqual({ traceparent: unsampled });
  expect(traceSampled()).toBe(false);
  withTrace('fake', () => {
    const header = injectTraceparent({}).traceparent;
    expect(header).toMatch(new RegExp(`^00-${id}-[a-f0-9]{16}-00$`));
    expect(header).not.toBe(unsampled);
  });
});

it('uses trace sampling for logs only when requested', () => {
  vi.stubEnv('PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE', 'true');
  setupTelemetry({ ...configFromEnv(), samplingLogsRate: 0 });
  expect(getSamplingPolicy('logs').followTrace).toBe(true);
  expect(shouldSample('logs')).toBe(false);
  bindPropagationContext(extractW3cContext({ traceparent: parent }));
  expect(shouldSample('logs')).toBe(true);
  clearPropagationContext();
  setSamplingPolicy('logs', { defaultRate: 1, followTrace: true });
  bindPropagationContext(extractW3cContext({ traceparent: unsampled }));
  expect(shouldSample('logs')).toBe(false);
  expect(shouldSample('metrics')).toBe(true);
  withTrace('not-sampled', () => {
    expect(shouldSample('logs')).toBe(false);
    expect(injectTraceparent({}).traceparent.endsWith('-00')).toBe(true);
  });
  expect(exporter.getFinishedSpans()).toHaveLength(0);
  setSamplingPolicy('logs', { defaultRate: 1 });
  expect(shouldSample('logs')).toBe(true);
});

function checkCase(test: HttpCase, kind: 'client' | 'server') {
  const spans = exporter.getFinishedSpans();
  expect(spans).toHaveLength(1);
  const [span] = spans;
  expect(span.kind).toBe(kind === 'server' ? SpanKind.SERVER : SpanKind.CLIENT);
  expect(span.name).toBe(test.span_name);
  expect(span.status.code).toBe(test.error_status ? SpanStatusCode.ERROR : SpanStatusCode.UNSET);
  const attrs = Object.fromEntries(
    Object.entries(test.span_attributes).filter(([, v]) => v !== null),
  );
  expect(span.attributes).toEqual(attrs);
  expect(instruments.histogram).toHaveBeenCalledWith(`http.${kind}.request.duration`, {
    unit: 's',
    includeTraceIds: false,
    boundaries: [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10],
  });
  delete attrs['url.full'];
  delete attrs['url.path'];
  expect(record).toHaveBeenCalledExactlyOnceWith(expect.any(Number), attrs);
}

function request(headers: Record<string, string | string[]> = {}) {
  return { headers } as IncomingMessage & { route?: { path: string }; protocol?: string };
}
function response() {
  return new EventEmitter() as ServerResponse;
}

it('strips the authority, query and fragment from absolute request targets', async () => {
  const req = request();
  req.url = 'http://user:secret@example.org/abc/12?secret#also-secret';
  const res = response();
  await telemetryMiddleware()(req, res, () => res.emit('finish'));
  expect(exporter.getFinishedSpans()[0].attributes['url.path']).toBe('/abc/12');
});

it.each(cases.server)('server $id', async (test) => {
  const url = new URL(test.url);
  const req = request({
    traceparent: parent,
    'x-request-id': 'req',
    baggage: 'session_id=from-bag',
    ignore: ['array'],
  });
  req.url = url.pathname + url.search;
  req.method = test.method;
  const res = response();
  await telemetryMiddleware()(req, res, () => {
    expect(getContext()).toMatchObject({ session_id: 'from-bag', request_id: 'req' });
    expect(getTraceContext().trace_id).toBe(id);
    if (test.route) req.route = { path: test.route };
    res.statusCode = test.status;
    res.emit('finish');
    res.emit('close');
  });
  expect(getContext()).toEqual({});
  expect(getTraceContext()).toEqual({});
  checkCase(test, 'server');
});

it.each(cases.client)('client $id', async (test) => {
  const headers = { authorization: 'secret' };
  const reply = new Response(null, { status: test.status });
  let sent: Headers | undefined;
  const client = createTracedFetch({
    fetch: async (url, init) => {
      sent = new Headers(init?.headers);
      expect(url).toBe(test.url);
      return reply;
    },
  });
  expect(await client(test.url, { method: test.method, headers })).toBe(reply);
  expect(sent?.get('authorization')).toBe('secret');
  const [span] = exporter.getFinishedSpans();
  expect(sent?.get('traceparent')).toBe(
    `00-${span.spanContext().traceId}-${span.spanContext().spanId}-01`,
  );
  expect(headers).toEqual({ authorization: 'secret' });
  checkCase(test, 'client');
});

it('skips duplicate instrumentation', async () => {
  const send = vi.fn(async () => new Response());
  const client = createTracedFetch({ fetch: send });
  const input = new Request('https://example.org', { headers: { TraceParent: parent } });
  await client(input);
  expect(send).toHaveBeenCalledWith(input, undefined);
  const req = request({ traceparent: parent });
  await withTrace('instrumented', async () => {
    const local = getTraceContext();
    await telemetryMiddleware()(req, response(), () => {
      expect(getTraceContext()).toEqual(local);
      expect(local.trace_id).not.toBe(id);
    });
  });
  expect(record).not.toHaveBeenCalled();
  expect(exporter.getFinishedSpans()).toHaveLength(1);
});

it('isolates concurrent requests and ignores untrusted baggage and parent', async () => {
  await Promise.all(
    ['one', 'two'].map(async (session) => {
      const res = response();
      const nextReq = request({
        traceparent: unsampled,
        baggage: 'session_id=unsafe',
        'x-session-id': session,
      });
      nextReq.protocol = 'https';
      await telemetryMiddleware({ trustIncomingTrace: false, route: () => '/safe' })(
        nextReq,
        res,
        () => {
          queueMicrotask(() => {
            expect(getContext().session_id).toBe(session);
            expect(getContext().request_id).toMatch(/^[0-9a-f]{32}$/);
            expect(getContext()['baggage.session_id']).toBeUndefined();
            expect(getTraceContext().trace_id).not.toBe(id);
            res.emit('close');
          });
        },
      );
    }),
  );
  expect(record).toHaveBeenCalledTimes(2);
  for (const span of exporter.getFinishedSpans()) {
    expect(span.name).toBe('HTTP /safe');
    expect(span.attributes).toMatchObject({
      'error.type': 'client_disconnect',
      'url.scheme': 'https',
    });
  }
});

it('preserves errors without recording the URL or body', async () => {
  const error = new TypeError('secret');
  const res = response();
  await expect(
    telemetryMiddleware()(request(), res, () => {
      throw error;
    }),
  ).rejects.toBe(error);
  expect(res.listenerCount('finish')).toBe(0);
  const client = createTracedFetch({ fetch: () => Promise.reject(error) });
  await expect(client(new Request('https://example.org', { method: 'POST' }))).rejects.toBe(error);
  await expect(traceHttp('client', 'GET', {}, () => Promise.reject('secret'))).rejects.toBe(
    'secret',
  );
  for (const span of exporter.getFinishedSpans()) {
    expect(span.status.code).toBe(SpanStatusCode.ERROR);
    expect(span.events[0].name).toBe('exception');
    expect(JSON.stringify([span.status, span.attributes, span.events])).not.toContain('secret');
  }
});

it('still records metrics and sends bound IDs with tracing disabled', async () => {
  setupTelemetry({ tracingEnabled: false });
  const send = vi.fn<typeof fetch>(async () => new Response());
  vi.stubGlobal('fetch', send);
  try {
    const client = createTracedFetch();
    await client('http://example.com/');
    expect(new Headers(send.mock.calls[0][1]?.headers).has('traceparent')).toBe(false);
    bindPropagationContext(extractW3cContext({ traceparent: unsampled }));
    await client('http://example.com/');
    expect(new Headers(send.mock.calls[1][1]?.headers).get('traceparent')).toBe(unsampled);
    expect(record).toHaveBeenCalledTimes(2);
  } finally {
    vi.unstubAllGlobals();
  }
});

it('keeps IDs off the actual histogram even with a current span', async () => {
  vi.mocked(instruments.histogram).mockRestore();
  const inner = { record: vi.fn() };
  const instrument = new instruments.HistogramInstrument('example', inner, false);
  const attrs: Attributes = { key: 'value' };
  withTrace('test', () => instrument.record(0.04, attrs));
  expect(inner.record).toHaveBeenCalledWith(0.04, attrs);
});

it('keeps inbound headers out of log fields and isolates an already extracted remote parent', async () => {
  const outer = { session_id: 'outer', 'baggage.id': 'outer', baggage: 'private', service: 'keep' };
  const remote = trace.setSpanContext(
    context.active(),
    remoteContext(unsampled) as import('@opentelemetry/api').SpanContext,
  );
  const res = response();
  await context.with(remote, () =>
    runWithContext(outer, async () => {
      await telemetryMiddleware({ trustIncomingTrace: false })(
        request({ baggage: 'id=private' }),
        res,
        () => {
          expect(getContext()).toEqual({ request_id: expect.any(String), service: 'keep' });
          expect(getTraceContext().trace_id).not.toBe(id);
          res.emit('finish');
        },
      );
      expect(getContext()).toEqual(outer);
    }),
  );
  expect(exporter.getFinishedSpans()[0].parentSpanContext).toBeUndefined();
});
