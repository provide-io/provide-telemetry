// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! Run the example service.
//!
//! ```text
//! OTEL_METRICS_EXPORTER=prometheus,otlp \
//! OTEL_EXPORTER_OTLP_ENDPOINT=http://127.0.0.1:4318 \
//! cargo run --release
//! ```
//!
//! `LISTEN` (default `127.0.0.1:8080`) and `UPSTREAM_URL` (default
//! `http://127.0.0.1:8081`) are the example's own settings.

use async_service_example::{router, shutdown_signal, AppState};
use provide_telemetry::{get_logger, setup_telemetry, shutdown_telemetry};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Inside the runtime: the exporters start their workers on it.
    setup_telemetry(None)?;
    let log = get_logger(Some("service"));

    let listen = std::env::var("LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".to_string());
    let state = AppState {
        upstream_url: std::env::var("UPSTREAM_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8081".to_string()),
        client: reqwest::Client::new(),
    };
    let listener = tokio::net::TcpListener::bind(&listen).await?;
    log.info("service.listen.ok");

    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    // After the last request: send what is still queued, within five seconds.
    // The call blocks while it waits, so it runs on the blocking pool.
    log.info("service.shutdown.start");
    tokio::task::spawn_blocking(|| shutdown_telemetry(Some(5.0))).await??;
    Ok(())
}
