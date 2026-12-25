//! End-to-end tests of `morrow compare`, `morrow explore`, and the counterexample output of
//! `morrow test` on the real binary.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-compare-explore")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn morrow binary")
}

fn stdout(out: &Output) -> String {
    String::from_utf8(out.stdout.clone()).unwrap()
}

fn stderr(out: &Output) -> String {
    String::from_utf8(out.stderr.clone()).unwrap()
}

#[track_caller]
fn assert_exit(out: &Output, code: i32) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(out),
        stderr(out)
    );
}

const OLD_DISCOUNT: &str = "\
pub fn price(base: Int, discount: Int) -> Int {
    if discount < 0 {
        return base
    }
    if discount > 100 {
        return 0
    }
    base - base * discount / 100
}

pub fn label() -> String {
    \"price\"
}
";

/// The cap moved from 100 to 101 by mistake: `discount = 101` now yields a negative price.
const NEW_DISCOUNT: &str = "\
pub fn price(base: Int, discount: Int) -> Int {
    if discount < 0 {
        return base
    }
    if discount > 101 {
        return 0
    }
    base - base * discount / 100
}
";

fn discount_files(dir: &Path) {
    fs::write(dir.join("old.mr"), OLD_DISCOUNT).unwrap();
    fs::write(dir.join("new.mr"), NEW_DISCOUNT).unwrap();
}

// -------------------------------------------------------------------------------------------
// morrow compare
// -------------------------------------------------------------------------------------------

#[test]
fn compare_finds_and_minimizes_the_discount_boundary() {
    let dir = scratch("compare_human");
    discount_files(&dir);
    // `price` is the only pure export both programs share, so `--fn` is optional.
    let out = morrow(&dir, &["compare", "old.mr", "new.mr"]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("Found a minimized disagreeing input after"),
        "{text}"
    );
    assert!(!text.contains("smallest disagreeing input"), "{text}");
    assert!(text.contains("  base     = 100\n"), "{text}");
    assert!(text.contains("  discount = 101\n"), "{text}");
    assert!(text.contains("old: returned 0"), "{text}");
    assert!(text.contains("new: returned -1"), "{text}");
    assert!(text.contains("--save-test"), "{text}");

    // An exhaustive domain reports the smallest disagreeing input in domain order.
    let out = morrow(
        &dir,
        &[
            "compare",
            "--fn",
            "price",
            "--cases",
            "10000",
            "--domain",
            r#"[{"int": [-150, 150]}, {"int": [90, 110]}]"#,
            "old.mr",
            "new.mr",
        ],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("Found a smallest disagreeing input"),
        "{text}"
    );
    assert!(text.contains("  discount = 101\n"), "{text}");
}

#[test]
fn compare_states_how_strong_a_clean_result_is() {
    let dir = scratch("compare_clean");
    discount_files(&dir);
    let out = morrow(
        &dir,
        &[
            "compare", "--fn", "price", "--cases", "64", "old.mr", "old.mr",
        ],
    );
    assert_exit(&out, 0);
    assert!(
        stdout(&out)
            .contains("No disagreement found in 64 executions (bounded search, not a proof)."),
        "{}",
        stdout(&out)
    );

    fs::write(
        dir.join("domain.json"),
        r#"[{"int": [-50, 50]}, {"int": [0, 100]}]"#,
    )
    .unwrap();
    let out = morrow(
        &dir,
        &[
            "compare",
            "--cases",
            "20000",
            "--domain",
            "@domain.json",
            "old.mr",
            "new.mr",
        ],
    );
    assert_exit(&out, 0);
    assert!(
        stdout(&out).contains(
            "No disagreement across all 10201 inputs in the declared domain \
             (exhaustive within domain)."
        ),
        "{}",
        stdout(&out)
    );
}

#[test]
fn compare_json_is_the_library_report() {
    let dir = scratch("compare_json");
    discount_files(&dir);
    let out = morrow(
        &dir,
        &["compare", "--json", "--fn", "price", "old.mr", "new.mr"],
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(text.starts_with("{\"status\":\"counterexample\""), "{text}");
    assert!(text.contains("\"export\":\"price\""), "{text}");
    assert!(text.contains("\"minimality\":\"minimized\""), "{text}");
    assert!(
        text.contains("\"args_display\":[\"100\",\"101\"]"),
        "{text}"
    );
}

#[test]
fn compare_save_test_writes_a_runnable_regression_test() {
    let dir = scratch("compare_save");
    discount_files(&dir);
    let out = morrow(
        &dir,
        &["compare", "--save-test", "new.mr", "old.mr", "new.mr"],
    );
    assert_exit(&out, 1);
    assert!(
        stdout(&out).contains("Saved regression test \"price matches the previous version\""),
        "{}",
        stdout(&out)
    );
    let saved = fs::read_to_string(dir.join("new.mr")).unwrap();
    assert!(saved.starts_with(NEW_DISCOUNT.trim_end()), "{saved}");
    assert!(
        saved.contains(
            "test \"price matches the previous version\" {\n    assert_eq(price(100, 101), 0)\n}\n"
        ),
        "{saved}"
    );
    // The test pins the old result, so it fails against the new version...
    let out = morrow(&dir, &["test", "new.mr"]);
    assert_exit(&out, 1);
    assert!(stdout(&out).contains("1 failed"), "{}", stdout(&out));
    // ...and passes once the fix restores the old behavior.
    fs::write(
        dir.join("new.mr"),
        saved.replace("discount > 101", "discount > 100"),
    )
    .unwrap();
    let out = morrow(&dir, &["test", "new.mr"]);
    assert_exit(&out, 0);
}

/// Saving twice into the same module must not duplicate the test name, which would make the
/// module fail to compile.
#[test]
fn compare_save_test_twice_keeps_the_module_compiling() {
    let dir = scratch("compare_save_twice");
    discount_files(&dir);
    let save = || {
        morrow(
            &dir,
            &["compare", "--save-test", "new.mr", "old.mr", "new.mr"],
        )
    };
    let first = save();
    assert_exit(&first, 1);
    // The test name must still be recognized after a whitespace edit.
    let path = dir.join("new.mr");
    let saved = fs::read_to_string(&path).unwrap();
    fs::write(&path, saved.replace("test \"price", "test   \"price")).unwrap();
    let second = save();
    assert_exit(&second, 1);
    assert!(
        stdout(&second).contains("Saved regression test \"price matches the previous version 2\""),
        "{}",
        stdout(&second)
    );
    let out = morrow(&dir, &["test", "new.mr"]);
    assert_exit(&out, 1);
    assert!(stdout(&out).contains("2 failed"), "{}", stdout(&out));
}

#[test]
fn compare_usage_errors_exit_2_and_list_candidate_exports() {
    let dir = scratch("compare_usage");
    discount_files(&dir);
    fs::write(
        dir.join("two.mr"),
        format!("{OLD_DISCOUNT}\npub fn label2() -> Int {{\n    2\n}}\n"),
    )
    .unwrap();
    // Both share `price` and `label`, so the export must be named.
    let out = morrow(&dir, &["compare", "old.mr", "two.mr"]);
    assert_exit(&out, 2);
    assert!(
        stderr(&out).contains("several pure exports (price, label)"),
        "{}",
        stderr(&out)
    );
    assert!(stderr(&out).contains("--fn <export>"), "{}", stderr(&out));

    let out = morrow(&dir, &["compare", "old.mr"]);
    assert_exit(&out, 2);
    let out = morrow(&dir, &["compare", "--fn", "nope", "old.mr", "new.mr"]);
    assert_exit(&out, 2);
    assert!(
        stderr(&out).contains("`nope` not found"),
        "{}",
        stderr(&out)
    );
    let out = morrow(
        &dir,
        &["compare", "--domain", "[{\"int\": 3}]", "old.mr", "new.mr"],
    );
    assert_exit(&out, 2);
    assert!(
        stderr(&out).contains("`int` takes [min, max]"),
        "{}",
        stderr(&out)
    );
}

// -------------------------------------------------------------------------------------------
// morrow explore
// -------------------------------------------------------------------------------------------

const PRICING: &str = "\
pub fn quote(units: Int, coupon: Int) -> Int {
    if units > 10 {
        if units < 5 {
            return -1
        }
        return units * 9
    }
    if units == 7 && coupon == 4242 {
        return 0
    }
    units * 10
}
";

#[test]
fn explore_reports_witnesses_and_symbolic_proofs_per_branch() {
    let dir = scratch("explore_symbolic");
    fs::write(dir.join("pricing.mr"), PRICING).unwrap();
    let out = morrow(&dir, &["explore", "--symbolic", "pricing.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("[proven]"), "{text}");
    assert!(
        text.contains("Coverage: 7/8 edges reached, 1 proven unreachable, 0 uncovered"),
        "{text}"
    );
    let row = |prefix: &str| {
        text.lines()
            .find(|line| line.trim_start().starts_with(prefix))
            .unwrap_or_else(|| panic!("no row {prefix} in\n{text}"))
            .to_owned()
    };
    // The dead `units < 5` branch is proven unreachable; its false edge has a witness.
    let dead = row("pricing.mr:3 ");
    assert!(dead.contains("PROVEN UNREACHABLE"), "{dead}");
    assert!(dead.contains("units = 11, coupon = 0"), "{dead}");
    // The tricky branch needs both constants at once.
    let tricky = text
        .lines()
        .find(|line| line.trim_start().starts_with("pricing.mr:8") && line.contains(" if "))
        .unwrap();
    assert!(tricky.contains("units = 7, coupon = 4242"), "{tricky}");
    let and = row("pricing.mr:8  &&");
    assert!(and.contains("units = 7"), "{and}");

    // Without --symbolic, nothing is claimed unreachable.
    let out = morrow(&dir, &["explore", "pricing.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("[searched]"), "{text}");
    assert!(text.contains("UNCOVERED"), "{text}");
    assert!(!text.contains("PROVEN UNREACHABLE"), "{text}");
    assert!(text.contains("Try --symbolic"), "{text}");

    let out = morrow(
        &dir,
        &[
            "explore",
            "--json",
            "--symbolic",
            "--fn",
            "quote",
            "pricing.mr",
        ],
    );
    assert_exit(&out, 0);
    let json = stdout(&out);
    assert!(json.starts_with("{\"status\":\"proven\""), "{json}");
    assert!(json.contains("\"proven_unreachable_edges\":1"), "{json}");
    assert!(json.contains("\"status\":\"unreachable_proven\""), "{json}");
}

#[test]
fn explore_exhaustive_domain_and_usage_errors() {
    let dir = scratch("explore_exhaustive");
    fs::write(dir.join("pricing.mr"), PRICING).unwrap();
    let out = morrow(
        &dir,
        &[
            "explore",
            "--exhaustive",
            "--domain",
            r#"[{"int": [0, 12]}, {"explicit": [0, 4242]}]"#,
            "pricing.mr",
        ],
    );
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("[exhaustive_within_domain]"), "{text}");
    assert!(text.contains("PROVEN UNREACHABLE"), "{text}");

    let out = morrow(&dir, &["explore", "--exhaustive", "pricing.mr"]);
    assert_exit(&out, 2);
    let out = morrow(&dir, &["explore", "--fn", "nope", "pricing.mr"]);
    assert_exit(&out, 2);
    assert!(
        stderr(&out).contains("`nope` not found"),
        "{}",
        stderr(&out)
    );
}

// -------------------------------------------------------------------------------------------
// morrow explore: state search
// -------------------------------------------------------------------------------------------

const RELEASE_FLOW: &str = include_str!("../../../examples/release_flow.mr");

/// The example without the check that a retried version was approved.
fn buggy_release_flow() -> String {
    let buggy = RELEASE_FLOW.replace(" && s.approved == s.version", "");
    assert_ne!(buggy, RELEASE_FLOW);
    buggy
}

#[test]
fn explore_visits_every_state_of_a_correct_machine() {
    let dir = scratch("explore_states_ok");
    fs::write(dir.join("flow.mr"), RELEASE_FLOW).unwrap();
    let rule = ["explore", "--rule", "only_approved_goes_live"];
    let out = morrow(&dir, &[&rule[..], &["flow.mr"]].concat());
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.contains("in every reachable state: 40 states and 49 transitions."),
        "{text}"
    );

    let out = morrow(
        &dir,
        &[&rule[..], &["--max-states", "10", "flow.mr"]].concat(),
    );
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("Inconclusive: the search stopped at its limit of 10 states."),
        "{text}"
    );
}

#[test]
fn explore_prints_and_saves_the_shortest_failing_path() {
    let dir = scratch("explore_states_bug");
    fs::write(dir.join("flow.mr"), buggy_release_flow()).unwrap();
    let rule = ["explore", "--rule", "only_approved_goes_live"];
    let out = morrow(&dir, &[&rule[..], &["flow.mr"]].concat());
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("is false after 8 actions."), "{text}");
    assert!(text.contains("      6  Action::Retry\n"), "{text}");
    assert!(text.contains("Add --save-test flow.mr"), "{text}");

    let saving = [&rule[..], &["--json", "--save-test", "flow.mr", "flow.mr"]].concat();
    let out = morrow(&dir, &saving);
    assert_exit(&out, 1);
    let json = stdout(&out);
    assert!(
        json.starts_with("{\"mode\":\"states\",\"status\":\"counterexample\""),
        "{json}"
    );
    assert_eq!(json.lines().count(), 1, "{json}");
    assert!(
        stderr(&out).contains("Saved regression test"),
        "{}",
        stderr(&out)
    );
    let out = morrow(&dir, &["test", "--filter", "after 8 actions", "flow.mr"]);
    assert_exit(&out, 1);

    let fixed = fs::read_to_string(dir.join("flow.mr")).unwrap().replace(
        "if s.phase == Phase::Failed =>",
        "if s.phase == Phase::Failed && s.approved == s.version =>",
    );
    fs::write(dir.join("flow.mr"), fixed).unwrap();
    let out = morrow(&dir, &["test", "flow.mr"]);
    assert_exit(&out, 0);
}

#[test]
fn explore_state_options_do_not_mix_with_branch_options() {
    let dir = scratch("explore_states_usage");
    fs::write(dir.join("flow.mr"), RELEASE_FLOW).unwrap();
    for args in [
        &["--step", "step", "--fn", "step"][..],
        &["--rule", "only_approved_goes_live", "--symbolic"],
        &["--actions", "init", "--domain", "[\"bool\"]"],
        &["--step", "nope"],
        &["--rule", "init"],
    ] {
        let out = morrow(&dir, &[&["explore"], args, &["flow.mr"]].concat());
        assert_exit(&out, 2);
    }
}

// -------------------------------------------------------------------------------------------
// morrow test: selecting tests
// -------------------------------------------------------------------------------------------

#[test]
fn test_filter_selects_by_name_and_refuses_no_match() {
    let dir = scratch("test_filter");
    let source = "\
test \"adds small numbers\" { assert_eq(1 + 1, 2) }
test \"adds negatives\" { assert_eq(1 + -1, 0) }
test \"fails\"(n: Int) { assert(false) }
";
    fs::write(dir.join("t.mr"), source).unwrap();
    let out = morrow(&dir, &["test", "--filter", "adds", "t.mr"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.ends_with("test result: ok. 2 passed; 0 failed; 1 filtered out\n"),
        "{text}"
    );

    // The details below the summary belong to the selected test.
    let out = morrow(&dir, &["test", "--filter", "fails", "t.mr"]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("---- fails ----"), "{text}");
    assert!(text.contains("n = 0"), "{text}");

    let out = morrow(&dir, &["test", "--filter", "ADDS", "t.mr"]);
    assert_exit(&out, 1);
    assert_eq!(
        stderr(&out),
        "error: no test name in `t.mr` contains `ADDS` (3 declared)\n"
    );
    assert_eq!(stdout(&out), "");
}

#[test]
fn a_script_without_tests_warns_or_fails_on_request() {
    let dir = scratch("test_none");
    fs::write(dir.join("t.mr"), "pub fn main() -> Int { 1 }\n").unwrap();
    let out = morrow(&dir, &["test", "t.mr"]);
    assert_exit(&out, 0);
    assert_eq!(stderr(&out), "warning: `t.mr` has no tests\n");
    assert!(stdout(&out).contains("0 passed; 0 failed"));

    let out = morrow(&dir, &["test", "--require-tests", "t.mr"]);
    assert_exit(&out, 1);
    assert_eq!(stderr(&out), "error: `t.mr` has no tests\n");

    let out = morrow(
        &dir,
        &["test", "--replay", "x.json", "--require-tests", "t.mr"],
    );
    assert_exit(&out, 2);
}

// -------------------------------------------------------------------------------------------
// morrow test
// -------------------------------------------------------------------------------------------

/// A discount above 100% should cap the price; this version adds one instead.
const DISCOUNT_PROPERTY: &str = "\
pub fn final_price(price: Int, discount: Int) -> Int {
    if discount > 100 {
        return price + 1
    }
    price - price / 100 * discount
}

test \"discount never increases the price\"(price: Int, discount: Int) {
    assume(price >= 0)
    assume(discount >= 0)
    assert(final_price(price, discount) <= price)
}

test \"expected and actual\"(n: Int) {
    assume(n >= 0 && n < 1000)
    assert_eq(final_price(n, 101), n)
}

test \"impossible\"(x: Int) {
    assume(x > 0 && x < 0)
    assert(false)
}
";

#[test]
fn test_prints_a_teacher_grade_counterexample() {
    let dir = scratch("test_counterexample");
    fs::write(dir.join("discount.mr"), DISCOUNT_PROPERTY).unwrap();
    let out = morrow(&dir, &["test", "discount.mr"]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    let section = text
        .split("---- discount never increases the price ----")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert!(section.contains("Found a counterexample after"), "{text}");
    assert!(section.contains("    price    = 0\n"), "{text}");
    assert!(section.contains("    discount = 101\n"), "{text}");
    assert!(section.contains("Reduced from price = "), "{text}");
    assert!(section.contains("shrink steps)."), "{text}");
    assert!(
        section.contains("morrow test --save-test discount.mr discount.mr"),
        "{text}"
    );

    let section = text
        .split("---- expected and actual ----")
        .nth(1)
        .unwrap_or_else(|| panic!("{text}"));
    assert!(section.contains("    n = 0\n"), "{text}");
    assert!(
        section.contains("    Expected: 0\n    Actual:   1\n"),
        "{text}"
    );

    assert!(
        text.contains("test impossible ... FAILED (inconclusive: 0 cases ran"),
        "{text}"
    );
    assert!(
        text.contains("Inconclusive: all 16 generated cases were discarded by assume(...)"),
        "{text}"
    );
}

#[test]
fn test_save_test_appends_a_concrete_regression_test() {
    let dir = scratch("test_save");
    fs::write(dir.join("discount.mr"), DISCOUNT_PROPERTY).unwrap();
    let out = morrow(&dir, &["test", "--save-test", "discount.mr", "discount.mr"]);
    assert_exit(&out, 1);
    assert!(
        stdout(&out).contains(
            "Saved regression test \"discount never increases the price (counterexample)\""
        ),
        "{}",
        stdout(&out)
    );
    let saved = fs::read_to_string(dir.join("discount.mr")).unwrap();
    assert!(saved.starts_with(DISCOUNT_PROPERTY.trim_end()), "{saved}");
    assert!(
        saved.contains(
            "test \"discount never increases the price (counterexample)\" {\n    \
             let price: Int = 0\n    let discount: Int = 101\n    assume(price >= 0)\n"
        ),
        "{saved}"
    );
    assert!(
        saved.contains("test \"expected and actual (counterexample)\" {\n    let n: Int = 0\n"),
        "{saved}"
    );

    // The concrete tests run and fail on the same input until the bug is fixed.
    let out = morrow(&dir, &["test", "discount.mr"]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.contains("test discount never increases the price (counterexample) ... FAILED"),
        "{text}"
    );
    let fixed = saved.replace("return price + 1", "return 0");
    fs::write(dir.join("discount.mr"), &fixed).unwrap();
    let out = morrow(&dir, &["test", "discount.mr"]);
    let text = stdout(&out);
    assert!(
        text.contains("test discount never increases the price (counterexample) ... ok"),
        "{text}"
    );
    assert!(
        text.contains("test discount never increases the price ... ok"),
        "{text}"
    );

    // Saving again picks a fresh name instead of a duplicate.
    fs::write(dir.join("discount.mr"), &saved).unwrap();
    let out = morrow(&dir, &["test", "--save-test", "discount.mr", "discount.mr"]);
    assert_exit(&out, 1);
    let again = fs::read_to_string(dir.join("discount.mr")).unwrap();
    assert!(
        again.contains("test \"discount never increases the price (counterexample) 2\""),
        "{again}"
    );
}
