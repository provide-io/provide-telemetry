// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::errors::TelemetryError;
use crate::health::increment_dropped;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Signal {
    Logs,
    Traces,
    Metrics,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SamplingPolicy {
    pub default_rate: f64,
    pub overrides: BTreeMap<String, f64>,
}

impl Default for SamplingPolicy {
    fn default() -> Self {
        Self {
            default_rate: 1.0,
            overrides: BTreeMap::new(),
        }
    }
}

static POLICIES: OnceLock<Mutex<BTreeMap<Signal, SamplingPolicy>>> = OnceLock::new();

fn policies() -> &'static Mutex<BTreeMap<Signal, SamplingPolicy>> {
    POLICIES.get_or_init(|| {
        Mutex::new(BTreeMap::from([
            (Signal::Logs, SamplingPolicy::default()),
            (Signal::Traces, SamplingPolicy::default()),
            (Signal::Metrics, SamplingPolicy::default()),
        ]))
    })
}

pub fn set_sampling_policy(
    signal: Signal,
    policy: SamplingPolicy,
) -> Result<SamplingPolicy, TelemetryError> {
    let normalized = SamplingPolicy {
        default_rate: policy.default_rate.clamp(0.0, 1.0),
        overrides: policy
            .overrides
            .into_iter()
            .map(|(key, rate)| (key, rate.clamp(0.0, 1.0)))
            .collect(),
    };
    crate::_lock::lock(policies()).insert(signal, normalized.clone());
    Ok(normalized)
}

pub fn get_sampling_policy(signal: Signal) -> Result<SamplingPolicy, TelemetryError> {
    crate::_lock::lock(policies())
        .get(&signal)
        .cloned()
        .ok_or_else(|| TelemetryError::new("unknown signal"))
}

fn draw_is_sampled(draw: f64, rate: f64) -> bool {
    draw < rate
}

pub fn should_sample(signal: Signal, key: Option<&str>) -> Result<bool, TelemetryError> {
    let policy = get_sampling_policy(signal)?;
    let rate = key
        .and_then(|value| policy.overrides.get(value).copied())
        .unwrap_or(policy.default_rate);

    if rate >= 1.0 {
        return Ok(true);
    }
    if rate <= 0.0 {
        increment_dropped(signal, 1);
        return Ok(false);
    }

    let keep = draw_is_sampled(rand::random::<f64>(), rate);
    if !keep {
        increment_dropped(signal, 1);
    }
    Ok(keep)
}

static LOGS_FOLLOW_TRACE: AtomicBool = AtomicBool::new(false);

/// Follow a valid live or bound W3C trace's sampled bit for log admission.
/// Setup and environment reload read PROVIDE_SAMPLING_LOGS_FOLLOW_TRACE.
pub fn set_logs_follow_trace(enabled: bool) {
    LOGS_FOLLOW_TRACE.store(enabled, Ordering::Relaxed);
}

pub(crate) fn sample_log(key: Option<&str>) -> bool {
    if LOGS_FOLLOW_TRACE.load(Ordering::Relaxed) {
        if let Some(sampled) = crate::propagation::sampled_decision() {
            if !sampled {
                increment_dropped(Signal::Logs, 1);
            }
            return sampled;
        }
    }
    should_sample(Signal::Logs, key).unwrap_or(true)
}

pub fn _reset_sampling_for_tests() {
    set_logs_follow_trace(false);
    *crate::_lock::lock(policies()) = BTreeMap::from([
        (Signal::Logs, SamplingPolicy::default()),
        (Signal::Traces, SamplingPolicy::default()),
        (Signal::Metrics, SamplingPolicy::default()),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::{_reset_health_for_tests, get_health_snapshot};
    use crate::testing::acquire_test_state_lock;

    #[test]
    fn sampling_test_draw_boundary_is_strict() {
        assert!(draw_is_sampled(0.49, 0.5));
        assert!(!draw_is_sampled(0.5, 0.5));
        assert!(!draw_is_sampled(0.51, 0.5));
    }

    #[test]
    fn sampling_test_boundary_rates_and_reset_helper() {
        let _guard = acquire_test_state_lock();
        _reset_sampling_for_tests();
        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 0.0,
                overrides: BTreeMap::new(),
            },
        )
        .expect("policy should set");
        assert!(!should_sample(Signal::Logs, None).expect("sampling should work"));

        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 1.0,
                overrides: BTreeMap::new(),
            },
        )
        .expect("policy should set");
        assert!(should_sample(Signal::Logs, None).expect("sampling should work"));

        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 0.25,
                overrides: BTreeMap::from([("special".to_string(), 0.75)]),
            },
        )
        .expect("policy should set");
        _reset_sampling_for_tests();
        let reset = get_sampling_policy(Signal::Logs).expect("policy should exist");
        assert_eq!(reset.default_rate, 1.0);
        assert!(reset.overrides.is_empty());
    }

    #[test]
    fn sampling_test_fractional_default_rate_rolls_per_call() {
        let _guard = acquire_test_state_lock();
        _reset_sampling_for_tests();
        _reset_health_for_tests();
        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 0.5,
                overrides: BTreeMap::new(),
            },
        )
        .expect("policy should set");

        let mut kept = 0;
        let mut dropped = 0;
        // An odd count: with an even one, kept can equal dropped, and counting the
        // wrong side then goes unnoticed (one run in twenty at 256).
        for _ in 0..255 {
            if should_sample(Signal::Logs, None).expect("sampling should work") {
                kept += 1;
            } else {
                dropped += 1;
            }
        }

        assert!(kept > 0, "fractional sampling should keep some events");
        assert!(dropped > 0, "fractional sampling should drop some events");
        assert_eq!(
            get_health_snapshot().dropped_logs,
            dropped as u64,
            "dropped_logs counter must match the number of sampling rejections \
             (kills `if !keep` -> `if keep` mutation)"
        );
    }

    #[test]
    fn sampling_test_fractional_override_rate_rolls_per_call_for_same_key() {
        let _guard = acquire_test_state_lock();
        _reset_sampling_for_tests();
        _reset_health_for_tests();
        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 1.0,
                overrides: BTreeMap::from([("special".to_string(), 0.5)]),
            },
        )
        .expect("policy should set");

        let mut kept = 0;
        let mut dropped = 0;
        for _ in 0..256 {
            if should_sample(Signal::Logs, Some("special")).expect("sampling should work") {
                kept += 1;
            } else {
                dropped += 1;
            }
        }

        assert!(
            kept > 0,
            "fractional override sampling should keep some events"
        );
        assert!(
            dropped > 0,
            "fractional override sampling should drop some events for the same key"
        );
    }

    #[test]
    fn sampling_test_override_boundaries_use_matching_key() {
        let _guard = acquire_test_state_lock();
        _reset_sampling_for_tests();
        _reset_health_for_tests();
        let before = get_health_snapshot().dropped_logs;
        set_sampling_policy(
            Signal::Logs,
            SamplingPolicy {
                default_rate: 0.0,
                overrides: BTreeMap::from([("special".to_string(), 1.0)]),
            },
        )
        .expect("policy should set");

        assert!(should_sample(Signal::Logs, Some("special")).expect("sampling should work"));
        assert!(!should_sample(Signal::Logs, Some("other")).expect("sampling should work"));
        let after = get_health_snapshot().dropped_logs;
        assert_eq!(after - before, 1);
    }

    #[test]
    fn sampling_test_unknown_policy_errors_when_internal_state_is_missing() {
        let _guard = acquire_test_state_lock();
        crate::_lock::lock(policies()).clear();

        let err = get_sampling_policy(Signal::Logs).expect_err("missing policy must error");
        assert!(err.message.contains("unknown signal"));

        let err = should_sample(Signal::Logs, None).expect_err("missing policy must bubble up");
        assert!(err.message.contains("unknown signal"));

        _reset_sampling_for_tests();
    }
}
