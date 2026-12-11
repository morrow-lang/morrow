//! Mocks with a trailing `Int` call ordinal answer repeated calls to one extern differently.

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;

use morrow::{
    CompileLimits, CompileOptions, HostValue, Limits, Program, SourceSet, TrapKind,
    compile_with_options, record_test_case, replay_transcript, run_tests, runnable_view,
};

fn compile(source: &str) -> Result<Arc<Program>, Vec<String>> {
    let mut sources = SourceSet::new();
    sources.add("app", source).unwrap();
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: true,
    };
    compile_with_options(&sources, "app", &options).map_err(|err| {
        err.diagnostics()
            .iter()
            .map(|d| format!("{}: {}", d.code, d.message))
            .collect()
    })
}

fn build(source: &str) -> Arc<Program> {
    compile(source).unwrap_or_else(|diags| panic!("{diags:?}"))
}

const RETRY: &str = r#"
extern fn fetch(key: String) -> Result<Int, String>
extern fn sleep(ms: Int)

fn fetch_with_retry(key: String, attempts: Int) -> Result<Int, String> {
    let mut last: Result<Int, String> = Err("never tried")
    let mut i = 0
    while i < attempts {
        let r = fetch(key)
        match r {
            Ok(n) => {
                return Ok(n)
            }
            Err(e) => {
                last = Err(e)
                sleep(10)
            }
        }
        i += 1
    }
    last
}

test "retries until the third call succeeds" {
    mock fetch = |key, n: Int| if n < 2 { Err(f"busy {n}") } else { Ok(key.byte_len() + n) }
    mock sleep = |ms| {}
    assert_eq(fetch_with_retry("abc", 5), Ok(5))
}

test "gives up with the last error" {
    mock fetch = |key, call| Err(f"busy {call}")
    mock sleep = |ms, call| {
        assert(call < 3)
    }
    assert_eq(fetch_with_retry("abc", 3), Err("busy 2"))
}

test "plain mocks still work beside ordinal ones" {
    mock fetch = |key| Ok(7)
    mock sleep = |ms| {}
    assert_eq(fetch_with_retry("abc", 1), Ok(7))
}

test "ordinals restart in every test" {
    mock fetch = |key, n| if n == 0 { Ok(100) } else { Err("second call") }
    mock sleep = |ms| {}
    assert_eq(fetch_with_retry("abc", 1), Ok(100))
}
"#;

#[test]
fn ordinal_mocks_answer_repeated_calls_differently() {
    let program = build(RETRY);
    let report = run_tests(&program, Limits::default());
    assert!(report.all_passed(), "{}", report.to_json());
    assert_eq!(report.passed, 4);
}

#[test]
fn ordinal_mock_functions_take_the_extra_int_parameter() {
    let program = build(RETRY);
    let test = &program.tests[0];
    let (_, mock_idx) = test.mocks[0];
    let mock = &program.funcs[usize::try_from(mock_idx).unwrap()];
    assert_eq!(
        mock.sig.params,
        vec![morrow::TypeRef::String, morrow::TypeRef::Int]
    );
    // The image validates and roundtrips with the wider mock signature.
    let bytes = morrow::encode(&program);
    assert_eq!(morrow::encode(&morrow::decode(&bytes).unwrap()), bytes);
}

#[test]
fn ordinals_count_calls_made_from_nested_mocks() {
    let source = r#"
extern fn next_id() -> Int
extern fn make(prefix: String) -> String

test "nested mock calls share the counter" {
    mock next_id = |n| n * 10
    mock make = |prefix, call| f"{prefix}-{next_id()}-{call}"
    assert_eq(next_id(), 0)
    assert_eq(make("a"), "a-10-0")
    assert_eq(make("b"), "b-20-1")
    assert_eq(next_id(), 30)
}
"#;
    let report = run_tests(&build(source), Limits::default());
    assert!(report.all_passed(), "{}", report.to_json());
}

#[test]
fn ordinal_mock_failures_report_the_failing_call() {
    let source = r#"
extern fn fetch(key: String) -> Int

test "third call fails" {
    mock fetch = |key, n| {
        assert(n < 2)
        n
    }
    assert_eq(fetch("a") + fetch("b") + fetch("c"), 3)
}
"#;
    let report = run_tests(&build(source), Limits::default());
    assert_eq!((report.passed, report.failed), (0, 1));
    let trap = report.results[0].trap.as_ref().unwrap();
    assert_eq!(trap.kind, TrapKind::AssertionFailed);
    assert!(
        trap.message.starts_with("in mock for `fetch`"),
        "{}",
        trap.message
    );
}

#[test]
fn record_test_case_records_ordinal_mock_replies() {
    let program = build(RETRY);
    let view = runnable_view(&program);
    let test = &view.tests[0];
    let transcript = record_test_case(&view, test, &[], Limits::default()).unwrap();
    let fetches: Vec<&Result<HostValue, String>> = transcript
        .calls
        .iter()
        .filter(|c| c.extern_name == "fetch")
        .map(|c| &c.reply)
        .collect();
    assert_eq!(
        fetches,
        [
            &Ok(HostValue::Variant {
                type_name: "Result".into(),
                variant_name: "Err".into(),
                fields: vec![HostValue::String("busy 0".into())],
            }),
            &Ok(HostValue::Variant {
                type_name: "Result".into(),
                variant_name: "Err".into(),
                fields: vec![HostValue::String("busy 1".into())],
            }),
            &Ok(HostValue::Variant {
                type_name: "Result".into(),
                variant_name: "Ok".into(),
                fields: vec![HostValue::Int(5)],
            }),
        ]
    );
    // Recorded arguments are the extern's own; the ordinal never reaches the transcript.
    assert!(
        transcript
            .calls
            .iter()
            .filter(|c| c.extern_name == "fetch")
            .all(|c| c.args == [HostValue::String("abc".into())])
    );
    let replayed = replay_transcript(&view, &transcript).unwrap();
    assert!(replayed.outcome.is_ok());
    assert_eq!(replayed.calls_replayed, transcript.calls.len());

    // Recording twice restarts the ordinals.
    let again = record_test_case(&view, test, &[], Limits::default()).unwrap();
    assert_eq!(again.calls, transcript.calls);
}

#[test]
fn ordinal_parameter_must_be_int() {
    let source = r#"
extern fn fetch(key: String) -> Int

test "bad ordinal" {
    mock fetch = |key, n: String| 1
    assert_eq(fetch("a"), 1)
}
"#;
    let diags = compile(source).unwrap_err();
    assert!(
        diags.iter().any(|d| d.starts_with("E0200")
            && d.contains("`n`")
            && d.contains("`String`")
            && d.contains("`Int`")),
        "{diags:?}"
    );
}

#[test]
fn mocks_take_at_most_one_extra_parameter() {
    let source = r#"
extern fn fetch(key: String) -> Int

test "too many" {
    mock fetch = |key, n, extra| 1
    assert_eq(fetch("a"), 1)
}
"#;
    let diags = compile(source).unwrap_err();
    assert!(
        diags
            .iter()
            .any(|d| d == "E0202: mock of `fetch` takes 3 parameter(s) but the extern has 1"),
        "{diags:?}"
    );
}
