// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Observable instruments on the installed OTel meter provider.
//!
//! The SDK keeps every series an observable ever reported in a cumulative
//! collection, while the contract says a series its callback stops reporting
//! disappears from the next one. So each callback run records which attribute
//! sets it reported, and the pull reader drops the rest
//! ([`retain_observed`]).

use std::any::Any;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use opentelemetry::global;
use opentelemetry::metrics::AsyncInstrument;
use opentelemetry::KeyValue;

use super::metrics::{meter_provider_installed, InstrumentMeta, METER_NAME};
use crate::cardinality::{guard_in_place, OVERFLOW_VALUE};
use crate::observable::{collect, ObservableKind, Observation, Shared};
use crate::prometheus::render::{Labels, Points, ResourceView};

/// Attribute sets, sorted by key, that one observable reported in its latest run.
type Reported = HashSet<Labels>;

/// Instrument name -> (observable identity -> what it last reported).
static OBSERVED: OnceLock<Mutex<HashMap<String, HashMap<usize, Reported>>>> = OnceLock::new();

#[cfg_attr(test, mutants::skip)] // Equivalent mutants only swap in Mutex::default().
fn empty_observed() -> Mutex<HashMap<String, HashMap<usize, Reported>>> {
    Mutex::new(HashMap::new())
}

fn observed() -> &'static Mutex<HashMap<String, HashMap<usize, Reported>>> {
    OBSERVED.get_or_init(empty_observed)
}

fn sorted(mut labels: Labels) -> Labels {
    labels.sort();
    labels
}

fn record_observed(name: &str, id: usize, observations: &[Observation]) {
    let reported = observations
        .iter()
        .map(|o| {
            sorted(
                o.attributes
                    .clone()
                    .unwrap_or_default()
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    crate::_lock::lock(observed())
        .entry(name.to_string())
        .or_default()
        .insert(id, reported);
}

/// Drop the series of our observables that their latest callback run did not report.
pub(crate) fn retain_observed(view: &mut ResourceView) {
    let observed = crate::_lock::lock(observed());
    for scope in view.scopes.iter_mut().filter(|s| s.name == METER_NAME) {
        for metric in &mut scope.metrics {
            let Some(by_handle) = observed.get(&metric.name) else {
                continue;
            };
            let keep = |labels: &Labels| {
                let labels = sorted(labels.clone());
                by_handle
                    .values()
                    .any(|reported| reported.contains(&labels))
            };
            match &mut metric.points {
                Points::Sum { points, .. } | Points::Gauge(points) => {
                    points.retain(|(labels, _)| keep(labels));
                }
                Points::Histogram(_) => {}
            }
        }
    }
}

/// Forget what observables reported; their provider is gone.
pub(crate) fn clear_observed() {
    crate::_lock::lock(observed()).clear();
}

fn report(observer: &dyn AsyncInstrument<f64>, observations: Vec<Observation>) {
    for observation in observations {
        let attributes: Vec<KeyValue> = observation
            .attributes
            .unwrap_or_default()
            .into_iter()
            .map(|(key, value)| KeyValue::new(key, value))
            .collect();
        observer.observe(observation.value, &attributes);
    }
}

/// Apply the cardinality limits to what a callback reported.
///
/// OTel keeps only the last of several observations with the same attributes,
/// so a sum's overflowed ones are added up here rather than lost.
fn guarded(kind: ObservableKind, observations: Vec<Observation>) -> Vec<Observation> {
    let mut out = Vec::with_capacity(observations.len());
    let mut overflowed: BTreeMap<BTreeMap<String, String>, f64> = BTreeMap::new();
    for observation in observations {
        let mut attributes = observation.attributes.unwrap_or_default();
        guard_in_place(attributes.iter_mut());
        if kind != ObservableKind::Gauge && attributes.values().any(|v| v == OVERFLOW_VALUE) {
            *overflowed.entry(attributes).or_default() += observation.value;
        } else {
            out.push(Observation::with_attributes(observation.value, attributes));
        }
    }
    out.extend(
        overflowed
            .into_iter()
            .map(|(attributes, value)| Observation::with_attributes(value, attributes)),
    );
    out
}

/// Create the OTel instrument that reports what `source` returns, on the
/// installed provider. `shared` identifies the observable it belongs to.
pub(super) fn build<F>(
    kind: ObservableKind,
    meta: InstrumentMeta<'_>,
    shared: &Arc<Shared>,
    source: F,
) -> Box<dyn Any + Send + Sync>
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    let meter = global::meter(METER_NAME);
    let name = meta.name.to_string();
    let id = Arc::as_ptr(shared) as usize;
    let recorded_as = name.clone();
    let observe = move |observer: &dyn AsyncInstrument<f64>| {
        let observations = guarded(kind, source());
        record_observed(&recorded_as, id, &observations);
        report(observer, observations);
    };
    let description = meta.description.unwrap_or("").to_string();
    let unit = meta.unit.unwrap_or("").to_string();
    match kind {
        ObservableKind::Counter => Box::new(
            meter
                .f64_observable_counter(name)
                .with_description(description)
                .with_unit(unit)
                .with_callback(observe)
                .build(),
        ),
        ObservableKind::Gauge => Box::new(
            meter
                .f64_observable_gauge(name)
                .with_description(description)
                .with_unit(unit)
                .with_callback(observe)
                .build(),
        ),
        ObservableKind::UpDownCounter => Box::new(
            meter
                .f64_observable_up_down_counter(name)
                .with_description(description)
                .with_unit(unit)
                .with_callback(observe)
                .build(),
        ),
    }
}

/// Register `callback` with the installed provider, or return `None` when we
/// have not installed one: the observable then never runs.
pub(crate) fn register<F>(
    kind: ObservableKind,
    meta: InstrumentMeta<'_>,
    shared: Arc<Shared>,
    callback: F,
) -> Option<Box<dyn Any + Send + Sync>>
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    if !meter_provider_installed() {
        return None;
    }
    let source_state = Arc::clone(&shared);
    Some(build(kind, meta, &shared, move || {
        collect(&source_state, &callback)
    }))
}

#[cfg(test)]
#[path = "observable_tests.rs"]
mod tests;
