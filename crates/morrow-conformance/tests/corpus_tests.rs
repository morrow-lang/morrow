//! Runs every shared conformance case under `conformance/**`.

use morrow_conformance::corpus::{OracleCheck, default_corpus_root, run_corpus};

/// Minimum number of cases per category required by the v0.1 corpus plan.
const MIN_CASES: [(&str, usize); 4] = [("check/", 12), ("run/", 20), ("limits/", 5), ("host/", 4)];

#[test]
fn conformance_corpus_passes() {
    let root = default_corpus_root();
    let summary = run_corpus(&root).unwrap_or_else(|e| panic!("corpus discovery failed: {e}"));

    for report in &summary.passed {
        let stats = report.stats.map_or_else(String::new, |s| {
            format!(" fuel={} mem_peak={}", s.fuel_used, s.mem_peak)
        });
        let oracle = match &report.oracle {
            OracleCheck::Agreed => String::from(" oracle=agreed"),
            OracleCheck::Skipped(why) => format!(" oracle=skipped({why})"),
            OracleCheck::NotApplicable => String::new(),
        };
        println!("PASS {}{stats}{oracle}", report.name);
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
        summary.total() >= 40,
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
