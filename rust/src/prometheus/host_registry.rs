// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

//! The health series in a `prometheus-client` registry the host owns
//! (`prometheus_metrics.host_registry` in spec/telemetry-api.yaml).

use prometheus_client::collector::Collector;
use prometheus_client::encoding::{DescriptorEncoder, NoLabelSet};
use prometheus_client::metrics::MetricType;
use prometheus_client::registry::Registry;

use super::health_families;
use crate::health::get_health_snapshot;

#[derive(Debug)]
struct HealthCollector {
    prefix: String,
}

impl Collector for HealthCollector {
    fn encode(&self, mut encoder: DescriptorEncoder) -> Result<(), std::fmt::Error> {
        for family in health_families(&get_health_snapshot()) {
            // The encoder puts the `_total` back on a counter's samples.
            let counter = family.name.strip_suffix("_total");
            let kind = match counter {
                Some(_) => MetricType::Counter,
                None => MetricType::Gauge,
            };
            let name = format!("{}{}", self.prefix, counter.unwrap_or(&family.name));
            let mut metric = encoder.encode_descriptor(&name, "", None, kind)?;
            for sample in &family.samples {
                let mut series = metric.encode_family(&sample.labels)?;
                match counter {
                    Some(_) => series.encode_counter::<NoLabelSet, _, u64>(&sample.value, None)?,
                    None => series.encode_gauge(&sample.value)?,
                }
            }
        }
        Ok(())
    }
}

/// Serve the `provide_telemetry_*` health series from a registry the host owns,
/// for a host that scrapes its own `prometheus-client` [`Registry`] rather than
/// [`metrics_handler`](crate::metrics_handler).
///
/// `prefix` goes in front of every name verbatim, so include the separator
/// (`"myapp_"`); `""` keeps the names as they are. The series are read from a
/// fresh health snapshot at each scrape, whether or not `setup_telemetry` has
/// run. Requires the `prometheus-client` feature. `Registry` does not detect
/// duplicates, so call this once per registry.
pub fn register_health_metrics(registry: &mut Registry, prefix: &str) {
    registry.register_collector(Box::new(HealthCollector {
        prefix: prefix.to_string(),
    }));
}

#[cfg(test)]
#[path = "host_registry_tests.rs"]
mod tests;
