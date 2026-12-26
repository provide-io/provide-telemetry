// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//
//! The process series from fixed /proc contents.

use super::*;

use crate::prometheus::render::render;

/// Entries of an auxiliary vector, ending with AT_NULL as the kernel's does.
#[mutants::skip] // test helper
fn auxv(entries: &[(usize, usize)]) -> Vec<u8> {
    entries
        .iter()
        .chain(&[(0, 0)])
        .flat_map(|(key, value)| [key.to_ne_bytes(), value.to_ne_bytes()].concat())
        .collect()
}

#[mutants::skip] // test helper
fn sources() -> Sources {
    Sources {
        // utime 250, stime 150, starttime 5000, vsize 8192, rss 3 pages.
        stat:
            "42 (a b) R (c)) S 1 42 42 0 -1 4194304 84 0 0 0 250 150 7 8 20 0 1 0 5000 8192 3 1\n"
                .to_string(),
        status: "Name:\ta b) R (c)\nVmHWM:\t    30 kB\nVmRSS:\t    12 kB\nThreads:\t1\n"
            .to_string(),
        limits: "Limit                     Soft Limit           Hard Limit           Units     \n\
                 Max processes             7                    8                    processes \n\
                 Max open files            1024                 4096                 files     \n"
            .to_string(),
        system_stat: "cpu  1 2 3\nbtime 1700000000\nprocesses 5\n".to_string(),
        // 17 as a value must not be taken for the key.
        auxv: auxv(&[(6, 17), (4096, 17), (17, 1000), (3, 9)]),
        open_fds: Some(11),
    }
}

#[test]
fn the_six_series_are_read_from_proc() {
    assert_eq!(
        render(&families_from(&sources())),
        "\
# HELP process_cpu_seconds_total Total user and system CPU time spent in seconds.
# TYPE process_cpu_seconds_total counter
process_cpu_seconds_total 0.4
# HELP process_start_time_seconds Start time of the process since unix epoch in seconds.
# TYPE process_start_time_seconds gauge
process_start_time_seconds 1700000005
# HELP process_resident_memory_bytes Resident memory size in bytes.
# TYPE process_resident_memory_bytes gauge
process_resident_memory_bytes 12288
# HELP process_virtual_memory_bytes Virtual memory size in bytes.
# TYPE process_virtual_memory_bytes gauge
process_virtual_memory_bytes 8192
# HELP process_open_fds Number of open file descriptors.
# TYPE process_open_fds gauge
process_open_fds 11
# HELP process_max_fds Maximum number of open file descriptors.
# TYPE process_max_fds gauge
process_max_fds 1024
"
    );
}

#[test]
fn an_unreadable_file_loses_only_its_own_series() {
    assert!(families_from(&Sources::default()).is_empty());
    let names = |sources: Sources| -> Vec<String> {
        families_from(&sources)
            .into_iter()
            .map(|f| f.name)
            .collect()
    };
    assert_eq!(
        names(Sources {
            system_stat: String::new(),
            status: String::new(),
            limits: "Max open files            unlimited            unlimited            files\n"
                .to_string(),
            ..sources()
        }),
        vec![
            "process_cpu_seconds_total",
            "process_virtual_memory_bytes",
            "process_open_fds"
        ]
    );
    assert_eq!(
        names(Sources {
            stat: "42 (truncated".to_string(),
            open_fds: None,
            ..sources()
        }),
        vec!["process_resident_memory_bytes", "process_max_fds"]
    );
}

#[test]
fn ticks_come_from_the_auxiliary_vector_or_default_to_100() {
    assert_eq!(clock_ticks(&auxv(&[(17, 250)])), 250.0);
    assert_eq!(clock_ticks(&auxv(&[(6, 4096)])), 100.0);
    assert_eq!(clock_ticks(&[]), 100.0);
}

#[test]
fn stat_fields_are_numbered_from_one() {
    let stat = "1 (x) S 4 5";
    assert_eq!(stat_field(stat, 4), Some(4.0));
    assert_eq!(stat_field(stat, 5), Some(5.0));
    assert_eq!(stat_field(stat, 6), None);
    assert_eq!(stat_field(stat, 2), None);
}

#[cfg(target_os = "linux")]
#[test]
fn this_process_has_plausible_values() {
    let families = families();
    let value = |name: &str| {
        let family = families.iter().find(|f| f.name == name).expect(name);
        family.samples[0].value
    };
    assert_eq!(families.len(), 6);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    // btime has whole seconds, so allow some slack.
    let age = now - value("process_start_time_seconds");
    assert!((-2.0..86_400.0).contains(&age), "{age}");
    assert!(value("process_cpu_seconds_total") >= 0.0);
    let resident = value("process_resident_memory_bytes");
    assert!((100_000.0..1e12).contains(&resident), "{resident}");
    assert!(value("process_virtual_memory_bytes") >= resident);
    assert!(value("process_open_fds") >= 3.0);
    assert!(value("process_max_fds") >= 3.0);
}
