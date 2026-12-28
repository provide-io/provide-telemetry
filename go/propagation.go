// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import (
	"context"
	"net/http"
	"regexp"
	"strings"
)

// PropagationContext holds W3C trace context headers extracted from an HTTP request.
type PropagationContext struct {
	Traceparent string
	Tracestate  string
	Baggage     string
	TraceID     string
	SpanID      string
}

const (
	_maxTraceparentBytes = 512
	_maxTracestateBytes  = 512
	_maxBaggageBytes     = 8192
	_maxTracestatePairs  = 32
)

var _propagationKey = contextKey{"propagation"}

// ExtractW3CContext extracts W3C trace context from HTTP headers.
// Applies size guards and parses the traceparent header.
func ExtractW3CContext(headers http.Header) PropagationContext {
	tp := _guardSize(headers.Get("Traceparent"), _maxTraceparentBytes)
	ts := _guardTracestateSize(headers.Get("Tracestate"))
	bg := _guardSize(headers.Get("Baggage"), _maxBaggageBytes)

	traceID, spanID := _parseTraceparent(tp)
	// Cross-language parity (Python/TS/Rust): when the traceparent fails the
	// structural parse, clear the raw header too. A malformed traceparent
	// produces an empty context, not a context carrying diagnostic text.
	if traceID == "" && spanID == "" {
		tp = ""
	}

	return PropagationContext{
		Traceparent: tp,
		Tracestate:  ts,
		Baggage:     bg,
		TraceID:     traceID,
		SpanID:      spanID,
	}
}

// BindPropagationContext returns a new context with the PropagationContext bound.
// If pc.Baggage is non-empty, the raw baggage string is added as "baggage" and
// each parsed key-value pair is added as "baggage.<key>" in the context fields.
func BindPropagationContext(ctx context.Context, pc PropagationContext) context.Context {
	ctx = _bindPropagation(ctx, pc)
	if pc.Baggage != "" {
		fields := map[string]any{"baggage": pc.Baggage}
		for k, v := range ParseBaggage(pc.Baggage) {
			fields["baggage."+k] = v
		}
		ctx = BindContext(ctx, fields)
	}
	return ctx
}

// _bindPropagation also handles a caller supplying the wire header directly.
// IDs and sampling metadata must describe the same remote parent.
func _bindPropagation(ctx context.Context, pc PropagationContext) context.Context {
	pc.Tracestate = _guardTracestateSize(pc.Tracestate)
	if pc.Traceparent != "" {
		pc.TraceID, pc.SpanID = _parseTraceparent(_guardSize(pc.Traceparent, _maxTraceparentBytes))
		if pc.TraceID == "" {
			pc.Traceparent = ""
		}
	}
	ctx = context.WithValue(ctx, _propagationKey, pc)
	if pc.TraceID != "" || pc.SpanID != "" {
		ctx = SetTraceContext(ctx, pc.TraceID, pc.SpanID)
	}
	return ctx
}

// _baggageTokenRe is the RFC 7230 token the W3C Baggage spec requires of keys.
// It excludes control characters, whitespace and separators.
//
// Written as one interpreted string rather than a raw literal spliced around a
// backtick. The splice needed two `+` operators, which gremlins mutates as
// arithmetic; being a package-level var, its initialiser runs before Go's
// coverage counters start, so those two mutants could never be reported as
// covered and held mutator coverage below the 100% the gate asks for.
var _baggageTokenRe = regexp.MustCompile("^[!#$%&'*+\\-.^_`|~0-9A-Za-z]+$")

// _baggageControlRe matches C0/C1 controls except TAB, stripped from values.
var _baggageControlRe = regexp.MustCompile(`[\x00-\x08\x0a-\x1f\x7f]`)

// ParseBaggage parses a W3C baggage header into key-value pairs.
//
// Keys must be RFC 7230 tokens and control characters are stripped from values.
// This is a security boundary: a baggage key becomes a log-attribute key, and the
// console renderer emits keys bare, so a newline in a key from an untrusted
// inbound header would forge an entire additional log record.
func ParseBaggage(raw string) map[string]string {
	result := map[string]string{}
	for _, member := range strings.Split(raw, ",") {
		kv := strings.SplitN(member, ";", 2)[0] // strip properties
		eqIdx := strings.Index(kv, "=")
		if eqIdx < 1 { // no '=' or empty key
			continue
		}
		key := strings.TrimSpace(kv[:eqIdx])
		if key != "" && _baggageTokenRe.MatchString(key) {
			result[key] = _baggageControlRe.ReplaceAllString(strings.TrimSpace(kv[eqIdx+1:]), "")
		}
	}
	return result
}

// GetPropagationContext returns the PropagationContext from ctx, or zero value.
func GetPropagationContext(ctx context.Context) PropagationContext {
	v := ctx.Value(_propagationKey)
	if v == nil {
		return PropagationContext{}
	}
	return v.(PropagationContext) //nolint:forcetypeassert
}

// _guardSize discards s entirely if it exceeds maxBytes.
func _guardSize(s string, maxBytes int) string {
	if len(s) >= maxBytes+1 {
		return ""
	}
	return s
}

// _guardTracestateSize discards tracestate if it exceeds _maxTracestateBytes bytes,
// contains more than _maxTracestatePairs comma-separated pairs, or fails the
// W3C list-member grammar.
func _guardTracestateSize(s string) string {
	s = _guardSize(s, _maxTracestateBytes)
	if s == "" {
		return s
	}
	pairs := strings.Split(s, ",")
	if len(pairs) >= _maxTracestatePairs+1 {
		return ""
	}
	if !_isForwardableTracestate(s) {
		return ""
	}
	return s
}

// _tracestateMemberRe is one W3C tracestate list member: OWS, a key starting
// with lcalpha/digit followed by up to 255 of the spec's key characters
// (multi-tenant "@" included), "=", a value of printable ASCII minus comma and
// equals, OWS. Unlike _baggageTokenRe this pattern contains no backtick, so a
// raw string needs no splice and the gremlins concern doesn't apply.
var _tracestateMemberRe = regexp.MustCompile(`^[ \t]*[a-z0-9][a-z0-9_\-*/@]{0,255}=[\x20-\x2b\x2d-\x3c\x3e-\x7e]*[ \t]*$`)

// _isForwardableTracestate reports whether every tracestate list member fits
// the W3C grammar. One bad member discards the whole header. This is a
// security boundary, not pedantry: a kept tracestate is forwarded verbatim
// into outbound headers by runtimes that inject it, so a surviving control
// character (CR/LF especially) is header injection at the next hop. Mirrors
// Python's _is_forwardable_tracestate (parity category:
// propagation_tracestate_grammar).
func _isForwardableTracestate(s string) bool {
	for _, member := range strings.Split(s, ",") {
		if !_tracestateMemberRe.MatchString(member) {
			return false
		}
	}
	return true
}

// _parseTraceparent parses a traceparent header value and returns traceID and spanID.
// Returns empty strings if the header is invalid.
// Accepts any version except "ff"; normalizes traceID and spanID to lowercase.
func _parseTraceparent(tp string) (traceID, spanID string) {
	if tp == "" {
		return "", ""
	}
	parts := strings.Split(tp, "-")
	if len(parts) != 4 {
		return "", ""
	}
	if !_validVersionAndFlags(strings.ToLower(parts[0]), parts[3]) {
		return "", ""
	}
	tid := strings.ToLower(parts[1])
	sid := strings.ToLower(parts[2])
	if !_isValidTraceID(tid) {
		return "", ""
	}
	if !_isValidSpanID(sid) {
		return "", ""
	}
	return tid, sid
}

func _validVersionAndFlags(version, flags string) bool {
	return len(version) == 2 && _isHex(version) && version != "ff" && len(flags) == 2 && _isHex(flags)
}

// _isValidTraceID returns true if s is exactly 32 hex chars and not all zeros.
func _isValidTraceID(s string) bool {
	if len(s) != 32 {
		return false
	}
	return _isHex(s) && s != "00000000000000000000000000000000"
}

// _isValidSpanID returns true if s is exactly 16 hex chars and not all zeros.
func _isValidSpanID(s string) bool {
	if len(s) != 16 {
		return false
	}
	return _isHex(s) && s != "0000000000000000"
}

// _isHex returns true if every character in s is a lowercase hex digit.
// Callers must normalize to lowercase before calling (e.g. strings.ToLower).
func _isHex(s string) bool {
	for _, c := range s {
		if (c < '0' || c > '9') && (c < 'a' || c > 'f') {
			return false
		}
	}
	return true
}
