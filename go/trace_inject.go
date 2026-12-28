// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"fmt"
	"net/http"
	"strconv"
	"strings"
)

// TraceStateBackend is the optional part of Backend that exposes W3C flags
// and tracestate, including for unsampled, non-recording spans.
type TraceStateBackend interface {
	CurrentTraceState(ctx context.Context) (flags byte, state string, remote bool, valid bool)
	WithoutRemoteTrace(ctx context.Context) context.Context
}

func _traceState(ctx context.Context, traceID string) (flags byte, state string, known bool) {
	if backend, ok := _activeBackend().(TraceStateBackend); ok {
		if flags, state, _, valid := backend.CurrentTraceState(ctx); valid {
			return flags, state, true
		}
	}
	pc := GetPropagationContext(ctx)
	if pc.Traceparent != "" && pc.TraceID == traceID {
		// The four fields and both flag digits were checked on bind. A local
		// fallback span changes the span ID, but inherits its trace's flags.
		value, _ := strconv.ParseUint(pc.Traceparent[53:], 16, 8)
		return byte(value), pc.Tracestate, true
	}
	return 1, "", false
}

const (
	_traceparentHeader = "Traceparent"
	_tracestateHeader  = "Tracestate"
)

// InjectTraceparent replaces traceparent and its associated tracestate on
// headers with the current span or bound context. Invalid IDs leave headers
// untouched. Baggage is never forwarded.
func InjectTraceparent(ctx context.Context, headers http.Header) {
	traceID, spanID := GetTraceContext(ctx)
	if headers == nil || !_isValidTraceID(traceID) || !_isValidSpanID(spanID) {
		return
	}
	flags, state, _ := _traceState(ctx, traceID)
	for k := range headers {
		if strings.EqualFold(k, _traceparentHeader) || strings.EqualFold(k, _tracestateHeader) {
			delete(headers, k)
		}
	}
	headers.Set(_traceparentHeader, fmt.Sprintf("00-%s-%s-%02x", traceID, spanID, flags))
	if state = _guardTracestateSize(state); state != "" {
		headers.Set(_tracestateHeader, state)
	}
}
