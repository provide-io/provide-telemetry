// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::{BTreeMap, HashMap};
use std::hash::BuildHasher;

use serde_json::Value;

use crate::context::{current_bindings, replace_snapshot, Bindings, ContextGuard};

const MAX_HEADER_LENGTH: usize = 512;
const MAX_TRACESTATE_PAIRS: usize = 32;
const MAX_BAGGAGE_LENGTH: usize = 8192;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PropagationContext {
    pub traceparent: Option<String>,
    pub tracestate: Option<String>,
    pub baggage: Option<String>,
    pub trace_id: Option<String>,
    pub span_id: Option<String>,
}

pub struct PropagationGuard {
    _guard: ContextGuard,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TraceParent {
    pub trace_id: String,
    pub span_id: String,
    pub flags: u8,
    pub tracestate: Option<String>,
}

impl TraceParent {
    pub fn parse(parent: &str, state: Option<&str>) -> Option<Self> {
        let parsed = extract_w3c_context(Some(parent), state, None);
        Some(Self {
            trace_id: parsed.trace_id?,
            span_id: parsed.span_id?,
            flags: u8::from_str_radix(&parent[53..], 16).expect("validated flags"),
            tracestate: parsed.tracestate,
        })
    }
}

pub(crate) fn valid_id(id: &str, length: usize) -> bool {
    id.len() == length
        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && id.bytes().any(|b| b != b'0')
}

pub(crate) fn bind_parent(bindings: &mut Bindings, context: &PropagationContext) {
    let parent = context
        .traceparent
        .as_deref()
        .and_then(|value| TraceParent::parse(value, context.tracestate.as_deref()));
    bindings.snapshot.trace_id = parent
        .as_ref()
        .map(|p| p.trace_id.clone())
        .or_else(|| context.trace_id.clone());
    bindings.snapshot.span_id = parent
        .as_ref()
        .map(|p| p.span_id.clone())
        .or_else(|| context.span_id.clone());
    bindings.remote = parent;
    bindings.local = false;
}

#[cfg(feature = "otel-plain-http")]
pub(crate) fn live_span() -> Option<opentelemetry::trace::SpanContext> {
    use opentelemetry::trace::TraceContextExt;
    let cx = opentelemetry::Context::current();
    let span = cx.span();
    let sc = span.span_context();
    sc.is_valid().then(|| sc.clone())
}

// Synthetic IDs have no W3C sampling decision of their own. In particular,
// the 01 injection default must never override an independent log policy.
pub(crate) fn sampled_decision() -> Option<bool> {
    #[cfg(feature = "otel-plain-http")]
    if let Some(span) = live_span() {
        return Some(span.is_sampled());
    }
    let bound = current_bindings();
    let remote = bound.remote?;
    if remote.trace_id != bound.snapshot.trace_id? || !valid_id(&bound.snapshot.span_id?, 16) {
        return None;
    }
    Some(remote.flags & 1 != 0)
}

pub(crate) fn outbound() -> Option<TraceParent> {
    #[cfg(feature = "otel-plain-http")]
    if let Some(sc) = live_span() {
        return Some(TraceParent {
            trace_id: sc.trace_id().to_string(),
            span_id: sc.span_id().to_string(),
            flags: sc.trace_flags().to_u8(),
            tracestate: extract_w3c_context(None, Some(&sc.trace_state().header()), None)
                .tracestate,
        });
    }
    let bound = current_bindings();
    let trace_id = bound.snapshot.trace_id.filter(|v| valid_id(v, 32))?;
    let span_id = bound.snapshot.span_id.filter(|v| valid_id(v, 16))?;
    let remote = bound.remote.filter(|r| r.trace_id == trace_id);
    Some(TraceParent {
        trace_id,
        span_id,
        flags: remote.as_ref().map_or(1, |r| r.flags),
        tracestate: remote.and_then(|r| r.tracestate),
    })
}

/// Destination for outgoing W3C trace headers.
pub trait TraceHeaders: Extend<(String, String)> {
    /// Remove all traceparent and tracestate entries regardless of casing.
    fn clear_trace_headers(&mut self);
}

fn keep_header(name: &str) -> bool {
    !name.eq_ignore_ascii_case("traceparent") && !name.eq_ignore_ascii_case("tracestate")
}

impl TraceHeaders for BTreeMap<String, String> {
    fn clear_trace_headers(&mut self) {
        self.retain(|name, _| keep_header(name));
    }
}

impl<S: BuildHasher> TraceHeaders for HashMap<String, String, S> {
    fn clear_trace_headers(&mut self) {
        self.retain(|name, _| keep_header(name));
    }
}

impl TraceHeaders for Vec<(String, String)> {
    fn clear_trace_headers(&mut self) {
        self.retain(|(name, _)| keep_header(name));
    }
}

fn format_traceparent(parent: &TraceParent) -> String {
    format!(
        "00-{}-{}-{:02x}",
        parent.trace_id, parent.span_id, parent.flags
    )
}

/// Return W3C propagation values for callers that select which headers to send.
/// Baggage is returned separately, after validating its size and header bytes.
pub fn outgoing_propagation_context() -> PropagationContext {
    let bound = current_bindings();
    let baggage = bound
        .snapshot
        .fields
        .get("baggage")
        .and_then(Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= MAX_BAGGAGE_LENGTH
                && value.bytes().all(|b| matches!(b, b' '..=b'~'))
        })
        .map(str::to_owned);
    if let Some(parent) = outbound() {
        PropagationContext {
            traceparent: Some(format_traceparent(&parent)),
            tracestate: parent.tracestate,
            baggage,
            trace_id: Some(parent.trace_id),
            span_id: Some(parent.span_id),
        }
    } else {
        PropagationContext {
            baggage,
            ..Default::default()
        }
    }
}

/// Replace W3C trace headers case-insensitively. Baggage is never injected.
/// Without valid trace IDs the collection is left alone.
pub fn inject_traceparent(headers: &mut impl TraceHeaders) {
    let Some(parent) = outbound() else {
        return;
    };
    headers.clear_trace_headers();
    headers.extend([("traceparent".into(), format_traceparent(&parent))]);
    if let Some(state) = parent.tracestate {
        headers.extend([("tracestate".into(), state)]);
    }
}

/// Parse a W3C baggage header into key-value pairs.
/// Properties after `;` are stripped. Empty keys are skipped.
/// True when `key` is an RFC 7230 token, which the W3C Baggage spec requires.
fn is_baggage_token(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// Strip C0 control characters and DEL from a baggage value, keeping TAB.
///
/// The set is exactly `[\x00-\x08\x0a-\x1f\x7f]` — the same one the Python,
/// TypeScript and Go siblings compile. `char::is_control()` is deliberately not
/// used: it is the Unicode Cc category, which also covers C1 (U+0080–U+009F).
/// Stripping those here would make one baggage header parse to two different
/// values depending on which language handled the hop, so the same request
/// would carry different `baggage.*` log attributes and different
/// cardinality-guard keys on either side.
fn strip_control_chars(value: &str) -> String {
    value
        .chars()
        .filter(|c| !matches!(*c, '\x00'..='\x08' | '\x0a'..='\x1f' | '\x7f'))
        .collect()
}

/// Parse a W3C baggage header into key-value pairs.
///
/// Keys must be RFC 7230 tokens and control characters are stripped from values.
/// This is a security boundary: a baggage key becomes a log-attribute key, and the
/// console renderer emits keys bare, so a newline in a key from an untrusted
/// inbound header would forge an entire additional log record.
pub fn parse_baggage(raw: &str) -> BTreeMap<String, String> {
    let mut result = BTreeMap::new();
    for member in raw.split(',') {
        let kv = member.split(';').next().unwrap_or("");
        if let Some(eq_idx) = kv.find('=') {
            let key = kv[..eq_idx].trim();
            if is_baggage_token(key) {
                let value = kv[eq_idx + 1..].trim();
                result.insert(key.to_string(), strip_control_chars(value));
            }
        }
    }
    result
}

fn parse_traceparent(value: Option<&str>) -> (Option<String>, Option<String>, Option<String>) {
    let Some(raw) = value else {
        return (None, None, None);
    };
    let parts = raw.split('-').collect::<Vec<_>>();
    if parts.len() != 4 {
        return (None, None, None);
    }
    let version = parts[0];
    let trace_id = parts[1];
    let span_id = parts[2];
    let flags = parts[3];
    let valid = version.len() == 2
        && trace_id.len() == 32
        && span_id.len() == 16
        && flags.len() == 2
        && !version.eq_ignore_ascii_case("ff")
        && trace_id != "00000000000000000000000000000000"
        && span_id != "0000000000000000"
        && [version, trace_id, span_id, flags]
            .iter()
            .all(|part| part.chars().all(|ch| ch.is_ascii_hexdigit()));

    if !valid {
        return (None, None, None);
    }

    (
        Some(raw.to_string()),
        Some(trace_id.to_ascii_lowercase()),
        Some(span_id.to_ascii_lowercase()),
    )
}

/// True when every tracestate list member fits the W3C grammar: OWS, a key
/// starting with lcalpha/digit followed by up to 255 of the spec's key
/// characters (multi-tenant `@` included), `=`, a value of printable ASCII
/// minus comma and equals, OWS. One bad member discards the whole header.
///
/// A security boundary, not pedantry: a kept tracestate is forwarded verbatim
/// into outbound headers by runtimes that inject it, so a surviving control
/// character (CR/LF especially) is header injection at the next hop. Mirrors
/// Python's `_is_forwardable_tracestate` (parity category:
/// `propagation_tracestate_grammar`).
fn is_forwardable_tracestate(value: &str) -> bool {
    value.split(',').all(is_tracestate_member)
}

fn is_tracestate_member(member: &str) -> bool {
    let trimmed = member.trim_matches([' ', '\t']);
    let Some((key, val)) = trimmed.split_once('=') else {
        return false;
    };
    if key.is_empty() || key.len() > 256 {
        return false;
    }
    let mut chars = key.chars();
    let first = chars.next().expect("key checked non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    if !chars.all(|c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '*' | '/' | '@')
    }) {
        return false;
    }
    val.chars()
        .all(|c| matches!(c, '\x20'..='\x2b' | '\x2d'..='\x3c' | '\x3e'..='\x7e'))
}

pub fn extract_w3c_context(
    traceparent: Option<&str>,
    tracestate: Option<&str>,
    baggage: Option<&str>,
) -> PropagationContext {
    let traceparent = traceparent.filter(|value| value.len() <= MAX_HEADER_LENGTH);
    let tracestate = tracestate.and_then(|value| {
        if value.len() > MAX_HEADER_LENGTH
            || value.split(',').count() > MAX_TRACESTATE_PAIRS
            || !is_forwardable_tracestate(value)
        {
            None
        } else {
            Some(value.to_string())
        }
    });
    let baggage = baggage.and_then(|value| {
        if value.len() > MAX_BAGGAGE_LENGTH {
            None
        } else {
            Some(value.to_string())
        }
    });
    let (traceparent, trace_id, span_id) = parse_traceparent(traceparent);

    PropagationContext {
        traceparent,
        tracestate,
        baggage,
        trace_id,
        span_id,
    }
}

pub fn bind_propagation_context(context: PropagationContext) -> PropagationGuard {
    let mut next = current_bindings();
    if context.traceparent.is_some() || context.trace_id.is_some() || context.span_id.is_some() {
        bind_parent(&mut next, &context);
        next.snapshot.fields.remove("tracestate");
    }
    let fields = &mut next.snapshot.fields;
    if let Some(traceparent) = context.traceparent {
        fields.insert("traceparent".to_string(), Value::String(traceparent));
    }
    if let Some(tracestate) = context.tracestate {
        fields.insert("tracestate".to_string(), Value::String(tracestate));
    }
    if let Some(baggage) = context.baggage {
        for (k, v) in parse_baggage(&baggage) {
            fields.insert(format!("baggage.{k}"), Value::String(v));
        }
        fields.insert("baggage".to_string(), Value::String(baggage));
    }
    PropagationGuard {
        _guard: replace_snapshot(next),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    use crate::context::get_context;
    use crate::testing::acquire_test_state_lock;
    use crate::tracer::get_trace_context;

    #[test]
    fn propagation_test_a_parse_baggage_keeps_pairs_and_strips_parameters() {
        let baggage = parse_baggage("user=alice;prop=x,env=prod;ttl=100,invalid,=skip");

        assert_eq!(baggage.get("user").map(String::as_str), Some("alice"));
        assert_eq!(baggage.get("env").map(String::as_str), Some("prod"));
        assert_eq!(baggage.len(), 2);
    }

    #[test]
    fn propagation_test_a_bind_propagation_context_roundtrip_restores_state() {
        let _guard = acquire_test_state_lock();
        let context = PropagationContext {
            traceparent: Some(
                "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01".to_string(),
            ),
            tracestate: Some("k=v".to_string()),
            baggage: Some("user=alice,env=prod".to_string()),
            trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string()),
            span_id: Some("00f067aa0ba902b7".to_string()),
        };

        {
            let _propagation = bind_propagation_context(context);
            let trace = get_trace_context();
            let fields = get_context();
            assert_eq!(
                trace.get("trace_id").and_then(std::clone::Clone::clone),
                Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string())
            );
            assert_eq!(
                trace.get("span_id").and_then(std::clone::Clone::clone),
                Some("00f067aa0ba902b7".to_string())
            );
            assert_eq!(
                fields.get("traceparent"),
                Some(&json!(
                    "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
                ))
            );
            assert_eq!(fields.get("tracestate"), Some(&json!("k=v")));
            assert_eq!(fields.get("baggage"), Some(&json!("user=alice,env=prod")));
            assert_eq!(fields.get("baggage.user"), Some(&json!("alice")));
            assert_eq!(fields.get("baggage.env"), Some(&json!("prod")));
        }

        assert!(get_context().is_empty());
        let trace = get_trace_context();
        assert_eq!(trace.get("trace_id"), Some(&None));
        assert_eq!(trace.get("span_id"), Some(&None));
    }
}

#[cfg(test)]
#[path = "propagation_inject_tests.rs"]
mod inject_tests;
