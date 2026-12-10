//! Regression replay of recorded transcripts against modified programs, and transcript diffs.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic
)]

use std::sync::Arc;

use morrow::{
    CallDiffKind, CallDivergence, HostError, HostValue, Limits, Linker, Percent, Program,
    RecordedOutcome, RegressionOptions, RegressionStatus, Transcript, TrapKind, compile_single,
    diff_transcripts, replay_regression, replay_transcript,
};

/// Baseline checkout: two price lookups, then a total.
const BASELINE: &str = "\
extern fn price(sku: String) -> Int
extern fn audit(msg: String) -> Unit

pub fn checkout(qty: Int) -> Int {
    let a = price(\"apple\")
    let b = price(\"pear\")
    audit(\"done\")
    (a + b) * qty
}
";

fn compile(src: &str) -> Arc<Program> {
    compile_single("shop", src).unwrap()
}

/// Record `checkout(2)` of `src` against a host that prices apples at 3 and pears at 4.
fn record(src: &str) -> Transcript {
    let program = compile(src);
    let mut linker = Linker::<()>::new();
    linker
        .bind("price", |ctx, (), args| {
            ctx.charge_fuel(5)
                .map_err(|e| HostError::new(e.to_string()))?;
            match &args[0] {
                HostValue::String(s) if s == "apple" => Ok(HostValue::Int(3)),
                HostValue::String(s) if s == "pear" => Ok(HostValue::Int(4)),
                _ => Err(HostError::new("unknown sku")),
            }
        })
        .unwrap()
        .bind("audit", |_, (), _| Ok(HostValue::Unit))
        .unwrap();
    let instance = linker.instantiate(&program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "checkout",
            &[HostValue::Int(2)],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, HostValue::Int(14));
    transcript
}

#[test]
fn unchanged_program_passes_with_zero_deltas() {
    let transcript = record(BASELINE);
    let program = compile(BASELINE);
    // The strict replay still accepts the transcript, untouched by this module.
    replay_transcript(&program, &transcript).unwrap();

    let report = replay_regression(&program, &transcript, &RegressionOptions::default()).unwrap();
    assert_eq!(report.status, RegressionStatus::Pass);
    assert!(report.ok);
    assert!(!report.program_changed && !report.limits_changed && !report.outcome_changed);
    assert_eq!(report.calls.recorded, 3);
    assert_eq!(report.calls.matched, 3);
    assert_eq!(report.calls.divergence, None);
    assert_eq!(report.fuel.delta, 0);
    assert_eq!(report.fuel.pct, Some(Percent::from_hundredths(0)));
    assert_eq!(report.memory.delta, 0);
    assert_eq!(report.new_transcript, transcript);
    assert!(report.diff(&transcript).is_identical());
    let json = report.to_json();
    assert!(
        json.starts_with("{\"ok\":true,\"status\":\"pass\",\"export\":\"checkout\""),
        "{json}"
    );
    assert!(json.contains("\"divergence\":null"), "{json}");
}

#[test]
fn changed_output_is_reported_and_can_be_allowed() {
    let transcript = record(BASELINE);
    let modified = compile(&BASELINE.replace("(a + b) * qty", "(a + b) * qty + 1"));
    let report = replay_regression(&modified, &transcript, &RegressionOptions::default()).unwrap();
    assert!(report.program_changed);
    assert!(report.outcome_changed);
    assert_eq!(report.status, RegressionStatus::Changed);
    assert!(!report.ok);
    assert_eq!(report.calls.matched, 3);
    assert_eq!(
        report.original.outcome,
        RecordedOutcome::Value(HostValue::Int(14))
    );
    assert_eq!(
        report.new.outcome,
        RecordedOutcome::Value(HostValue::Int(15))
    );
    assert!(report.fuel.delta > 0, "{:?}", report.fuel);
    assert_eq!(
        report.fuel.delta,
        i64::try_from(report.new.stats.fuel_used).unwrap()
            - i64::try_from(transcript.stats.fuel_used).unwrap()
    );

    let allowed = RegressionOptions {
        allow_output_change: true,
        ..RegressionOptions::default()
    };
    let report = replay_regression(&modified, &transcript, &allowed).unwrap();
    assert_eq!(report.status, RegressionStatus::Changed);
    assert!(report.ok);
}

#[test]
fn fuel_budget_gates_cost_regressions() {
    let transcript = record(BASELINE);
    // Same result, more work: a loop that adds zero.
    let slower = compile(&BASELINE.replace(
        "    (a + b) * qty\n",
        "    let mut extra = 0\n    let mut i = 0\n    while i < 50 {\n        i += 1\n    }\n    (a + b) * qty + extra\n",
    ));
    let strict = RegressionOptions {
        max_fuel_regression: Some(Percent::from_hundredths(500)),
        ..RegressionOptions::default()
    };
    let report = replay_regression(&slower, &transcript, &strict).unwrap();
    assert!(!report.outcome_changed);
    assert!(report.fuel_regressed, "{:?}", report.fuel);
    assert!(!report.memory_regressed);
    assert_eq!(report.status, RegressionStatus::Changed);
    assert!(!report.ok);
    let pct = report.fuel.pct.unwrap();
    assert!(pct > Percent::from_hundredths(500), "{pct}");

    let generous = RegressionOptions {
        max_fuel_regression: Some(Percent::from_hundredths(1_000_000)),
        ..RegressionOptions::default()
    };
    let report = replay_regression(&slower, &transcript, &generous).unwrap();
    assert!(!report.fuel_regressed);
    assert_eq!(report.status, RegressionStatus::Pass);
    assert!(report.ok);
}

#[test]
fn changed_arguments_are_a_mismatch() {
    let transcript = record(BASELINE);
    let modified = compile(&BASELINE.replace("price(\"pear\")", "price(\"plum\")"));
    let report = replay_regression(&modified, &transcript, &RegressionOptions::default()).unwrap();
    assert_eq!(report.status, RegressionStatus::Mismatch);
    assert!(!report.ok);
    assert_eq!(report.calls.matched, 1);
    let Some(CallDivergence::ArgsChanged {
        index,
        extern_name,
        expected,
        actual,
    }) = &report.calls.divergence
    else {
        panic!("{:?}", report.calls.divergence);
    };
    assert_eq!(*index, 1);
    assert_eq!(extern_name, "price");
    assert_eq!(expected, &[HostValue::String(String::from("pear"))]);
    assert_eq!(actual, &[HostValue::String(String::from("plum"))]);
    let RecordedOutcome::Trap { kind, message } = &report.new.outcome else {
        panic!("{:?}", report.new.outcome);
    };
    assert_eq!(*kind, TrapKind::HostError);
    assert_eq!(
        message,
        "regression replay diverged at host call #1 (args_changed)"
    );
    assert!(report.new.location.is_some());
    let text = report.calls.divergence.as_ref().unwrap().to_string();
    assert_eq!(
        text,
        "host call #1 to `price` changed arguments: recorded (\"pear\"), new program passed (\"plum\")"
    );
    assert!(
        report
            .to_json()
            .contains("\"kind\":\"args_changed\",\"index\":1")
    );

    // The new run's transcript diverges from the recording at the same call.
    let diff = report.diff(&transcript);
    let first = diff.first_divergence.unwrap();
    assert_eq!(first.index, 1);
    assert_eq!(first.kind, CallDiffKind::ArgsChanged);
}

#[test]
fn extra_missing_and_renamed_calls_are_reported() {
    let transcript = record(BASELINE);

    let extra = compile(&BASELINE.replace(
        "    audit(\"done\")\n",
        "    audit(\"done\")\n    audit(\"again\")\n",
    ));
    let report = replay_regression(&extra, &transcript, &RegressionOptions::default()).unwrap();
    let Some(CallDivergence::ExtraCall { index, actual }) = &report.calls.divergence else {
        panic!("{:?}", report.calls.divergence);
    };
    assert_eq!(*index, 3);
    assert_eq!(actual.to_string(), "audit(\"again\")");
    assert_eq!(report.status, RegressionStatus::Mismatch);

    let missing = compile(&BASELINE.replace("    audit(\"done\")\n", ""));
    let report = replay_regression(&missing, &transcript, &RegressionOptions::default()).unwrap();
    let Some(CallDivergence::MissingCall {
        index,
        expected,
        missing,
    }) = &report.calls.divergence
    else {
        panic!("{:?}", report.calls.divergence);
    };
    assert_eq!((*index, *missing), (2, 1));
    assert_eq!(expected.extern_name, "audit");
    // The run itself completed with the same value.
    assert!(!report.outcome_changed);
    assert_eq!(report.status, RegressionStatus::Mismatch);
    assert!(!report.ok);

    let renamed = compile(
        &BASELINE
            .replace("extern fn audit(", "extern fn log(")
            .replace("audit(\"done\")", "log(\"done\")"),
    );
    let report = replay_regression(&renamed, &transcript, &RegressionOptions::default()).unwrap();
    let Some(CallDivergence::ExternChanged {
        index,
        expected,
        actual,
    }) = &report.calls.divergence
    else {
        panic!("{:?}", report.calls.divergence);
    };
    assert_eq!(*index, 2);
    assert_eq!(expected.extern_name, "audit");
    assert_eq!(actual.extern_name, "log");
}

#[test]
fn incompatible_recorded_reply_is_a_return_type_mismatch() {
    let transcript = record(BASELINE);
    let retyped = compile(
        &BASELINE
            .replace(
                "extern fn price(sku: String) -> Int",
                "extern fn price(sku: String) -> Float",
            )
            .replace("(a + b) * qty", "if a + b > 0.0 { qty } else { 0 }"),
    );
    let report = replay_regression(&retyped, &transcript, &RegressionOptions::default()).unwrap();
    let Some(CallDivergence::ReturnTypeMismatch {
        index,
        extern_name,
        expected_type,
        reply,
    }) = &report.calls.divergence
    else {
        panic!("{:?}", report.calls.divergence);
    };
    assert_eq!(*index, 0);
    assert_eq!(extern_name, "price");
    assert_eq!(expected_type, "Float");
    assert_eq!(reply, &HostValue::Int(3));
    assert_eq!(report.status, RegressionStatus::Mismatch);
}

#[test]
fn trap_change_reports_kind_message_and_location() {
    let transcript = record(BASELINE);
    let trapping = compile(&BASELINE.replace("(a + b) * qty", "(a + b) / (qty - 2)"));
    let report = replay_regression(&trapping, &transcript, &RegressionOptions::default()).unwrap();
    assert!(report.outcome_changed);
    assert_eq!(report.status, RegressionStatus::Changed);
    let RecordedOutcome::Trap { kind, .. } = &report.new.outcome else {
        panic!("{:?}", report.new.outcome);
    };
    assert_eq!(*kind, TrapKind::DivisionByZero);
    let location = report.new.location.as_ref().unwrap();
    assert_eq!(location.func, "checkout");
    assert_eq!(location.line, 8);
    assert_eq!(report.original.location, None);

    // A transcript of the trapping program, replayed against itself, knows both locations.
    let trap_transcript = report.new_transcript.clone();
    let again =
        replay_regression(&trapping, &trap_transcript, &RegressionOptions::default()).unwrap();
    assert_eq!(again.status, RegressionStatus::Pass);
    assert_eq!(again.original.location, again.new.location);
    assert!(again.original.location.is_some());

    // Diffing the two transcripts shows the outcome change and exact cost deltas.
    let diff = diff_transcripts(&transcript, &trap_transcript);
    assert!(diff.outcome_changed);
    assert!(diff.program_changed);
    assert_eq!(diff.first_divergence, None);
    assert_eq!(diff.fuel.old, transcript.stats.fuel_used);
    assert_eq!(diff.fuel.new, trap_transcript.stats.fuel_used);
    assert!(!diff.is_identical());
    let json = diff.to_json();
    assert!(
        json.starts_with("{\"identical\":false,\"program_changed\":true"),
        "{json}"
    );
    assert!(
        json.contains("\"new\":{\"trap\":\"DivisionByZero\",\"message\":"),
        "{json}"
    );
}

#[test]
fn limit_overrides_and_load_errors() {
    let transcript = record(BASELINE);
    let program = compile(BASELINE);
    let tight = RegressionOptions {
        limits: Some(Limits {
            fuel: 10,
            ..transcript.limits
        }),
        ..RegressionOptions::default()
    };
    let report = replay_regression(&program, &transcript, &tight).unwrap();
    assert!(report.limits_changed);
    assert!(matches!(
        report.new.outcome,
        RecordedOutcome::Trap {
            kind: TrapKind::OutOfFuel,
            ..
        }
    ));
    assert_eq!(report.status, RegressionStatus::Mismatch);

    let mut renamed = transcript.clone();
    renamed.export = String::from("nope");
    assert_eq!(
        replay_regression(&program, &renamed, &RegressionOptions::default())
            .unwrap_err()
            .to_string(),
        "export `nope` recorded in the transcript not found"
    );
    let mut future = transcript;
    future.version = 99;
    assert!(replay_regression(&program, &future, &RegressionOptions::default()).is_err());
}

#[test]
fn diff_transcripts_finds_first_divergent_call() {
    let base = record(BASELINE);
    let mut reply = base.clone();
    assert!(diff_transcripts(&base, &reply).is_identical());

    reply.calls[1].reply = Ok(HostValue::Int(40));
    let diff = diff_transcripts(&base, &reply);
    let first = diff.first_divergence.unwrap();
    assert_eq!((first.index, first.kind), (1, CallDiffKind::ReplyChanged));

    let mut fuel = base.clone();
    fuel.calls[2].host_fuel += 1;
    let first = diff_transcripts(&base, &fuel).first_divergence.unwrap();
    assert_eq!(first.kind, CallDiffKind::HostFuelChanged);

    let mut shorter = base.clone();
    shorter.calls.pop();
    let first = diff_transcripts(&base, &shorter).first_divergence.unwrap();
    assert_eq!((first.index, first.kind), (2, CallDiffKind::Missing));
    let first = diff_transcripts(&shorter, &base).first_divergence.unwrap();
    assert_eq!((first.index, first.kind), (2, CallDiffKind::Extra));

    let mut costly = base.clone();
    costly.stats.fuel_used += 10;
    costly.stats.mem_peak = 0;
    let diff = diff_transcripts(&base, &costly);
    assert_eq!(diff.fuel.delta, 10);
    assert!(diff.memory.delta < 0);
    assert!(!diff.is_identical());
    assert!(diff.first_divergence.is_none());
}
