// SPDX-FileCopyrightText: Copyright (C) 2026 provide.io llc
// SPDX-License-Identifier: Apache-2.0
// SPDX-Comment: Part of provide-telemetry.
//

//! OpenMetrics text, the only text `prometheus-client` writes, as the families
//! of the 0.0.4 text format the endpoint serves.
//!
//! The formats differ in where a suffix goes: OpenMetrics names a counter
//! `jobs` and its sample `jobs_total`, 0.0.4 calls both `jobs_total`, and info
//! metrics likewise. `# UNIT`, `# EOF`, exemplars, timestamps and `_created`
//! samples have no 0.0.4 form and are dropped.

use super::render::{Family, Labels, PromType, Sample};

/// The family a `# TYPE` line opened, and how its sample lines start.
struct Open {
    index: usize,
    /// The 0.0.4 family name; every sample of the family starts with it.
    name: String,
    suffixes: &'static [&'static str],
}

/// The 0.0.4 type, the suffix that moves into the family name, and the sample
/// suffixes of an OpenMetrics type.
fn shape(kind: &str) -> (PromType, &'static str, &'static [&'static str]) {
    match kind {
        "counter" => (PromType::Counter, "_total", &[""]),
        "gauge" => (PromType::Gauge, "", &[""]),
        "histogram" => (PromType::Histogram, "", &["_bucket", "_sum", "_count"]),
        "info" => (PromType::Gauge, "_info", &[""]),
        _ => (PromType::Untyped, "", &[""]),
    }
}

/// The families in `text`, in order of first appearance.
///
/// A name registered twice with one type, as sub-registries that differ in a
/// constant label do, is one family here: the text format allows each only once.
pub(super) fn families(text: &str) -> Vec<Family> {
    let mut families: Vec<Family> = Vec::new();
    let mut open: Option<Open> = None;
    let mut help: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# HELP ") {
            help = Some(rest.split_once(' ').unwrap_or_default().1.to_string());
        } else if let Some((raw, kind)) = line
            .strip_prefix("# TYPE ")
            .and_then(|rest| rest.rsplit_once(' '))
        {
            let (kind, name_suffix, suffixes) = shape(kind);
            let name = format!("{raw}{name_suffix}");
            let help = help.take().unwrap_or_default();
            let existing = families
                .iter()
                .position(|f| f.name == name && f.kind == kind);
            let index = existing.unwrap_or(families.len());
            if existing.is_none() {
                families.push(Family::new(&name, kind, &help));
            }
            open = Some(Open {
                index,
                name,
                suffixes,
            });
        } else if let Some(help) = help.as_mut() {
            // The client writes help unescaped, so a line break in it lands here.
            help.push('\n');
            help.push_str(line);
        } else if let Some(open) = &open {
            families[open.index].samples.extend(sample(line, open));
        }
    }
    families
}

/// One sample line, or `None` for any other line and for a sample 0.0.4 has no
/// place for.
fn sample(line: &str, open: &Open) -> Option<Sample> {
    let rest = line.strip_prefix(open.name.as_str())?;
    let (suffix, rest) = open.suffixes.iter().find_map(|suffix| {
        let rest = rest.strip_prefix(suffix)?;
        rest.starts_with(['{', ' ']).then_some((*suffix, rest))
    })?;
    let (labels, rest) = match rest.strip_prefix('{') {
        Some(rest) => labels(rest)?,
        None => (Labels::new(), rest),
    };
    // Whatever follows the value is a timestamp or an exemplar.
    let value = rest.split_whitespace().next()?.parse().ok()?;
    Some(Sample {
        suffix,
        labels,
        value,
    })
}

/// Read `name="value",...}` and return the pairs with what follows the brace.
fn labels(mut rest: &str) -> Option<(Labels, &str)> {
    let mut labels = Labels::new();
    loop {
        if let Some(rest) = rest.strip_prefix('}') {
            return Some((labels, rest));
        }
        let (name, quoted) = rest.trim_start_matches(',').split_once("=\"")?;
        let (value, after) = unquote(quoted)?;
        labels.push((name.to_string(), value));
        rest = after;
    }
}

/// Undo the escaping of a label value, up to its closing quote.
fn unquote(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.chars();
    loop {
        match chars.next()? {
            '"' => return Some((value, chars.as_str())),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                escaped => value.push(escaped),
            },
            other => value.push(other),
        }
    }
}

#[cfg(test)]
#[path = "openmetrics_tests.rs"]
mod tests;
