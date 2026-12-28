// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"net/http"
	"strconv"
	"time"
)

// HTTPOption configures request tracing.
type HTTPOption func(*_httpOptions)

type _httpOptions struct {
	trustIncoming bool
}

// WithTrustIncomingTrace(false) starts a fresh trace at a public server
// boundary. Request and session ID headers are still read.
func WithTrustIncomingTrace(trust bool) HTTPOption {
	return func(o *_httpOptions) { o.trustIncoming = trust }
}

const (
	_httpMethod         = "http.request.method"
	_httpStatus         = "http.response.status_code"
	_httpError          = "error.type"
	_httpRoute          = "http.route"
	_httpScheme         = "url.scheme"
	_httpURLScheme      = "http"
	_httpsScheme        = "https"
	_unknownHTTPSpan    = "HTTP"
	_unknownHTTPMethod  = "_OTHER"
	_httpRequestIDField = "request_id"
	_httpServerDuration = "http.server.request.duration"
)

// _httpMethodName bounds both the method attribute and the span name.
func _httpMethodName(method string) (attr, name string) {
	switch method {
	case http.MethodConnect, http.MethodDelete, http.MethodGet, http.MethodHead, http.MethodOptions,
		http.MethodPatch, http.MethodPost, http.MethodPut, http.MethodTrace:
		return method, method
	default:
		return _unknownHTTPMethod, _unknownHTTPSpan
	}
}

// HTTPSpan is the optional part of Span that supports a late route match,
// an error status without an exception, and a type-only exception event.
type HTTPSpan interface {
	Span
	SetName(string)
	SetErrorStatus()
	RecordExceptionType(string)
}

// _httpObservation holds only low-cardinality attributes shared with the
// duration histogram. URL paths and full URLs go directly to the span.
type _httpObservation struct {
	started time.Time
	metric  string
	labels  []slog.Attr
}

func (o *_httpObservation) finish(ctx context.Context, span Span, status int, failure any) {
	elapsed := time.Since(o.started).Seconds()
	if status != 0 {
		o.labels = append(o.labels, slog.Int(_httpStatus, status))
	}
	if kind := o.errorType(status, failure); kind != "" {
		o.labels = append(o.labels, slog.String(_httpError, kind))
		if s, ok := span.(HTTPSpan); ok {
			s.SetErrorStatus()
			if failure != nil {
				s.RecordExceptionType(kind)
			}
		} else if span != nil && failure != nil {
			span.RecordError(errors.New(kind))
		}
	}
	if span != nil {
		for _, label := range o.labels {
			span.SetAttribute(label.Key, label.Value.Any())
		}
	}
	histogram := NewHistogram(o.metric, WithUnit("s"),
		WithBoundaries(0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10))
	histogram.Record(ctx, elapsed, o.labels...)
}

func (o *_httpObservation) errorType(status int, failure any) string {
	if failure != nil {
		// Error() and panic values may include URLs, secrets or response bodies.
		return fmt.Sprintf("%T", failure)
	}
	firstError := http.StatusBadRequest
	if o.metric == _httpServerDuration {
		firstError = http.StatusInternalServerError
	}
	if status >= firstError && status < 600 {
		return strconv.Itoa(status)
	}
	return ""
}
