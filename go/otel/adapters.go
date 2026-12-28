// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"log/slog"
	"strings"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/attribute"
	"go.opentelemetry.io/otel/codes"
	otelmetric "go.opentelemetry.io/otel/metric"
	"go.opentelemetry.io/otel/propagation"
	oteltrace "go.opentelemetry.io/otel/trace"
)

type _otelTracerAdapter struct {
	inner oteltrace.Tracer
}

func (a _otelTracerAdapter) Start(ctx context.Context, name string) (context.Context, telemetry.Span) {
	return a.StartWithOptions(ctx, name, telemetry.SpanOptions{})
}

func (a _otelTracerAdapter) StartWithOptions(ctx context.Context, name string, opts telemetry.SpanOptions) (context.Context, telemetry.Span) {
	// Extract only at the boundary. A nested span inherits its local parent,
	// even though the wire headers remain available on the derived context.
	if !oteltrace.SpanContextFromContext(ctx).IsValid() {
		if pc := telemetry.GetPropagationContext(ctx); pc.Traceparent != "" {
			ctx = propagation.TraceContext{}.Extract(ctx, propagation.MapCarrier{
				"traceparent": strings.ToLower(pc.Traceparent),
				"tracestate":  pc.Tracestate,
			})
		}
	}
	attrs := make([]attribute.KeyValue, 0, len(opts.Attributes))
	for key, value := range opts.Attributes {
		attrs = append(attrs, _spanAttribute(key, telemetry.Harden(value, telemetry.DefaultLimits())))
	}
	ctx, span := a.inner.Start(ctx, name, oteltrace.WithSpanKind(_spanKind(opts.Kind)),
		oteltrace.WithAttributes(attrs...), oteltrace.WithLinks(_spanLinks(opts.Links)...))
	sc := span.SpanContext()
	ctx = telemetry.SetTraceContext(ctx, sc.TraceID().String(), sc.SpanID().String())
	return ctx, &_otelSpanAdapter{inner: span}
}

func _spanLinks(parents []string) []oteltrace.Link {
	var links []oteltrace.Link
	for _, parent := range parents {
		if len(parent) != 55 {
			continue
		}
		// Extract against an empty context. Failed extraction leaves the
		// context unchanged and must never produce a link to the current span.
		ctx := propagation.TraceContext{}.Extract(context.Background(), propagation.MapCarrier{"traceparent": parent})
		if sc := oteltrace.SpanContextFromContext(ctx); sc.IsValid() {
			links = append(links, oteltrace.Link{SpanContext: sc})
		}
	}
	return links
}

func _spanKind(kind telemetry.SpanKind) oteltrace.SpanKind {
	switch kind {
	case telemetry.SpanKindServer:
		return oteltrace.SpanKindServer
	case telemetry.SpanKindClient:
		return oteltrace.SpanKindClient
	default:
		return oteltrace.SpanKindInternal
	}
}

type _otelSpanAdapter struct {
	inner oteltrace.Span
}

func (s *_otelSpanAdapter) End() { s.inner.End() }

func (s *_otelSpanAdapter) SetName(name string) { s.inner.SetName(name) }

func (s *_otelSpanAdapter) SetErrorStatus() { s.inner.SetStatus(codes.Error, "") }

func (s *_otelSpanAdapter) RecordExceptionType(kind string) {
	s.inner.AddEvent("exception", oteltrace.WithAttributes(attribute.String("exception.type", kind)))
}

// SetAttribute bounds a span attribute before it leaves the process.
//
// Span attributes arrive as an untyped any straight from the caller and never
// pass through the logger's handler chain, so this is the only place they can
// be hardened: an unbounded string, a control character or a self-referential
// struct is otherwise the exporter's problem.
func (s *_otelSpanAdapter) SetAttribute(key string, value any) {
	s.inner.SetAttributes(_spanAttribute(key, telemetry.Harden(value, telemetry.DefaultLimits())))
}

// _spanAttribute maps a hardened value onto an OTel attribute type. Hardening
// has already collapsed every integer to int64 and every float to float64,
// which is why there is no int or float32 case: neither can arrive any more.
func _spanAttribute(key string, hardened any) attribute.KeyValue {
	switch v := hardened.(type) {
	case bool:
		return attribute.Bool(key, v)
	case int64:
		return attribute.Int64(key, v)
	case float64:
		return attribute.Float64(key, v)
	case string:
		return attribute.String(key, v)
	default:
		// nil, unsigned integers and every composite: OTel has no attribute
		// type for these, so they travel as canonical JSON rather than as
		// whatever %v happened to print for the caller's concrete type.
		return attribute.String(key, telemetry.CanonicalJSON(hardened))
	}
}

func (s *_otelSpanAdapter) RecordError(err error) { s.inner.RecordError(err) }
func (s *_otelSpanAdapter) SpanID() string        { return s.inner.SpanContext().SpanID().String() }
func (s *_otelSpanAdapter) TraceID() string       { return s.inner.SpanContext().TraceID().String() }

type _otelCounter struct {
	inner otelmetric.Int64Counter
}

func (c *_otelCounter) Add(ctx context.Context, value int64, attrs ...slog.Attr) {
	c.inner.Add(ctx, value, _addOptions(attrs)...)
}

type _otelFloatCounter struct {
	inner otelmetric.Float64Counter
}

func (c *_otelFloatCounter) Add(ctx context.Context, value float64, attrs ...slog.Attr) {
	c.inner.Add(ctx, value, _addOptions(attrs)...)
}

type _otelGauge struct {
	inner otelmetric.Float64Gauge
}

func (g *_otelGauge) Set(ctx context.Context, value float64, attrs ...slog.Attr) {
	g.inner.Record(ctx, value, _recordOptions(attrs)...)
}

type _otelHistogram struct {
	inner otelmetric.Float64Histogram
}

func (h *_otelHistogram) Record(ctx context.Context, value float64, attrs ...slog.Attr) {
	h.inner.Record(ctx, value, _recordOptions(attrs)...)
}

func (b *_backend) CurrentTraceState(ctx context.Context) (byte, string, bool, bool) {
	sc := oteltrace.SpanContextFromContext(ctx)
	return byte(sc.TraceFlags()), sc.TraceState().String(), sc.IsRemote(), sc.IsValid()
}

func (b *_backend) WithoutRemoteTrace(ctx context.Context) context.Context {
	return oteltrace.ContextWithSpanContext(ctx, oteltrace.SpanContext{})
}
