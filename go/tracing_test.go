// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"errors"
	"testing"
)

// ── 1. GetTracer returns non-nil Tracer ───────────────────────────────────────

func TestGetTracer_NotNil(t *testing.T) {
	tr := GetTracer("test")
	if tr == nil {
		t.Fatal("GetTracer returned nil")
	}
}

func TestHasLiveTraceProvider_NoBackend(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	if _hasLiveTraceProvider() {
		t.Fatal("expected false with no backend")
	}
}

func TestHasLiveTraceProvider_WithBackendTraces(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	backend := &_fakeBackend{}
	RegisterBackend("fake-live-trace", backend)
	t.Cleanup(func() { UnregisterBackend("fake-live-trace") })

	cfg := DefaultTelemetryConfig()
	cfg.Tracing.OTLPEndpoint = "http://collector:4318"
	if _, err := SetupTelemetry(WithConfig(cfg)); err != nil {
		t.Fatalf("setup: %v", err)
	}
	if !_hasLiveTraceProvider() {
		t.Fatal("expected true when backend reports Traces")
	}
	// With a live provider, Trace must still invoke fn (sampling is SDK-owned).
	called := false
	if err := Trace(context.Background(), "live.span", func(context.Context) error {
		called = true
		return nil
	}); err != nil {
		t.Fatalf("Trace: %v", err)
	}
	if !called {
		t.Fatal("expected Trace callback to run with live provider")
	}
}

// ── 2. GetTracer("") is the no-op by default ─────────────────────────────────

func TestDefaultTracer_IsNoop(t *testing.T) {
	if GetTracer("") == nil {
		t.Fatal("GetTracer(\"\") is nil")
	}
	if _, ok := GetTracer("").(*_noopTracer); !ok {
		t.Errorf("expected *_noopTracer, got %T", GetTracer(""))
	}
}

// ── 3. _noopTracer.Start returns span with non-empty IDs ─────────────────────

func TestNoopTracer_Start_NonEmptyIDs(t *testing.T) {
	tr := &_noopTracer{}
	_, span := tr.Start(context.Background(), "test-span")
	if span.TraceID() == "" {
		t.Error("expected non-empty TraceID from noopTracer.Start")
	}
	if span.SpanID() == "" {
		t.Error("expected non-empty SpanID from noopTracer.Start")
	}
}

// ── 4. _noopTracer.Start stores IDs in context ───────────────────────────────

func TestNoopTracer_Start_SetsContext(t *testing.T) {
	tr := &_noopTracer{}
	ctx, span := tr.Start(context.Background(), "test-span")
	traceID, spanID := GetTraceContext(ctx)
	if traceID != span.TraceID() {
		t.Errorf("context traceID %q != span TraceID %q", traceID, span.TraceID())
	}
	if spanID != span.SpanID() {
		t.Errorf("context spanID %q != span SpanID %q", spanID, span.SpanID())
	}
}

// ── Trace() enforcement gate tests ───────────────────────────────────────────

func TestTrace_SamplingZero_FnStillRuns(t *testing.T) {
	_resetSamplingPolicies()
	_resetHealth()
	t.Cleanup(_resetSamplingPolicies)
	t.Cleanup(_resetHealth)
	_, err := SetSamplingPolicy(signalTraces, SamplingPolicy{DefaultRate: 0})
	if err != nil {
		t.Fatal(err)
	}

	ran := false
	_ = Trace(context.Background(), "test.span", func(_ context.Context) error {
		ran = true
		return nil
	})
	if !ran {
		t.Error("expected fn to run even when sampling rate is 0")
	}
	snap := GetHealthSnapshot()
	if snap.TracesEmitted != 0 {
		t.Errorf("expected TracesEmitted=0 when sampling=0, got %d", snap.TracesEmitted)
	}
}

func TestTrace_BackpressureFull_FnStillRuns(t *testing.T) {
	_resetQueuePolicy()
	_resetHealth()
	t.Cleanup(_resetQueuePolicy)
	t.Cleanup(_resetHealth)
	SetQueuePolicy(QueuePolicy{TracesMaxSize: 1})
	ticket := TryAcquire(signalTraces)
	if ticket == nil {
		t.Fatal("could not acquire initial trace slot")
	}
	defer Release(ticket)

	ran := false
	_ = Trace(context.Background(), "test.span", func(_ context.Context) error {
		ran = true
		return nil
	})
	if !ran {
		t.Error("expected fn to run even under full backpressure")
	}
}

func TestTrace_DisabledByRuntimeConfig_FnRunsWithoutSpan(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	t.Setenv("PROVIDE_TRACE_ENABLED", "false")
	if _, err := SetupTelemetry(); err != nil {
		t.Fatalf("SetupTelemetry failed: %v", err)
	}

	ran := false
	var traceID string
	var spanID string
	err := Trace(context.Background(), "disabled.span", func(ctx context.Context) error {
		ran = true
		traceID, spanID = GetTraceContext(ctx)
		return nil
	})
	if err != nil {
		t.Fatalf("Trace returned error: %v", err)
	}
	if !ran {
		t.Fatal("expected fn to run when tracing is disabled")
	}
	if traceID != "" || spanID != "" {
		t.Fatalf("expected no trace context when tracing disabled, got %q/%q", traceID, spanID)
	}
	if got := GetHealthSnapshot().TracesEmitted; got != 0 {
		t.Fatalf("expected disabled tracing not to increment emitted spans, got %d", got)
	}
}

// ── 5. Span methods don't panic ───────────────────────────────────────────────

func TestNoopSpan_Methods_NoPanic(t *testing.T) {
	s := &_noopSpan{traceID: "abc", spanID: "def"}
	s.End()
	s.SetAttribute("key", "value")
	s.RecordError(errors.New("test error"))
}

// ── 6. _noopSpan.SpanID and TraceID return set values ────────────────────────

func TestNoopSpan_IDAccessors(t *testing.T) {
	s := &_noopSpan{traceID: "trace-123", spanID: "span-456"}
	if s.TraceID() != "trace-123" {
		t.Errorf("TraceID() = %q, want %q", s.TraceID(), "trace-123")
	}
	if s.SpanID() != "span-456" {
		t.Errorf("SpanID() = %q, want %q", s.SpanID(), "span-456")
	}
}

// ── 7. GetTraceContext on context without trace returns empty strings ─────────

func TestGetTraceContext_Empty(t *testing.T) {
	traceID, spanID := GetTraceContext(context.Background())
	if traceID != "" || spanID != "" {
		t.Errorf("expected empty strings, got traceID=%q spanID=%q", traceID, spanID)
	}
}

// ── 8. SetTraceContext + GetTraceContext round-trip ───────────────────────────

func TestSetGetTraceContext_RoundTrip(t *testing.T) {
	ctx := SetTraceContext(context.Background(), "t-id-1", "s-id-1")
	traceID, spanID := GetTraceContext(ctx)
	if traceID != "t-id-1" {
		t.Errorf("traceID = %q, want %q", traceID, "t-id-1")
	}
	if spanID != "s-id-1" {
		t.Errorf("spanID = %q, want %q", spanID, "s-id-1")
	}
}

// ── 9. Trace wraps fn and fn receives context with trace IDs set ──────────────

func TestTrace_ContextHasTraceIDs(t *testing.T) {
	var capturedTraceID, capturedSpanID string
	err := Trace(context.Background(), "op", func(ctx context.Context) error {
		capturedTraceID, capturedSpanID = GetTraceContext(ctx)
		return nil
	})
	if err != nil {
		t.Fatalf("Trace returned unexpected error: %v", err)
	}
	if capturedTraceID == "" {
		t.Error("expected non-empty traceID inside fn")
	}
	if capturedSpanID == "" {
		t.Error("expected non-empty spanID inside fn")
	}
}

// ── 10. Trace propagates fn error ─────────────────────────────────────────────

func TestTrace_PropagatesError(t *testing.T) {
	sentinel := errors.New("fn error")
	err := Trace(context.Background(), "op", func(_ context.Context) error {
		return sentinel
	})
	if !errors.Is(err, sentinel) {
		t.Errorf("expected sentinel error, got %v", err)
	}
}

// ── 11. _storeDefaultTracer replaces GetTracer("") ────────────────────────────

func TestStoreDefaultTracer_Replaces(t *testing.T) {
	orig := GetTracer("")
	t.Cleanup(func() { SetDefaultTracer(orig) })

	custom := &_noopTracer{}
	SetDefaultTracer(custom)

	if GetTracer("") != custom {
		t.Error("SetDefaultTracer did not replace the package tracer")
	}
}

// ── 12. GetTracer returns GetTracer("") after replacement ─────────────────────

func TestGetTracer_ReturnsDefaultTracer(t *testing.T) {
	orig := GetTracer("")
	t.Cleanup(func() { SetDefaultTracer(orig) })

	custom := &_noopTracer{}
	SetDefaultTracer(custom)

	if GetTracer("any") != custom {
		t.Error("GetTracer did not return the updated tracer")
	}
}

func TestNoopTraceKeepsBoundTraceID(t *testing.T) {
	parent := BindPropagationContext(context.Background(), PropagationContext{Traceparent: validTraceparent()})
	if err := Trace(parent, "child", func(ctx context.Context) error {
		traceID, spanID := GetTraceContext(ctx)
		if traceID != _validTraceID || !_isValidSpanID(spanID) || spanID == _validSpanID {
			t.Fatalf("invalid child context %s/%s", traceID, spanID)
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	if tid, sid := GetTraceContext(parent); tid != _validTraceID || sid != _validSpanID {
		t.Errorf("expected remote context unchanged, got %s/%s", tid, sid)
	}
}

type optionsTestTracer struct {
	opts SpanOptions
}

func (tr *optionsTestTracer) Start(ctx context.Context, name string) (context.Context, Span) {
	return (&_noopTracer{}).Start(ctx, name)
}

func (tr *optionsTestTracer) StartWithOptions(ctx context.Context, name string, opts SpanOptions) (context.Context, Span) {
	tr.opts = opts
	return tr.Start(ctx, name)
}

func TestTraceWithOptionsAndGates(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	ctx := context.Background()
	opts := SpanOptions{Kind: SpanKindClient, Attributes: map[string]any{"test": 42}}
	tracer := &optionsTestTracer{}
	for _, tr := range []Tracer{&_noopTracer{}, tracer} {
		SetDefaultTracer(tr)
		called := false
		if err := TraceWithOptions(ctx, "allowed", opts, func(ctx context.Context, span Span) error {
			called = true
			tid, sid := GetTraceContext(ctx)
			if span == nil || span.TraceID() != tid || span.SpanID() != sid {
				t.Error("missing span or wrong IDs")
			}
			return nil
		}); err != nil || !called {
			t.Fatalf("callback=%v err=%v", called, err)
		}
	}
	if tracer.opts.Kind != SpanKindClient || tracer.opts.Attributes["test"] != 42 {
		t.Fatalf("lost options: %+v", tracer.opts)
	}
	SetQueuePolicy(QueuePolicy{TracesMaxSize: 1})
	ticket := TryAcquire(signalTraces)
	defer Release(ticket)
	want := errors.New("still called")
	if err := TraceWithOptions(ctx, "refused", opts, func(child context.Context, span Span) error {
		if child != ctx || span != nil {
			t.Error("refused span changed the context")
		}
		return want
	}); err != want {
		t.Fatalf("lost error %v", err)
	}
}
