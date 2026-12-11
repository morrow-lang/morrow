//! Morrow Replay: forkable `ReplaySession` timelines, unsampled host-call events, side-by-side
//! comparison, and test export.

#![cfg(all(feature = "debug", feature = "compiler"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::arithmetic_side_effects
)]

use std::sync::Arc;

use morrow::{
    CallCompareStatus, ChangeKind, CompileOptions, DebugOptions, DebugSession, DebugSidecar,
    DebugValue, ForkError, ForkPoint, HostError, HostValue, Limits, Linker, PathSegment,
    PendingHostCall, Program, ReplaySession, ReplyProvenance, SourceSet, StopState, TestGenOptions,
    TimelineId, TimelineStatus, Transcript, append_test_to_module, compile_with_debug_sidecar,
    format_path, replay_transcript, run_tests,
};

const AGENT_TRIAGE: &str = include_str!("../../../examples/agent_triage.mr");
const MCP_TOOLS: &str = include_str!("../../../examples/mcp_tools.mr");
const DURABLE_APPROVAL: &str = include_str!("../../../examples/durable_approval.mr");

const ROOT: TimelineId = TimelineId(0);

// -------------------------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------------------------

fn s(text: &str) -> HostValue {
    HostValue::String(text.to_owned())
}

fn rec(type_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Record {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn var(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: variant_name.to_owned(),
        fields,
    }
}

fn ok(v: HostValue) -> HostValue {
    var("Result", "Ok", vec![v])
}

fn err(v: HostValue) -> HostValue {
    var("Result", "Err", vec![v])
}

fn none() -> HostValue {
    var("Option", "None", vec![])
}

fn compile(sources: &SourceSet, root: &str, include_tests: bool) -> (Arc<Program>, DebugSidecar) {
    let options = CompileOptions {
        include_tests,
        ..CompileOptions::default()
    };
    let (program, _, sidecar) =
        compile_with_debug_sidecar(sources, root, &options).unwrap_or_else(|e| panic!("{e}"));
    (program, sidecar)
}

fn compile_agent(root_source: &str, include_tests: bool) -> (Arc<Program>, DebugSidecar) {
    let mut sources = SourceSet::new();
    sources.add("mcp_tools", MCP_TOOLS).unwrap();
    sources.add("agent_triage", root_source).unwrap();
    compile(&sources, "agent_triage", include_tests)
}

fn compile_single(name: &str, source: &str) -> (Arc<Program>, DebugSidecar) {
    let mut sources = SourceSet::new();
    sources.add(name, source).unwrap();
    compile(&sources, name, false)
}

fn pending(status: &TimelineStatus) -> &PendingHostCall {
    match status {
        TimelineStatus::AwaitingReply(call) => call,
        TimelineStatus::Complete => panic!("expected the timeline to await a reply"),
    }
}

/// Every stop of `session`, walking forward from the entry.
fn walk_forward(session: &mut DebugSession) -> Vec<StopState> {
    let mut stops = vec![session.seek_step(0).unwrap()];
    while session.current_step() < session.last_step() {
        stops.push(session.step_forward().unwrap());
    }
    stops
}

/// Frames (with locals) and position, ignoring why the session stopped.
fn snapshot(stop: &StopState) -> (usize, u64, usize, Vec<morrow::StopFrame>) {
    (
        stop.step,
        stop.fuel_used,
        stop.call_index,
        stop.frames.clone(),
    )
}

fn local(stop: &StopState, name: &str) -> Option<DebugValue> {
    stop.frames
        .iter()
        .flat_map(|f| f.locals.iter())
        .find(|l| l.name == name)
        .map(|l| l.value.clone())
}

/// Scrub `session` forward to the end, back to the entry, and at scattered seeks, checking
/// every step reconstructs identical frames and locals each way.
fn scrub_both_ways(session: &mut DebugSession) -> Vec<StopState> {
    let forward = walk_forward(session);
    assert_eq!(forward.len(), session.step_count());
    for expected in forward.iter().rev() {
        let stop = session.seek_step(expected.step).unwrap();
        assert_eq!(snapshot(&stop), snapshot(expected));
    }
    let mut back = Vec::new();
    session.seek_step(session.last_step()).unwrap();
    loop {
        let stop = session.step_back().unwrap();
        back.push(stop.clone());
        if stop.step == 0 {
            break;
        }
    }
    for stop in &back {
        assert_eq!(
            snapshot(stop),
            snapshot(&forward[stop.step]),
            "step {}",
            stop.step
        );
    }
    let last = session.last_step();
    for step in [last / 2, 1, last, last / 3, 0, last.saturating_sub(1)] {
        let stop = session.seek_step(step).unwrap();
        assert_eq!(snapshot(&stop), snapshot(&forward[step]));
    }
    forward
}

/// Unsampled call events line up with the timeline: the call's own point has answered
/// `call_index` calls, the next point one more.
fn check_events(session: &mut DebugSession) {
    let events = session.call_events().to_vec();
    assert_eq!(events.len(), session.host_calls().len());
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event.call_index, i);
        assert_eq!(event.extern_name, session.host_calls()[i].extern_name);
        assert_eq!(event.args, session.host_calls()[i].args);
        assert_eq!(event.reply, session.host_calls()[i].reply);
        assert!(event.line.is_some(), "{event:?}");
        let at = session.seek_step(event.step).unwrap();
        assert_eq!(at.call_index, i, "{event:?}");
        assert_eq!(at.fuel_used, event.fuel_used);
        assert_eq!(at.line(), event.line, "{event:?}");
        let after = session.seek_step(event.step + 1).unwrap();
        assert_eq!(after.call_index, i + 1, "{event:?}");
    }
    // Sampling the scrubber down never drops a call event.
    assert!(session.timeline_samples(3).len() <= 3);
    assert_eq!(session.call_events().len(), events.len());
}

// -------------------------------------------------------------------------------------------
// Durable approval: flip Rejected to Approved
// -------------------------------------------------------------------------------------------

fn release() -> HostValue {
    rec(
        "Release",
        vec![s("payments"), s("2.4.0"), HostValue::Int(90)],
    )
}

fn record_rejected(program: &Arc<Program>) -> Transcript {
    let mut linker = Linker::<()>::new();
    linker
        .bind("record_audit", |_, (), _| Ok(HostValue::Unit))
        .unwrap()
        .bind("request_approval", |ctx, (), _| {
            ctx.charge_fuel(5).map_err(|_| HostError::new("fuel"))?;
            Ok(var("Decision", "Rejected", vec![s("freeze window")]))
        })
        .unwrap()
        .bind("apply_rollout", |_, (), _| Err(HostError::new("never")))
        .unwrap();
    let instance = linker.instantiate(program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "deploy",
            &[release()],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, err(s("blocked: freeze window")));
    transcript
}

#[test]
fn approval_flip_forks_pauses_on_new_calls_and_scrubs_both_ways() {
    let (program, sidecar) = compile_single("durable_approval", DURABLE_APPROVAL);
    let transcript = record_rejected(&program);
    assert_eq!(transcript.calls.len(), 3);
    let mut replay = ReplaySession::open(
        program.clone(),
        &transcript,
        Some(sidecar),
        DebugOptions::default(),
    )
    .unwrap();
    assert_eq!(replay.timeline_ids(), [ROOT]);
    let root_meta = replay.meta(ROOT).unwrap();
    assert_eq!(root_meta.reply_provenance, [ReplyProvenance::Recorded; 3]);
    assert!(!root_meta.simulated_host_fuel);
    let bytes_before = replay.retained_checkpoint_bytes();
    assert!(bytes_before > 0);

    // Flip the human decision. The next audit call no longer matches the recording.
    let approved = var("Decision", "Approved", vec![s("oncall:payments")]);
    let (fork, status) = replay
        .fork(
            ROOT,
            "approved",
            ForkPoint::Reply {
                call_index: 1,
                reply: Ok(approved),
                host_fuel: None,
            },
        )
        .unwrap();
    assert_eq!(fork, TimelineId(1));
    let call = pending(&status).clone();
    assert_eq!(call.call_index, 2);
    assert_eq!(call.extern_name, "record_audit");
    assert_eq!(call.args, [s("approved"), s("oncall:payments")]);
    assert_eq!(call.args_display, ["\"approved\"", "\"oncall:payments\""]);
    assert_eq!(call.source.as_deref(), Some("durable_approval"));
    let approved_line = DURABLE_APPROVAL
        .lines()
        .position(|l| l.contains("Decision::Approved(approver) =>"))
        .unwrap()
        + 1;
    assert_eq!(call.line, Some(u32::try_from(approved_line).unwrap()));
    assert!(replay.timeline(fork).is_none(), "no debugger while paused");
    assert_eq!(replay.call_events(fork).unwrap().len(), 2);
    let meta = replay.meta(fork).unwrap();
    assert_eq!(meta.parent, Some(ROOT));
    assert_eq!(meta.fork_call_index, Some(1));
    assert!(!meta.simulated_host_fuel, "recorded host fuel was kept");
    assert_eq!(
        meta.reply_provenance,
        [ReplyProvenance::Recorded, ReplyProvenance::Overridden]
    );
    // The paused timeline cannot be compared or exported yet.
    assert_eq!(
        replay.compare(ROOT, fork).unwrap_err(),
        ForkError::NotComplete(fork)
    );
    assert!(replay.transcript(fork).is_none());

    // Answer every divergent follow-up call; nothing is invented.
    let mut steps_awaited = vec![call.step];
    let status = replay.provide(fork, Ok(HostValue::Unit), 0).unwrap();
    let call = pending(&status).clone();
    assert_eq!(call.extern_name, "apply_rollout");
    assert_eq!(call.args, [s("payments"), s("2.4.0")]);
    steps_awaited.push(call.step);
    let status = replay
        .provide(fork, Ok(s("live:payments@2.4.0")), 2)
        .unwrap();
    let call = pending(&status).clone();
    assert_eq!(call.extern_name, "record_audit");
    assert_eq!(call.args, [s("deployed"), s("live:payments@2.4.0")]);
    steps_awaited.push(call.step);
    let status = replay.provide(fork, Ok(HostValue::Unit), 0).unwrap();
    assert_eq!(status, TimelineStatus::Complete);

    let meta = replay.meta(fork).unwrap();
    assert!(meta.simulated_host_fuel);
    assert_eq!(
        meta.reply_provenance,
        [
            ReplyProvenance::Recorded,
            ReplyProvenance::Overridden,
            ReplyProvenance::Simulated,
            ReplyProvenance::Simulated,
            ReplyProvenance::Simulated,
        ]
    );
    assert!(replay.retained_checkpoint_bytes() > bytes_before);

    // The fork is an independent, strict timeline with a valid transcript.
    let forked = replay.transcript(fork).unwrap();
    assert_eq!(forked.calls.len(), 5);
    assert_eq!(forked.calls[1].host_fuel, 5, "recorded host fuel kept");
    assert_eq!(forked.calls[3].host_fuel, 2);
    replay_transcript(&program, &forked).unwrap();
    let report = replay.compare(ROOT, fork).unwrap();
    assert!(report.outcome_changed);
    assert_eq!(report.outcome_a, "value Err(\"blocked: freeze window\")");
    assert_eq!(report.outcome_b, "value Ok(\"live:payments@2.4.0\")");
    assert_eq!(report.divergence_call_index, Some(1));
    assert!(report.fuel_simulated);
    let statuses: Vec<CallCompareStatus> =
        report.call_comparisons.iter().map(|c| c.status).collect();
    assert_eq!(
        statuses,
        [
            CallCompareStatus::Same,
            CallCompareStatus::ReplyChanged,
            CallCompareStatus::ArgumentChanged,
            CallCompareStatus::OnlyInB,
            CallCompareStatus::OnlyInB,
        ]
    );

    let root_stops = scrub_both_ways(replay.timeline(ROOT).unwrap());
    let session = replay.timeline(fork).unwrap();
    // Each pause happened at exactly the point where the finished run makes that call.
    let events = session.call_events().to_vec();
    assert_eq!(
        [events[2].step, events[3].step, events[4].step],
        steps_awaited[..]
    );
    check_events(session);
    let fork_stops = scrub_both_ways(session);
    assert_eq!(
        fork_stops.last().unwrap().return_value,
        Some(ok(s("live:payments@2.4.0")))
    );

    // Up to the approval call both timelines are the same, local by local.
    let split = events[1].step;
    assert_eq!(report.common_prefix_steps, split + 1);
    assert_eq!(report.divergence_step_a, Some(split + 1));
    for step in 0..=split {
        assert_eq!(snapshot(&root_stops[step]), snapshot(&fork_stops[step]));
    }
    // Afterwards the fork binds `approver`, which the original run never does.
    assert!(
        fork_stops
            .iter()
            .any(|st| local(st, "approver") == Some(DebugValue::String("oncall:payments".into())))
    );
    assert!(root_stops.iter().all(|st| local(st, "approver").is_none()));
    assert!(root_stops.iter().any(|st| local(st, "reason").is_some()));
}

// -------------------------------------------------------------------------------------------
// Agent triage: flip Urgent to Normal
// -------------------------------------------------------------------------------------------

fn ticket_reply(priority: &str) -> HostValue {
    ok(rec(
        "mcp_tools.ReadTicketOutput",
        vec![
            s("T-1042"),
            s("Where is my order?"),
            s("I ordered a week ago."),
            var("mcp_tools.TicketStatus", "Open", vec![]),
            var("mcp_tools.ReadTicketOutputPriority", priority, vec![]),
            s("C-7"),
            none(),
            HostValue::List(vec![]),
        ],
    ))
}

/// No orders on file: the fixture of the module's own urgent-ticket test.
fn orders_reply() -> HostValue {
    ok(rec(
        "mcp_tools.ListOrdersOutput",
        vec![HostValue::List(vec![]), none()],
    ))
}

fn posted_reply(status: &str) -> HostValue {
    ok(rec(
        "mcp_tools.PostReplyOutput",
        vec![
            s("R-1"),
            var("mcp_tools.PostReplyOutputTicketStatus", status, vec![]),
        ],
    ))
}

fn record_urgent(program: &Arc<Program>) -> Transcript {
    let mut linker = Linker::<()>::new();
    linker
        .bind("mcp_tools.read_ticket", |_, (), _| {
            Ok(ticket_reply("Urgent"))
        })
        .unwrap()
        .bind("mcp_tools.list_orders", |_, (), _| Ok(orders_reply()))
        .unwrap()
        .bind("mcp_tools.post_reply", |_, (), _| {
            Ok(posted_reply("Pending"))
        })
        .unwrap()
        .bind("mcp_tools.delete_database", |_, (), _| {
            Err(HostError::new("never"))
        })
        .unwrap();
    let instance = linker.instantiate(program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "triage",
            &[s("T-1042")],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, ok(s("T-1042: posted R-1")));
    transcript
}

fn field_paths(diff: &morrow::ValueDiff) -> Vec<String> {
    diff.changes.iter().map(|c| format_path(&c.path)).collect()
}

#[test]
fn triage_priority_flip_compares_and_exports_a_passing_test() {
    let (program, sidecar) = compile_agent(AGENT_TRIAGE, false);
    let transcript = record_urgent(&program);
    let mut replay = ReplaySession::open(
        program.clone(),
        &transcript,
        Some(sidecar),
        DebugOptions::default(),
    )
    .unwrap();

    let (fork, status) = replay
        .fork(
            ROOT,
            "normal priority",
            ForkPoint::Reply {
                call_index: 0,
                reply: Ok(ticket_reply("Normal")),
                host_fuel: None,
            },
        )
        .unwrap();
    // `list_orders` is asked the same question and reuses its recorded reply; the reply
    // post changes, so the fork waits there.
    let call = pending(&status).clone();
    assert_eq!(call.call_index, 2);
    assert_eq!(call.extern_name, "mcp_tools.post_reply");
    assert_eq!(call.source.as_deref(), Some("agent_triage"));
    let HostValue::Record { fields, .. } = &call.args[0] else {
        panic!("{call:?}")
    };
    assert_eq!(
        fields[1],
        s("Hi! I could not find any orders on your account yet.")
    );
    assert_eq!(fields[3], HostValue::Bool(true));
    assert_eq!(
        replay.meta(fork).unwrap().reply_provenance,
        [ReplyProvenance::Overridden, ReplyProvenance::Recorded]
    );

    let status = replay.provide(fork, Ok(posted_reply("Solved")), 0).unwrap();
    assert_eq!(status, TimelineStatus::Complete);

    let report = replay.compare(ROOT, fork).unwrap();
    assert_eq!((report.steps_a, report.steps_b), (88, 87));
    assert!(!report.outcome_changed, "{}", report.to_json());
    assert_eq!(report.outcome_a, "value Ok(\"T-1042: posted R-1\")");
    assert_eq!(report.divergence_call_index, Some(0));
    let read = &report.call_comparisons[0];
    assert_eq!(read.status, CallCompareStatus::ReplyChanged);
    assert_eq!(
        field_paths(read.reply_diff.as_ref().unwrap()),
        ["0.priority"]
    );
    assert_eq!(read.step_a, read.step_b);
    assert_eq!(report.common_prefix_steps, read.step_a.unwrap() + 1);
    assert_eq!(report.call_comparisons[1].status, CallCompareStatus::Same);
    let post = &report.call_comparisons[2];
    assert_eq!(post.status, CallCompareStatus::BothChanged);
    assert_eq!(post.extern_b.as_deref(), Some("mcp_tools.post_reply"));
    let arg_diff = post.arg_diff.as_ref().unwrap();
    assert_eq!(
        field_paths(arg_diff),
        ["arg0.body", "arg0.visibility", "arg0.close_ticket"]
    );
    let kinds: Vec<ChangeKind> = arg_diff.changes.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [
            ChangeKind::Replaced,
            ChangeKind::VariantChanged,
            ChangeKind::Replaced
        ]
    );
    assert!(
        arg_diff
            .changes
            .iter()
            .all(|c| c.path[0] == PathSegment::Argument(0))
    );
    assert_eq!(
        field_paths(post.reply_diff.as_ref().unwrap()),
        ["0.ticket_status"]
    );
    assert!(post.step_b.unwrap() < post.step_a.unwrap());
    let json = report.to_json();
    assert!(json.contains("\"status\":\"both_changed\""), "{json}");
    assert!(json.contains("\"steps_a\":88,\"steps_b\":87"), "{json}");

    // Comparing a timeline with itself finds nothing.
    let same = replay.compare(fork, fork).unwrap();
    assert_eq!(same.common_prefix_steps, 88, "every point, entry included");
    assert_eq!(same.divergence_step_a, None);
    assert_eq!(same.divergence_call_index, None);
    assert!(
        same.call_comparisons
            .iter()
            .all(|c| c.status == CallCompareStatus::Same)
    );

    // The exported transcript replays strictly on its own.
    let forked = replay.transcript(fork).unwrap();
    let replayed = replay_transcript(&program, &forked).unwrap();
    assert_eq!(replayed.calls_replayed, 3);
    let roundtrip = Transcript::from_json(&forked.to_json()).unwrap();
    assert_eq!(roundtrip, forked);
    DebugSession::from_transcript(program, &forked, None).unwrap();
    check_events(replay.timeline(fork).unwrap());

    // ...and becomes a regression test that compiles and passes next to the module's own.
    let options = TestGenOptions {
        test_name: String::from("normal priority closes the ticket"),
        ..TestGenOptions::default()
    };
    let generated = replay.generate_test(fork, &options).unwrap();
    assert!(
        generated
            .source
            .contains("Hi! I could not find any orders on your account yet.")
    );
    let (with_test, _) = compile_agent(&append_test_to_module(AGENT_TRIAGE, &generated), true);
    let report = run_tests(&with_test, Limits::default());
    assert!(report.all_passed(), "{report:?}");
    assert!(
        report
            .results
            .iter()
            .any(|r| r.name == generated.test_name && r.passed)
    );
}

#[test]
fn forks_of_forks_reuse_answered_calls_and_reject_bad_replies() {
    let (program, sidecar) = compile_agent(AGENT_TRIAGE, false);
    let transcript = record_urgent(&program);
    let mut replay =
        ReplaySession::open(program, &transcript, Some(sidecar), DebugOptions::default()).unwrap();

    // A reply of the wrong type is rejected up front, as is a call that never happened.
    let wrong = replay.fork(
        ROOT,
        "bad",
        ForkPoint::Reply {
            call_index: 0,
            reply: Ok(HostValue::Int(1)),
            host_fuel: None,
        },
    );
    let Err(ForkError::ReplyTypeMismatch {
        extern_name,
        expected_type,
        ..
    }) = wrong
    else {
        panic!("{wrong:?}")
    };
    assert_eq!(extern_name, "mcp_tools.read_ticket");
    assert!(
        expected_type.contains("ReadTicketOutput"),
        "{expected_type}"
    );
    assert_eq!(
        replay
            .fork(
                ROOT,
                "late",
                ForkPoint::Reply {
                    call_index: 3,
                    reply: Err(String::from("x")),
                    host_fuel: None,
                },
            )
            .unwrap_err(),
        ForkError::InvalidCallIndex {
            call_index: 3,
            calls: 3
        }
    );
    assert_eq!(
        replay
            .fork(TimelineId(9), "x", ForkPoint::Args(vec![]))
            .unwrap_err(),
        ForkError::InvalidTimeline(TimelineId(9))
    );
    assert!(matches!(
        replay.fork(ROOT, "x", ForkPoint::Args(vec![HostValue::Int(3)])),
        Err(ForkError::ArgumentMismatch(_))
    ));
    assert_eq!(replay.timeline_ids(), [ROOT], "failed forks add nothing");

    let (fork, status) = replay
        .fork(
            ROOT,
            "normal",
            ForkPoint::Reply {
                call_index: 0,
                reply: Ok(ticket_reply("Normal")),
                host_fuel: Some(7),
            },
        )
        .unwrap();
    let call = pending(&status).clone();
    assert!(replay.meta(fork).unwrap().simulated_host_fuel);

    // A mistyped answer leaves the timeline paused on the same call.
    let bad = replay.provide(fork, Ok(s("posted")), 0).unwrap_err();
    assert!(matches!(bad, ForkError::ReplyTypeMismatch { .. }), "{bad}");
    assert_eq!(
        replay.status(fork),
        Some(&TimelineStatus::AwaitingReply(call))
    );
    assert_eq!(
        replay.provide(ROOT, Ok(HostValue::Unit), 0).unwrap_err(),
        ForkError::NotAwaitingReply(ROOT)
    );

    // Forking a paused timeline at an answered call works from a fresh start.
    let (refork, status) = replay
        .fork(
            fork,
            "low",
            ForkPoint::Reply {
                call_index: 0,
                reply: Ok(ticket_reply("Low")),
                host_fuel: None,
            },
        )
        .unwrap();
    assert_eq!(pending(&status).extern_name, "mcp_tools.post_reply");
    assert_eq!(replay.meta(refork).unwrap().parent, Some(fork));

    // A host error answer is always acceptable; the run then traps.
    let status = replay
        .provide(fork, Err(String::from("help desk down")), 0)
        .unwrap();
    assert_eq!(status, TimelineStatus::Complete);
    let session = replay.timeline(fork).unwrap();
    assert!(session.outcome().is_err());
    let forked = replay.transcript(fork).unwrap();
    replay_transcript(replay.program(), &forked).unwrap();
    assert!(matches!(
        replay.generate_test(fork, &TestGenOptions::default()),
        Err(ForkError::TestGen(_))
    ));
    let diff = replay.compare(ROOT, fork).unwrap();
    assert!(diff.outcome_changed);
    assert!(diff.outcome_b.starts_with("trap "), "{}", diff.outcome_b);
    assert_eq!(diff.fuel_b, forked.stats.fuel_used);
    assert!(diff.fuel_simulated);

    // Forking the finished fork at its simulated call reuses the earlier answers.
    let (third, status) = replay
        .fork(
            fork,
            "posted after all",
            ForkPoint::Reply {
                call_index: 2,
                reply: Ok(posted_reply("Solved")),
                host_fuel: None,
            },
        )
        .unwrap();
    assert_eq!(status, TimelineStatus::Complete);
    assert_eq!(
        replay.meta(third).unwrap().reply_provenance,
        [
            ReplyProvenance::Overridden,
            ReplyProvenance::Recorded,
            ReplyProvenance::Overridden,
        ]
    );
    assert_eq!(
        replay.timeline_ref(third).unwrap().outcome(),
        &Ok(ok(s("T-1042: posted R-1")))
    );
}

// -------------------------------------------------------------------------------------------
// Pure argument forks
// -------------------------------------------------------------------------------------------

const WORLD: &str = "\
pub record Cell {
    x: Int,
    alive: Bool,
}

pub fn tick(seed: Int) -> Cell {
    let grown = seed * 3
    let alive = grown > 10
    if alive {
        Cell(x: grown - 1, alive)
    } else {
        Cell(x: grown + 1, alive)
    }
}
";

#[test]
fn pure_argument_forks_compare_inputs_and_outcomes() {
    let (program, sidecar) = compile_single("world", WORLD);
    let mut replay = ReplaySession::open_pure(
        program,
        "tick",
        &[HostValue::Int(2)],
        Limits::default(),
        Some(sidecar),
        DebugOptions::default(),
    )
    .unwrap();
    assert_eq!(
        replay.timeline_ref(ROOT).unwrap().outcome(),
        &Ok(rec("Cell", vec![HostValue::Int(7), HostValue::Bool(false)]))
    );

    let (fork, status) = replay
        .fork(ROOT, "seed 5", ForkPoint::Args(vec![HostValue::Int(5)]))
        .unwrap();
    assert_eq!(status, TimelineStatus::Complete);
    let meta = replay.meta(fork).unwrap();
    assert_eq!(meta.fork_call_index, None);
    assert_eq!(meta.reply_provenance, []);
    assert!(!meta.simulated_host_fuel);

    let session = replay.timeline(fork).unwrap();
    assert_eq!(
        session.outcome(),
        &Ok(rec("Cell", vec![HostValue::Int(14), HostValue::Bool(true)]))
    );
    let stops = scrub_both_ways(session);
    assert!(
        stops
            .iter()
            .any(|st| local(st, "grown") == Some(DebugValue::Int(15)))
    );

    let diff = replay.compare(ROOT, fork).unwrap();
    assert_eq!(diff.common_prefix_steps, 0);
    assert_eq!(diff.divergence_step_a, Some(0));
    assert_eq!(diff.divergence_call_index, None);
    assert_eq!(diff.call_comparisons.len(), 0);
    assert!(diff.outcome_changed);
    assert_eq!(
        field_paths(diff.outcome_diff.as_ref().unwrap()),
        ["x", "alive"]
    );
    assert!(diff.to_json().contains("\"outcome_diff\":{"));

    // The same arguments reproduce the original run exactly.
    let (again, _) = replay
        .fork(ROOT, "seed 2", ForkPoint::Args(vec![HostValue::Int(2)]))
        .unwrap();
    let same = replay.compare(ROOT, again).unwrap();
    assert_eq!(same.divergence_step_a, None);
    assert_eq!(same.common_prefix_steps, same.steps_a + 1);
    assert!(!same.outcome_changed);

    // Wrongly typed or counted arguments are rejected.
    for bad in [
        vec![s("2")],
        vec![],
        vec![HostValue::Int(1), HostValue::Int(2)],
    ] {
        assert!(matches!(
            replay.fork(ROOT, "bad", ForkPoint::Args(bad)),
            Err(ForkError::ArgumentMismatch(_))
        ));
    }
    // Pure timelines make no host calls, so there is nothing to override.
    assert_eq!(
        replay
            .fork(
                ROOT,
                "x",
                ForkPoint::Reply {
                    call_index: 0,
                    reply: Ok(HostValue::Unit),
                    host_fuel: None
                }
            )
            .unwrap_err(),
        ForkError::InvalidCallIndex {
            call_index: 0,
            calls: 0
        }
    );
}

#[test]
fn argument_fork_of_a_recorded_run_reuses_matching_calls() {
    let (program, sidecar) = compile_single("durable_approval", DURABLE_APPROVAL);
    let transcript = record_rejected(&program);
    let mut replay =
        ReplaySession::open(program, &transcript, Some(sidecar), DebugOptions::default()).unwrap();
    // A low-risk release skips approval: the first audit matches, the rollout does not.
    let low = rec(
        "Release",
        vec![s("payments"), s("2.4.0"), HostValue::Int(10)],
    );
    let (fork, status) = replay
        .fork(ROOT, "low risk", ForkPoint::Args(vec![low]))
        .unwrap();
    let call = pending(&status);
    assert_eq!(call.call_index, 1);
    assert_eq!(call.extern_name, "apply_rollout");
    assert_eq!(
        replay.meta(fork).unwrap().reply_provenance,
        [ReplyProvenance::Recorded]
    );
    replay.provide(fork, Ok(s("live")), 0).unwrap();
    let status = replay.provide(fork, Ok(HostValue::Unit), 0).unwrap();
    assert_eq!(status, TimelineStatus::Complete);
    let diff = replay.compare(ROOT, fork).unwrap();
    assert_eq!(diff.common_prefix_steps, 0);
    assert_eq!(diff.divergence_call_index, Some(1));
    assert_eq!(diff.call_comparisons[0].status, CallCompareStatus::Same);
    assert_eq!(
        diff.call_comparisons[1].status,
        CallCompareStatus::ExternChanged
    );
}
