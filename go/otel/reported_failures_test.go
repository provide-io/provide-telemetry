// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"bytes"
	"context"
	"crypto/tls"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"strings"
	"testing"
	"time"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/exporters/otlp/otlplog/otlploghttp"
	"go.opentelemetry.io/otel/exporters/otlp/otlptrace/otlptracehttp"
	sdklog "go.opentelemetry.io/otel/sdk/log"
	sdkmetric "go.opentelemetry.io/otel/sdk/metric"
	"go.opentelemetry.io/otel/sdk/metric/metricdata"
	sdktrace "go.opentelemetry.io/otel/sdk/trace"
)

// _loggedBy returns what the SDK logs while fn runs, and checks that the same
// failure without a logger does not panic.
func _loggedBy(t *testing.T, fn func()) string {
	t.Helper()
	previous := telemetry.Logger()
	defer telemetry.SetLogger(previous)
	telemetry.SetLogger(nil)
	fn()
	var out bytes.Buffer
	telemetry.SetLogger(slog.New(slog.NewTextHandler(&out, nil)))
	fn()
	return out.String()
}

func TestProviderInitFailuresAreLogged(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() {
		_newOTLPTraceExporter = _defaultOTLPTraceExporterFactory
		_newOTLPLogExporter = _defaultOTLPLogExporterFactory
		resetSetupState(t)
	})
	_newOTLPTraceExporter = func(context.Context, ...otlptracehttp.Option) (sdktrace.SpanExporter, error) {
		return nil, errors.New("no traces today")
	}
	_newOTLPLogExporter = func(context.Context, ...otlploghttp.Option) (sdklog.Exporter, error) {
		return nil, errors.New("no logs today")
	}
	cfg := telemetry.DefaultTelemetryConfig()
	cfg.Tracing.OTLPEndpoint = "http://collector:4318"
	cfg.Logging.OTLPEndpoint = "http://collector:4318"

	out := _loggedBy(t, func() { _setupTracerProvider(telemetry.BackendSetupState{}, cfg) })
	if !strings.Contains(out, "otel.tracer_provider_init_failed") || !strings.Contains(out, "no traces today") {
		t.Errorf("tracer failure logged as %q", out)
	}
	out = _loggedBy(t, func() { _setupLoggerProvider(telemetry.BackendSetupState{}, cfg) })
	if !strings.Contains(out, "otel.logger_provider_init_failed") || !strings.Contains(out, "no logs today") {
		t.Errorf("logger failure logged as %q", out)
	}
}

func TestPrometheusListenerFailuresAreLogged(t *testing.T) {
	_promReset(t)
	busy, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = busy.Close() })
	_listenerEnv(t, "")
	cfg, err := telemetry.ConfigFromEnv()
	if err != nil {
		t.Fatal(err)
	}
	cfg.Metrics.Prometheus.Port = busy.Addr().(*net.TCPAddr).Port
	out := _loggedBy(t, func() { _syncPromListener(cfg, func(string) {}) })
	if !strings.Contains(out, "otel.prometheus_listener_failed") {
		t.Errorf("bind failure logged as %q", out)
	}

	serveOn := func(stop func(*http.Server, net.Listener)) func() {
		return func() {
			ln, err := net.Listen("tcp", "127.0.0.1:0")
			if err != nil {
				t.Fatal(err)
			}
			server := &http.Server{ReadHeaderTimeout: time.Second}
			stop(server, ln)
			_serve(server, ln, false)
		}
	}
	out = _loggedBy(t, serveOn(func(_ *http.Server, ln net.Listener) { _ = ln.Close() }))
	if !strings.Contains(out, "otel.prometheus_listener_stopped") {
		t.Errorf("unexpected stop logged as %q", out)
	}
	out = _loggedBy(t, serveOn(func(server *http.Server, ln net.Listener) {
		_ = server.Close()
		_ = ln.Close()
	}))
	if out != "" {
		t.Errorf("a requested stop was logged as %q", out)
	}
}

func TestWarnListenerExposure_CleartextAuthOnlyWithUsersAndNoTLS(t *testing.T) {
	users := map[string][]byte{"u": nil}
	for name, tc := range map[string]struct {
		security *_webSecurity
		want     bool
	}{
		"users without TLS": {&_webSecurity{users: users}, true},
		"users with TLS":    {&_webSecurity{users: users, tlsConfig: &tls.Config{MinVersion: tls.VersionTLS12}}, false},
		"no users":          {&_webSecurity{}, false},
	} {
		out := _loggedBy(t, func() { _warnListenerExposure("127.0.0.1", tc.security) })
		if got := strings.Contains(out, "otel.prometheus_listener_cleartext_auth"); got != tc.want {
			t.Errorf("%s: warned = %v, want %v (%q)", name, got, tc.want, out)
		}
	}
}

func TestInstrumentsKeepDescriptionAndUnit(t *testing.T) {
	resetSetupState(t)
	reader := sdkmetric.NewManualReader()
	provider := sdkmetric.NewMeterProvider(sdkmetric.WithReader(reader))
	if _, err := telemetry.SetupTelemetry(telemetry.WithMeterProvider(provider)); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { resetSetupState(t) })

	ctx := context.Background()
	opts := telemetry.InstrumentOptions{Description: "what it counts", Unit: "By"}
	backend := &_backend{}
	counter, _ := backend.NewCounter("edge.counter", opts)
	gauge, _ := backend.NewGauge("edge.gauge", opts)
	histogram, _ := backend.NewHistogram("edge.histogram", opts)
	counter.Add(ctx, 1)
	gauge.Set(ctx, 1)
	histogram.Record(ctx, 1)

	var data metricdata.ResourceMetrics
	if err := reader.Collect(ctx, &data); err != nil {
		t.Fatal(err)
	}
	seen := 0
	for _, scope := range data.ScopeMetrics {
		for _, m := range scope.Metrics {
			if strings.HasPrefix(m.Name, "edge.") {
				seen++
				if m.Description != opts.Description || m.Unit != opts.Unit {
					t.Errorf("%s: description %q, unit %q", m.Name, m.Description, m.Unit)
				}
			}
		}
	}
	if seen != 3 {
		t.Errorf("collected %d of 3 instruments", seen)
	}
}
