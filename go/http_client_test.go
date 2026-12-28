// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"errors"
	"net/http"
	"net/url"
	"reflect"
	"strings"
	"testing"
)

type testRoundTrip func(*http.Request) (*http.Response, error)

func (f testRoundTrip) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestHTTPClientWithFallback(t *testing.T) {
	tracer := httpTracer(t)
	req, err := http.NewRequest("GET", "https://user:pw@api.example/items/42?q=secret#fragment", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header = nil
	response := &http.Response{StatusCode: 400}
	base := testRoundTrip(func(out *http.Request) (*http.Response, error) {
		if out == req || out.URL.String() != req.URL.String() || out.URL == req.URL {
			t.Error("request not cloned correctly")
		}
		tid, sid := GetTraceContext(out.Context())
		if !_isValidTraceID(tid) || !_isValidSpanID(sid) || out.Header.Get("Traceparent") != "00-"+tid+"-"+sid+"-01" {
			t.Errorf("bad propagation: %v", out.Header)
		}
		return response, nil
	})
	transport := NewHTTPTransport(NewHTTPTransport(base))
	resp, err := transport.RoundTrip(req)
	if resp != response || err != nil || req.Header != nil {
		t.Errorf("changed caller: %+v %v", resp, err)
	}
	if len(tracer.spans) != 1 || GetHealthSnapshot().MetricsEmitted != 1 {
		t.Fatal("missing or duplicate telemetry")
	}
	s := tracer.spans[0]
	want := map[string]any{"http.request.method": "GET", "url.full": "https://api.example/items/42", "server.address": "api.example", "server.port": int64(443), "http.response.status_code": int64(400), "error.type": "400"}
	if s.name != "GET" || !s.errorStatus || !s.ended || s.exception != "" || !reflect.DeepEqual(s.attrs, want) {
		t.Errorf("bad client span %+v", s)
	}
	(&http.Client{Transport: transport}).CloseIdleConnections()
	if NewHTTPTransport(nil).(*_httpTransport).base != http.DefaultTransport {
		t.Error("default transport lost")
	}
}

func TestHTTPClientSkipExisting(t *testing.T) {
	tracer := httpTracer(t)
	for _, key := range []string{"Traceparent", "tRaCePaReNt"} {
		req, _ := http.NewRequest("GET", "https://api.example", nil)
		req.Header[key] = []string{"already-instrumented"}
		sentinel := errors.New("no connection")
		base := testRoundTrip(func(out *http.Request) (*http.Response, error) {
			if out != req || out.Header[key][0] != "already-instrumented" {
				t.Error("existing instrumentation changed")
			}
			return nil, sentinel
		})
		if _, err := NewHTTPTransport(base).RoundTrip(req); err != sentinel {
			t.Errorf("error changed: %v", err)
		}
	}
	if len(tracer.spans) != 0 || GetHealthSnapshot().MetricsEmitted != 0 {
		t.Fatal("unexpected instrumentation")
	}
}

func TestHTTPClientBoundWithoutSpan(t *testing.T) {
	tracer := httpTracer(t)
	_, _ = SetSamplingPolicy(signalTraces, SamplingPolicy{DefaultRate: 0})
	ctx := BindPropagationContext(context.Background(), PropagationContext{Traceparent: validTraceparent()[:53] + "00"})
	req, _ := http.NewRequestWithContext(ctx, "POST", "http://api.example:8080", nil)
	req.Header.Set("Tracestate", "old=v")
	base := testRoundTrip(func(out *http.Request) (*http.Response, error) {
		if out.Header.Get("Traceparent") != validTraceparent()[:53]+"00" || out.Header.Get("Tracestate") != "" {
			t.Errorf("bad unsampled injection: %v", out.Header)
		}
		return &http.Response{StatusCode: 201}, nil
	})
	if _, err := NewHTTPTransport(base).RoundTrip(req); err != nil || len(tracer.spans) != 0 || GetHealthSnapshot().MetricsEmitted != 1 {
		t.Fatalf("lost request or independent duration: %v", err)
	}
	if len(req.Header) != 1 || req.Header.Get("Tracestate") != "old=v" {
		t.Fatal("caller headers modified")
	}
}

func TestHTTPClientErrorAndPanic(t *testing.T) {
	tracer := httpTracer(t)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	req, _ := http.NewRequestWithContext(ctx, "brew", "http://api.example:8080", nil)
	want := &url.Error{Op: "GET", URL: "secret", Err: context.Canceled}
	base := testRoundTrip(func(out *http.Request) (*http.Response, error) {
		cancel()
		if out.Context().Err() != context.Canceled {
			t.Error("cancel not forwarded")
		}
		return nil, want
	})
	if response, err := NewHTTPTransport(base).RoundTrip(req); err != want || response != nil {
		t.Errorf("changed response: %v %v", response, err)
	}
	func() {
		defer func() {
			if recover() != want {
				t.Error("panic not preserved")
			}
		}()
		_, _ = NewHTTPTransport(testRoundTrip(func(*http.Request) (*http.Response, error) { panic(want) })).RoundTrip(req)
	}()
	if len(tracer.spans) != 2 || GetHealthSnapshot().MetricsEmitted != 2 {
		t.Fatal("missing error telemetry")
	}
	for _, s := range tracer.spans {
		if s.name != "HTTP" || s.attrs[_httpMethod] != "_OTHER" || s.attrs["server.port"] != int64(8080) || !s.ended || !s.errorStatus || s.exception != "*url.Error" || s.attrs[_httpError] != s.exception || s.attrs[_httpStatus] != nil || strings.Contains(s.exception, "secret") {
			t.Errorf("bad transport error: %+v", s)
		}
	}
}

func TestHTTPClientErrorBoundaries(t *testing.T) {
	client := _httpObservation{metric: _httpClientDuration}
	for code, want := range map[int]string{399: "", 400: "400", 499: "499", 500: "500", 599: "599", 600: ""} {
		if got := client.errorType(code, nil); got != want {
			t.Errorf("client %d got %s", code, got)
		}
	}
}

func TestHTTPClientInvalidRequestPassesThrough(t *testing.T) {
	tracer := httpTracer(t)
	req := &http.Request{}
	want := errors.New("bad URL")
	base := testRoundTrip(func(r *http.Request) (*http.Response, error) {
		if r != req {
			t.Fatal("invalid request changed")
		}
		return nil, want
	})
	if _, err := NewHTTPTransport(base).RoundTrip(req); err != want || len(tracer.spans) != 0 {
		t.Fatalf("unexpected behavior %v", err)
	}
}

func TestHTTPClientDefaultAndExplicitPorts(t *testing.T) {
	for raw, want := range map[string]int{
		"http://api.example": 80, "https://api.example": 443,
		"http://[::1]:8080/": 8080, "https://api.example:8443": 8443,
	} {
		u, err := url.Parse(raw)
		if err != nil {
			t.Fatal(err)
		}
		if got := _httpPort(u); got != want {
			t.Errorf("port for %q = %d, want %d", raw, got, want)
		}
	}
}
