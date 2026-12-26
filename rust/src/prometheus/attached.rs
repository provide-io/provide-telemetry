// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

//! `prometheus-client` registries the host owns, served by the SDK's endpoint
//! (`prometheus_metrics.attached_registries` in spec/telemetry-api.yaml).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use prometheus_client::encoding::text::encode;
use prometheus_client::registry::Registry;

use super::openmetrics;
use super::render::Family;

struct Attached {
    registry: Arc<Registry>,
    /// A failed gather was already warned about.
    failed: bool,
}

/// In the order attached.
static ATTACHED: Mutex<Vec<Attached>> = Mutex::new(Vec::new());

/// Serve `registry` from [`metrics_handler`](crate::metrics_handler),
/// [`render_prometheus`](crate::render_prometheus) and the standalone listener
/// too, after the SDK's own metrics, so a host can scrape one endpoint while it
/// moves its metrics over. Names are served as the registry has them.
///
/// It does not depend on `setup_telemetry` and survives shutdown: while a
/// registry is attached the endpoint answers 200 with at least its metrics. A
/// metric whose name is already served is left out, with one warning on stderr.
/// Attaching a registry twice is a no-op. Requires the `prometheus-client`
/// feature.
pub fn attach_prometheus_registry(registry: Arc<Registry>) {
    let mut attached = crate::_lock::lock(&ATTACHED);
    if !attached.iter().any(|a| Arc::ptr_eq(&a.registry, &registry)) {
        attached.push(Attached {
            registry,
            failed: false,
        });
    }
}

/// Stop serving a registry given to [`attach_prometheus_registry`]; a no-op for
/// one that is not attached.
pub fn detach_prometheus_registry(registry: &Arc<Registry>) {
    crate::_lock::lock(&ATTACHED).retain(|a| !Arc::ptr_eq(&a.registry, registry));
}

/// Detach everything.
pub(super) fn reset() {
    crate::_lock::lock(&ATTACHED).clear();
}

/// `name` for a scraper without UTF-8 names: every character the text format
/// does not allow there becomes `_`, as the Prometheus clients do it.
fn escaped(name: &str, is_label: bool) -> String {
    let allowed = |index: usize, c: char| match c {
        ':' => !is_label,
        '0'..='9' => index > 0,
        _ => c == '_' || c.is_ascii_alphabetic(),
    };
    name.chars()
        .enumerate()
        .map(|(index, c)| if allowed(index, c) { c } else { '_' })
        .collect()
}

fn escape_names(families: &mut [Family]) {
    for family in families {
        family.name = escaped(&family.name, false);
        for (label, _) in family.samples.iter_mut().flat_map(|s| s.labels.iter_mut()) {
            *label = escaped(label, true);
        }
    }
}

/// Each attached registry's families, read afresh, or `None` when none is attached.
pub(super) fn gather(utf8: bool) -> Option<Vec<Vec<Family>>> {
    // Read without the lock: a registry's collectors are host code.
    let registries: Vec<Arc<Registry>> = crate::_lock::lock(&ATTACHED)
        .iter()
        .map(|a| Arc::clone(&a.registry))
        .collect();
    if registries.is_empty() {
        return None;
    }
    let families = registries.iter().map(|registry| {
        let mut families = read(registry).unwrap_or_else(|| {
            note_failure(registry);
            Vec::new()
        });
        if !utf8 {
            escape_names(&mut families);
        }
        families
    });
    Some(families.collect())
}

/// One registry's families, or `None` when it returns an error or panics.
fn read(registry: &Registry) -> Option<Vec<Family>> {
    let mut text = String::new();
    let encoded = catch_unwind(AssertUnwindSafe(|| encode(&mut text, registry)));
    matches!(encoded, Ok(Ok(()))).then(|| openmetrics::families(&text))
}

/// Mark `registry` as failed; true the first time, when the one warning is logged.
fn note_failure(registry: &Arc<Registry>) -> bool {
    let mut attached = crate::_lock::lock(&ATTACHED);
    let first = attached
        .iter_mut()
        .find(|a| Arc::ptr_eq(&a.registry, registry))
        .is_some_and(|a| !std::mem::replace(&mut a.failed, true));
    if first {
        eprintln!("provide_telemetry: metrics.prometheus.registry_failed");
    }
    first
}

#[cfg(test)]
#[path = "attached_tests.rs"]
mod tests;
