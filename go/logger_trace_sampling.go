// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0

package telemetry

import "context"

type _traceDecision struct {
	sampled, known bool
}

// bindLogContext retains only the request IDs and sampling decision for the
// context-free GetLogger(ctx, name).Info form. Never retain the request itself.
func (h *_telemetryHandler) bindLogContext(ctx context.Context) {
	if h.cfg.Sampling.LogsFollowTrace {
		h.traceDecision = _decisionForLog(ctx, _traceDecision{})
	}
	h.requestIDs, _ = ctx.Value(_serverKey{}).(map[string]any)
}

func _decisionForLog(ctx context.Context, fallback _traceDecision) _traceDecision {
	tid, sid := GetTraceContext(ctx)
	if tid == "" && sid == "" {
		return fallback
	}
	if !_isValidTraceID(tid) || !_isValidSpanID(sid) {
		return _traceDecision{}
	}
	flags, _, known := _traceState(ctx, tid)
	return _traceDecision{sampled: flags&1 != 0, known: known}
}

// sampleLog replaces only the probabilistic decision at the sampling stage.
// Missing or unrelated flags leave the existing event-specific policy in force.
func (h *_telemetryHandler) sampleLog(ctx context.Context, event string) bool {
	if h.cfg.Sampling.LogsFollowTrace {
		if decision := _decisionForLog(ctx, h.traceDecision); decision.known {
			_recordSampleDecision(signalLogs, decision.sampled)
			return decision.sampled
		}
	}
	return _shouldSampleFailOpen(signalLogs, event)
}
