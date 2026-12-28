// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"log/slog"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"
)

const _httpClientDuration = "http.client.request.duration"

type _httpTransport struct{ base http.RoundTripper }

// NewHTTPTransport wraps base (http.DefaultTransport if nil) with client
// tracing. A request that already carries a traceparent is passed through
// untouched. Each round trip lasts until response headers or a transport error.
// WithTrustIncomingTrace applies only to HTTPMiddleware.
func NewHTTPTransport(base http.RoundTripper, _ ...HTTPOption) http.RoundTripper {
	if base == nil {
		base = http.DefaultTransport
	}
	return &_httpTransport{base: base}
}

func (t *_httpTransport) RoundTrip(req *http.Request) (resp *http.Response, err error) {
	if req.URL == nil {
		return t.base.RoundTrip(req)
	}
	for key := range req.Header {
		if strings.EqualFold(key, _traceparentHeader) {
			return t.base.RoundTrip(req)
		}
	}
	started := time.Now()
	method, name := _httpMethodName(req.Method)
	// Build from an allowlist. Even the opaque part of a URL can contain
	// credentials, so removing only User, RawQuery and Fragment is insufficient.
	u := req.URL
	clean := url.URL{Scheme: u.Scheme, Host: u.Host, Path: u.Path, RawPath: u.RawPath}
	obs := _httpObservation{started: started, metric: _httpClientDuration, labels: []slog.Attr{
		slog.String(_httpMethod, method), slog.String("server.address", u.Hostname()), slog.Int("server.port", _httpPort(u)),
	}}
	opts := SpanOptions{Kind: SpanKindClient, Attributes: map[string]any{"url.full": clean.String()}}
	_ = TraceWithOptions(req.Context(), name, opts, func(ctx context.Context, span Span) error {
		out := req.Clone(ctx)
		if out.Header == nil {
			out.Header = make(http.Header)
		}
		InjectTraceparent(ctx, out.Header)
		defer func() {
			p := recover()
			if p != nil {
				obs.finish(ctx, span, 0, p)
				panic(p)
			}
			status := 0
			if resp != nil {
				status = resp.StatusCode
			}
			obs.finish(ctx, span, status, err)
		}()
		resp, err = t.base.RoundTrip(out)
		// TraceWithOptions records callback errors verbatim. The observation
		// above records only the type, and the caller receives the original.
		return nil
	})
	return resp, err
}

func _httpPort(u *url.URL) int {
	if port, err := strconv.Atoi(u.Port()); err == nil {
		return port
	}
	if u.Scheme == _httpsScheme {
		return 443
	}
	return 80
}

// CloseIdleConnections preserves http.Client's connection management.
func (t *_httpTransport) CloseIdleConnections() {
	if closer, ok := t.base.(interface{ CloseIdleConnections() }); ok {
		closer.CloseIdleConnections()
	}
}
