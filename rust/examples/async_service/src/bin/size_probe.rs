// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The smallest program that uses every signal, for measuring what each
//! feature set adds to a binary. It links provide-telemetry and tokio only.

use std::collections::BTreeMap;

use provide_telemetry::{
    counter, get_logger, histogram, metrics_handler, setup_telemetry, shutdown_telemetry, trace,
};

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        setup_telemetry(None).expect("setup");
        let labels = BTreeMap::from([("route".to_string(), "/items/{id}".to_string())]);
        trace("probe.work", || {
            get_logger(Some("probe")).info("probe.work.ok");
            counter("probe.requests", None, None).add(1.0, Some(labels.clone()));
            histogram("probe.duration", None, Some("ms")).record(1.5, Some(labels.clone()));
        });
        println!(
            "metrics endpoint answers {}",
            metrics_handler("GET", None).status
        );
        let _ = tokio::task::spawn_blocking(|| shutdown_telemetry(Some(2.0))).await;
    });
}
