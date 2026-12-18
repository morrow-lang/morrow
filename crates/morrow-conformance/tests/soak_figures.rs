//! The README, the homepage and the sandbox audit quote figures from the committed long
//! simulation report, `conformance/soak_report.json`. This test fails when a quoted figure
//! no longer matches the report, so a regenerated report cannot ship with stale numbers.
//!
//! After `mise run soak-long` rewrites the report, run this test and update every figure
//! it names. It does not compare the report's version with the workspace version: the
//! release workflow does that, so ordinary commits between releases still pass.

// Test helpers: a malformed report or a missing file should fail loudly.
#![allow(
    clippy::panic,
    clippy::string_slice,
    clippy::arithmetic_side_effects,
    clippy::map_unwrap_or
)]

use std::fs;
use std::path::{Path, PathBuf};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

/// The raw value of `key` inside `scope`. The soak runner writes top-level keys with two
/// spaces of indentation and workload keys with four, one key per line.
fn raw<'a>(scope: &'a str, key: &str, indent: usize) -> &'a str {
    let needle = format!("\n{}\"{key}\": ", " ".repeat(indent));
    let start = scope
        .find(&needle)
        .map(|at| at + needle.len())
        .unwrap_or_else(|| panic!("soak report has no `{key}`"));
    let rest = &scope[start..];
    let end = rest.find([',', '\n']).unwrap_or(rest.len());
    rest[..end].trim()
}

fn top_u64(report: &str, key: &str) -> u64 {
    raw(report, key, 2)
        .parse()
        .unwrap_or_else(|err| panic!("`{key}` is not an integer: {err}"))
}

fn top_f64(report: &str, key: &str) -> f64 {
    raw(report, key, 2)
        .parse()
        .unwrap_or_else(|err| panic!("`{key}` is not a number: {err}"))
}

/// The text of one workload object, from its key up to the next top-level key.
fn workload<'a>(report: &'a str, id: &str) -> &'a str {
    let needle = format!("\n  \"{id}\": {{");
    let start = report
        .find(&needle)
        .unwrap_or_else(|| panic!("soak report has no `{id}`"));
    let rest = &report[start + needle.len()..];
    let end = rest.find("\n  }").unwrap_or(rest.len());
    &rest[..end]
}

fn workload_f64(report: &str, id: &str, key: &str) -> f64 {
    raw(workload(report, id), key, 4)
        .parse()
        .unwrap_or_else(|err| panic!("`{id}.{key}` is not a number: {err}"))
}

fn workload_u64(report: &str, id: &str, key: &str) -> u64 {
    raw(workload(report, id), key, 4)
        .parse()
        .unwrap_or_else(|err| panic!("`{id}.{key}` is not an integer: {err}"))
}

/// `351609771` becomes `351,609,771`.
fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        let left = digits.len() - i;
        if i > 0 && left.is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn grouped_u64(value: u64) -> String {
    grouped(&value.to_string())
}

/// A whole number of `value`, rounded half away from zero and grouped.
fn grouped_round(value: f64) -> String {
    grouped(&format!("{:.0}", value.round()))
}

/// Visible text of an HTML page: tags removed, whitespace collapsed.
fn html_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whitespace collapsed, so a figure may wrap across lines.
fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `needle` must appear as a whole figure: not preceded by a digit or digit separator.
fn has_figure(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(at, _)| {
        !haystack[..at]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_ascii_digit() || ch == ',' || ch == '.')
    })
}

/// Every grouped figure of a million or more (`351,609,771`) in `text`.
fn million_figures(text: &str) -> Vec<String> {
    let mut figures = Vec::new();
    let mut current = String::new();
    for ch in text.chars().chain(core::iter::once(' ')) {
        if ch.is_ascii_digit() || (ch == ',' && !current.is_empty()) {
            current.push(ch);
            continue;
        }
        let figure = current.trim_end_matches(',');
        if figure.matches(',').count() >= 2 {
            figures.push(figure.to_owned());
        }
        current.clear();
    }
    figures
}

/// A page may quote only the current figures: an old run count left next to a new one fails.
fn check_no_stale(file: &str, text: &str, allowed: &[&str], missing: &mut Vec<String>) {
    for figure in million_figures(text) {
        if !allowed.contains(&figure.as_str()) {
            missing.push(format!(
                "{file}: `{figure}` is not a figure of the current report (expected one of {allowed:?})"
            ));
        }
    }
}

struct Figures {
    runs: String,
    years: String,
    usage: String,
}

fn headline(report: &str) -> Figures {
    let years = top_f64(report, "simulated_years");
    Figures {
        runs: grouped_u64(top_u64(report, "total_distinct_vm_runs")),
        // "about 960 years": round to the nearest ten.
        years: format!("{} years", grouped_round((years / 10.0).round() * 10.0)),
        usage: format!(
            "{} script runs a day",
            grouped_u64(top_u64(report, "usage_model_runs_per_day"))
        ),
    }
}

fn check(file: &str, text: &str, needles: &[(&str, String)], missing: &mut Vec<String>) {
    for (what, needle) in needles {
        if !has_figure(text, needle) {
            missing.push(format!("{file}: {what} should read `{needle}`"));
        }
    }
}

/// The weights table in `conformance/README.md` quotes each workload's weight and wall time
/// and the campaign's seed count and total minutes.
fn check_weights_table(report: &str, missing: &mut Vec<String>) {
    let conformance = read("conformance/README.md");
    let mut table = vec![
        (
            "seed count",
            format!(
                "{}-seed run",
                grouped_u64(top_u64(report, "seeds_per_workload"))
            ),
        ),
        (
            "total minutes",
            format!(
                "({} minutes in all)",
                grouped_round(top_f64(report, "elapsed_seconds") / 60.0)
            ),
        ),
    ];
    // Every workload object in the report: `workload1`, `workload2`, ...
    let ids = (1..).take_while(|n| report.contains(&format!("\n  \"workload{n}\": {{")));
    for n in ids {
        let id = format!("workload{n}");
        let weight = workload_u64(report, &id, "weight_percent");
        let minutes = grouped_round(workload_f64(report, &id, "wall_seconds") / 60.0);
        let cells = format!("| {weight}% | {minutes} min |");
        let prefix = format!("| {n} (");
        let row = conformance.lines().find(|line| line.starts_with(&prefix));
        if !row.is_some_and(|row| row.contains(&cells)) {
            missing.push(format!(
                "conformance/README.md: weights row for workload {n} should end `{cells}`"
            ));
        }
    }
    table.retain(|(_, needle)| !has_figure(&collapsed(&conformance), needle));
    for (what, needle) in table {
        missing.push(format!(
            "conformance/README.md: {what} should read `{needle}`"
        ));
    }
}

#[test]
fn quoted_simulation_figures_match_the_soak_report() {
    let report = read("conformance/soak_report.json");
    assert!(
        morrow_conformance::json::is_valid_json(&report),
        "conformance/soak_report.json is not valid JSON"
    );

    // Every place below claims zero failures and full coverage.
    assert_eq!(
        top_u64(&report, "total_failures"),
        0,
        "report shows failures"
    );
    assert_eq!(
        top_u64(&report, "coverage_misses"),
        0,
        "report shows coverage misses"
    );

    let Figures { runs, years, usage } = headline(&report);
    let version = raw(&report, "version", 2).trim_matches('"').to_owned();
    let mut missing = Vec::new();

    let headline_needles = [
        ("total VM runs", runs.clone()),
        ("simulated years, rounded to ten", years),
        ("usage model", usage),
    ];
    check(
        "README.md",
        &collapsed(&read("README.md")),
        &headline_needles,
        &mut missing,
    );
    let homepage = html_text(&read("site/index.html"));
    check(
        "site/index.html",
        &homepage,
        &headline_needles,
        &mut missing,
    );
    let seeds = grouped_u64(top_u64(&report, "seeds_per_workload"));
    check_no_stale("site/index.html", &homepage, &[&runs], &mut missing);
    check_no_stale(
        "README.md",
        &read("README.md"),
        &[&runs, &seeds],
        &mut missing,
    );

    check(
        "docs/sandbox-audit.md",
        &collapsed(&read("docs/sandbox-audit.md")),
        &[
            ("total VM runs", format!("{runs} VM runs")),
            (
                "elapsed time",
                format!("{} s", grouped_round(top_f64(&report, "elapsed_seconds"))),
            ),
            ("report version", format!("regenerated on v{version}")),
            (
                "workload 2 mutated images",
                grouped_u64(workload_u64(&report, "workload2", "mutated_images")),
            ),
            (
                "workload 2 decoded images",
                grouped_u64(workload_u64(&report, "workload2", "decoded")),
            ),
            (
                "workload 2 exports run",
                grouped_u64(workload_u64(&report, "workload2", "exports_run")),
            ),
        ],
        &mut missing,
    );

    check_weights_table(&report, &mut missing);

    assert!(
        missing.is_empty(),
        "figures disagree with conformance/soak_report.json; update them:\n  {}",
        missing.join("\n  ")
    );
}

#[test]
fn figure_helpers() {
    assert_eq!(
        million_figures("ran 351,609,771 runs, 1,000 a day, then 10,112,513."),
        ["351,609,771", "10,112,513"]
    );
    assert_eq!(grouped("351609771"), "351,609,771");
    assert_eq!(grouped("960"), "960");
    assert_eq!(grouped("1000"), "1,000");
    assert_eq!(grouped_round(7320.81), "7,321");
    assert_eq!(html_text("<p>≈ <span>960</span> years</p>"), "≈ 960 years");
    assert!(has_figure("about 960 years", "960 years"));
    assert!(!has_figure("about 1,960 years", "960 years"));
}
