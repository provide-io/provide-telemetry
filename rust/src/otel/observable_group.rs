// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Several observable instruments behind one callback.
//!
//! OTel Rust has one callback per instrument and says nothing about which
//! collection a call belongs to, but a reader calls them all, one after
//! another, on the thread that collects. So the first instrument to ask runs
//! the group's callback and leaves the other instruments' observations with the
//! thread; an instrument asking a second time means the next collection.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use super::metrics::{meter_provider_installed, InstrumentMeta};
use crate::health::increment_emitted;
use crate::observable::{run, ObservableSpec, Observation, Shared};
use crate::sampling::Signal;

type Callback = Box<dyn Fn() -> BTreeMap<String, Vec<Observation>> + Send + Sync>;

/// One result, by instrument index; `None` once that instrument has reported.
type Slots = Vec<Option<Vec<Observation>>>;

thread_local! {
    /// Group id -> what its instruments have yet to report in this thread's
    /// collection. It goes with the thread, so a view that keeps an instrument
    /// from ever asking leaves nothing behind when a scrape thread ends.
    static PENDING: RefCell<HashMap<usize, Slots>> = RefCell::new(HashMap::new());
}

static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

struct Group {
    id: usize,
    names: Vec<String>,
    shared: Arc<Shared>,
    callback: Callback,
    undeclared_seen: AtomicBool,
}

impl Group {
    fn new(names: Vec<String>, shared: Arc<Shared>, callback: Callback) -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            names,
            shared,
            callback,
            undeclared_seen: AtomicBool::new(false),
        }
    }

    /// Run the callback for one collection.
    fn collect(&self) -> Slots {
        let mut result = run(&self.shared, &self.callback).unwrap_or_default();
        result.retain(|name, _| {
            let declared = self.names.contains(name);
            if !declared {
                self.note_undeclared(name);
            }
            declared
        });
        let emitted: usize = result.values().map(Vec::len).sum();
        increment_emitted(Signal::Metrics, emitted as u64);
        self.names
            .iter()
            .map(|name| Some(result.get(name).cloned().unwrap_or_default()))
            .collect()
    }

    /// True the first time the callback reports an undeclared name, when the
    /// one warning is logged.
    fn note_undeclared(&self, name: &str) -> bool {
        let first = !self.undeclared_seen.swap(true, Ordering::AcqRel);
        if first {
            eprintln!(
                "provide_telemetry: metrics.observable_group.unknown_instrument instrument={name} group={}",
                self.shared.name
            );
        }
        first
    }

    /// The observations of instrument `index` for the collection this thread runs.
    fn take(&self, index: usize) -> Vec<Observation> {
        // The callback runs without the thread's map borrowed: it is host code.
        let mut slots = PENDING
            .with_borrow_mut(|pending| pending.remove(&self.id))
            .filter(|slots| slots[index].is_some())
            .unwrap_or_else(|| self.collect());
        let observations = slots[index].take().unwrap_or_default();
        if slots.iter().any(Option::is_some) {
            PENDING.with_borrow_mut(|pending| pending.insert(self.id, slots));
        }
        observations
    }
}

/// Register the group's instruments with the installed provider, or return
/// `None` when we have not installed one: the callback then never runs.
pub(crate) fn register<F>(
    specs: &[ObservableSpec],
    shared: Arc<Shared>,
    callback: F,
) -> Option<Vec<Box<dyn Any + Send + Sync>>>
where
    F: Fn() -> BTreeMap<String, Vec<Observation>> + Send + Sync + 'static,
{
    if !meter_provider_installed() {
        return None;
    }
    let names = specs.iter().map(|spec| spec.name.clone()).collect();
    let group = Arc::new(Group::new(names, Arc::clone(&shared), Box::new(callback)));
    let instruments = specs.iter().enumerate().map(|(index, spec)| {
        let group = Arc::clone(&group);
        let meta = InstrumentMeta {
            name: &spec.name,
            description: spec.description.as_deref(),
            unit: spec.unit.as_deref(),
        };
        super::observable::build(spec.kind, meta, &shared, move || group.take(index))
    });
    Some(instruments.collect())
}

#[cfg(test)]
#[path = "observable_group_tests.rs"]
mod tests;
