// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The `process_*` series every Prometheus client defines, read from `/proc`
//! (`prometheus_metrics.runtime_series` in spec/telemetry-api.yaml).
//!
//! The kernel reports times in clock ticks. `sysconf` would need unsafe code or
//! a dependency, but the kernel hands the same number to every process in its
//! auxiliary vector, which `/proc/self/auxv` shows. Resident memory is read from
//! `status`, which has it in kB, so the page size is not needed at all.

use super::render::{Family, PromType};

/// `AT_CLKTCK` in the auxiliary vector.
const AT_CLKTCK: usize = 17;
/// The tick rate of every Linux target Rust has, for a process that may not
/// read its own auxv (one that is not dumpable).
const DEFAULT_TICKS: usize = 100;
const WORD: usize = std::mem::size_of::<usize>();

/// The `/proc` files the series come from; one that cannot be read is empty and
/// only its own series are missing.
#[derive(Clone, Debug, Default)]
struct Sources {
    stat: String,
    status: String,
    limits: String,
    system_stat: String,
    auxv: Vec<u8>,
    open_fds: Option<usize>,
}

impl Sources {
    fn read() -> Self {
        // A process name need not be UTF-8.
        let text = |path| {
            let bytes = std::fs::read(path).unwrap_or_default();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        Self {
            stat: text("/proc/self/stat"),
            status: text("/proc/self/status"),
            limits: text("/proc/self/limits"),
            system_stat: text("/proc/stat"),
            auxv: std::fs::read("/proc/self/auxv").unwrap_or_default(),
            open_fds: std::fs::read_dir("/proc/self/fd").ok().map(Iterator::count),
        }
    }
}

/// Field `number` of `/proc/self/stat`, counted from 1 as proc(5) does. The
/// second field is the process name in parentheses and may itself contain spaces
/// and parentheses, so the rest is found from the last `)`.
fn stat_field(stat: &str, number: usize) -> Option<f64> {
    let (_, rest) = stat.rsplit_once(')')?;
    rest.split_whitespace()
        .nth(number.checked_sub(3)?)?
        .parse()
        .ok()
}

/// Word `index` after the line of `text` starting with `key`.
fn word_after(text: &str, key: &str, index: usize) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix(key))?
        .split_whitespace()
        .nth(index)?
        .parse()
        .ok()
}

/// Clock ticks per second from the auxiliary vector: native words in
/// (type, value) pairs.
fn clock_ticks(auxv: &[u8]) -> f64 {
    let words: Vec<usize> = auxv
        .as_chunks::<WORD>()
        .0
        .iter()
        .map(|word| usize::from_ne_bytes(*word))
        .collect();
    let mut entries = words.as_chunks::<2>().0.iter();
    let ticks = entries.find_map(|[key, value]| (*key == AT_CLKTCK).then_some(*value));
    ticks.unwrap_or(DEFAULT_TICKS) as f64
}

fn families_from(sources: &Sources) -> Vec<Family> {
    let ticks = clock_ticks(&sources.auxv);
    let stat = |number| stat_field(&sources.stat, number);
    let cpu = stat(14)
        .zip(stat(15))
        .map(|(user, sys)| (user + sys) / ticks);
    let start = word_after(&sources.system_stat, "btime ", 0)
        .zip(stat(22))
        .map(|(boot, start)| boot + start / ticks);
    let resident = word_after(&sources.status, "VmRSS:", 0).map(|kb| kb * 1024.0);
    [
        (
            "process_cpu_seconds_total",
            PromType::Counter,
            "Total user and system CPU time spent in seconds.",
            cpu,
        ),
        (
            "process_start_time_seconds",
            PromType::Gauge,
            "Start time of the process since unix epoch in seconds.",
            start,
        ),
        (
            "process_resident_memory_bytes",
            PromType::Gauge,
            "Resident memory size in bytes.",
            resident,
        ),
        (
            "process_virtual_memory_bytes",
            PromType::Gauge,
            "Virtual memory size in bytes.",
            stat(23),
        ),
        (
            "process_open_fds",
            PromType::Gauge,
            "Number of open file descriptors.",
            sources.open_fds.map(|count| count as f64),
        ),
        (
            "process_max_fds",
            PromType::Gauge,
            "Maximum number of open file descriptors.",
            word_after(&sources.limits, "Max open files", 0),
        ),
    ]
    .into_iter()
    .filter_map(|(name, kind, help, value)| {
        let mut family = Family::new(name, kind, help);
        family.push(Vec::new(), value?);
        Some(family)
    })
    .collect()
}

/// The process series, read now.
pub(super) fn families() -> Vec<Family> {
    families_from(&Sources::read())
}

#[cfg(test)]
#[path = "process_tests.rs"]
mod tests;
