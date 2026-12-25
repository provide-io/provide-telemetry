// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"net"
	"net/http"
	"net/http/httptest"
	"sync/atomic"
	"testing"
	"time"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/attribute"
	otellog "go.opentelemetry.io/otel/log"
	sdkmetric "go.opentelemetry.io/otel/sdk/metric"
)

// _failFastBudget is far below the 10 s per-attempt export timeout a retrying
// exporter would run to, and far above what one refused or rejected request takes.
const _failFastBudget = 3 * time.Second

func _exportOneSpan(t *testing.T, endpoint string) time.Duration {
	t.Helper()
	cfg := telemetry.DefaultTelemetryConfig()
	cfg.Tracing.OTLPEndpoint = endpoint
	cfg.Tracing.SampleRate = 1.0
	cfg.Sampling.TracesRate = 1.0

	tp, err := _buildDefaultTracerProvider(cfg)
	if err != nil {
		t.Fatalf("build provider: %v", err)
	}
	t.Cleanup(func() { _ = tp.Shutdown(context.Background()) })

	_, span := tp.Tracer("test").Start(context.Background(), "root.span")
	span.End()
	start := time.Now()
	_ = tp.ForceFlush(context.Background())
	return time.Since(start)
}

// An unreachable collector must cost one fast failed attempt, not an
// exporter-internal retry loop that runs to the export timeout and is then
// recorded as a timeout (which is what trips the circuit breaker).
func TestBuildDefaultTracerProvider_ConnectionRefusedFailsFast(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatalf("listen: %v", err)
	}
	endpoint := "http://" + ln.Addr().String()
	if err := ln.Close(); err != nil {
		t.Fatalf("close listener: %v", err)
	}

	if elapsed := _exportOneSpan(t, endpoint); elapsed > _failFastBudget {
		t.Fatalf("export to a refused port took %s, want under %s", elapsed, _failFastBudget)
	}
	health := telemetry.GetHealthSnapshot()
	if health.TracesExportFailures != 1 || health.TracesRetries != 0 {
		t.Fatalf("want 1 failure and 0 retries, got failures=%d retries=%d", health.TracesExportFailures, health.TracesRetries)
	}
	if state := telemetry.GetCircuitState("traces"); state.State != "closed" || state.OpenCount != 0 {
		t.Fatalf("a refused connection is not a timeout; circuit state = %+v", state)
	}
}

// A retryable status is one attempt too, for every signal: the retry count is
// the resilience policy's, and the default policy asks for none.
func TestOTLPExporters_RetryableStatusIsOneAttempt(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })

	var requests atomic.Int64
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		requests.Add(1)
		w.WriteHeader(http.StatusServiceUnavailable)
	}))
	t.Cleanup(server.Close)

	for signal, export := range map[string]func(*testing.T, string) time.Duration{
		"traces": _exportOneSpan, "metrics": _exportOneMetric, "logs": _exportOneLog,
	} {
		requests.Store(0)
		if elapsed := export(t, server.URL); elapsed > _failFastBudget {
			t.Fatalf("%s: export against a 503 took %s, want under %s", signal, elapsed, _failFastBudget)
		}
		if got := requests.Load(); got != 1 {
			t.Fatalf("%s: want exactly 1 request, got %d", signal, got)
		}
	}
	health := telemetry.GetHealthSnapshot()
	if health.TracesExportFailures != 1 || health.MetricsExportFailures != 1 || health.LogsExportFailures != 1 {
		t.Fatalf("want 1 export failure per signal, got %+v", health)
	}
}

func _exportOneMetric(t *testing.T, endpoint string) time.Duration {
	t.Helper()
	cfg := telemetry.DefaultTelemetryConfig()
	cfg.Metrics.OTLPEndpoint = endpoint
	reader, err := _newOTLPMetricsReader(cfg)
	if err != nil {
		t.Fatalf("build reader: %v", err)
	}
	mp := sdkmetric.NewMeterProvider(sdkmetric.WithReader(reader))
	counter, err := mp.Meter("test").Int64Counter("root.count")
	if err != nil {
		t.Fatalf("counter: %v", err)
	}
	counter.Add(context.Background(), 1)
	start := time.Now()
	_ = mp.ForceFlush(context.Background())
	return time.Since(start)
}

func _exportOneLog(t *testing.T, endpoint string) time.Duration {
	t.Helper()
	cfg := telemetry.DefaultTelemetryConfig()
	cfg.Logging.OTLPEndpoint = endpoint
	lp, err := _buildLoggerProvider(cfg)
	if err != nil {
		t.Fatalf("build provider: %v", err)
	}
	t.Cleanup(func() { _ = lp.Shutdown(context.Background()) })
	var record otellog.Record
	record.SetBody(attribute.StringValue("root.log"))
	lp.Logger("test").Emit(context.Background(), record)
	start := time.Now()
	_ = lp.ForceFlush(context.Background())
	return time.Since(start)
}
