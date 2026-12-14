//! Reusable `Session`: every invocation must behave exactly like a run on a fresh `Vm`,
//! whatever earlier invocations did (trapped, were cancelled, dropped, or leaked), and its
//! transcripts must replay exactly.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::too_many_lines
)]

use std::sync::Arc;

use morrow::{
    CallError, Host, HostCtx, HostError, HostReply, HostValue, Invocation, Limits, Outcome,
    Program, Recorder, Session, Step, TranscriptCapture, Trap, TrapKind, Vm, compile_single,
    program_sha256, record_run, replay_transcript,
};

const SOURCE: &str = r#"
extern fn ask(n: Int) -> Int

pub fn main(n: Int) -> Int {
    let mut items: List<String> = []
    let mut total = 0
    for i in 0..n {
        items.push(f"item-{i}-{total}")
        total += ask(i)
    }
    total + items.len()
}

pub fn spin(n: Int) -> Int {
    let mut i = 0
    let mut acc = 0
    while i < n {
        acc += i
        i += 1
    }
    acc
}

pub fn divide(a: Int, b: Int) -> Int {
    a / b
}

pub fn greet(name: String) -> String {
    f"hello {name}"
}
"#;

const OTHER: &str = "
extern fn ask(n: Int) -> Int

pub fn main(n: Int) -> Int {
    ask(n) * 100 + n
}
";

const LIMITS: Limits = Limits {
    fuel: 200_000,
    memory_bytes: 1 << 20,
    call_depth: 32,
};

fn program() -> Arc<Program> {
    compile_single("session", SOURCE).unwrap_or_else(|e| panic!("{e}"))
}

/// Answers `ask(n)` with `3n + 1` after charging 2 fuel, or refuses it when not allowed.
/// With `defer`, every call is deferred and answered through `provide`.
#[derive(Debug, Clone, Copy)]
struct Ask {
    allow: bool,
    defer: bool,
}

impl Ask {
    const fn sync() -> Self {
        Self {
            allow: true,
            defer: false,
        }
    }

    fn answer(self, args: &[HostValue]) -> Result<HostValue, HostError> {
        if !self.allow {
            return Err(HostError::new("permission denied: ask"));
        }
        match args {
            [HostValue::Int(n)] => Ok(HostValue::Int(n * 3 + 1)),
            _ => Err(HostError::new("bad args")),
        }
    }
}

impl Host for Ask {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        if ctx.charge_fuel(2).is_err() {
            return Err(HostError::new("out of fuel"));
        }
        self.answer(args)
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        if self.defer {
            Ok(HostReply::Pending)
        } else {
            self.call(extern_idx, args, ctx).map(HostReply::Value)
        }
    }
}

/// What a fresh VM returns for this run.
fn reference(
    program: &Program,
    host: Ask,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> Result<Outcome, Trap> {
    let idx = program.find_export(export).unwrap().0;
    let mut host = Ask {
        defer: false,
        ..host
    };
    Vm::new().call(program, &mut host, idx, args, limits)
}

/// Drive `run` to the end in slices of `slice` fuel, answering deferred calls like `host`.
fn drive(run: &mut Invocation<'_>, host: Ask, slice: u64) -> Result<Outcome, Trap> {
    let mut sync = host;
    loop {
        match run.resume(&mut sync, slice)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(call) => run.provide(host.answer(&call.args), 2)?,
        }
    }
}

fn assert_same(actual: &Result<Outcome, Trap>, expected: &Result<Outcome, Trap>, what: &str) {
    match (actual, expected) {
        (Ok(a), Ok(e)) => assert_eq!(a, e, "{what}"),
        (Err(a), Err(e)) => {
            assert_eq!(a.kind, e.kind, "{what}");
            assert_eq!(a.message, e.message, "{what}");
            assert_eq!(a.stats, e.stats, "{what}");
            assert_eq!(a.frames, e.frames, "{what}");
        }
        _ => panic!("{what}: got {actual:?}, expected {expected:?}"),
    }
}

fn int(n: i64) -> Vec<HostValue> {
    vec![HostValue::Int(n)]
}

#[test]
fn repeated_runs_match_fresh_vms() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    for n in [0, 1, 5, 17, 3] {
        let args = int(n);
        let expected = reference(&program, Ask::sync(), "main", &args, LIMITS);
        let blocking = session.call(&mut Ask::sync(), "main", &args, LIMITS);
        assert_same(
            &blocking.map_err(|e| match e {
                CallError::Trap(t) => t,
                CallError::ExportNotFound(name) => panic!("missing {name}"),
            }),
            &expected,
            "blocking",
        );
        for (slice, defer) in [(1, false), (7, true), (u64::MAX, true), (50, false)] {
            let host = Ask { allow: true, defer };
            let mut run = session.invoke("main", &args, LIMITS).unwrap();
            let actual = drive(&mut run, host, slice);
            assert!(run.is_finished());
            assert_same(&actual, &expected, &format!("n={n} slice={slice}"));
        }
    }
}

#[test]
fn traps_do_not_leak_into_the_next_run() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    let good = int(9);
    let expected = reference(&program, Ask::sync(), "main", &good, LIMITS);

    let failures: [(&str, Vec<HostValue>, Limits, TrapKind); 4] = [
        (
            "divide",
            vec![HostValue::Int(1), HostValue::Int(0)],
            LIMITS,
            TrapKind::DivisionByZero,
        ),
        (
            "spin",
            int(1_000_000),
            Limits {
                fuel: 500,
                ..LIMITS
            },
            TrapKind::OutOfFuel,
        ),
        (
            "main",
            int(500),
            Limits {
                memory_bytes: 4096,
                ..LIMITS
            },
            TrapKind::OutOfMemory,
        ),
        (
            "greet",
            vec![HostValue::String("x".repeat(10_000))],
            Limits {
                memory_bytes: 1024,
                ..LIMITS
            },
            TrapKind::OutOfMemory,
        ),
    ];
    for (export, args, limits, kind) in failures {
        let mut run = session.invoke(export, &args, limits).unwrap();
        let trap = drive(&mut run, Ask::sync(), 64).unwrap_err();
        assert_eq!(trap.kind, kind, "{export}");
        assert!(run.is_finished());
        drop(run);
        assert_same(
            &reference(&program, Ask::sync(), export, &args, limits),
            &Err(trap),
            export,
        );
        let mut run = session.invoke("main", &good, LIMITS).unwrap();
        assert_same(
            &drive(&mut run, Ask::sync(), 64),
            &expected,
            &format!("after {export}"),
        );
    }
}

#[test]
fn cancelled_dropped_and_leaked_runs_leave_no_state() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    let args = int(12);
    let expected = reference(&program, Ask::sync(), "main", &args, LIMITS);
    let deferring = Ask {
        allow: true,
        defer: true,
    };

    // Cancel while waiting for a deferred host reply.
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert!(matches!(
        run.resume(&mut deferring.clone(), u64::MAX),
        Ok(Step::HostCall(_))
    ));
    assert!(run.stats().fuel_used > 0);
    run.cancel();

    // Drop after a yield.
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert!(matches!(run.resume(&mut Ask::sync(), 1), Ok(Step::Yielded)));
    drop(run);

    // Leak mid-run: the next invocation must reclaim the VM.
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert!(matches!(
        run.resume(&mut deferring.clone(), u64::MAX),
        Ok(Step::HostCall(_))
    ));
    std::mem::forget(run);

    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert_same(&drive(&mut run, deferring, 3), &expected, "after leak");
    drop(run);

    // A leaked run is also reclaimed by the blocking helpers.
    let mut run = session.invoke("spin", &args, LIMITS).unwrap();
    assert!(matches!(run.resume(&mut Ask::sync(), 1), Ok(Step::Yielded)));
    std::mem::forget(run);
    let blocking = session
        .call(&mut Ask::sync(), "main", &args, LIMITS)
        .unwrap();
    assert_eq!(Ok(blocking), expected);
}

#[test]
fn limits_capabilities_and_capture_are_per_invocation() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    let args = int(6);
    let denied = Ask {
        allow: false,
        defer: false,
    };

    let mut run = session
        .invoke("main", &args, LIMITS)
        .unwrap()
        .capture(TranscriptCapture::OnFailure);
    let trap = drive(&mut run, denied, u64::MAX).unwrap_err();
    assert_eq!(trap.kind, TrapKind::HostError);
    let failed = run.into_transcript().expect("failure transcript");
    assert_eq!(failed.calls.len(), 1);
    assert_eq!(
        failed.calls[0].reply,
        Err("permission denied: ask".to_owned())
    );

    // Same session, permission granted: succeeds, and OnFailure keeps nothing.
    let mut run = session
        .invoke("main", &args, LIMITS)
        .unwrap()
        .capture(TranscriptCapture::OnFailure);
    let outcome = drive(&mut run, Ask::sync(), u64::MAX).unwrap();
    assert_eq!(
        Ok(outcome),
        reference(&program, Ask::sync(), "main", &args, LIMITS)
    );
    assert!(run.into_transcript().is_none());

    // Tight limits for one invocation only.
    let tight = Limits { fuel: 40, ..LIMITS };
    let mut run = session.invoke("main", &args, tight).unwrap();
    assert_eq!(
        drive(&mut run, Ask::sync(), u64::MAX).unwrap_err().kind,
        TrapKind::OutOfFuel
    );
    assert!(run.into_transcript().is_none(), "Never keeps nothing");
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert!(drive(&mut run, Ask::sync(), u64::MAX).is_ok());
    drop(run);

    // Revoked again.
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert_eq!(
        drive(&mut run, denied, u64::MAX).unwrap_err().kind,
        TrapKind::HostError
    );
}

#[test]
fn transcripts_equal_recorder_output_and_replay() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    assert_eq!(session.program_sha256(), program_sha256(&program));

    let cases: [(&str, Vec<HostValue>, Limits); 4] = [
        ("main", int(8), LIMITS),
        ("main", int(8), Limits { fuel: 90, ..LIMITS }),
        ("divide", vec![HostValue::Int(4), HostValue::Int(0)], LIMITS),
        (
            "greet",
            vec![HostValue::String("x".repeat(4_000))],
            Limits {
                memory_bytes: 512,
                ..LIMITS
            },
        ),
    ];
    let mut kept = Vec::new();
    for (export, args, limits) in &cases {
        let (expected_result, expected) =
            record_run(&program, &mut Ask::sync(), export, args, *limits).unwrap();

        let (result, blocking) = session
            .record(&mut Ask::sync(), export, args, *limits)
            .unwrap();
        assert_same(&result, &expected_result, export);
        assert_eq!(blocking, expected, "{export} blocking");

        for (slice, defer) in [(1, true), (13, false)] {
            let host = Ask { allow: true, defer };
            let mut run = session
                .invoke(export, args, *limits)
                .unwrap()
                .capture(TranscriptCapture::Always);
            let result = drive(&mut run, host, slice);
            assert_same(&result, &expected_result, export);
            let transcript = run.into_transcript().unwrap();
            assert_eq!(transcript, expected, "{export} slice={slice}");

            // Same stepped run through the public Recorder.
            let mut vm = Vm::new();
            let mut recorder = Recorder::new(&program, export, args, *limits).unwrap();
            let mut sync = host;
            let mut step = recorder.start(&mut vm).map(|()| Step::Yielded);
            while let Ok(current) = step {
                step = match current {
                    Step::Done(_) => break,
                    Step::Yielded => recorder.resume(&mut vm, &mut sync, slice),
                    Step::HostCall(call) => recorder
                        .provide(&mut vm, host.answer(&call.args), 2)
                        .map(|()| Step::Yielded),
                };
            }
            assert_eq!(recorder.finish().unwrap(), expected, "{export} recorder");
            kept.push(transcript);
        }
    }
    let replay_program = Arc::clone(session.program());
    drop(session);
    for transcript in &kept {
        replay_transcript(&replay_program, transcript).unwrap();
    }
}

#[test]
fn misuse_is_rejected_without_ending_the_run() {
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    assert!(matches!(
        session.invoke("missing", &[], LIMITS),
        Err(CallError::ExportNotFound(name)) if name == "missing"
    ));

    let args = int(4);
    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert_eq!(run.stats(), morrow::RunStats::default());
    assert!(run.provide(Ok(HostValue::Int(1)), 0).is_err());
    run.start().unwrap();
    assert!(run.start().is_err(), "second start");
    assert!(
        run.provide(Ok(HostValue::Int(1)), 0).is_err(),
        "nothing pending"
    );
    assert!(!run.is_finished());
    let outcome = drive(&mut run, Ask::sync(), 5).unwrap();
    assert_eq!(
        Ok(outcome),
        reference(&program, Ask::sync(), "main", &args, LIMITS)
    );
    assert!(run.resume(&mut Ask::sync(), 5).is_err(), "finished");
    assert!(run.is_finished());
}

#[test]
fn a_new_program_gets_a_new_session_reusing_the_vm() {
    let first = program();
    let second = compile_single("other", OTHER).unwrap_or_else(|e| panic!("{e}"));
    let mut session = Session::new(Arc::clone(&first));
    let args = int(7);

    let mut run = session.invoke("main", &args, LIMITS).unwrap();
    assert!(matches!(
        run.resume(
            &mut Ask {
                allow: true,
                defer: true
            },
            u64::MAX
        ),
        Ok(Step::HostCall(_))
    ));
    std::mem::forget(run);

    let mut swapped = Session::with_vm(Arc::clone(&second), session.into_vm());
    assert_eq!(swapped.program_sha256(), program_sha256(&second));
    let mut run = swapped
        .invoke("main", &args, LIMITS)
        .unwrap()
        .capture(TranscriptCapture::Always);
    let result = drive(&mut run, Ask::sync(), 2);
    assert_same(
        &result,
        &reference(&second, Ask::sync(), "main", &args, LIMITS),
        "swapped",
    );
    let transcript = run.into_transcript().unwrap();
    assert_eq!(transcript.program_sha256, program_sha256(&second));
    replay_transcript(&second, &transcript).unwrap();
    assert!(swapped.invoke("spin", &args, LIMITS).is_err());
}

/// Deterministic xorshift, so the simulation is reproducible from its seed.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    const fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A long seeded sequence of mixed invocations on one session. Every finished run must
/// match a fresh VM, and every kept transcript must replay.
#[test]
fn simulated_invocation_sequences_match_fresh_vms() {
    let program = program();
    let (mut values, mut traps, mut transcripts, mut abandoned) = (0, 0, 0, 0);
    for seed in [1_u64, 0x9e37_79b9, 42, 7_777] {
        let mut rng = Rng(seed);
        let mut session = Session::new(Arc::clone(&program));
        for step in 0..300 {
            let (export, args) = match rng.below(4) {
                0 => ("main", int(i64::try_from(rng.below(30)).unwrap())),
                1 => ("spin", int(i64::try_from(rng.below(400)).unwrap())),
                2 => (
                    "divide",
                    vec![
                        HostValue::Int(i64::try_from(rng.below(100)).unwrap()),
                        HostValue::Int(i64::try_from(rng.below(3)).unwrap()),
                    ],
                ),
                _ => (
                    "greet",
                    vec![HostValue::String(
                        "y".repeat(usize::try_from(rng.below(800)).unwrap()),
                    )],
                ),
            };
            let limits = Limits {
                fuel: 50 + rng.below(4_000),
                memory_bytes: 256 + rng.below(8_192),
                call_depth: 1 + u32::try_from(rng.below(8)).unwrap(),
            };
            let host = Ask {
                allow: rng.below(5) != 0,
                defer: rng.below(2) == 0,
            };
            let slice = [1, 3, 64, u64::MAX][usize::try_from(rng.below(4)).unwrap()];
            let capture = [
                TranscriptCapture::Never,
                TranscriptCapture::OnFailure,
                TranscriptCapture::Always,
            ][usize::try_from(rng.below(3)).unwrap()];
            let abandon_after = (rng.below(4) == 0).then(|| rng.below(4));
            let leak = rng.below(2) == 0;

            let mut run = session
                .invoke(export, &args, limits)
                .unwrap()
                .capture(capture);
            let what = format!("seed={seed} step={step} {export} {args:?} {limits:?} {host:?}");
            if let Some(after) = abandon_after {
                let mut sync = host;
                for _ in 0..after {
                    match run.resume(&mut sync, 1) {
                        Ok(Step::HostCall(call)) => {
                            let _ = run.provide(host.answer(&call.args), 2);
                        }
                        Ok(Step::Yielded) => {}
                        Ok(Step::Done(_)) | Err(_) => break,
                    }
                }
                abandoned += 1;
                if leak {
                    std::mem::forget(run);
                } else {
                    drop(run);
                }
                continue;
            }
            let result = drive(&mut run, host, slice);
            assert_same(
                &result,
                &reference(&program, host, export, &args, limits),
                &what,
            );
            if result.is_ok() {
                values += 1;
            } else {
                traps += 1;
            }
            let transcript = run.into_transcript();
            let expect_transcript = match capture {
                TranscriptCapture::Never => false,
                TranscriptCapture::OnFailure => result.is_err(),
                TranscriptCapture::Always => true,
            };
            assert_eq!(transcript.is_some(), expect_transcript, "{what}");
            if let Some(transcript) = transcript {
                transcripts += 1;
                let report = replay_transcript(&program, &transcript)
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                assert_same(&report.outcome, &result, &what);
            }
        }
    }
    // Guard against a generator that only ever produces one kind of run.
    assert!(
        values > 100 && traps > 100 && transcripts > 100 && abandoned > 50,
        "values={values} traps={traps} transcripts={transcripts} abandoned={abandoned}"
    );
}

#[test]
fn sessions_can_move_between_threads() {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Session>();
    let program = program();
    let mut session = Session::new(Arc::clone(&program));
    let expected = reference(&program, Ask::sync(), "main", &int(3), LIMITS);
    let outcome =
        std::thread::spawn(move || session.call(&mut Ask::sync(), "main", &int(3), LIMITS))
            .join()
            .unwrap()
            .unwrap();
    assert_eq!(Ok(outcome), expected);
}
