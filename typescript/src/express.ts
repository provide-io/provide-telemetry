// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

import { context, trace, isSpanContextValid } from '@opentelemetry/api';
import type { IncomingMessage, ServerResponse } from 'node:http';
import { runWithContext, getContext, unbindContext } from './context.js';
import { randomHex } from './hash.js';
import { traceHttp } from './http.js';
import { extractW3cContext, parseBaggage, runPropagationScope } from './propagation.js';
import { runTraceScope } from './tracing.js';

export interface MiddlewareOptions {
  trustIncomingTrace?: boolean;
  /** Return the template including any mount point, never the raw request path. */
  route?: (request: IncomingMessage) => string | undefined;
}

type Request = IncomingMessage & { route?: { path?: unknown }; protocol?: string };

export function telemetryMiddleware(options: MiddlewareOptions = {}) {
  return async (req: Request, res: ServerResponse, next: () => void): Promise<void> => {
    const active = trace.getActiveSpan()?.spanContext();
    const covered = active && isSpanContextValid(active) && !active.isRemote;
    const headers: Record<string, string> = {};
    for (const [key, value] of Object.entries(req.headers)) {
      if (typeof value === 'string') headers[key.toLowerCase()] = value;
    }
    const incoming = extractW3cContext(options.trustIncomingTrace === false ? {} : headers);
    const session = headers['x-session-id'] || parseBaggage(incoming.baggage ?? '').session_id;
    const fields = {
      request_id: headers['x-request-id'] || randomHex(16),
      ...(session && { session_id: session }),
    };
    const parent = covered ? context.active() : trace.deleteSpan(context.active());
    await context.with(parent, () =>
      runWithContext(fields, () => {
        if (!session) unbindContext('session_id');
        for (const key of Object.keys(getContext())) {
          if (key === 'baggage' || key.startsWith('baggage.')) unbindContext(key);
        }
        return runTraceScope(() =>
          runPropagationScope(covered ? {} : { ...incoming, baggage: undefined }, () => {
            if (covered) return next();
            return traceHttp(
              'server',
              req.method ?? '',
              {
                'url.scheme': req.protocol ?? 'http',
                // A proxy may receive an absolute URI with userinfo.
                'url.path': (req.url ?? '').replace(/^https?:\/\/[^/?#]*/i, '').split(/[?#]/, 1)[0],
              },
              async (outcome) => {
                try {
                  await new Promise<void>((resolve, reject) => {
                    function cleanup() {
                      res.off('finish', finish);
                      res.off('close', close);
                      res.off('error', fail);
                    }
                    function finish() {
                      cleanup();
                      outcome.status = res.statusCode;
                      resolve();
                    }
                    function close() {
                      cleanup();
                      outcome.errorType = 'client_disconnect';
                      resolve();
                    }
                    function fail(error: unknown) {
                      cleanup();
                      reject(error);
                    }
                    res.once('finish', finish);
                    res.once('close', close);
                    res.once('error', fail);
                    try {
                      next();
                    } catch (error) {
                      fail(error);
                    }
                  });
                } finally {
                  const template = options.route ? options.route(req) : req.route?.path;
                  if (typeof template === 'string') outcome.route = template;
                }
              },
            );
          }),
        );
      }),
    );
  };
}
