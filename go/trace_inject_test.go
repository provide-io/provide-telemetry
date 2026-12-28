// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"maps"
	"net/http"
	"os"
	"reflect"
	"strings"
	"testing"

	"gopkg.in/yaml.v3"
)

func TestInjectTraceparentFixtures(t *testing.T) {
	data, err := os.ReadFile("../spec/request_tracing_fixtures.yaml")
	if err != nil {
		t.Fatal(err)
	}
	var fixtures struct {
		Injection []struct {
			ID, Traceparent, Tracestate string
			Expected                    map[string]*string
		}
	}
	if err := yaml.Unmarshal(data, &fixtures); err != nil || len(fixtures.Injection) == 0 {
		t.Fatalf("missing injection cases: %v", err)
	}
	for _, tc := range fixtures.Injection {
		t.Run(tc.ID, func(t *testing.T) {
			headers := http.Header{"Traceparent": {tc.Traceparent}, "Tracestate": {tc.Tracestate}}
			ctx := BindPropagationContext(context.Background(), ExtractW3CContext(headers))
			got, want := http.Header{}, http.Header{}
			InjectTraceparent(ctx, got)
			for k, v := range tc.Expected {
				if v != nil {
					want.Set(k, *v)
				}
			}
			if !reflect.DeepEqual(got, want) {
				t.Fatalf("headers %v, want %v", got, want)
			}
		})
	}
}

func TestInjectTraceparentFallback(t *testing.T) {
	bound := "01-" + _validTraceID + "-" + _validSpanID + "-02"
	ctx := BindPropagationContext(context.Background(), PropagationContext{
		Traceparent: bound, Tracestate: "vendor=a", Baggage: "key=secret",
	})
	if err := Trace(ctx, "child", func(child context.Context) error {
		headers := http.Header{"Traceparent": {"old"}, "traceparent": {"old"}, "TRACESTATE": {"old"}, "Other": {"ok"}}
		InjectTraceparent(child, headers)
		_, sid := GetTraceContext(child)
		want := http.Header{"Traceparent": {"00-" + _validTraceID + "-" + sid + "-02"}, "Tracestate": {"vendor=a"}, "Other": {"ok"}}
		if sid == _validSpanID || !reflect.DeepEqual(headers, want) {
			t.Errorf("headers %v, want %v", headers, want)
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	headers := http.Header{"tRaCeStAtE": {"old"}, "TraceSTATE": {"stale"}}
	other := strings.Repeat("b", 32)
	InjectTraceparent(SetTraceContext(ctx, other, _validSpanID), headers)
	if !reflect.DeepEqual(headers, http.Header{"Traceparent": {"00-" + other + "-" + _validSpanID + "-01"}}) {
		t.Errorf("expected fresh state on unrelated trace, got %v", headers)
	}
	unsafe := BindPropagationContext(ctx, PropagationContext{Traceparent: validTraceparent(), Tracestate: "a=b\r\nc: d"})
	InjectTraceparent(unsafe, headers)
	if len(headers) != 1 || headers.Get("Traceparent") != validTraceparent() {
		t.Errorf("malformed state propagated: %v", headers)
	}
	InjectTraceparent(ctx, nil)
}

func TestInjectTraceparentRejectsInvalidIDs(t *testing.T) {
	for _, ctx := range []context.Context{
		context.Background(),
		SetTraceContext(context.Background(), strings.ToUpper(_validTraceID), _validSpanID),
		SetTraceContext(context.Background(), _validTraceID, strings.ToUpper(_validSpanID)),
		SetTraceContext(context.Background(), _validTraceID, strings.Repeat("0", 16)),
		SetTraceContext(context.Background(), strings.Repeat("0", 32), _validSpanID),
	} {
		headers := http.Header{"tRaCePaReNt": {"untouched"}, "TraceState": {"old"}}
		want := maps.Clone(headers)
		InjectTraceparent(ctx, headers)
		if !reflect.DeepEqual(want, headers) {
			t.Fatalf("changed headers: %v", headers)
		}
	}
}

func TestInvalidVersionOrFlagsRejectsTraceparent(t *testing.T) {
	for _, tp := range []string{
		"zz" + validTraceparent()[2:], "0" + validTraceparent()[2:],
		validTraceparent()[:53] + "0x", validTraceparent()[:53] + "1",
	} {
		ctx := BindPropagationContext(context.Background(), PropagationContext{Traceparent: tp})
		if GetPropagationContext(ctx).Traceparent != "" {
			t.Errorf("accepted malformed traceparent: %q", tp)
		}
	}
}
