//! Replay-backed time-travel debugging: `DebugSession` over transcripts and pure calls.

#![cfg(feature = "debug")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::sync::Arc;

use morrow::{
    Breakpoint, CompileOptions, DebugError, DebugOptions, DebugSession, DebugSidecar, DebugValue,
    Host, HostCtx, HostError, HostValue, Limits, Program, SourceSet, StopReason, StopState,
    Transcript, TrapKind, VmStatus, compile_with_debug_sidecar, record_run,
};

const SOURCE: &str = "\
extern fn fetch(n: Int) -> Int

fn scale(v: Int) -> Int {
    let doubled = v * 2
    doubled + 1
}

pub fn main(start: Int) -> Int {
    let a = fetch(start)
    let b = scale(a)
    let c = fetch(b)
    a + b + c
}

pub fn crash(n: Int) -> Int {
    let d = n - n
    n / d
}

pub fn pure(n: Int) -> Int {
    let sq = n * n
    scale(sq)
}
";

/// `fetch(n)` answers `n * 10` and charges 3 extra fuel.
struct Fetch;

impl Host for Fetch {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        ctx.charge_fuel(3)
            .map_err(|_| HostError::new("out of fuel"))?;
        match args {
            [HostValue::Int(n)] => Ok(HostValue::Int(n.saturating_mul(10))),
            _ => Err(HostError::new("bad args")),
        }
    }
}

fn compiled() -> (Arc<Program>, DebugSidecar) {
    let mut sources = SourceSet::new();
    sources.add("main", SOURCE).unwrap();
    let (program, _, sidecar) =
        compile_with_debug_sidecar(&sources, "main", &CompileOptions::default()).unwrap();
    (program, sidecar)
}

fn recorded(program: &Program, export: &str, arg: i64) -> Transcript {
    let (_, transcript) = record_run(
        program,
        &mut Fetch,
        export,
        &[HostValue::Int(arg)],
        Limits::default(),
    )
    .unwrap();
    transcript
}

fn session() -> (DebugSession, Transcript) {
    let (program, sidecar) = compiled();
    let transcript = recorded(&program, "main", 2);
    let session = DebugSession::from_transcript(program, &transcript, Some(sidecar)).unwrap();
    (session, transcript)
}

fn local(stop: &StopState, name: &str) -> Option<DebugValue> {
    stop.frames[0]
        .locals
        .iter()
        .find(|l| l.name == name)
        .map(|l| l.value.clone())
}

fn names(stop: &StopState) -> Vec<String> {
    stop.frames[0]
        .locals
        .iter()
        .map(|l| l.name.clone())
        .collect()
}

#[test]
fn timeline_spans_the_recorded_run() {
    let (mut session, transcript) = session();
    assert_eq!(session.total_fuel(), transcript.stats.fuel_used);
    let start = session.current().unwrap();
    assert_eq!(start.reason, StopReason::Entry);
    assert_eq!(start.status, VmStatus::Running);
    assert_eq!(start.line(), Some(9));
    assert_eq!(names(&start), ["start"], "only the parameter is in scope");

    let mut fuel = start.fuel_used;
    let mut stops = 1;
    loop {
        let stop = session.step_forward().unwrap();
        stops += 1;
        assert!(stop.fuel_used > fuel, "fuel is the monotonic clock");
        fuel = stop.fuel_used;
        if stop.step == stop.last_step {
            assert_eq!(stop.status, VmStatus::Finished);
            // a = 20, b = scale(20) = 41, c = 410.
            assert_eq!(stop.return_value, Some(HostValue::Int(471)));
            assert_eq!(stop.fuel_used, transcript.stats.fuel_used);
            assert_eq!(stop.call_index, 2);
            assert_eq!(stop.host_calls_so_far.len(), 2);
            assert_eq!(stop.frames.len(), 0);
            break;
        }
    }
    assert_eq!(stops, session.last_step() + 1);
    // Stepping past the end stays at the end.
    assert_eq!(session.step_forward().unwrap().step, session.last_step());
}

#[test]
fn step_over_walks_source_lines_and_names_locals() {
    let (mut session, _) = session();
    let mut lines = vec![session.current().unwrap().line()];
    let mut at_line_11 = None;
    loop {
        let stop = session.step_over().unwrap();
        if stop.step == stop.last_step {
            break;
        }
        lines.push(stop.line());
        if stop.line() == Some(11) {
            at_line_11 = Some(stop);
        }
    }
    // The final stop before the end is `main`'s return, mapped to its `fn` line.
    assert_eq!(lines, [Some(9), Some(10), Some(11), Some(12), Some(8)]);
    let stop = at_line_11.unwrap();
    assert_eq!(names(&stop), ["start", "a", "b"]);
    assert_eq!(local(&stop, "a"), Some(DebugValue::Int(20)));
    assert_eq!(local(&stop, "b"), Some(DebugValue::Int(41)));
    assert_eq!(stop.call_index, 1, "one fetch answered before line 11");
    assert_eq!(stop.host_calls_so_far[0].extern_name, "fetch");
    assert_eq!(stop.host_calls_so_far[0].reply, Ok(HostValue::Int(20)));
}

#[test]
fn breakpoints_hit_inside_callees_and_reverse() {
    let (mut session, _) = session();
    let bp = [Breakpoint::line(5)];
    let hit = session.continue_to_breakpoint(&bp).unwrap();
    assert_eq!(hit.reason, StopReason::Breakpoint);
    assert_eq!(hit.line(), Some(5));
    assert_eq!(hit.frames[0].func_name, "scale");
    assert_eq!(hit.frames[1].func_name, "main");
    assert_eq!(hit.frames[1].line, Some(10), "caller sits on the call");
    assert_eq!(names(&hit), ["v", "doubled"]);
    assert_eq!(local(&hit, "doubled"), Some(DebugValue::Int(40)));

    // Only one call to scale: continuing again runs to the end.
    let end = session.continue_to_breakpoint(&bp).unwrap();
    assert_eq!(end.reason, StopReason::End);

    // Reverse-continue lands on the same hit, with identical state.
    let back = session.reverse_continue_to_breakpoint(&bp).unwrap();
    assert_eq!(back.step, hit.step);
    assert_eq!(back.frames, hit.frames);
    // ...and once more rewinds to the entry.
    let entry = session.reverse_continue_to_breakpoint(&bp).unwrap();
    assert_eq!(entry.step, 0);
    assert_eq!(entry.reason, StopReason::Entry);

    // A source-qualified breakpoint for another module never hits.
    let other = [Breakpoint {
        line: 5,
        source: Some("elsewhere".into()),
    }];
    assert_eq!(
        session.continue_to_breakpoint(&other).unwrap().reason,
        StopReason::End
    );
}

#[test]
fn stepping_back_rewinds_values_exactly() {
    let (mut session, _) = session();
    session
        .continue_to_breakpoint(&[Breakpoint::line(12)])
        .unwrap();
    let at_12 = session.current().unwrap();
    assert_eq!(local(&at_12, "c"), Some(DebugValue::Int(410)));

    let back = session.step_back_line().unwrap();
    assert_eq!(back.line(), Some(11));
    assert_eq!(
        local(&back, "c"),
        None,
        "c is not bound yet on its own line"
    );
    assert_eq!(back.call_index, 1, "the second fetch is undone");
    let back = session.step_back_line().unwrap();
    assert_eq!(back.line(), Some(10));
    assert_eq!(
        back.frames.len(),
        1,
        "stepping back over a call skips the callee"
    );
    let back = session.step_back_line().unwrap();
    assert_eq!(back.line(), Some(9));
    assert_eq!(back.step, 0);

    let fwd = session.step_forward().unwrap();
    let rewound = session.step_back().unwrap();
    assert_eq!(rewound.step, 0);
    assert!(fwd.fuel_used > rewound.fuel_used);
}

#[test]
fn every_point_reconstructs_identically_in_any_order() {
    let (program, sidecar) = compiled();
    let transcript = recorded(&program, "main", 7);
    // Tiny checkpoint budget forces thinning and long re-executions.
    let options = DebugOptions {
        max_checkpoints: 2,
        ..DebugOptions::default()
    };
    let mut session =
        DebugSession::from_transcript_with(program, &transcript, Some(sidecar), options).unwrap();
    let mut forward = vec![session.current().unwrap()];
    loop {
        let stop = session.step_forward().unwrap();
        let done = stop.step == stop.last_step;
        forward.push(stop);
        if done {
            break;
        }
    }
    for expected in forward.iter().rev() {
        let stop = session.seek_step(expected.step).unwrap();
        assert_eq!(stop.frames, expected.frames, "step {}", expected.step);
        assert_eq!(stop.fuel_used, expected.fuel_used);
        assert_eq!(stop.mem_live, expected.mem_live);
        assert_eq!(stop.call_index, expected.call_index);
    }
    // Seeking by fuel finds the first point at or after the target.
    for expected in &forward {
        let stop = session.seek(expected.fuel_used).unwrap();
        assert_eq!(stop.step, expected.step);
    }
    assert_eq!(session.seek(u64::MAX).unwrap().step, session.last_step());
}

#[test]
fn trapped_run_shows_the_crashing_frame() {
    let (program, sidecar) = compiled();
    let transcript = recorded(&program, "crash", 5);
    let mut session = DebugSession::from_transcript(program, &transcript, Some(sidecar)).unwrap();
    let end = session.seek(u64::MAX).unwrap();
    assert_eq!(end.status, VmStatus::Trapped);
    assert_eq!(end.trap_kind, Some(TrapKind::DivisionByZero));
    assert_eq!(end.line(), Some(17));
    assert_eq!(end.frames[0].func_name, "crash");
    assert!(end.frames[0].op_text.starts_with("DIV_I"));
    assert_eq!(local(&end, "n"), Some(DebugValue::Int(5)));
    assert_eq!(local(&end, "d"), Some(DebugValue::Int(0)));
    let json = end.to_json();
    assert!(
        json.contains(r#""trap":{"kind":"DivisionByZero""#),
        "{json}"
    );
    assert!(
        json.contains(r#"{"slot":1,"name":"d","text":"0","value":{"kind":"Int","value":"0"}}"#)
    );
}

#[test]
fn pure_calls_need_no_transcript_and_reject_host_access() {
    let (program, sidecar) = compiled();
    let mut session = DebugSession::from_pure_call(
        Arc::clone(&program),
        "pure",
        vec![HostValue::Int(3)],
        Limits::default(),
        Some(sidecar),
    )
    .unwrap();
    let hit = session
        .continue_to_breakpoint(&[Breakpoint::line(5)])
        .unwrap();
    assert_eq!(local(&hit, "v"), Some(DebugValue::Int(9)));
    let end = session.seek(u64::MAX).unwrap();
    assert_eq!(end.return_value, Some(HostValue::Int(19)));

    let err = DebugSession::from_pure_call(
        program,
        "main",
        vec![HostValue::Int(1)],
        Limits::default(),
        None,
    )
    .unwrap_err();
    assert_eq!(
        err,
        DebugError::ImpureExport {
            export: "main".into(),
            externs: vec!["fetch".into()],
        }
    );
}

#[test]
fn without_a_sidecar_slots_fall_back_to_numbers() {
    let (program, _) = compiled();
    let transcript = recorded(&program, "main", 2);
    let mut session = DebugSession::from_transcript(program, &transcript, None).unwrap();
    let stop = session
        .continue_to_breakpoint(&[Breakpoint::line(12)])
        .unwrap();
    let all = names(&stop);
    assert_eq!(&all[..4], ["local#0", "local#1", "local#2", "local#3"]);
    assert_eq!(stop.frames[0].locals[1].value, DebugValue::Int(20));
}

#[test]
fn divergent_transcripts_and_foreign_sidecars_are_rejected() {
    let (program, sidecar) = compiled();
    let mut transcript = recorded(&program, "main", 2);
    transcript.calls[0].reply = Ok(HostValue::Int(99));
    let err = DebugSession::from_transcript(Arc::clone(&program), &transcript, None).unwrap_err();
    assert!(matches!(err, DebugError::Replay(_)), "{err}");

    let transcript = recorded(&program, "main", 2);
    let foreign = DebugSidecar {
        program_sha256: "00".repeat(32),
        ..sidecar
    };
    let err = DebugSession::from_transcript(program, &transcript, Some(foreign)).unwrap_err();
    assert!(matches!(err, DebugError::SidecarMismatch { .. }));
}

#[test]
fn step_limit_and_timeline_samples_are_bounded() {
    let (program, _) = compiled();
    let transcript = recorded(&program, "main", 2);
    let tiny = DebugOptions {
        max_steps: 5,
        ..DebugOptions::default()
    };
    let err = DebugSession::from_transcript_with(Arc::clone(&program), &transcript, None, tiny)
        .unwrap_err();
    assert_eq!(err, DebugError::TooManySteps { max_steps: 5 });

    let (session, _) = session();
    let all = session.timeline_samples(usize::MAX);
    assert_eq!(all.len(), session.last_step() + 1);
    assert_eq!(all.first().unwrap().event, "start");
    assert_eq!(all.last().unwrap().event, "end");
    assert_eq!(all.iter().filter(|p| p.event == "host_call").count(), 2);
    assert!(all.iter().any(|p| p.event == "call"));
    assert!(all.iter().any(|p| p.event == "return"));
    let few = session.timeline_samples(4);
    assert_eq!(few.len(), 4);
    assert_eq!(few[0].step, 0);
    assert_eq!(few[3].step, session.last_step());
}

#[test]
fn debug_sidecar_compile_keeps_the_production_digest() {
    let mut sources = SourceSet::new();
    sources.add("main", SOURCE).unwrap();
    let plain = morrow::compile(&sources, "main", &morrow::CompileLimits::default()).unwrap();
    let (program, _, sidecar) =
        compile_with_debug_sidecar(&sources, "main", &CompileOptions::default()).unwrap();
    let digest = morrow::program_sha256(&plain);
    assert_eq!(morrow::program_sha256(&program), digest);
    assert_eq!(sidecar.program_sha256, digest);
    assert_eq!(morrow::encode(&plain), morrow::encode(&program));
}
