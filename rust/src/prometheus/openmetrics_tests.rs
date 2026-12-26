// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! What prometheus-client writes, as 0.0.4 text.

use super::*;

use crate::prometheus::render::render;
use prometheus_client::encoding::text::encode;
use prometheus_client::encoding::EncodeLabelSet;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::exemplar::CounterWithExemplar;
use prometheus_client::metrics::family::Family as ClientFamily;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::metrics::histogram::Histogram;
use prometheus_client::metrics::info::Info;
use prometheus_client::registry::{Registry, Unit};

type Pairs = Vec<(String, String)>;

#[mutants::skip] // test helper
fn pair(name: &str, value: &str) -> Pairs {
    vec![(name.to_string(), value.to_string())]
}

#[mutants::skip] // test helper
fn converted(registry: &Registry) -> String {
    let mut text = String::new();
    encode(&mut text, registry).expect("encode");
    render(&families(&text))
}

#[test]
fn every_client_metric_type_converts() {
    let mut registry = Registry::with_prefix("app");
    let jobs = ClientFamily::<Pairs, Counter>::default();
    jobs.get_or_create(&pair("queue", "a \"b\"\\n\n,}"))
        .inc_by(3);
    jobs.get_or_create(&pair("queue", "z")).inc();
    registry.register("jobs", "Jobs\ndone \\ failed", jobs);
    let traced = CounterWithExemplar::<Pairs>::default();
    traced.inc_by(2, Some(pair("trace_id", "abc")), None);
    registry.register("traced", "Traced", traced);
    let size = Gauge::<i64>::default();
    size.set(-7);
    registry.register_with_unit("size", "Size", Unit::Bytes, size);
    let wait = Histogram::new([0.5, 1.0]);
    wait.observe(0.75);
    wait.observe(3.0);
    registry.register("wait", "Wait", wait);
    registry.register("build", "Build", Info::new(pair("version", "1.2")));

    assert_eq!(
        converted(&registry)
            .lines()
            .filter(|line| !line.starts_with("app_jobs_total{"))
            .collect::<Vec<_>>(),
        vec![
            "# HELP app_jobs_total Jobs\\ndone \\\\ failed.",
            "# TYPE app_jobs_total counter",
            "# HELP app_traced_total Traced.",
            "# TYPE app_traced_total counter",
            "app_traced_total 2",
            "# HELP app_size_bytes Size.",
            "# TYPE app_size_bytes gauge",
            "app_size_bytes -7",
            "# HELP app_wait Wait.",
            "# TYPE app_wait histogram",
            "app_wait_sum 3.75",
            "app_wait_count 2",
            "app_wait_bucket{le=\"0.5\"} 0",
            "app_wait_bucket{le=\"1.0\"} 1",
            "app_wait_bucket{le=\"+Inf\"} 2",
            "# HELP app_build_info Build.",
            "# TYPE app_build_info gauge",
            "app_build_info{version=\"1.2\"} 1",
        ]
    );
    let text = converted(&registry);
    // The client keeps a family's series in a hash map, so their order varies.
    assert!(text.contains("app_jobs_total{queue=\"z\"} 1\n"), "{text}");
    assert!(
        text.contains("app_jobs_total{queue=\"a \\\"b\\\"\\\\n\\n,}\"} 3\n"),
        "{text}"
    );
}

#[derive(Clone, Debug, Hash, PartialEq, Eq, EncodeLabelSet)]
struct Kind {
    kind: String,
}

#[test]
fn one_name_in_several_sub_registries_is_one_family() {
    let mut registry = Registry::default();
    for shard in ["1", "2"] {
        let sub = registry.sub_registry_with_label(("shard".into(), shard.into()));
        let hits = ClientFamily::<Kind, Counter>::default();
        hits.get_or_create(&Kind {
            kind: "x".to_string(),
        })
        .inc();
        sub.register("hits", "Hits", hits);
        // Another type under the name counters end up with stays apart.
        sub.register("hits_total", "Gauge", Gauge::<i64>::default());
    }
    let families: Vec<(PromType, String, usize)> = {
        let mut text = String::new();
        encode(&mut text, &registry).expect("encode");
        super::families(&text)
            .into_iter()
            .map(|f| (f.kind, f.name, f.samples.len()))
            .collect()
    };
    let name = "hits_total".to_string();
    assert_eq!(
        families,
        vec![
            (PromType::Counter, name.clone(), 2),
            (PromType::Gauge, name, 2)
        ]
    );
}

#[test]
fn what_0_0_4_has_no_place_for_is_dropped() {
    let text = "\
orphan 1
# HELP a
# TYPE a counter
# UNIT a s
a_total{} 1 1700000000.5
a_total{x=\"1\",y=\"2\"} 2.5 # {trace_id=\"t} 9\"} 1 1700000000
a_created 1700000000
a 9
a_totals 9
a_total{x=\"open} 9
a_total{x} 9
a_total nine
a_total
# TYPE b mystery
b inf
b_sum 9
# TYPE c histogram
c 9
c_bucket{le=\"+Inf\"} 1
# EOF
";
    assert_eq!(
        render(&families(text)),
        "\
# TYPE a_total counter
a_total 1
a_total{x=\"1\",y=\"2\"} 2.5
# TYPE b untyped
b +Inf
# TYPE c histogram
c_bucket{le=\"+Inf\"} 1
"
    );
}
