// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Observable (callback-reported) instruments.
//!
//! See `prometheus_metrics.observable_instruments` in `spec/telemetry-api.yaml`.
//! A callback runs at each collection (every scrape for Prometheus, every
//! export interval for OTLP) and returns the current observations. Like the
//! synchronous instruments, an observable binds to the meter provider live at
//! creation: create it after `setup_telemetry`, or its callback never runs.

use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::consent::should_allow;
use crate::health::increment_emitted;
use crate::runtime::get_runtime_config;
use crate::sampling::Signal;

/// One value an observable instrument's callback reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub value: f64,
    pub attributes: Option<BTreeMap<String, String>>,
}

impl Observation {
    /// An observation with no attributes.
    pub fn new(value: f64) -> Self {
        Self {
            value,
            attributes: None,
        }
    }

    /// An observation carrying `attributes` as labels.
    pub fn with_attributes(value: f64, attributes: BTreeMap<String, String>) -> Self {
        Self {
            value,
            attributes: Some(attributes),
        }
    }
}

/// The kinds of observable instrument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObservableKind {
    Counter,
    Gauge,
    UpDownCounter,
}

/// One instrument of an [`observable_group`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservableSpec {
    pub name: String,
    pub kind: ObservableKind,
    pub description: Option<String>,
    pub unit: Option<String>,
}

impl ObservableSpec {
    /// A spec with no description or unit.
    pub fn new(name: &str, kind: ObservableKind) -> Self {
        Self {
            name: name.to_string(),
            kind,
            description: None,
            unit: None,
        }
    }

    #[must_use]
    pub fn with_description(mut self, description: &str) -> Self {
        self.description = Some(description.to_string());
        self
    }

    #[must_use]
    pub fn with_unit(mut self, unit: &str) -> Self {
        self.unit = Some(unit.to_string());
        self
    }
}

/// State shared between a handle and the callback registered with the provider.
#[derive(Debug)]
pub(crate) struct Shared {
    /// The instrument's name; a group's are joined with commas.
    pub(crate) name: String,
    pub(crate) registered: AtomicBool,
    #[cfg_attr(not(feature = "otel-plain-http"), allow(dead_code))] // read by collect()
    failures: AtomicU64,
}

impl Shared {
    pub(crate) fn new(name: String) -> Arc<Self> {
        Arc::new(Self {
            name,
            registered: AtomicBool::new(false),
            failures: AtomicU64::new(0),
        })
    }
}

/// A registered observable; [`ObservableInstrument::unregister`] stops its callback.
pub struct ObservableInstrument {
    shared: Arc<Shared>,
    /// Keeps the OTel instrument alive for as long as the handle is.
    #[cfg(feature = "otel-plain-http")]
    _instrument: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for ObservableInstrument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObservableInstrument")
            .field("name", &self.shared.name)
            .field("registered", &self.registered())
            .finish()
    }
}

impl ObservableInstrument {
    pub fn name(&self) -> &str {
        &self.shared.name
    }

    /// Whether the callback is attached to a provider and not unregistered.
    pub fn registered(&self) -> bool {
        self.shared.registered.load(Ordering::Acquire)
    }

    /// Stop the callback. Calling it again, or on an unattached instrument, is a no-op.
    pub fn unregister(&self) {
        self.shared.registered.store(false, Ordering::Release);
    }
}

/// A registered [`observable_group`]; [`ObservableGroup::unregister`] stops its callback.
pub struct ObservableGroup {
    shared: Arc<Shared>,
    /// Keeps the OTel instruments alive for as long as the handle is.
    #[cfg(feature = "otel-plain-http")]
    _instruments: Option<Vec<Box<dyn std::any::Any + Send + Sync>>>,
}

impl std::fmt::Debug for ObservableGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObservableGroup")
            .field("names", &self.shared.name)
            .field("registered", &self.registered())
            .finish()
    }
}

impl ObservableGroup {
    /// Whether the callback is attached to a provider and not unregistered.
    pub fn registered(&self) -> bool {
        self.shared.registered.load(Ordering::Acquire)
    }

    /// Stop the callback for every instrument of the group. Calling it again,
    /// or on an unattached group, is a no-op.
    pub fn unregister(&self) {
        self.shared.registered.store(false, Ordering::Release);
    }
}

/// The collection-time metrics gates: the runtime enabled flag and consent.
#[cfg_attr(not(feature = "otel-plain-http"), allow(dead_code))] // only providers collect
fn metrics_allowed() -> bool {
    let enabled = get_runtime_config().is_none_or(|config| config.metrics.enabled);
    enabled && should_allow("metrics", None)
}

/// Run `callback` for one collection, honouring the gates. A panicking
/// callback contributes nothing, and only its first failure is reported.
#[cfg_attr(not(feature = "otel-plain-http"), allow(dead_code))] // only providers collect
pub(crate) fn run<T>(shared: &Shared, callback: impl Fn() -> T) -> Option<T> {
    if !shared.registered.load(Ordering::Acquire) || !metrics_allowed() {
        return None;
    }
    let result = catch_unwind(AssertUnwindSafe(callback)).ok();
    if result.is_none() {
        note_failure(shared);
    }
    result
}

/// One instrument's observations for one collection.
#[cfg_attr(not(feature = "otel-plain-http"), allow(dead_code))] // only providers collect
pub(crate) fn collect<F>(shared: &Shared, callback: &F) -> Vec<Observation>
where
    F: Fn() -> Vec<Observation>,
{
    let observations = run(shared, callback).unwrap_or_default();
    increment_emitted(Signal::Metrics, observations.len() as u64);
    observations
}

/// Count a failed collection; true the first time, when the one warning is logged.
#[cfg_attr(not(feature = "otel-plain-http"), allow(dead_code))] // only providers collect
fn note_failure(shared: &Shared) -> bool {
    let first = shared.failures.fetch_add(1, Ordering::AcqRel) == 0;
    if first {
        eprintln!(
            "provide_telemetry: metrics.observable_callback_failed instrument={}",
            shared.name
        );
    }
    first
}

fn register<F>(
    kind: ObservableKind,
    name: &str,
    callback: F,
    description: Option<&str>,
    unit: Option<&str>,
) -> ObservableInstrument
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    let shared = Shared::new(name.to_string());
    #[cfg(feature = "otel-plain-http")]
    {
        let instrument = crate::otel::observable::register(
            kind,
            crate::otel::metrics::InstrumentMeta {
                name,
                description,
                unit,
            },
            Arc::clone(&shared),
            callback,
        );
        shared
            .registered
            .store(instrument.is_some(), Ordering::Release);
        ObservableInstrument {
            shared,
            _instrument: instrument,
        }
    }
    #[cfg(not(feature = "otel-plain-http"))]
    {
        let _ = (kind, callback, description, unit);
        ObservableInstrument { shared }
    }
}

/// Register `callback` as a monotonic counter reporting cumulative totals.
pub fn observable_counter<F>(
    name: &str,
    callback: F,
    description: Option<&str>,
    unit: Option<&str>,
) -> ObservableInstrument
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    register(ObservableKind::Counter, name, callback, description, unit)
}

/// Register `callback` as a gauge; a series it stops reporting disappears from
/// the next collection.
pub fn observable_gauge<F>(
    name: &str,
    callback: F,
    description: Option<&str>,
    unit: Option<&str>,
) -> ObservableInstrument
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    register(ObservableKind::Gauge, name, callback, description, unit)
}

/// Register `callback` as a non-monotonic sum.
pub fn observable_up_down_counter<F>(
    name: &str,
    callback: F,
    description: Option<&str>,
    unit: Option<&str>,
) -> ObservableInstrument
where
    F: Fn() -> Vec<Observation> + Send + Sync + 'static,
{
    register(
        ObservableKind::UpDownCounter,
        name,
        callback,
        description,
        unit,
    )
}

/// Register one callback reporting every instrument in `specs`, for metrics
/// that all come from one snapshot of the host's state.
///
/// The callback runs once per collection, however many instruments there are,
/// and maps an instrument's name to its observations. A declared name it leaves
/// out reports nothing in that collection; a name `specs` does not declare is
/// ignored, with one warning on stderr.
pub fn observable_group<F>(specs: Vec<ObservableSpec>, callback: F) -> ObservableGroup
where
    F: Fn() -> BTreeMap<String, Vec<Observation>> + Send + Sync + 'static,
{
    let names: Vec<&str> = specs.iter().map(|spec| spec.name.as_str()).collect();
    let shared = Shared::new(names.join(","));
    #[cfg(feature = "otel-plain-http")]
    {
        let instruments =
            crate::otel::observable_group::register(&specs, Arc::clone(&shared), callback);
        shared
            .registered
            .store(instruments.is_some(), Ordering::Release);
        ObservableGroup {
            shared,
            _instruments: instruments,
        }
    }
    #[cfg(not(feature = "otel-plain-http"))]
    {
        let _ = callback;
        ObservableGroup { shared }
    }
}

#[cfg(test)]
#[path = "observable_tests.rs"]
mod tests;
