// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

import { traceHttp } from './http.js';
import { injectTraceparent } from './propagation.js';

export interface TracedFetchOptions {
  fetch?: typeof globalThis.fetch;
}

/** A fetch-compatible wrapper. Injection is limited to requests without a traceparent. */
export function createTracedFetch(options: TracedFetchOptions = {}): typeof globalThis.fetch {
  const send = options.fetch ?? globalThis.fetch;
  return async (input, init) => {
    const request = input instanceof Request ? input : undefined;
    const headers = new Headers(init?.headers ?? request?.headers);
    if (headers.has('traceparent')) return send(input, init);
    const url = new URL(request?.url ?? String(input), globalThis.location?.href);
    url.username = '';
    url.password = '';
    url.search = '';
    url.hash = '';
    const method = init?.method ?? request?.method ?? 'GET';
    return traceHttp(
      'client',
      method,
      {
        'url.full': url.href,
        'server.address': url.hostname,
        'server.port': url.port ? Number(url.port) : url.protocol === 'https:' ? 443 : 80,
      },
      async (outcome) => {
        const carrier = injectTraceparent({});
        if (carrier.traceparent) headers.delete('tracestate');
        for (const [key, value] of Object.entries(carrier)) headers.set(key, value);
        const response = await send(input, { ...init, headers });
        outcome.status = response.status;
        return response;
      },
    );
  };
}
