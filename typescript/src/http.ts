// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

import { SpanStatusCode, type Attributes, type Span } from '@opentelemetry/api';
import { histogram } from './metrics.js';
import { withSpan } from './tracing.js';

export interface Outcome {
  route?: string;
  status?: number;
  errorType?: string;
}

/** Keep request data out of exception messages, stack traces and metric labels. */
export async function traceHttp<T>(
  kind: 'server' | 'client',
  method: string,
  attributes: Attributes,
  send: (response: Outcome) => Promise<T>,
): Promise<T> {
  const known = [
    'CONNECT',
    'DELETE',
    'GET',
    'HEAD',
    'OPTIONS',
    'PATCH',
    'POST',
    'PUT',
    'TRACE',
  ].includes(method);
  const name = known ? method : 'HTTP';
  attributes['http.request.method'] = known ? method : '_OTHER';
  const start = performance.now();
  const outcome: Outcome = {};
  // Rethrow outside withSpan so its general-purpose exception recording
  // cannot attach userinfo, query strings or request headers.
  const result = await withSpan(name, { kind, attributes }, async (span: Span) => {
    try {
      return { value: await send(outcome) };
    } catch (error) {
      outcome.errorType = error instanceof Error ? error.constructor.name : 'Error';
      span.addEvent('exception', { 'exception.type': outcome.errorType });
      return { error };
    } finally {
      const seconds = (performance.now() - start) / 1000;
      const { route, status } = outcome;
      if (route) {
        attributes['http.route'] = route;
        span.updateName(`${name} ${route}`);
      }
      if (status !== undefined) {
        attributes['http.response.status_code'] = status;
        if (status >= (kind === 'server' ? 500 : 400) && status < 600)
          outcome.errorType ??= String(status);
      }
      if (outcome.errorType) {
        attributes['error.type'] = outcome.errorType;
        span.setStatus({ code: SpanStatusCode.ERROR });
      }
      span.setAttributes(attributes);
      const labels = { ...attributes };
      delete labels['url.full'];
      delete labels['url.path'];
      histogram(`http.${kind}.request.duration`, {
        unit: 's',
        boundaries: [0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10],
        includeTraceIds: false,
      }).record(seconds, labels);
    }
  });
  if ('error' in result) throw result.error;
  return result.value;
}
