// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"bytes"
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

const followTraceEnv = "PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE"

func logParent(flags string) context.Context {
	return BindPropagationContext(context.Background(), PropagationContext{Traceparent: validTraceparent()[:53] + flags})
}

func TestLogSamplingFollowsBoundTraceWhenEnabled(t *testing.T) {
	for _, tc := range []struct {
		name, option, rate string
		ctx                context.Context
		want               bool
	}{
		{"off by default", "", "0", logParent("01"), false},
		{"disabled", "false", "1", logParent("00"), true},
		{"sampled", "true", "0", logParent("01"), true},
		{"unsampled", "1", "1", logParent("00"), false},
		{"sampled with other flag", "true", "0", logParent("03"), true},
		{"unsampled with other flag", "true", "1", logParent("02"), false},
		{"missing context", "true", "0", context.Background(), false},
		{"bad flags", "true", "1", logParent("zz"), true},
		{"bare IDs", "true", "0", SetTraceContext(context.Background(), _validTraceID, _validSpanID), false},
		{"different trace", "true", "0", SetTraceContext(logParent("01"), strings.Repeat("b", 32), _validSpanID), false},
		{"missing trace ID", "true", "0", SetTraceContext(logParent("01"), "", _validSpanID), false},
		{"invalid span ID", "true", "0", SetTraceContext(logParent("01"), _validTraceID, "short"), false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			t.Setenv(followTraceEnv, tc.option)
			t.Setenv("PROVIDE_SAMPLING_LOGS_RATE", tc.rate)
			var sink bytes.Buffer
			logger := setupWithSink(t, &sink)
			logger.InfoContext(tc.ctx, "correlated.event")
			GetLogger(tc.ctx, "bound").Info("bound.event")
			logs := sink.String()
			if strings.Contains(logs, "correlated.event") != tc.want || strings.Contains(logs, "bound.event") != tc.want {
				t.Errorf("want emitted=%v got %s", tc.want, logs)
			}
			snap := GetHealthSnapshot()
			if tc.want && (snap.LogsEmitted != 2 || snap.LogsDropped != 0) || !tc.want && (snap.LogsEmitted != 0 || snap.LogsDropped != 2) {
				t.Errorf("unexpected health: %+v", snap)
			}
		})
	}
}

func TestLogSamplingPreservesOtherGates(t *testing.T) {
	t.Setenv(followTraceEnv, "true")
	t.Setenv("PROVIDE_SAMPLING_LOGS_RATE", "0")
	var sink bytes.Buffer
	logger := setupWithSink(t, &sink)
	ctx := logParent("01")
	original := GetConsentLevel()
	defer SetConsentLevel(original)
	SetConsentLevel(ConsentNone)
	logger.InfoContext(ctx, "consent.refused")
	SetConsentLevel(ConsentFull)
	SetQueuePolicy(QueuePolicy{LogsMaxSize: 1})
	ticket := TryAcquire(signalLogs)
	logger.InfoContext(ctx, "backpressure.refused")
	Release(ticket)
	logger.InfoContext(ctx, "allowed.event", "password", "private-value")
	if logs := sink.String(); !strings.Contains(logs, "allowed.event") || strings.Contains(logs, "refused") || strings.Contains(logs, "private-value") {
		t.Errorf("wrong log gate behavior: %s", logs)
	}
	if snap := GetHealthSnapshot(); snap.LogsEmitted != 1 || snap.LogsDropped != 2 {
		t.Errorf("wrong health: %+v", snap)
	}
}

func TestTraceLogDecisionPrecedenceAndConfig(t *testing.T) {
	t.Setenv(followTraceEnv, "notabool")
	if _, err := ConfigFromEnv(); err == nil || !strings.Contains(err.Error(), followTraceEnv) {
		t.Fatalf("expected flag validation, got %v", err)
	}
	t.Setenv(followTraceEnv, "")
	t.Setenv("PROVIDE_SAMPLING_LOGS_RATE", "0")
	var sink bytes.Buffer
	setupWithSink(t, &sink)
	cfg := GetRuntimeConfig().Sampling
	if cfg.LogsFollowTrace {
		t.Fatal("trace-based sampling enabled by default")
	}
	cfg.LogsFollowTrace = true
	if err := UpdateRuntimeConfig(RuntimeOverrides{Sampling: &cfg}); err != nil {
		t.Fatal(err)
	}
	GetLogger(logParent("01"), "test").InfoContext(logParent("00"), "dropped.event")
	GetLogger(logParent("00"), "test").InfoContext(logParent("01"), "live.event")
	if strings.Contains(sink.String(), "dropped.event") || !strings.Contains(sink.String(), "live.event") {
		t.Fatalf("explicit log context must win: %s", sink.String())
	}
}

func TestHTTPLoggerBindsOnlyIDsAndTraceDecision(t *testing.T) {
	t.Setenv(followTraceEnv, "true")
	t.Setenv("PROVIDE_SAMPLING_LOGS_RATE", "0")
	var sink bytes.Buffer
	setupWithSink(t, &sink)
	req := httptest.NewRequest("GET", "/", nil)
	req.Header.Set("Traceparent", validTraceparent())
	req.Header.Set("X-Request-ID", "req-test")
	req.Header.Set("X-Session-ID", "session-test")
	HTTPMiddleware(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		logger := GetLogger(r.Context(), "http")
		logger.Info("bound.event")
		logger.InfoContext(r.Context(), "explicit.event")
	})).ServeHTTP(httptest.NewRecorder(), req)
	logs := sink.String()
	for _, part := range []string{"req-test", "session-test", _validTraceID} {
		if strings.Count(logs, part) != 2 {
			t.Errorf("wanted two occurrences of %q: %s", part, logs)
		}
	}
}

func TestExplicitRequestOverridesCapturedLogIDs(t *testing.T) {
	var sink bytes.Buffer
	setupWithSink(t, &sink)
	old := _bindRequestIDs(context.Background(), http.Header{"X-Request-Id": {"old-request"}, "X-Session-Id": {"old-session"}}, "")
	current := _bindRequestIDs(context.Background(), http.Header{"X-Request-Id": {"current-request"}}, "")
	GetLogger(old, "test").InfoContext(current, "event")
	if logs := sink.String(); !strings.Contains(logs, "current-request") || strings.Contains(logs, "old-") {
		t.Fatalf("wrong request fields %s", logs)
	}
}

func TestPartialTraceDoesNotInheritBoundDecision(t *testing.T) {
	fallback := _traceDecision{known: true, sampled: true}
	for _, ctx := range []context.Context{
		SetTraceContext(context.Background(), _validTraceID, ""),
		SetTraceContext(context.Background(), "", _validSpanID),
	} {
		if d := _decisionForLog(ctx, fallback); d.known {
			t.Error("partial context inherited stale sampled flag")
		}
	}
}
