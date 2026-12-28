// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;

use serde_json::Value;

use crate::context::{bind_context, trace_snapshot, ContextGuard, ContextSnapshot};
use crate::tracer::set_trace_context;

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
    trace_guard: Option<ContextGuard>,
    context_guard: Option<ContextGuard>,
}

impl Drop for PropagationGuard {
    #[cfg_attr(test, mutants::skip)] // Equivalent mutant: fields still drop after an empty body.
    fn drop(&mut self) {
        drop(self.trace_guard.take());
        drop(self.context_guard.take());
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

/// True when `value` is a W3C trace id or span id of `length` characters:
/// lowercase hex of exactly that width, and not all zero.
pub(crate) fn is_w3c_id(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        && value.bytes().any(|b| b != b'0')
}

/// The sampled flag for an outgoing or child span of `trace_id`: the one the
/// bound inbound `traceparent` carries when it belongs to that trace, and
/// sampled otherwise.
pub(crate) fn bound_sampled(snapshot: &ContextSnapshot, trace_id: &str) -> bool {
    let bound = snapshot.fields.get("traceparent").and_then(Value::as_str);
    let (Some(raw), Some(bound_trace), _) = parse_traceparent(bound) else {
        return true;
    };
    if bound_trace != trace_id {
        return true;
    }
    // parse_traceparent accepted it, so it ends in two hex digits of flags.
    let flags = u8::from_str_radix(&raw[raw.len() - 2..], 16).expect("validated hex flags");
    flags & 0x01 == 0x01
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

/// The whole tracestate check: size, member count and grammar.
fn is_acceptable_tracestate(value: &str) -> bool {
    value.len() <= MAX_HEADER_LENGTH
        && value.split(',').count() <= MAX_TRACESTATE_PAIRS
        && is_forwardable_tracestate(value)
}

/// True when a bound baggage string can go out as a header value: not empty,
/// within the size limit, and printable ASCII only, so it cannot carry a line
/// break into the next request.
fn is_forwardable_baggage(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_BAGGAGE_LENGTH
        && value.bytes().all(|b| matches!(b, 0x20..=0x7e))
}

pub fn extract_w3c_context(
    traceparent: Option<&str>,
    tracestate: Option<&str>,
    baggage: Option<&str>,
) -> PropagationContext {
    let traceparent = traceparent.filter(|value| value.len() <= MAX_HEADER_LENGTH);
    let tracestate = tracestate.and_then(|value| {
        if is_acceptable_tracestate(value) {
            Some(value.to_string())
        } else {
            None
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
    let mut fields = Vec::new();
    if let Some(traceparent) = context.traceparent.clone() {
        fields.push(("traceparent".to_string(), Value::String(traceparent)));
    }
    if let Some(tracestate) = context.tracestate.clone() {
        fields.push(("tracestate".to_string(), Value::String(tracestate)));
    }
    if let Some(ref baggage) = context.baggage {
        fields.push(("baggage".to_string(), Value::String(baggage.clone())));
        for (k, v) in parse_baggage(baggage) {
            fields.push((format!("baggage.{k}"), Value::String(v)));
        }
    }

    let context_guard = if fields.is_empty() {
        None
    } else {
        Some(bind_context(fields))
    };
    let trace_guard = if context.trace_id.is_some() || context.span_id.is_some() {
        Some(set_trace_context(context.trace_id, context.span_id))
    } else {
        None
    };

    PropagationGuard {
        trace_guard,
        context_guard,
    }
}

/// True when the span OpenTelemetry has as current is the one these ids name
/// and says whether it is sampled. `None` when there is no such span.
#[cfg(feature = "otel-plain-http")]
fn active_span_sampled(trace_id: &str, span_id: &str) -> Option<bool> {
    crate::otel::traces::active_span_sampled(trace_id, span_id)
}

#[cfg(not(feature = "otel-plain-http"))]
fn active_span_sampled(_trace_id: &str, _span_id: &str) -> Option<bool> {
    None
}

/// The W3C headers that describe the current context to the next hop.
///
/// `traceparent` is built from the bound trace id and span id, so inside
/// [`trace`](crate::trace) or [`trace_async`](crate::trace_async) it names the
/// running span and the callee's spans become its children. It is always
/// version `00`. The sampled flag is the live OpenTelemetry span's when there
/// is one, else the one the bound inbound `traceparent` of the same trace
/// carried, else sampled. Other flag bits are not forwarded.
///
/// `tracestate` is forwarded only together with a `traceparent`, and only when
/// it passes the checks [`extract_w3c_context`] applies. `baggage` is returned
/// when it is a printable ASCII header value within the size limit; whether to
/// send it to a given callee is the caller's decision, since baggage can carry
/// data the callee should not see.
///
/// Nothing is returned for ids that are not W3C ids (lowercase hex, 32 and 16
/// characters, not all zero), so the result always passes
/// [`extract_w3c_context`] unchanged.
///
/// # Examples
///
/// ```
/// use provide_telemetry::{
///     bind_propagation_context, extract_w3c_context, outgoing_propagation_context,
/// };
///
/// let inbound = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
/// let _bound = bind_propagation_context(extract_w3c_context(Some(inbound), None, None));
///
/// let outgoing = outgoing_propagation_context();
/// assert_eq!(outgoing.traceparent.as_deref(), Some(inbound));
/// ```
pub fn outgoing_propagation_context() -> PropagationContext {
    let snapshot = trace_snapshot();
    let text = |key: &str| snapshot.fields.get(key).and_then(Value::as_str);
    let baggage = text("baggage")
        .filter(|value| is_forwardable_baggage(value))
        .map(str::to_string);
    let ids = snapshot
        .trace_id
        .as_deref()
        .filter(|id| is_w3c_id(id, 32))
        .zip(snapshot.span_id.as_deref().filter(|id| is_w3c_id(id, 16)));
    let Some((trace_id, span_id)) = ids else {
        return PropagationContext {
            baggage,
            ..PropagationContext::default()
        };
    };
    let sampled = active_span_sampled(trace_id, span_id)
        .unwrap_or_else(|| bound_sampled(&snapshot, trace_id));
    let flags = if sampled { "01" } else { "00" };
    PropagationContext {
        traceparent: Some(format!("00-{trace_id}-{span_id}-{flags}")),
        tracestate: text("tracestate")
            .filter(|value| is_acceptable_tracestate(value))
            .map(str::to_string),
        baggage,
        trace_id: Some(trace_id.to_string()),
        span_id: Some(span_id.to_string()),
    }
}

/// Add `traceparent`, and `tracestate` when one is bound, to outgoing request
/// headers. Existing entries under those names are replaced in a map and
/// followed by the new ones in a list. Nothing is written when no valid trace
/// is bound. Baggage is never written: read it from
/// [`outgoing_propagation_context`] for callees that should receive it.
///
/// # Examples
///
/// ```
/// use std::collections::HashMap;
///
/// use provide_telemetry::{inject_traceparent, trace};
///
/// let headers = trace("checkout.call_inventory", || {
///     let mut headers: HashMap<String, String> = HashMap::new();
///     inject_traceparent(&mut headers);
///     headers
/// });
/// assert!(headers["traceparent"].starts_with("00-"));
/// ```
pub fn inject_traceparent<H>(headers: &mut H)
where
    H: Extend<(String, String)>,
{
    let outgoing = outgoing_propagation_context();
    let named = [
        ("traceparent", outgoing.traceparent),
        ("tracestate", outgoing.tracestate),
    ];
    headers.extend(
        named
            .into_iter()
            .filter_map(|(name, value)| Some((name.to_string(), value?))),
    );
}

#[cfg(test)]
#[path = "propagation_inject_tests.rs"]
mod inject_tests;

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
