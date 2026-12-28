// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package otel

import (
	"context"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"reflect"
	"testing"

	telemetry "github.com/provide-io/provide-telemetry/go"
	"go.opentelemetry.io/otel/attribute"
	"go.opentelemetry.io/otel/codes"
	sdkmetric "go.opentelemetry.io/otel/sdk/metric"
	"go.opentelemetry.io/otel/sdk/metric/metricdata"
	"go.opentelemetry.io/otel/sdk/trace/tracetest"
	"go.opentelemetry.io/otel/trace"
	"gopkg.in/yaml.v3"
)

type httpCase struct {
	ID, Method, URL, Route string
	Status                 int
	SpanName               string         `yaml:"span_name"`
	ErrorStatus            bool           `yaml:"error_status"`
	Attributes             map[string]any `yaml:"span_attributes"`
}

func httpFixtures(t *testing.T, side string) []httpCase {
	t.Helper()
	raw, err := os.ReadFile("../../spec/request_tracing_fixtures.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var fixtures struct{ Server, Client []httpCase }
	if err := yaml.Unmarshal(raw, &fixtures); err != nil || len(fixtures.Server) == 0 || len(fixtures.Client) == 0 {
		t.Fatalf("bad HTTP fixtures: %v", err)
	}
	if side == "server" {
		return fixtures.Server
	}
	return fixtures.Client
}

func httpRecorder(t *testing.T) (*tracetest.InMemoryExporter, *sdkmetric.ManualReader) {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	tp, exp := newInMemoryTP()
	reader := sdkmetric.NewManualReader()
	mp := sdkmetric.NewMeterProvider(sdkmetric.WithReader(reader))
	if _, err := telemetry.SetupTelemetry(telemetry.WithTracerProvider(tp), telemetry.WithMeterProvider(mp)); err != nil {
		t.Fatal(err)
	}
	return exp, reader
}

func httpAttrs(kvs []attribute.KeyValue) map[string]any {
	out := map[string]any{}
	for _, kv := range kvs {
		out[string(kv.Key)] = kv.Value.AsInterface()
	}
	return out
}

func (tc httpCase) check(t *testing.T, exp *tracetest.InMemoryExporter, reader *sdkmetric.ManualReader, kind trace.SpanKind) tracetest.SpanStub {
	t.Helper()
	spans := exp.GetSpans()
	if len(spans) != 1 {
		t.Fatalf("expected one span, got %v", spans)
	}
	s := spans[0]
	if s.SpanKind != kind || s.Name != tc.SpanName || (s.Status.Code == codes.Error) != tc.ErrorStatus || len(s.Events) != 0 {
		t.Errorf("unexpected HTTP span: %+v", s)
	}
	want := map[string]any{}
	for key, value := range tc.Attributes {
		switch v := value.(type) {
		case nil:
		case int:
			want[key] = int64(v)
		default:
			want[key] = v
		}
	}
	if attrs := httpAttrs(s.Attributes); !reflect.DeepEqual(attrs, want) {
		t.Errorf("span attributes %v, want %v", attrs, want)
	}
	delete(want, "url.path")
	delete(want, "url.full")
	var rm metricdata.ResourceMetrics
	if err := reader.Collect(context.Background(), &rm); err != nil {
		t.Fatal(err)
	}
	if len(rm.ScopeMetrics) != 1 || len(rm.ScopeMetrics[0].Metrics) != 1 {
		t.Fatalf("expected a single metric: %+v", rm)
	}
	m := rm.ScopeMetrics[0].Metrics[0]
	h, ok := m.Data.(metricdata.Histogram[float64])
	if !ok || len(h.DataPoints) != 1 || m.Name != "http."+kind.String()+".request.duration" || m.Unit != "s" {
		t.Fatalf("bad duration histogram: %+v", m)
	}
	dp := h.DataPoints[0]
	bounds := []float64{0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10}
	if dp.Count != 1 || dp.Sum < 0 || !reflect.DeepEqual(dp.Bounds, bounds) || !reflect.DeepEqual(httpAttrs(dp.Attributes.ToSlice()), want) {
		t.Errorf("duration %+v, want labels %v and bounds %v", dp, want, bounds)
	}
	return s
}

func TestHTTPServerFixtures(t *testing.T) {
	for _, tc := range httpFixtures(t, "server") {
		t.Run(tc.ID, func(t *testing.T) {
			exp, reader := httpRecorder(t)
			handler := http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(tc.Status) })
			var next http.Handler = handler
			if tc.Route != "" {
				mux := http.NewServeMux()
				mux.Handle(tc.Method+" shop.example"+tc.Route, handler)
				next = mux
			}
			req := httptest.NewRequest(tc.Method, tc.URL, nil)
			req.Header.Set("traceparent", remotePrefix+"01")
			resp := httptest.NewRecorder()
			telemetry.HTTPMiddleware(next).ServeHTTP(resp, req)
			if resp.Code != tc.Status || req.Pattern != "" {
				t.Errorf("response changed or pattern leaked: %d %q", resp.Code, req.Pattern)
			}
			s := tc.check(t, exp, reader, trace.SpanKindServer)
			if !s.Parent.IsRemote() || s.Parent.SpanID().String() != remoteSpanID || s.SpanContext.TraceID().String() != remoteTraceID {
				t.Errorf("server did not join remote caller: %+v", s)
			}
		})
	}
}

func TestHTTPServerExistingInstrumentation(t *testing.T) {
	exp := traceRecorder(t)
	ctx, span := _loadTracerProvider().Tracer("external").Start(context.Background(), "host")
	defer span.End()
	req := httptest.NewRequestWithContext(ctx, "GET", "/", nil)
	req.Header.Set("traceparent", remotePrefix+"01")
	req.Header.Set("x-request-id", "abc")
	req.Header.Set("baggage", "session_id=xyz,user=secret")
	telemetry.HTTPMiddleware(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		fields := telemetry.GetBoundFields(r.Context())
		if fields["request_id"] != "abc" || fields["session_id"] != "xyz" || len(fields) != 2 {
			t.Errorf("wrong bound fields %v", fields)
		}
		if !trace.SpanContextFromContext(r.Context()).Equal(span.SpanContext()) {
			t.Error("replaced external span")
		}
	})).ServeHTTP(httptest.NewRecorder(), req)
	if len(exp.GetSpans()) != 0 || telemetry.GetHealthSnapshot().MetricsEmitted != 0 {
		t.Fatal("duplicated server instrumentation")
	}
}

func TestHTTPServerUntrustedPreExtractedParent(t *testing.T) {
	exp := traceRecorder(t)
	caller, _ := trace.TraceIDFromHex(remoteTraceID)
	sid, _ := trace.SpanIDFromHex(remoteSpanID)
	ctx := trace.ContextWithRemoteSpanContext(context.Background(), trace.NewSpanContext(trace.SpanContextConfig{TraceID: caller, SpanID: sid}))
	req := httptest.NewRequestWithContext(ctx, "GET", "/", nil)
	req.Header.Set("traceparent", remotePrefix+"00")
	telemetry.HTTPMiddleware(http.NotFoundHandler(), telemetry.WithTrustIncomingTrace(false)).ServeHTTP(httptest.NewRecorder(), req)
	if spans := exp.GetSpans(); len(spans) != 1 || spans[0].Parent.IsValid() || spans[0].SpanContext.TraceID() == caller {
		t.Fatalf("untrusted remote parent was followed: %+v", spans)
	}
}

func TestHTTPServerPanic(t *testing.T) {
	exp := traceRecorder(t)
	run := telemetry.HTTPMiddleware(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { panic("secret") }))
	func() {
		defer func() {
			if p := recover(); p != "secret" {
				t.Errorf("panic changed: %v", p)
			}
		}()
		run.ServeHTTP(httptest.NewRecorder(), httptest.NewRequest("GET", "/foo?secret=bad", nil))
	}()
	spans := exp.GetSpans()
	if len(spans) != 1 || spans[0].Status.Code != codes.Error || len(spans[0].Events) != 1 || spans[0].Status.Description != "" {
		t.Fatalf("missing panic information: %+v", spans)
	}
	s := spans[0]
	if s.Events[0].Name != "exception" || !reflect.DeepEqual(httpAttrs(s.Events[0].Attributes), map[string]any{"exception.type": "string"}) || httpAttrs(s.Attributes)["error.type"] != "string" || httpAttrs(s.Attributes)["http.response.status_code"] != nil {
		t.Errorf("unexpected exception details: %+v", s)
	}
}

type httpClientStub func(*http.Request) (*http.Response, error)

func (f httpClientStub) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestHTTPClientFixtures(t *testing.T) {
	for _, tc := range httpFixtures(t, "client") {
		t.Run(tc.ID, func(t *testing.T) {
			exp, reader := httpRecorder(t)
			req, err := http.NewRequestWithContext(remoteContext("01"), tc.Method, tc.URL, nil)
			if err != nil {
				t.Fatal(err)
			}
			req.Header.Set("Tracestate", "stale=state")
			var sent *http.Request
			expected := &http.Response{StatusCode: tc.Status}
			base := httpClientStub(func(r *http.Request) (*http.Response, error) { sent = r; return expected, nil })
			res, err := telemetry.NewHTTPTransport(base).RoundTrip(req)
			if err != nil || res != expected || sent == nil || sent == req || req.Header.Get("Traceparent") != "" || req.Header.Get("Tracestate") != "stale=state" {
				t.Fatalf("request or response changed: %v %v", res, err)
			}
			span := tc.check(t, exp, reader, trace.SpanKindClient)
			want := "00-" + remoteTraceID + "-" + span.SpanContext.SpanID().String() + "-01"
			if span.Parent.SpanID().String() != remoteSpanID || sent.Header.Get("Traceparent") != want || sent.Header.Get("Tracestate") != "vendor=a" {
				t.Errorf("wrong client propagation: %v", sent.Header)
			}
		})
	}
}

func TestHTTPClientErrorIsPrivate(t *testing.T) {
	exp := traceRecorder(t)
	sentinel := &url.Error{Op: "GET", URL: "https://example.org?token=secret", Err: context.Canceled}
	req, _ := http.NewRequest("GET", "https://example.org", nil)
	base := httpClientStub(func(*http.Request) (*http.Response, error) { return nil, sentinel })
	resp, err := telemetry.NewHTTPTransport(base).RoundTrip(req)
	if resp != nil || err != sentinel {
		t.Fatalf("response or error changed: %v %v", resp, err)
	}
	spans := exp.GetSpans()
	if len(spans) != 1 || spans[0].Status.Code != codes.Error || spans[0].Status.Description != "" || len(spans[0].Events) != 1 || telemetry.GetHealthSnapshot().MetricsEmitted != 1 {
		t.Fatalf("bad transport error span: %+v", spans)
	}
	s := spans[0]
	if s.Events[0].Name != "exception" || !reflect.DeepEqual(httpAttrs(s.Events[0].Attributes), map[string]any{"exception.type": "*url.Error"}) || httpAttrs(s.Attributes)["error.type"] != "*url.Error" || httpAttrs(s.Attributes)["http.response.status_code"] != nil {
		t.Errorf("unexpected exception details: %+v", s)
	}
}

func TestHTTPClientUnsampled(t *testing.T) {
	exp := traceRecorder(t)
	req, _ := http.NewRequestWithContext(remoteContext("00"), "GET", "http://api.example/", nil)
	base := httpClientStub(func(r *http.Request) (*http.Response, error) {
		sc := trace.SpanContextFromContext(r.Context())
		if sc.IsSampled() || sc.SpanID().String() == remoteSpanID || r.Header.Get("Traceparent") != "00-"+remoteTraceID+"-"+sc.SpanID().String()+"-00" {
			t.Errorf("bad unsampled context: %v", r.Header)
		}
		return &http.Response{StatusCode: 200}, nil
	})
	if _, err := telemetry.NewHTTPTransport(base).RoundTrip(req); err != nil || len(exp.GetSpans()) != 0 || telemetry.GetHealthSnapshot().MetricsEmitted != 1 {
		t.Fatalf("lost independent duration metric on unsampled request: %v", err)
	}
}

func TestHTTPTraceAcrossServices(t *testing.T) {
	exp := traceRecorder(t)
	downstream := httptest.NewServer(telemetry.HTTPMiddleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { w.WriteHeader(204) })))
	defer downstream.Close()
	client := &http.Client{Transport: telemetry.NewHTTPTransport(nil)}
	defer client.CloseIdleConnections()
	handler := telemetry.HTTPMiddleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		req, err := http.NewRequestWithContext(r.Context(), "GET", downstream.URL, nil)
		if err != nil {
			t.Fatal(err)
		}
		res, err := client.Do(req)
		if err != nil {
			t.Fatal(err)
		}
		_ = res.Body.Close()
		w.WriteHeader(res.StatusCode)
	}))
	req := httptest.NewRequest("GET", "/order", nil)
	req.Header.Set("Traceparent", remotePrefix+"01")
	handler.ServeHTTP(httptest.NewRecorder(), req)
	spans := exp.GetSpans()
	if len(spans) != 3 || telemetry.GetHealthSnapshot().MetricsEmitted != 3 {
		t.Fatalf("expected three spans and durations: %+v", spans)
	}
	dest, call, source := spans[0], spans[1], spans[2]
	if !call.Parent.Equal(source.SpanContext) || dest.Parent.SpanID() != call.SpanContext.SpanID() || !dest.Parent.IsRemote() || dest.SpanContext.TraceID().String() != remoteTraceID {
		t.Errorf("broken parent chain: %+v", spans)
	}
}
