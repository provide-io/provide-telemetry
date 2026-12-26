// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"log/slog"
	"math"
	"path/filepath"
	"reflect"
	"regexp"
	"runtime"
	"strings"
	"testing"

	"github.com/provide-io/provide-telemetry/go/internal/levelcore"
)

// The exact limits, first and last characters and empty inputs that sit on
// either side of a comparison.

func TestEndpoint_PortAndHostEdges(t *testing.T) {
	for endpoint, valid := range map[string]bool{
		"http://host:1":     true,
		"http://host:65535": true,
		"http://host:65536": false,
		"http://host:0":     false,
		"http://[::]":       true, // the colon before the bracket is part of the address
		"http://[::]:":      false,
		"http://host:":      false,
	} {
		if _, err := _validatedSignalEndpointURL(endpoint, "/v1/logs"); (err == nil) != valid {
			t.Errorf("%s: err = %v, want valid = %v", endpoint, err, valid)
		}
	}
}

func TestEndpoint_QueryStaysBehindTheSignalPath(t *testing.T) {
	if got := _signalEndpointURL("http://host:4318?tenant=a", "/v1/logs"); got != "http://host:4318/v1/logs?tenant=a" {
		t.Fatalf("got %q", got)
	}
}

func TestHarden_DepthCountsThroughListsAndStructs(t *testing.T) {
	type inner struct{ Value any }
	limits := Limits{MaxDepth: 2}
	if got, want := Harden([]any{[]any{[]any{1}}}, limits), []any{[]any{Redacted}}; !reflect.DeepEqual(got, want) {
		t.Errorf("lists: got %#v, want %#v", got, want)
	}
	got := Harden(inner{Value: inner{Value: inner{Value: 1}}}, limits)
	want := map[string]any{"Value": map[string]any{"Value": Redacted}}
	if !reflect.DeepEqual(got, want) {
		t.Errorf("structs: got %#v, want %#v", got, want)
	}
}

func TestHarden_ValueAtTheLengthLimitIsUntouched(t *testing.T) {
	limits := Limits{MaxDepth: 8, MaxValueLength: 4}
	if got := Harden("abcd", limits); got != "abcd" {
		t.Errorf("at the limit: got %q", got)
	}
	if got := Harden("abcde", limits); got != "abcd..." {
		t.Errorf("past the limit: got %q", got)
	}
}

func TestHarden_ZeroAttrCountKeepsEveryKey(t *testing.T) {
	in := map[string]any{"a": "1", "b": "2"}
	if got := Harden(in, Limits{MaxDepth: 8}); !reflect.DeepEqual(got, map[string]any{"a": "1", "b": "2"}) {
		t.Fatalf("got %#v", got)
	}
}

func TestGetSecretPatterns_MoreCustomThanBuiltin(t *testing.T) {
	resetPII(t)
	count := len(_secretPatterns) + 1
	for i := range count {
		RegisterSecretPattern(fmt.Sprintf("custom-%d", i), regexp.MustCompile("x"))
	}
	if got := len(GetSecretPatterns()); got != len(_secretPatterns)+count {
		t.Fatalf("got %d patterns", got)
	}
}

func TestBuildQueue_ZeroIsUnlimited(t *testing.T) {
	if _buildQueue(0) != nil {
		t.Error("size 0 must mean no queue, not one that is always full")
	}
	if got := cap(_buildQueue(1)); got != 1 {
		t.Errorf("size 1: capacity %d", got)
	}
}

func TestCanonicalJSON_Edges(t *testing.T) {
	if got := string(appendCanonicalString(nil, "a b\x1f")); got != `"a b\u001f"` {
		t.Errorf("a space is not a control character: got %s", got)
	}
	digits := strings.Repeat("1", 22)
	if got := canonicalDigits(digits, 21); got != digits[:21]+".1" {
		t.Errorf("21 integer digits stay positional: got %s", got)
	}
	if got := canonicalExponent(0); got != "+0" {
		t.Errorf("canonicalExponent(0) = %s", got)
	}
	if got := canonicalNumber(math.Copysign(0, -1)); got != "0" {
		t.Errorf("negative zero = %s", got)
	}
}

func TestMaskHeaderValue_EightCharactersShowFour(t *testing.T) {
	if got := maskHeaderValue("12345678"); got != "1234****" {
		t.Errorf("8 characters: got %q", got)
	}
	if got := maskHeaderValue("1234567"); got != "****" {
		t.Errorf("7 characters: got %q", got)
	}
}

func TestCallsiteBaseName_SeparatorInFirstPosition(t *testing.T) {
	if got := _callsiteBaseName("/main.go"); got != "main.go" {
		t.Fatalf("got %q", got)
	}
}

func TestRetainSinkBuffer_UpToTheLimit(t *testing.T) {
	if !_retainSinkBuffer(_sinkBufferMaxRetain) {
		t.Error("a buffer at the limit is kept")
	}
	if _retainSinkBuffer(_sinkBufferMaxRetain + 1) {
		t.Error("a buffer past the limit is dropped")
	}
}

func TestSeverityName_OutOfRangeIsInfo(t *testing.T) {
	if got := (levelcore.Critical + 1).Name(); got != "INFO" {
		t.Fatalf("got %q", got)
	}
}

func TestExtractNames_SeparatorInFirstPosition(t *testing.T) {
	for file, want := range map[string]string{"/main.go": "main", ".go": ""} {
		if got := _extractBasename(file); got != want {
			t.Errorf("_extractBasename(%q) = %q, want %q", file, got, want)
		}
	}
	if got := _extractFuncName(".run"); got != "run" {
		t.Errorf("_extractFuncName(.run) = %q", got)
	}
}

//go:noinline
func _frameA(pcs []uintptr) int { return runtime.Callers(2, pcs) }

//go:noinline
func _frameB(pcs []uintptr) int { return _frameA(pcs) + 0 }

//go:noinline
func _frameC(pcs []uintptr) int { return _frameB(pcs) + 0 }

//go:noinline
func _frameD(pcs []uintptr) int { return _frameC(pcs) + 0 }

func TestComputeErrorFingerprint_UsesTheTopThreeFrames(t *testing.T) {
	_, file, _, _ := runtime.Caller(0)
	base := strings.TrimSuffix(filepath.Base(file), ".go")
	pcs := make([]uintptr, 8)
	pcs = pcs[:_frameD(pcs)]
	frames := []string{base + ":_frameb", base + ":_framec", base + ":_framed"}

	if got, want := ComputeErrorFingerprint("ValueError", pcs), ComputeErrorFingerprintFromParts("ValueError", frames); got != want {
		t.Errorf("deep stack: got %s, want the hash of %v", got, frames)
	}
	if got, want := ComputeErrorFingerprint("ValueError", pcs[:1]), ComputeErrorFingerprintFromParts("ValueError", frames[:1]); got != want {
		t.Errorf("one frame: got %s, want the hash of %v", got, frames[:1])
	}
	if got, want := ComputeErrorFingerprint("ValueError", nil), ComputeErrorFingerprintFromParts("ValueError", nil); got != want {
		t.Errorf("no frames: got %s, want %s", got, want)
	}
}

func TestBindPropagationContext_EitherIDIsEnough(t *testing.T) {
	outer := SetTraceContext(context.Background(), "outer-trace", "outer-span")
	for _, tc := range []struct{ pc, want [2]string }{
		{[2]string{"t", ""}, [2]string{"t", ""}},
		{[2]string{"", "s"}, [2]string{"", "s"}},
		{[2]string{"", ""}, [2]string{"outer-trace", "outer-span"}},
	} {
		ctx := BindPropagationContext(outer, PropagationContext{TraceID: tc.pc[0], SpanID: tc.pc[1]})
		traceID, spanID := GetTraceContext(ctx)
		if [2]string{traceID, spanID} != tc.want {
			t.Errorf("bound %v: got %q, %q, want %v", tc.pc, traceID, spanID, tc.want)
		}
	}
}

func TestValidateRuntimeConfig_RejectsEachSignalsRetries(t *testing.T) {
	for field, set := range map[string]func(*TelemetryConfig){
		"LogsRetries":    func(c *TelemetryConfig) { c.Exporter.LogsRetries = -1 },
		"TracesRetries":  func(c *TelemetryConfig) { c.Exporter.TracesRetries = -1 },
		"MetricsRetries": func(c *TelemetryConfig) { c.Exporter.MetricsRetries = -1 },
	} {
		cfg := DefaultTelemetryConfig()
		set(cfg)
		if err := validateTelemetryConfig(cfg); err == nil || !strings.Contains(err.Error(), field) {
			t.Errorf("%s = -1: err = %v", field, err)
		}
	}
}

func TestGetRuntimeStatus_BeforeSetup_ReadsTheEnvironment(t *testing.T) {
	resetSetupState(t)
	t.Setenv("PROVIDE_TRACE_ENABLED", "false")
	if status := GetRuntimeStatus(); status.Signals.Traces || !status.Signals.Metrics {
		t.Fatalf("signals = %+v, want traces off and metrics on", status.Signals)
	}
}

func TestCheckColdDrift_NamesExactlyTheChangedFields(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	if _, err := SetupTelemetry(); err != nil {
		t.Fatal(err)
	}
	for want, change := range map[string]func(*TelemetryConfig){
		"":                func(*TelemetryConfig) {},
		"ServiceName":     func(c *TelemetryConfig) { c.ServiceName += "x" },
		"Environment":     func(c *TelemetryConfig) { c.Environment += "x" },
		"Version":         func(c *TelemetryConfig) { c.Version += "x" },
		"Tracing.Enabled": func(c *TelemetryConfig) { c.Tracing.Enabled = !c.Tracing.Enabled },
		"Metrics.Enabled": func(c *TelemetryConfig) { c.Metrics.Enabled = !c.Metrics.Enabled },
	} {
		records := &_contextHandler{}
		SetLogger(slog.New(records))
		_setupMu.Lock()
		next := cloneTelemetryConfig(_runtimeCfg)
		change(next)
		_checkColdDrift(next)
		_setupMu.Unlock()
		got := []string{}
		for _, r := range records.records {
			got = append(got, fmt.Sprint(_attrsToMap(r)["fields"]))
		}
		expected := []string{want}
		if want == "" {
			expected = []string{} // no drift, no warning at all
		}
		if !reflect.DeepEqual(got, expected) {
			t.Errorf("changed %q: warned about %q", want, got)
		}
	}
}

// _contextHandler keeps the records and the contexts it is given.
type _contextHandler struct {
	records  []slog.Record
	contexts []context.Context
}

func (h *_contextHandler) Enabled(context.Context, slog.Level) bool { return true }
func (h *_contextHandler) Handle(ctx context.Context, r slog.Record) error {
	h.records = append(h.records, r)
	h.contexts = append(h.contexts, ctx)
	return nil
}
func (h *_contextHandler) WithAttrs([]slog.Attr) slog.Handler { return h }
func (h *_contextHandler) WithGroup(string) slog.Handler      { return h }

func TestLogDepth_PassesTheCallersContextOn(t *testing.T) {
	type key struct{}
	records := &_contextHandler{}
	ctx := context.WithValue(context.Background(), key{}, "kept")
	LogDepth(ctx, slog.New(records), slog.LevelInfo, 0, "depth.context")
	if len(records.contexts) != 1 || records.contexts[0].Value(key{}) != "kept" {
		t.Fatalf("contexts = %v", records.contexts)
	}
}

// _errorSpan and _errorTracer keep what Trace reports to a span.
type _errorSpan struct {
	_noopSpan
	errs []error
}

func (s *_errorSpan) RecordError(err error) { s.errs = append(s.errs, err) }

type _errorTracer struct{ span *_errorSpan }

func (tr *_errorTracer) Start(ctx context.Context, _ string) (context.Context, Span) {
	return ctx, tr.span
}

func TestTrace_RecordsOnlyAFailureOnTheSpan(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	span := &_errorSpan{}
	SetDefaultTracer(&_errorTracer{span: span})

	if err := Trace(context.Background(), "ok", func(context.Context) error { return nil }); err != nil {
		t.Fatal(err)
	}
	if len(span.errs) != 0 {
		t.Fatalf("a success was recorded as %v", span.errs)
	}
	boom := errors.New("boom")
	if err := Trace(context.Background(), "fails", func(context.Context) error { return boom }); !errors.Is(err, boom) {
		t.Fatalf("err = %v", err)
	}
	if len(span.errs) != 1 || !errors.Is(span.errs[0], boom) {
		t.Fatalf("recorded %v, want the one failure", span.errs)
	}
}

func TestUnregisterBackend_OnlyTheActiveOneChangesTheSelection(t *testing.T) {
	resetSetupState(t)
	idle, active := &_fakeBackend{}, &_fakeBackend{}
	RegisterBackend("test-idle", idle)
	RegisterBackend("test-active", active)
	t.Cleanup(func() {
		UnregisterBackend("test-idle")
		UnregisterBackend("test-active")
	})
	UnregisterBackend("test-idle")
	if _activeBackend() != Backend(active) {
		t.Error("removing an idle backend must keep the active one")
	}
	UnregisterBackend("test-active")
	if _activeBackend() != nil {
		t.Error("removing the active backend must leave none")
	}
}

func TestEffectiveTracer_AsksTheBackendByServiceName(t *testing.T) {
	resetSetupState(t)
	backend := &_fakeBackend{}
	RegisterBackend("test-named", backend)
	t.Cleanup(func() {
		UnregisterBackend("test-named")
		resetSetupState(t)
	})
	name := "orders"
	previous := _backendTracerName.Swap(&name)
	t.Cleanup(func() { _backendTracerName.Store(previous) })
	SetDefaultTracer(&_noopTracer{})
	if tracer, ok := _effectiveTracer().(*_fakeBackendTracer); !ok || tracer.name != name {
		t.Fatalf("tracer = %#v, want the backend's tracer for %q", _effectiveTracer(), name)
	}
}

func TestBaseLogHandler_RendersTheLevelsSlogHasNoNameFor(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	for level, want := range map[slog.Level]string{LevelTrace: "TRACE", slog.LevelInfo: "INFO", LevelCritical: "CRITICAL"} {
		var out bytes.Buffer
		_installLogSink(&out)
		cfg := DefaultTelemetryConfig()
		cfg.Logging.Format = LogFormatJSON
		slog.New(_baseLogHandler(cfg)).Log(context.Background(), level, "level.named")
		var record map[string]any
		if err := json.Unmarshal(out.Bytes(), &record); err != nil {
			t.Fatalf("not JSON: %v: %s", err, out.String())
		}
		if record["level"] != want {
			t.Errorf("level %d rendered as %v, want %s", level, record["level"], want)
		}
	}
}
