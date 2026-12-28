// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use super::*;

use std::collections::HashMap;

use rstest::rstest;
use serde_json::json;

use crate::context::bind_context;
use crate::testing::{acquire_test_state_lock, reset_telemetry_state};
use crate::tracer::set_trace_context;

const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const SPAN_ID: &str = "00f067aa0ba902b7";

fn inbound(flags: &str) -> String {
    format!("00-{TRACE_ID}-{SPAN_ID}-{flags}")
}

fn bind_ids(trace_id: &str, span_id: &str) -> ContextGuard {
    set_trace_context(Some(trace_id.to_string()), Some(span_id.to_string()))
}

fn bind_field(key: &str, value: &str) -> ContextGuard {
    bind_context([(key, json!(value))])
}

#[test]
fn inject_test_nothing_bound_yields_nothing() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    assert_eq!(
        outgoing_propagation_context(),
        PropagationContext::default()
    );

    let mut headers = BTreeMap::from([("accept".to_string(), "*/*".to_string())]);
    inject_traceparent(&mut headers);
    assert_eq!(
        headers,
        BTreeMap::from([("accept".to_string(), "*/*".to_string())])
    );
}

#[test]
fn inject_test_bound_ids_become_a_version_00_sampled_traceparent() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);

    let outgoing = outgoing_propagation_context();

    assert_eq!(
        outgoing.traceparent.as_deref(),
        Some(inbound("01").as_str())
    );
    assert_eq!(outgoing.trace_id.as_deref(), Some(TRACE_ID));
    assert_eq!(outgoing.span_id.as_deref(), Some(SPAN_ID));
    assert_eq!(outgoing.tracestate, None);
    assert_eq!(outgoing.baggage, None);
}

#[rstest]
#[case::trace_id_too_short(&TRACE_ID[1..], SPAN_ID)]
#[case::trace_id_too_long("4bf92f3577b34da6a3ce929d0e0e47360", SPAN_ID)]
#[case::trace_id_uppercase("4BF92F3577B34DA6A3CE929D0E0E4736", SPAN_ID)]
#[case::trace_id_not_hex("4bf92f3577b34da6a3ce929d0e0e473g", SPAN_ID)]
#[case::trace_id_below_digits("4bf92f3577b34da6a3ce929d0e0e473/", SPAN_ID)]
#[case::trace_id_between_digits_and_letters("4bf92f3577b34da6a3ce929d0e0e473:", SPAN_ID)]
#[case::trace_id_below_letters("4bf92f3577b34da6a3ce929d0e0e473`", SPAN_ID)]
#[case::trace_id_all_zero("00000000000000000000000000000000", SPAN_ID)]
#[case::span_id_too_short(TRACE_ID, &SPAN_ID[1..])]
#[case::span_id_too_long(TRACE_ID, "00f067aa0ba902b70")]
#[case::span_id_uppercase(TRACE_ID, "00F067AA0BA902B7")]
#[case::span_id_not_hex(TRACE_ID, "00f067aa0ba902bz")]
#[case::span_id_all_zero(TRACE_ID, "0000000000000000")]
#[case::trace_id_with_newline("4bf92f3577b34da6a3ce929d0e0e47\r\n", SPAN_ID)]
fn inject_test_ids_that_are_not_w3c_ids_are_never_emitted(
    #[case] trace_id: &str,
    #[case] span_id: &str,
) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(trace_id, span_id);
    let _state = bind_field("tracestate", "vendor=value");

    assert_eq!(
        outgoing_propagation_context(),
        PropagationContext::default()
    );

    let mut headers: Vec<(String, String)> = Vec::new();
    inject_traceparent(&mut headers);
    assert!(headers.is_empty());
}

#[test]
fn inject_test_one_missing_id_yields_nothing() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();

    {
        let _ids = set_trace_context(Some(TRACE_ID.to_string()), None);
        assert_eq!(
            outgoing_propagation_context(),
            PropagationContext::default()
        );
    }
    let _ids = set_trace_context(None, Some(SPAN_ID.to_string()));
    assert_eq!(
        outgoing_propagation_context(),
        PropagationContext::default()
    );
}

#[test]
fn inject_test_ids_with_only_a_leading_nonzero_digit_are_valid() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let trace_id = format!("a{}", "0".repeat(31));
    let span_id = format!("9{}", "0".repeat(15));
    let _ids = bind_ids(&trace_id, &span_id);

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(format!("00-{trace_id}-{span_id}-01"))
    );
}

#[rstest]
#[case::sampled("01", "01")]
#[case::not_sampled("00", "00")]
#[case::additional_bits("03", "03")]
#[case::additional_bits_without_sampled("fe", "fe")]
#[case::uppercase_hex("FF", "ff")]
fn inject_test_the_sampled_bit_of_the_inbound_trace_is_kept(
    #[case] inbound_flags: &str,
    #[case] outbound_flags: &str,
) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _bound = bind_propagation_context(extract_w3c_context(
        Some(&inbound(inbound_flags)),
        None,
        None,
    ));

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(inbound(outbound_flags))
    );
}

#[test]
fn inject_test_a_child_span_of_the_inbound_trace_keeps_its_sampled_bit() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _bound = bind_propagation_context(extract_w3c_context(Some(&inbound("00")), None, None));
    let child_span = "b7ad6b7169203331"; // pragma: allowlist secret
    let _child = bind_ids(TRACE_ID, child_span);

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(format!("00-{TRACE_ID}-{child_span}-00"))
    );
}

#[test]
fn inject_test_a_bound_traceparent_of_another_trace_lends_no_flags() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _bound = bind_propagation_context(extract_w3c_context(Some(&inbound("00")), None, None));
    let other_trace = "0af7651916cd43dd8448eb211c80319c"; // pragma: allowlist secret
    let _other = bind_ids(other_trace, SPAN_ID);

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(format!("00-{other_trace}-{SPAN_ID}-01"))
    );
}

#[test]
fn inject_test_a_bound_traceparent_that_does_not_parse_lends_no_flags() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);
    let _field = bind_field("traceparent", &format!("ff-{TRACE_ID}-{SPAN_ID}-00"));

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(inbound("01"))
    );
}

#[test]
fn inject_test_a_future_version_is_answered_with_version_00() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _bound = bind_propagation_context(extract_w3c_context(
        Some(&format!("cc-{TRACE_ID}-{SPAN_ID}-01")),
        None,
        None,
    ));

    assert_eq!(
        outgoing_propagation_context().traceparent,
        Some(inbound("01"))
    );
}

#[test]
fn inject_test_round_trips_exactly_through_extract() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let tracestate = "rojo=00f067aa0ba902b7,congo=t61rcWkgMzE";
    let baggage = "tenant=acme,user%20tier=gold;ttl=30";
    let _bound = bind_propagation_context(extract_w3c_context(
        Some(&inbound("01")),
        Some(tracestate),
        Some(baggage),
    ));

    let outgoing = outgoing_propagation_context();

    assert_eq!(outgoing.tracestate.as_deref(), Some(tracestate));
    assert_eq!(outgoing.baggage.as_deref(), Some(baggage));
    assert_eq!(
        extract_w3c_context(
            outgoing.traceparent.as_deref(),
            outgoing.tracestate.as_deref(),
            outgoing.baggage.as_deref(),
        ),
        outgoing
    );
}

#[rstest]
#[case::control_characters("vendor=value\r\nx-injected: yes")]
#[case::bad_grammar("Vendor=value")]
#[case::empty("")]
#[case::longer_than_512_bytes(&format!("k={}", "v".repeat(511)))]
#[case::more_than_32_members(&vec!["k=v"; 33].join(","))]
fn inject_test_a_tracestate_that_extraction_would_refuse_is_not_forwarded(
    #[case] tracestate: &str,
) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);
    let _state = bind_propagation_context(extract_w3c_context(
        Some(&inbound("01")),
        Some(tracestate),
        None,
    ));

    let outgoing = outgoing_propagation_context();

    assert_eq!(outgoing.traceparent, Some(inbound("01")));
    assert_eq!(outgoing.tracestate, None);
}

#[rstest]
#[case::exactly_512_bytes(&format!("k={}", "v".repeat(510)))]
#[case::exactly_32_members(&vec!["k=v"; 32].join(","))]
fn inject_test_a_tracestate_at_the_limits_is_forwarded(#[case] tracestate: &str) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);
    let _state = bind_propagation_context(extract_w3c_context(
        Some(&inbound("01")),
        Some(tracestate),
        None,
    ));

    assert_eq!(
        outgoing_propagation_context().tracestate.as_deref(),
        Some(tracestate)
    );
}

#[test]
fn inject_test_a_tracestate_that_is_not_a_string_is_not_forwarded() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);
    let _state = bind_context([("tracestate", json!(7)), ("baggage", json!(["a=b"]))]);

    let outgoing = outgoing_propagation_context();

    assert_eq!(outgoing.tracestate, None);
    assert_eq!(outgoing.baggage, None);
}

#[test]
fn inject_test_tracestate_without_a_trace_is_not_forwarded() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _state = bind_field("tracestate", "vendor=value");

    assert_eq!(
        outgoing_propagation_context(),
        PropagationContext::default()
    );
}

#[rstest]
#[case::line_break("tenant=acme\r\nx-injected: yes")]
#[case::tab("tenant=ac\tme")]
#[case::delete("tenant=ac\x7fme")]
#[case::below_space("tenant=ac\x1fme")]
#[case::not_ascii("tenant=acmé")]
#[case::empty("")]
#[case::longer_than_8192_bytes(&format!("k={}", "v".repeat(8191)))]
fn inject_test_baggage_that_is_not_a_safe_header_value_is_not_forwarded(#[case] baggage: &str) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);
    let _baggage = bind_field("baggage", baggage);

    let outgoing = outgoing_propagation_context();

    assert_eq!(outgoing.traceparent, Some(inbound("01")));
    assert_eq!(outgoing.baggage, None);
}

#[rstest]
#[case::exactly_8192_bytes(&format!("k={}", "v".repeat(8190)))]
#[case::lowest_and_highest_printable("k= ~")]
fn inject_test_baggage_at_the_limits_is_forwarded(#[case] baggage: &str) {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _baggage = bind_field("baggage", baggage);

    let outgoing = outgoing_propagation_context();

    assert_eq!(outgoing.baggage.as_deref(), Some(baggage));
    assert_eq!(outgoing.traceparent, None, "baggage needs no trace");
}

#[test]
fn inject_test_inject_traceparent_writes_traceparent_and_tracestate_only() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _bound = bind_propagation_context(extract_w3c_context(
        Some(&inbound("01")),
        Some("vendor=value"),
        Some("tenant=acme"),
    ));

    let mut headers = HashMap::from([
        ("authorization".to_string(), "Bearer t".to_string()),
        ("Traceparent".to_string(), "stale".to_string()),
        ("Tracestate".to_string(), "old=1".to_string()),
    ]);
    inject_traceparent(&mut headers);

    assert_eq!(
        headers,
        HashMap::from([
            ("authorization".to_string(), "Bearer t".to_string()),
            ("traceparent".to_string(), inbound("01")),
            ("tracestate".to_string(), "vendor=value".to_string()),
        ])
    );
}

#[test]
fn inject_test_inject_traceparent_without_tracestate_writes_one_header() {
    let _lock = acquire_test_state_lock();
    reset_telemetry_state();
    let _ids = bind_ids(TRACE_ID, SPAN_ID);

    let mut headers = vec![
        ("TraceState".to_string(), "stale=1".to_string()),
        ("traceparent".to_string(), "old".to_string()),
        ("TraceParent".to_string(), "second".to_string()),
    ];
    inject_traceparent(&mut headers);

    assert_eq!(headers, vec![("traceparent".to_string(), inbound("01"))]);
}
