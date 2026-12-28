// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"cmp"
	"context"
	"log/slog"
	"maps"
	"net/http"
	"strings"
	"time"
)

type _serverKey struct{}

// HTTPMiddleware traces requests to next, using the matched net/http pattern
// when available. Wrap a ServeMux or a handler registered on it. A current
// local span suppresses both the server span and duration measurement.
func HTTPMiddleware(next http.Handler, opts ...HTTPOption) http.Handler {
	options := _httpOptions{trustIncoming: true}
	for _, opt := range opts {
		opt(&options)
	}
	return http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
		if req.Context().Value(_serverKey{}) != nil {
			next.ServeHTTP(w, req)
			return
		}
		started := time.Now()
		ctx, covered := options.bindRequest(req)
		if covered {
			next.ServeHTTP(w, req.WithContext(ctx))
			return
		}
		method, name := _httpMethodName(req.Method)
		scheme := _httpURLScheme
		if req.TLS != nil {
			scheme = _httpsScheme
		}
		obs := _httpObservation{started: started, metric: _httpServerDuration,
			labels: []slog.Attr{slog.String(_httpMethod, method), slog.String(_httpScheme, scheme)}}
		spanOpts := SpanOptions{Kind: SpanKindServer, Attributes: map[string]any{"url.path": req.URL.EscapedPath()}}
		_ = TraceWithOptions(ctx, _routeName(name, _routeTemplate(req)), spanOpts, func(ctx context.Context, span Span) error {
			obs.serve(next, w, req.WithContext(ctx), name, span)
			return nil
		})
	})
}

func (o _httpOptions) bindRequest(req *http.Request) (context.Context, bool) {
	ctx := req.Context()
	covered := ctx.Value(_localSpanKey{}) != nil
	if backend, ok := _activeBackend().(TraceStateBackend); ok {
		_, _, remote, valid := backend.CurrentTraceState(ctx)
		covered = covered || (valid && !remote)
		if remote && !o.trustIncoming {
			ctx = backend.WithoutRemoteTrace(ctx)
		}
	}
	var pc PropagationContext
	if o.trustIncoming {
		pc = ExtractW3CContext(req.Header)
	} else if !covered {
		ctx = SetTraceContext(ctx, "", "")
	}
	if covered {
		ctx = context.WithValue(ctx, _propagationKey, pc)
	} else {
		// Keep the propagation context, without logging raw baggage or any
		// baggage fields other than the explicitly selected session ID.
		ctx = _bindPropagation(ctx, pc)
	}
	return _bindRequestIDs(ctx, req.Header, pc.Baggage), covered
}

func _bindRequestIDs(ctx context.Context, headers http.Header, baggage string) context.Context {
	// An outer application scope may have bound its own session or raw
	// baggage. Keep unrelated fields, but scope these to this request.
	ctx = ClearSessionContext(ctx)
	existing := GetBoundFields(ctx)
	delete(existing, "session_id")
	delete(existing, "baggage")
	for key := range existing {
		if strings.HasPrefix(key, "baggage.") {
			delete(existing, key)
		}
	}
	id := headers.Get("X-Request-Id")
	if id == "" {
		id = _randomHex(16)
	}
	fields := map[string]any{_httpRequestIDField: id}
	if session := cmp.Or(headers.Get("X-Session-Id"), ParseBaggage(baggage)["session_id"]); session != "" {
		fields["session_id"] = session
		ctx = BindSessionContext(ctx, session)
	}
	maps.Copy(existing, fields)
	ctx = context.WithValue(ctx, _contextFieldsKey, existing)
	return context.WithValue(ctx, _serverKey{}, fields)
}

// A ServeMux pattern may have a method and host before the path. For a
// trailing-slash redirect it can also be the concrete redirect target.
func _routeTemplate(req *http.Request) string {
	pattern := req.Pattern
	if pattern == req.URL.Path+"/" {
		return ""
	}
	if i := strings.IndexByte(pattern, '/'); i >= 0 {
		return pattern[i:]
	}
	return ""
}

func _routeName(name, route string) string {
	if route != "" {
		return name + " " + route
	}
	return name
}

func (o *_httpObservation) serve(next http.Handler, w http.ResponseWriter, req *http.Request, name string, span Span) {
	writer := &_statusWriter{ResponseWriter: w}
	defer func() {
		p := recover()
		failure := p
		if p == nil {
			failure = req.Context().Err()
		}
		if writer.status == 0 && failure == nil {
			writer.status = http.StatusOK
		}
		if route := _routeTemplate(req); route != "" {
			o.labels = append(o.labels, slog.String(_httpRoute, route))
			if s, ok := span.(HTTPSpan); ok {
				s.SetName(_routeName(name, route))
			}
		}
		o.finish(req.Context(), span, writer.status, failure)
		if p != nil {
			panic(p)
		}
	}()
	next.ServeHTTP(writer.wrap(), req)
}
