// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"net/http"
	"testing"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/sdk/trace/tracetest"
	"go.opentelemetry.io/otel/trace"
)

const (
	remoteTraceID = "4bf92f3577b34da6a3ce929d0e0e4736" // pragma: allowlist secret
	remoteSpanID  = "00f067aa0ba902b7"
	remotePrefix  = "00-" + remoteTraceID + "-" + remoteSpanID + "-"
)

func traceRecorder(t *testing.T) *tracetest.InMemoryExporter {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	tp, exp := newInMemoryTP()
	if _, err := telemetry.SetupTelemetry(telemetry.WithTracerProvider(tp)); err != nil {
		t.Fatal(err)
	}
	return exp
}

func remoteContext(flags string) context.Context {
	headers := http.Header{"Traceparent": {remotePrefix + flags}, "Tracestate": {"vendor=a"}}
	return telemetry.BindPropagationContext(context.Background(), telemetry.ExtractW3CContext(headers))
}

func TestTraceJoinsBoundRemoteParent(t *testing.T) {
	exp := traceRecorder(t)
	if err := telemetry.Trace(remoteContext("01"), "outer", func(ctx context.Context) error {
		return telemetry.Trace(ctx, "inner", func(context.Context) error { return nil })
	}); err != nil {
		t.Fatal(err)
	}
	spans := exp.GetSpans()
	if len(spans) != 2 {
		t.Fatalf("expected both sampled spans, got %d", len(spans))
	}
	outer, inner := spans[1], spans[0]
	if outer.Name != "outer" || outer.SpanContext.TraceID().String() != remoteTraceID ||
		!outer.Parent.IsRemote() || outer.Parent.SpanID().String() != remoteSpanID ||
		!outer.Parent.IsSampled() || outer.Parent.TraceState().String() != "vendor=a" {
		t.Fatalf("failed to join remote parent: %+v", outer)
	}
	if inner.Name != "inner" || !inner.Parent.Equal(outer.SpanContext) {
		t.Fatalf("local parent replaced: %+v", inner)
	}
	if err := telemetry.Trace(context.Background(), "local", func(ctx context.Context) error {
		if trace.SpanContextFromContext(ctx).TraceID().String() == remoteTraceID {
			t.Error("remote parent escaped binding")
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
}

func TestTraceFollowsUnsampledRemoteParent(t *testing.T) {
	exp := traceRecorder(t)
	called := false
	if err := telemetry.Trace(remoteContext("00"), "dropped", func(ctx context.Context) error {
		called = true
		sc := trace.SpanContextFromContext(ctx)
		if sc.IsSampled() || sc.TraceID().String() != remoteTraceID || sc.SpanID().String() == remoteSpanID {
			t.Errorf("wrong unsampled span: %+v", sc)
		}
		return nil
	}); err != nil || !called || len(exp.GetSpans()) != 0 {
		t.Fatalf("unsampled trace must run without exporting: called=%v err=%v spans=%v", called, err, exp.GetSpans())
	}
}

func TestInjectUsesLiveFlagsAndState(t *testing.T) {
	traceRecorder(t)
	pc := telemetry.PropagationContext{Traceparent: remotePrefix + "01", Tracestate: "old=v"}
	ctx := telemetry.BindPropagationContext(context.Background(), pc)
	state, err := trace.ParseTraceState("new=v")
	if err != nil {
		t.Fatal(err)
	}
	var tid trace.TraceID
	tid[0] = 1
	var sid trace.SpanID
	sid[0] = 2
	sc := trace.NewSpanContext(trace.SpanContextConfig{TraceID: tid, SpanID: sid, TraceFlags: 2, TraceState: state})
	ctx = trace.ContextWithSpanContext(ctx, sc)
	headers := http.Header{}
	telemetry.InjectTraceparent(ctx, headers)
	if headers.Get("Traceparent") != "00-"+tid.String()+"-"+sid.String()+"-02" || headers.Get("Tracestate") != "new=v" {
		t.Fatalf("expected live span with its own flags and state, got %v", headers)
	}
}

func TestTraceWithOptionsSpanKinds(t *testing.T) {
	exp := traceRecorder(t)
	kinds := []trace.SpanKind{trace.SpanKindInternal, trace.SpanKindServer, trace.SpanKindClient, trace.SpanKindInternal}
	for i, kind := range []telemetry.SpanKind{telemetry.SpanKindInternal, telemetry.SpanKindServer, telemetry.SpanKindClient, 123} {
		opts := telemetry.SpanOptions{Kind: kind, Attributes: map[string]any{"safe": "a\x00b"}}
		err := telemetry.TraceWithOptions(context.Background(), "kind", opts, func(ctx context.Context, span telemetry.Span) error {
			if span.SpanID() != trace.SpanContextFromContext(ctx).SpanID().String() {
				t.Fatal("callback has stale context")
			}
			return nil
		})
		spans := exp.GetSpans()
		if err != nil || len(spans) != i+1 {
			t.Fatalf("err=%v spans=%v", err, spans)
		}
		s := spans[i]
		if s.SpanKind != kinds[i] || len(s.Attributes) != 1 || s.Attributes[0].Key != "safe" || s.Attributes[0].Value.AsString() != "ab" {
			t.Fatalf("kind or attributes lost: %+v", s)
		}
	}
}

func TestSpanLinksStaySeparateFromParent(t *testing.T) {
	exp := traceRecorder(t)
	const related = "00-11111111111111111111111111111111-2222222222222222-"
	opts := telemetry.SpanOptions{Links: []string{
		"malformed", related + "00", related + "xy", related + "01-extra", related + "01",
		"00-00000000000000000000000000000000-2222222222222222-01",
		"00-11111111111111111111111111111111-0000000000000000-01",
	}}
	for _, ctx := range []context.Context{context.Background(), remoteContext("01")} {
		if err := telemetry.TraceWithOptions(ctx, "batch", opts, func(context.Context, telemetry.Span) error { return nil }); err != nil {
			t.Fatal(err)
		}
	}
	spans := exp.GetSpans()
	if len(spans) != 2 || spans[0].Parent.IsValid() || spans[1].Parent.SpanID().String() != remoteSpanID || spans[1].SpanContext.TraceID().String() != remoteTraceID {
		t.Fatalf("link changed parent: %+v", spans)
	}
	for _, span := range spans {
		if len(span.Links) != 2 || len(span.Attributes) != 0 {
			t.Fatalf("invalid links or attributes: %+v", span)
		}
		for i, link := range span.Links {
			sc := link.SpanContext
			if !sc.IsRemote() || sc.IsSampled() != (i == 1) || sc.TraceID().String() != "11111111111111111111111111111111" || sc.SpanID().String() != "2222222222222222" || sc.TraceID() == span.SpanContext.TraceID() {
				t.Fatalf("bad link: %+v", sc)
			}
		}
	}
}

func TestLiveTraceLogSampling(t *testing.T) {
	t.Setenv("PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE", "true")
	t.Setenv("PROVIDE_SAMPLING_LOGS_RATE", "0")
	traceRecorder(t)
	for _, flags := range []string{"01", "00"} {
		if err := telemetry.Trace(remoteContext(flags), "request", func(ctx context.Context) error {
			telemetry.Logger().InfoContext(ctx, "trace.log")
			telemetry.GetLogger(ctx, "captured").Info("trace.captured")
			return nil
		}); err != nil {
			t.Fatal(err)
		}
	}
	// A live unsampled span overrides sampled flags on the bound trace.
	ctx := remoteContext("01")
	tid, _ := trace.TraceIDFromHex(remoteTraceID)
	sid, _ := trace.SpanIDFromHex(remoteSpanID)
	sc := trace.NewSpanContext(trace.SpanContextConfig{TraceID: tid, SpanID: sid})
	telemetry.Logger().InfoContext(trace.ContextWithSpanContext(ctx, sc), "trace.suppressed")
	if snap := telemetry.GetHealthSnapshot(); snap.LogsEmitted != 2 || snap.LogsDropped != 3 {
		t.Errorf("unexpected trace log sampling: %+v", snap)
	}
}
