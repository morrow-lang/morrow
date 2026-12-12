//! Runs every shared conformance case under `conformance/**`.

use morrow_conformance::corpus::{OracleCheck, default_corpus_root, run_corpus};

/// Minimum number of cases per category (the v1.0 corpus); guards against silent deletions.
const MIN_CASES: [(&str, usize); 4] =
    [("check/", 51), ("run/", 80), ("limits/", 13), ("host/", 13)];

/// Minimum total number of cases.
const MIN_TOTAL: usize = 157;

#[test]
fn conformance_corpus_passes() {
    let root = default_corpus_root();
    let summary = run_corpus(&root).unwrap_or_else(|e| panic!("corpus discovery failed: {e}"));

    for report in &summary.passed {
        let stats = report.stats.map_or_else(String::new, |s| {
            format!(" fuel={} mem_peak={}", s.fuel_used, s.mem_peak)
        });
        let stepped = report.stepped.map_or_else(String::new, |s| {
            format!(" slices={} provided={}", s.slices, s.provided)
        });
        let oracle = match &report.oracle {
            OracleCheck::Agreed => String::from(" oracle=agreed"),
            OracleCheck::Skipped(why) => format!(" oracle=skipped({why})"),
            OracleCheck::NotApplicable => String::new(),
        };
        println!("PASS {}{stats}{stepped}{oracle}", report.name);
    }
    for (name, msg) in &summary.failures {
        println!("FAIL {name}: {msg}");
    }
    println!(
        "corpus: {} cases, {} passed, {} failed, {} oracle-agreed",
        summary.total(),
        summary.passed.len(),
        summary.failures.len(),
        summary.oracle_agreed()
    );

    assert!(
        summary.failures.is_empty(),
        "{} conformance case(s) failed:\n{}",
        summary.failures.len(),
        summary
            .failures
            .iter()
            .map(|(n, m)| format!("  {n}: {m}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        summary.total() >= MIN_TOTAL,
        "corpus has only {} cases",
        summary.total()
    );
    for (prefix, min) in MIN_CASES {
        let count = summary
            .passed
            .iter()
            .filter(|r| r.name.starts_with(prefix))
            .count();
        assert!(count >= min, "{prefix} has {count} cases, need {min}");
    }
}
