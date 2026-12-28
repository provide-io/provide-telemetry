// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"bytes"
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"reflect"
	"strings"
	"testing"
)

type httpTestSpan struct {
	Span
	name        string
	errorStatus bool
	exception   string
	attrs       map[string]any
	ended       bool
}

func (s *httpTestSpan) SetAttribute(k string, v any)    { s.attrs[k] = v }
func (s *httpTestSpan) SetName(name string)             { s.name = name }
func (s *httpTestSpan) SetErrorStatus()                 { s.errorStatus = true }
func (s *httpTestSpan) RecordExceptionType(kind string) { s.exception = kind }
func (s *httpTestSpan) End()                            { s.ended = true }

type httpTestTracer struct{ spans []*httpTestSpan }

func (t *httpTestTracer) Start(ctx context.Context, name string) (context.Context, Span) {
	ctx, span := (&_noopTracer{}).Start(ctx, name)
	s := &httpTestSpan{Span: span, name: name, attrs: map[string]any{}}
	t.spans = append(t.spans, s)
	return ctx, s
}

func httpTracer(t *testing.T) *httpTestTracer {
	t.Helper()
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	tracer := &httpTestTracer{}
	SetDefaultTracer(tracer)
	return tracer
}

func TestHTTPServerContextAndLogs(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	var out bytes.Buffer
	cfg := DefaultTelemetryConfig()
	if _, err := SetupTelemetry(WithConfig(cfg), WithLogOutput(&out)); err != nil {
		t.Fatal(err)
	}
	tracer := &httpTestTracer{}
	SetDefaultTracer(tracer)
	req := httptest.NewRequest("GET", "https://shop.example/users/42?token=secret", nil)
	req.Header.Set("X-Request-Id", "r-id")
	req.Header.Set("Traceparent", validTraceparent())
	req.Header.Set("Baggage", "session_id=s-id;keep=1,password=secret")
	req.Header.Set("Authorization", "secret")
	mux := http.NewServeMux()
	mux.Handle("GET shop.example/users/{id}", HTTPMiddleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx := r.Context()
		tid, sid := GetTraceContext(ctx)
		if tid != _validTraceID || sid == _validSpanID || r.PathValue("id") != "42" || GetPropagationContext(ctx).Traceparent != validTraceparent() {
			t.Errorf("lost parent or route parameter: %v, %v", tid, sid)
		}
		if session, ok := GetSessionID(ctx); !ok || session != "s-id" {
			t.Errorf("session %q", session)
		}
		Logger().InfoContext(ctx, "http.request")
		_, _ = w.Write([]byte("result"))
		w.WriteHeader(503)
	})))
	rec := httptest.NewRecorder()
	HTTPMiddleware(mux).ServeHTTP(rec, req)
	if rec.Code != 200 || rec.Body.String() != "result" {
		t.Errorf("bad response: %v", rec)
	}
	if _, ok := GetSessionID(req.Context()); ok || len(GetBoundFields(req.Context())) != 0 || req.Pattern != "" {
		t.Error("request context leaked")
	}
	logs := out.String()
	for _, v := range []string{"request_id", "session_id", "r-id", "s-id", _validTraceID} {
		if !strings.Contains(logs, v) {
			t.Errorf("missing %s: %s", v, logs)
		}
	}
	if strings.Contains(logs, "secret") || strings.Contains(logs, "baggage") {
		t.Errorf("leaked headers: %s", logs)
	}
	if len(tracer.spans) != 1 || GetHealthSnapshot().MetricsEmitted != 1 {
		t.Fatal("nested middleware duplicated instrumentation")
	}
	span := tracer.spans[0]
	want := map[string]any{"http.request.method": "GET", "http.route": "/users/{id}", "url.path": "/users/42", "url.scheme": "https", "http.response.status_code": int64(200)}
	if !span.ended || span.name != "GET /users/{id}" || span.errorStatus || !reflect.DeepEqual(span.attrs, want) {
		t.Errorf("bad span: %+v", span)
	}
}

func TestHTTPServerTrustAndRefusal(t *testing.T) {
	tracer := httpTracer(t)
	for _, trust := range []bool{true, false} {
		req := httptest.NewRequest("BREW", "/raw", nil)
		req.Header.Set("Traceparent", validTraceparent())
		req.Header.Set("Baggage", "session_id=ignored")
		req.Header.Set("X-Session-Id", "session")
		req.Header.Set("X-Request-Id", "request")
		HTTPMiddleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			ctx := r.Context()
			tid, _ := GetTraceContext(ctx)
			if (tid == _validTraceID) != trust || (GetPropagationContext(ctx).Baggage != "") != trust {
				t.Error("trust option ignored")
			}
			fields := GetBoundFields(ctx)
			if fields["session_id"] != "session" || fields["request_id"] != "request" {
				t.Errorf("ID headers lost: %v", fields)
			}
			w.WriteHeader(500)
		}), WithTrustIncomingTrace(trust)).ServeHTTP(httptest.NewRecorder(), req)
	}
	if len(tracer.spans) != 2 {
		t.Fatalf("wanted two spans: %v", tracer.spans)
	}
	for _, span := range tracer.spans {
		if span.name != "HTTP" || span.attrs[_httpMethod] != "_OTHER" || span.attrs[_httpError] != "500" || !span.errorStatus || span.exception != "" {
			t.Errorf("wrong span: %+v", span)
		}
	}
	_, _ = SetSamplingPolicy(signalTraces, SamplingPolicy{DefaultRate: 0})
	req := httptest.NewRequest("GET", "/", nil)
	req.Header.Set("Baggage", "session_id=ignored")
	called := false
	HTTPMiddleware(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		called = true
		ctx := r.Context()
		fields := GetBoundFields(ctx)
		if !_isValidTraceID(fields["request_id"].(string)) || len(fields) != 1 {
			t.Errorf("bad fields: %v", fields)
		}
		if tid, _ := GetTraceContext(ctx); tid != "" {
			t.Errorf("unexpected ID: %v", tid)
		}
	}), WithTrustIncomingTrace(false)).ServeHTTP(httptest.NewRecorder(), req)
	if !called || len(tracer.spans) != 2 || GetHealthSnapshot().MetricsEmitted != 3 {
		t.Error("span refusal blocked request or metric")
	}
}

func TestHTTPServerCancellationAndPanic(t *testing.T) {
	tracer := httpTracer(t)
	req := httptest.NewRequest("POST", "/", nil)
	ctx, cancel := context.WithCancel(req.Context())
	defer cancel()
	run := HTTPMiddleware(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		cancel()
		if r.Context().Err() != context.Canceled {
			t.Error("lost cancellation")
		}
	}))
	run.ServeHTTP(httptest.NewRecorder(), req.WithContext(ctx))
	if len(tracer.spans) != 1 || !tracer.spans[0].ended || !tracer.spans[0].errorStatus || tracer.spans[0].attrs[_httpStatus] != nil || tracer.spans[0].exception == "" {
		t.Fatalf("bad canceled span: %+v", tracer.spans)
	}
	sentinel := errors.New("sensitive")
	SetDefaultTracer(&_noopTracer{})
	SetQueuePolicy(QueuePolicy{TracesMaxSize: 1})
	func() {
		defer func() {
			if recover() != sentinel {
				t.Error("panic was swallowed or changed")
			}
		}()
		HTTPMiddleware(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { panic(sentinel) })).ServeHTTP(httptest.NewRecorder(), req)
	}()
	ticket := TryAcquire(signalTraces)
	if ticket == nil || GetHealthSnapshot().MetricsEmitted != 2 {
		t.Error("leaked queue slot or missing metric")
	}
	Release(ticket)
}

type httpTraceBackend struct {
	_fakeBackend
	remote, valid, cleared bool
}

func (b *httpTraceBackend) CurrentTraceState(context.Context) (byte, string, bool, bool) {
	return 0, "active=state", b.remote, b.valid
}
func (b *httpTraceBackend) WithoutRemoteTrace(ctx context.Context) context.Context {
	b.cleared = true
	return ctx
}

func TestHTTPCoveredRequest(t *testing.T) {
	tracer := httpTracer(t)
	b := &httpTraceBackend{valid: true}
	RegisterBackend("http", b)
	t.Cleanup(func() { UnregisterBackend("http") })
	ctx := SetTraceContext(context.Background(), _validTraceID, _validSpanID)
	h := http.Header{}
	InjectTraceparent(ctx, h)
	if h.Get("Traceparent") != validTraceparent()[:53]+"00" || h.Get("Tracestate") != "active=state" {
		t.Errorf("bad live state: %v", h)
	}
	req := httptest.NewRequestWithContext(ctx, "GET", "/", nil)
	called := 0
	run := HTTPMiddleware(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		called++
		if GetBoundFields(r.Context())["request_id"] == nil {
			t.Error("did not bind IDs")
		}
		w.WriteHeader(404)
	}), WithTrustIncomingTrace(false))
	run.ServeHTTP(httptest.NewRecorder(), req)
	if called != 1 || len(tracer.spans) != 0 || GetHealthSnapshot().MetricsEmitted != 0 || b.cleared {
		t.Error("duplicated local span")
	}
	b.remote = true
	run.ServeHTTP(httptest.NewRecorder(), req)
	if !b.cleared || len(tracer.spans) != 1 || tracer.spans[0].errorStatus {
		t.Error("did not isolate untrusted remote")
	}
	b.valid = false
	b.remote = false
	run.ServeHTTP(httptest.NewRecorder(), req)
	if len(tracer.spans) != 2 {
		t.Error("invalid context suppressed new span")
	}
	local := context.WithValue(ctx, _localSpanKey{}, true)
	run.ServeHTTP(httptest.NewRecorder(), req.WithContext(local))
	if len(tracer.spans) != 2 || called != 4 {
		t.Error("local span was ignored")
	}
}

func TestHTTPStatusWriter(t *testing.T) {
	for _, codes := range [][]int{{100, 103, 199, 200, 503}, {101, 200}, {500, 201}} {
		w := &_statusWriter{ResponseWriter: httptest.NewRecorder()}
		for _, code := range codes {
			w.WriteHeader(code)
		}
		_, _ = w.Write([]byte("test"))
		if w.status != codes[len(codes)-2] {
			t.Errorf("codes %v produced %d", codes, w.status)
		}
	}
	type plain struct{ http.ResponseWriter }
	r := httptest.NewRecorder()
	p := plain{r}
	for _, original := range []http.ResponseWriter{
		p, struct {
			plain
			http.Hijacker
		}{p, nil}, struct {
			plain
			http.Pusher
		}{p, nil}, struct {
			plain
			http.Hijacker
			http.Pusher
		}{p, nil, nil},
		r, struct {
			*httptest.ResponseRecorder
			http.Hijacker
		}{r, nil}, struct {
			*httptest.ResponseRecorder
			http.Pusher
		}{r, nil}, struct {
			*httptest.ResponseRecorder
			http.Hijacker
			http.Pusher
		}{r, nil, nil},
	} {
		w := &_statusWriter{ResponseWriter: original}
		got := w.wrap()
		capabilities := func(w http.ResponseWriter) [3]bool {
			_, f := w.(http.Flusher)
			_, h := w.(http.Hijacker)
			_, p := w.(http.Pusher)
			return [3]bool{f, h, p}
		}
		if got.(interface{ Unwrap() http.ResponseWriter }).Unwrap() != original || capabilities(got) != capabilities(original) {
			t.Errorf("lost capabilities for %T", original)
		}
		if f, ok := got.(http.Flusher); ok {
			f.Flush()
			if !r.Flushed || w.status != 200 {
				t.Error("flush failed")
			}
		}
	}
}

func TestHTTPErrorBoundaries(t *testing.T) {
	server := _httpObservation{metric: _httpServerDuration}
	for code, want := range map[int]string{399: "", 400: "", 499: "", 500: "500", 599: "599", 600: ""} {
		if got := server.errorType(code, nil); got != want {
			t.Errorf("server %d got %s", code, got)
		}
	}
}

func TestHTTPBasicSpanRecordsOnlyExceptionTypes(t *testing.T) {
	resetSetupState(t)
	t.Cleanup(func() { resetSetupState(t) })
	span := &_errorSpan{}
	response := _httpObservation{metric: _httpServerDuration}
	response.finish(context.Background(), span, http.StatusServiceUnavailable, nil)
	if len(span.errs) != 0 {
		t.Fatalf("status-only failure recorded an exception: %v", span.errs)
	}
	failure := _httpObservation{metric: _httpServerDuration}
	cause := errors.New("secret query string")
	failure.finish(context.Background(), span, 0, cause)
	if len(span.errs) != 1 || span.errs[0].Error() != reflect.TypeOf(cause).String() {
		t.Fatalf("want the exception type alone, got %v", span.errs)
	}
}

func TestHTTPServerRouteTemplate(t *testing.T) {
	req := httptest.NewRequest("GET", "/orders/42", nil)
	for pattern, want := range map[string]string{
		"GET shop.example/orders/{id}": "/orders/{id}",
		"/orders/{id}":                 "/orders/{id}",
		"/orders/42/":                  "",
		"":                             "",
	} {
		req.Pattern = pattern
		if got := _routeTemplate(req); got != want {
			t.Errorf("pattern %q produced route %q, want %q", pattern, got, want)
		}
	}
}

func TestHTTPServerIsolatesPriorRequestContext(t *testing.T) {
	_ = httpTracer(t)
	outer := BindPropagationContext(context.Background(), PropagationContext{Traceparent: validTraceparent(), Baggage: "token=secret"})
	outer = BindSessionContext(BindContext(outer, map[string]any{"session_id": "old", "unrelated": true}), "old")
	req := httptest.NewRequestWithContext(outer, "GET", "/users/42", nil)
	req.Header.Set("Baggage", "session_id=untrusted")
	req.Header.Set("X-Request-Id", "current")
	HTTPMiddleware(http.HandlerFunc(func(_ http.ResponseWriter, r *http.Request) {
		ctx := r.Context()
		want := map[string]any{"request_id": "current", "unrelated": true}
		if fields := GetBoundFields(ctx); !reflect.DeepEqual(fields, want) {
			t.Errorf("stale request fields: %v", fields)
		}
		if tid, _ := GetTraceContext(ctx); tid == _validTraceID || GetPropagationContext(ctx) != (PropagationContext{}) {
			t.Error("propagation crossed trust boundary")
		}
		if _, ok := GetSessionID(ctx); ok {
			t.Error("session crossed trust boundary")
		}
	}), WithTrustIncomingTrace(false)).ServeHTTP(httptest.NewRecorder(), req)
	if sid, _ := GetSessionID(outer); sid != "old" || GetBoundFields(outer)["baggage"] != "token=secret" {
		t.Error("outer context changed")
	}
}

func TestHTTPServerFailureWhenTracingDeclined(t *testing.T) {
	tracer := httpTracer(t)
	_, _ = SetSamplingPolicy(signalTraces, SamplingPolicy{DefaultRate: 0})
	sentinel := errors.New("private")
	defer func() {
		if recover() != sentinel || len(tracer.spans) != 0 || GetHealthSnapshot().MetricsEmitted != 1 {
			t.Error("span admission changed panic or duration")
		}
	}()
	HTTPMiddleware(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { panic(sentinel) })).ServeHTTP(httptest.NewRecorder(), httptest.NewRequest("GET", "/", nil))
}

func TestHTTPServerMetricGates(t *testing.T) {
	tracer := httpTracer(t)
	previous := GetConsentLevel()
	defer SetConsentLevel(previous)
	calls := 0
	run := HTTPMiddleware(http.HandlerFunc(func(http.ResponseWriter, *http.Request) { calls++ }))
	request := func() { run.ServeHTTP(httptest.NewRecorder(), httptest.NewRequest("GET", "/", nil)) }
	SetConsentLevel(ConsentNone)
	request()
	SetConsentLevel(ConsentFull)
	_, _ = SetSamplingPolicy(signalMetrics, SamplingPolicy{DefaultRate: 0})
	request()
	_, _ = SetSamplingPolicy(signalMetrics, SamplingPolicy{DefaultRate: 1})
	SetQueuePolicy(QueuePolicy{MetricsMaxSize: 1})
	ticket := TryAcquire(signalMetrics)
	request()
	Release(ticket)
	request()
	if calls != 4 || len(tracer.spans) != 3 || GetHealthSnapshot().MetricsEmitted != 1 {
		t.Errorf("calls=%d spans=%d metrics=%d", calls, len(tracer.spans), GetHealthSnapshot().MetricsEmitted)
	}
}
