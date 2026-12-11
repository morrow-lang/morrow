//! `analyze_impact`: offline replay of recorded runs against a candidate program, grouped
//! field-level changes, omitted-default provenance, and static permission diffs.

#![cfg(all(feature = "compiler", feature = "debug"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines
)]

use std::sync::Arc;

use morrow::{
    CauseKind, CompileOptions, DebugSidecar, ExecutionStatus, HostError, HostValue, ImpactBaseline,
    ImpactChangeKind, ImpactOptions, ImpactReport, Limits, Linker, NamedTranscript, PathSegment,
    PermissionStatus, Program, ReachSnapshot, SourceSet, TestGenOptions, Transcript, TrapKind,
    analyze_impact, append_test_to_module, compile_with_debug_sidecar, run_tests,
    test_from_transcript,
};

const AGENT_TRIAGE: &str = include_str!("../../../examples/agent_triage.mr");
const MCP_TOOLS: &str = include_str!("../../../examples/mcp_tools.mr");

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

fn none() -> HostValue {
    var("Option", "None", vec![])
}

struct Compiled {
    program: Arc<Program>,
    sources: SourceSet,
    sidecar: DebugSidecar,
}

fn compile_set(sources: &SourceSet, root: &str, include_tests: bool) -> Compiled {
    let options = CompileOptions {
        include_tests,
        ..CompileOptions::default()
    };
    let (program, sources, sidecar) =
        compile_with_debug_sidecar(sources, root, &options).unwrap_or_else(|err| panic!("{err}"));
    Compiled {
        program,
        sources,
        sidecar,
    }
}

fn compile_agent(root_source: &str, include_tests: bool) -> Compiled {
    let mut sources = SourceSet::new();
    sources.add("mcp_tools", MCP_TOOLS).unwrap();
    sources.add("agent_triage", root_source).unwrap();
    compile_set(&sources, "agent_triage", include_tests)
}

fn compile_app(source: &str) -> Compiled {
    let mut sources = SourceSet::new();
    sources.add("app", source).unwrap();
    compile_set(&sources, "app", false)
}

/// `agent_triage.mr` without line 59 (`visibility: ...Internal,`): urgent notes go public.
fn regressed_agent() -> String {
    let lines: Vec<&str> = AGENT_TRIAGE.lines().collect();
    assert_eq!(
        lines[58].trim(),
        "visibility: mcp_tools.PostReplyInputVisibility::Internal,"
    );
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 58)
        .map(|(_, l)| *l)
        .collect();
    kept.join("\n") + "\n"
}

fn ticket_reply(id: &str, priority: &str) -> HostValue {
    ok(rec(
        "mcp_tools.ReadTicketOutput",
        vec![
            s(id),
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

fn orders_reply() -> HostValue {
    ok(rec(
        "mcp_tools.ListOrdersOutput",
        vec![
            HostValue::List(vec![rec(
                "mcp_tools.Order",
                vec![
                    s("O-981"),
                    var("mcp_tools.OrderStatus", "Shipped", vec![]),
                    HostValue::Float(24.5),
                    s("EUR"),
                    HostValue::List(vec![rec(
                        "mcp_tools.LineItem",
                        vec![s("MUG-01"), HostValue::Int(2)],
                    )]),
                ],
            )]),
            none(),
        ],
    ))
}

fn posted_reply() -> HostValue {
    ok(rec(
        "mcp_tools.PostReplyOutput",
        vec![
            s("R-1"),
            var("mcp_tools.PostReplyOutputTicketStatus", "Pending", vec![]),
        ],
    ))
}

/// Record `triage(id)` of `program` against a fake help desk.
fn record_triage(program: &Arc<Program>, id: &str, priority: &str) -> Transcript {
    let ticket = ticket_reply(id, priority);
    let mut linker = Linker::<()>::new();
    linker
        .bind("mcp_tools.read_ticket", move |_, (), _| Ok(ticket.clone()))
        .unwrap()
        .bind("mcp_tools.list_orders", |_, (), _| Ok(orders_reply()))
        .unwrap()
        .bind("mcp_tools.post_reply", |_, (), _| Ok(posted_reply()))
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
            &[s(id)],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, ok(s(&format!("{id}: posted R-1"))));
    transcript
}

const URGENT: [&str; 3] = ["T-1", "T-2", "T-30"];
const NORMAL: [&str; 2] = ["T-4", "T-5"];

fn triage_traces(program: &Arc<Program>) -> Vec<NamedTranscript> {
    let mut traces = Vec::new();
    for id in NORMAL {
        traces.push(NamedTranscript {
            name: format!("normal-{id}.json"),
            transcript: record_triage(program, id, "Normal"),
        });
    }
    for id in URGENT {
        traces.push(NamedTranscript {
            name: format!("urgent-{id}.json"),
            transcript: record_triage(program, id, "Urgent"),
        });
    }
    traces
}

fn options_with(sources: &SourceSet) -> ImpactOptions {
    ImpactOptions {
        sources: Some(Arc::new(sources.clone())),
        ..ImpactOptions::default()
    }
}

/// Record `export(args)` of `program`, answering each extern with `reply(name, args)`.
fn record_app(
    program: &Arc<Program>,
    externs: &[&str],
    export: &str,
    args: &[HostValue],
    reply: fn(&str, &[HostValue]) -> HostValue,
) -> Transcript {
    let mut linker = Linker::<()>::new();
    for name in externs {
        let owned = (*name).to_owned();
        linker
            .bind(*name, move |_, (), args| Ok(reply(&owned, args)))
            .unwrap();
    }
    let instance = linker.instantiate(program).unwrap();
    let (_, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            export,
            args,
            Limits::default(),
        )
        .unwrap();
    transcript
}

fn named(name: &str, transcript: Transcript) -> NamedTranscript {
    NamedTranscript {
        name: name.to_owned(),
        transcript,
    }
}

fn analyze(
    candidate: &Compiled,
    baseline: ImpactBaseline<'_>,
    traces: &[NamedTranscript],
) -> ImpactReport {
    analyze_impact(
        &candidate.program,
        Some(&candidate.sidecar),
        baseline,
        traces,
        &options_with(&candidate.sources),
    )
}

// -------------------------------------------------------------------------------------------
// Acceptance: the dropped `visibility: Internal` in agent_triage.mr
// -------------------------------------------------------------------------------------------

#[test]
fn dropped_visibility_groups_urgent_tickets_and_names_the_omitted_default() {
    let original = compile_agent(AGENT_TRIAGE, false);
    let candidate = compile_agent(&regressed_agent(), false);
    let traces = triage_traces(&original.program);

    let report = analyze(
        &candidate,
        ImpactBaseline::Program(&original.program),
        &traces,
    );
    assert_eq!(report.summary.total, 5);
    assert_eq!(report.summary.changed, URGENT.len());
    assert_eq!(report.summary.unchanged, NORMAL.len());
    assert_eq!(report.summary.invalid, 0);
    assert_eq!(report.summary.incomplete, 0);
    assert_eq!(report.groups.len(), 1, "{:#?}", report.groups);

    let g1 = &report.groups[0];
    assert_eq!(g1.id, "g1");
    assert_eq!(g1.fingerprint.len(), 64);
    assert_eq!(g1.kind, ImpactChangeKind::HostArgumentChanged);
    assert_eq!(g1.export, "triage");
    assert_eq!(g1.extern_name.as_deref(), Some("mcp_tools.post_reply"));
    assert_eq!(g1.affected_executions, URGENT.len());
    assert!(g1.certain);
    assert_eq!(g1.path_text, "visibility");
    match g1.path.last() {
        Some(PathSegment::Field { name, .. }) => assert_eq!(name.as_deref(), Some("visibility")),
        other => panic!("{other:?}"),
    }
    assert!(
        g1.before_display.contains("Internal"),
        "{}",
        g1.before_display
    );
    assert!(g1.after_display.contains("Public"), "{}", g1.after_display);
    let site = g1.call_site.as_ref().expect("call site");
    assert_eq!((site.source.as_str(), site.line), ("agent_triage", 63));

    // Examples are ordered by (recorded fuel, name); the representative is the first.
    assert_eq!(g1.example_names.len(), URGENT.len());
    let rep = &traces[g1.representative_transcript_index];
    assert_eq!(rep.name, g1.example_names[0]);
    assert!(rep.name.starts_with("urgent-"));

    match &g1.cause {
        Some(CauseKind::OmittedDefault {
            record_name,
            field_name,
            default_value,
            constructor_site,
            declaration_site,
        }) => {
            assert_eq!(record_name, "mcp_tools.PostReplyInput");
            assert_eq!(field_name, "visibility");
            assert!(default_value.contains("Public"), "{default_value}");
            let ctor = constructor_site.as_ref().unwrap();
            assert_eq!((ctor.source.as_str(), ctor.line), ("agent_triage", 56));
            let decl = declaration_site.as_ref().unwrap();
            assert_eq!((decl.source.as_str(), decl.line), ("mcp_tools", 44));
        }
        other => panic!("expected an omitted default, got {other:?}"),
    }

    // Statically, the edit adds no capability.
    match &report.permissions {
        PermissionStatus::Known(diff) => {
            assert_eq!(diff.added_edges.len(), 0, "{:?}", diff.added_edges);
            assert_eq!(diff.removed_edges.len(), 0, "{:?}", diff.removed_edges);
        }
        PermissionStatus::Unknown => panic!("baseline given"),
    }
    for exec in &report.executions {
        let expected = if exec.name.starts_with("urgent-") {
            (ExecutionStatus::Changed, vec![String::from("g1")])
        } else {
            (ExecutionStatus::Unchanged, Vec::new())
        };
        assert_eq!((exec.status, exec.groups.clone()), expected, "{exec:?}");
    }

    let json = report.to_json();
    assert!(json.starts_with("{\"format\":\"morrow-impact\",\"schema_version\":1,"));
    assert!(json.contains("\"kind\":\"omitted_default\""), "{json}");
    // Deterministic.
    assert_eq!(
        analyze(
            &candidate,
            ImpactBaseline::Program(&original.program),
            &traces
        )
        .to_json(),
        json
    );

    // Without a static baseline, permissions stay unknown; the behavior findings do not
    // depend on it.
    let blind = analyze(&candidate, ImpactBaseline::None, &traces);
    assert_eq!(blind.permissions, PermissionStatus::Unknown);
    assert!(
        blind
            .to_json()
            .contains("\"permissions\":{\"status\":\"unknown\"}")
    );
    assert_eq!(blind.groups.len(), 1);
    assert_eq!(blind.groups[0].fingerprint, g1.fingerprint);
    assert_eq!(blind.groups[0].cause, g1.cause);

    // A reach snapshot works as a baseline too.
    let snapshot = ReachSnapshot::from_program(&original.program);
    let reach = analyze(&candidate, ImpactBaseline::Reach(&snapshot), &traces);
    assert!(
        matches!(reach.permissions, PermissionStatus::Known(ref d) if d.added_edges.is_empty())
    );

    // Without the candidate's sources, the declaration line is unknown but the cause holds.
    let no_sources = analyze_impact(
        &candidate.program,
        Some(&candidate.sidecar),
        ImpactBaseline::None,
        &traces,
        &ImpactOptions::default(),
    );
    match &no_sources.groups[0].cause {
        Some(CauseKind::OmittedDefault {
            declaration_site: Some(decl),
            constructor_site: Some(ctor),
            ..
        }) => {
            assert_eq!(decl.source, "mcp_tools");
            assert_eq!(ctor.line, 56);
        }
        other => panic!("{other:?}"),
    }

    // Without a sidecar there is no provenance: never a guess.
    let no_sidecar = analyze_impact(
        &candidate.program,
        None,
        ImpactBaseline::None,
        &traces,
        &ImpactOptions::default(),
    );
    assert_eq!(no_sidecar.groups.len(), 1);
    assert_eq!(no_sidecar.groups[0].cause, None);

    // A sidecar of another program is ignored.
    let stale = analyze_impact(
        &candidate.program,
        Some(&original.sidecar),
        ImpactBaseline::None,
        &traces,
        &ImpactOptions::default(),
    );
    assert_eq!(stale.groups[0].cause, None);

    // The unchanged program replays cleanly.
    let same = analyze(
        &original,
        ImpactBaseline::Program(&original.program),
        &traces,
    );
    assert_eq!(same.summary.unchanged, 5);
    assert_eq!(same.groups.len(), 0, "{:?}", same.groups);
    assert!(!same.behavior_changed());
}

#[test]
fn regression_test_from_the_group_passes_on_the_original_and_fails_on_the_edit() {
    let original = compile_agent(AGENT_TRIAGE, false);
    let candidate = compile_agent(&regressed_agent(), false);
    let traces = triage_traces(&original.program);
    let report = analyze(
        &candidate,
        ImpactBaseline::Program(&original.program),
        &traces,
    );
    let g1 = report.group("g1").unwrap();
    let rep = &traces[g1.representative_transcript_index].transcript;
    let generated = test_from_transcript(
        &original.program,
        rep,
        &TestGenOptions {
            test_name: String::from("impact g1"),
            ..TestGenOptions::default()
        },
    )
    .unwrap();
    assert!(
        generated
            .source
            .contains("visibility: mcp_tools.PostReplyInputVisibility::Internal"),
        "{}",
        generated.source
    );

    let passing = compile_agent(&append_test_to_module(AGENT_TRIAGE, &generated), true);
    let report = run_tests(&passing.program, Limits::default());
    assert!(report.all_passed(), "{report:?}");

    let failing = compile_agent(&append_test_to_module(&regressed_agent(), &generated), true);
    let report = run_tests(&failing.program, Limits::default());
    let result = report
        .results
        .iter()
        .find(|r| r.name == "impact g1")
        .unwrap();
    assert!(!result.passed);
    assert_eq!(
        result.trap.as_ref().unwrap().kind,
        TrapKind::AssertionFailed
    );
}

// -------------------------------------------------------------------------------------------
// Schema evolution
// -------------------------------------------------------------------------------------------

const MSG_V1: &str = "\
pub record Msg { to: String }
extern fn send(m: Msg) -> Int

pub fn main(to: String) -> Int {
    send(Msg(to: to))
}
";

fn record_msg(program: &Arc<Program>) -> NamedTranscript {
    named(
        "msg.json",
        record_app(program, &["send"], "main", &[s("ops")], |_, _| {
            HostValue::Int(7)
        }),
    )
}

#[test]
fn an_added_defaulted_field_is_not_a_change_until_its_value_differs() {
    let v1 = compile_app(MSG_V1);
    let traces = vec![record_msg(&v1.program)];

    // A new field the code leaves at its default: old records lift cleanly.
    let added =
        compile_app(&MSG_V1.replace("{ to: String }", "{ to: String, urgent: Bool = false }"));
    for baseline in [ImpactBaseline::Program(&v1.program), ImpactBaseline::None] {
        let report = analyze(&added, baseline, &traces);
        assert_eq!(report.summary.unchanged, 1, "{:#?}", report.groups);
        assert_eq!(report.groups.len(), 0, "{:?}", report.groups);
    }

    // The code sets the new field explicitly: one field-level change, no default cause.
    let explicit = compile_app(
        &MSG_V1
            .replace("{ to: String }", "{ to: String, urgent: Bool = false }")
            .replace("Msg(to: to)", "Msg(to: to, urgent: true)"),
    );
    let report = analyze(&explicit, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.groups.len(), 1);
    let g = &report.groups[0];
    assert_eq!(g.kind, ImpactChangeKind::HostArgumentChanged);
    assert_eq!(g.path_text, "urgent");
    assert_eq!(
        (g.before_display.as_str(), g.after_display.as_str()),
        ("false", "true")
    );
    assert_eq!(g.cause, None);

    // The new field's default itself differs from what old hosts assumed: the change is
    // traced to the omitted field at the constructor.
    let defaulted =
        compile_app(&MSG_V1.replace("{ to: String }", "{ to: String, urgent: Bool = true }"));
    let v1_with_field =
        compile_app(&MSG_V1.replace("{ to: String }", "{ to: String, urgent: Bool = false }"));
    let traces = vec![record_msg(&v1_with_field.program)];
    let report = analyze(
        &defaulted,
        ImpactBaseline::Program(&v1_with_field.program),
        &traces,
    );
    assert_eq!(report.groups.len(), 1);
    match &report.groups[0].cause {
        Some(CauseKind::OmittedDefault {
            field_name,
            default_value,
            constructor_site: Some(ctor),
            declaration_site: Some(decl),
            ..
        }) => {
            assert_eq!(field_name, "urgent");
            assert_eq!(default_value, "true");
            assert_eq!((ctor.source.as_str(), ctor.line), ("app", 5));
            assert_eq!((decl.source.as_str(), decl.line), ("app", 1));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn reordered_record_fields_compare_by_name_with_a_baseline_program() {
    let v1 = compile_app(
        "pub record P { a: Int, b: Int }\nextern fn put(p: P) -> Int\npub fn main() -> Int { put(P(a: 1, b: 2)) }\n",
    );
    let traces = vec![named(
        "p.json",
        record_app(&v1.program, &["put"], "main", &[], |_, _| HostValue::Int(0)),
    )];
    let v2 = compile_app(
        "pub record P { b: Int, a: Int }\nextern fn put(p: P) -> Int\npub fn main() -> Int { put(P(a: 1, b: 2)) }\n",
    );
    let report = analyze(&v2, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.summary.unchanged, 1, "{:#?}", report.groups);
}

// -------------------------------------------------------------------------------------------
// Call-sequence divergence
// -------------------------------------------------------------------------------------------

const CALLS: &str = "\
extern fn send(to: String) -> Int
extern fn log(msg: String) -> Int

pub fn main() -> Int {
    send(\"ops\")
}
";

fn record_calls() -> (Compiled, Vec<NamedTranscript>) {
    let v1 = compile_app(CALLS);
    let traces = vec![named(
        "calls.json",
        record_app(&v1.program, &["send", "log"], "main", &[], |_, _| {
            HostValue::Int(1)
        }),
    )];
    (v1, traces)
}

#[test]
fn a_different_extern_stops_the_replay_without_inventing_a_reply() {
    let (v1, traces) = record_calls();
    let other = compile_app(&CALLS.replace("send(\"ops\")", "log(\"ops\")"));
    let report = analyze(&other, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.summary.incomplete, 1);
    assert_eq!(report.summary.changed, 1);
    assert_eq!(report.summary.unchanged, 0);
    assert_eq!(report.groups.len(), 1);
    let g = &report.groups[0];
    assert_eq!(g.kind, ImpactChangeKind::HostExternChanged);
    assert_eq!(g.extern_name.as_deref(), Some("log"));
    assert!(
        g.before_display.contains("send(\"ops\")"),
        "{}",
        g.before_display
    );
    assert!(
        g.after_display.contains("log(\"ops\")"),
        "{}",
        g.after_display
    );
    // Stopped early: no outcome comparison.
    assert!(!report.groups.iter().any(|g| matches!(
        g.kind,
        ImpactChangeKind::OutcomeChanged | ImpactChangeKind::TrapChanged
    )));
    assert_eq!(report.executions[0].status, ExecutionStatus::Incomplete);
    assert!(report.executions[0].note.is_some());
}

#[test]
fn an_extra_call_is_added_and_stops_the_replay() {
    let (v1, traces) = record_calls();
    let extra = compile_app(&CALLS.replace("send(\"ops\")", "send(\"ops\") + log(\"sent\")"));
    let report = analyze(&extra, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.summary.incomplete, 1);
    assert_eq!(report.groups.len(), 1);
    let g = &report.groups[0];
    assert_eq!(g.kind, ImpactChangeKind::HostCallAdded);
    assert_eq!(g.extern_name.as_deref(), Some("log"));
    assert!(g.call_site.is_some());
}

#[test]
fn a_dropped_call_is_removed_and_the_outcome_is_compared() {
    let (v1, traces) = record_calls();
    let dropped = compile_app(&CALLS.replace("send(\"ops\")", "1"));
    let report = analyze(&dropped, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.summary.incomplete, 0);
    assert_eq!(report.summary.changed, 1);
    let kinds: Vec<ImpactChangeKind> = report.groups.iter().map(|g| g.kind).collect();
    assert_eq!(kinds, vec![ImpactChangeKind::HostCallRemoved]);
    assert_eq!(report.groups[0].extern_name.as_deref(), Some("send"));
}

// -------------------------------------------------------------------------------------------
// Outcomes and certainty
// -------------------------------------------------------------------------------------------

#[test]
fn outcome_and_trap_changes_are_reported_when_the_run_completes() {
    let (v1, traces) = record_calls();
    let plus = compile_app(&CALLS.replace("send(\"ops\")", "send(\"ops\") + 1"));
    let report = analyze(&plus, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.groups.len(), 1);
    let g = &report.groups[0];
    assert_eq!(g.kind, ImpactChangeKind::OutcomeChanged);
    assert_eq!(g.path.len(), 0, "{:?}", g.path);
    assert_eq!(
        (g.before_display.as_str(), g.after_display.as_str()),
        ("1", "2")
    );
    assert_eq!(g.before_value, Some(HostValue::Int(1)));
    assert_eq!(g.after_value, Some(HostValue::Int(2)));
    assert!(g.certain);

    let trap = compile_app(&CALLS.replace("send(\"ops\")", "send(\"ops\") / 0"));
    let report = analyze(&trap, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.groups.len(), 1);
    let g = &report.groups[0];
    assert_eq!(g.kind, ImpactChangeKind::TrapChanged);
    assert_eq!(g.before_display, "1");
    assert!(g.after_display.starts_with("trap "), "{}", g.after_display);
}

#[test]
fn changes_after_a_speculative_reply_are_uncertain() {
    let source = "\
extern fn a(x: Int) -> Int
extern fn b(x: Int) -> Int

pub fn main() -> Int {
    let r = a(1)
    b(r + 10)
}
";
    let v1 = compile_app(source);
    let traces = vec![named(
        "ab.json",
        record_app(&v1.program, &["a", "b"], "main", &[], |name, args| {
            match (name, args.first()) {
                ("a", Some(HostValue::Int(x))) => HostValue::Int(x * 100),
                (_, Some(HostValue::Int(x))) => HostValue::Int(x + 1),
                _ => HostValue::Int(0),
            }
        }),
    )];
    let v2 = compile_app(&source.replace("a(1)", "a(2)").replace("r + 10", "r + 20"));
    let report = analyze(&v2, ImpactBaseline::Program(&v1.program), &traces);
    let by_extern = |name: &str| {
        report
            .groups
            .iter()
            .find(|g| g.extern_name.as_deref() == Some(name))
            .unwrap()
    };
    assert!(by_extern("a").certain);
    let b = by_extern("b");
    assert!(!b.certain);
    assert_eq!(
        (b.before_display.as_str(), b.after_display.as_str()),
        ("110", "120")
    );
    // The recorded replies answered both calls, so the run completed.
    assert_eq!(report.summary.incomplete, 0);
}

#[test]
fn transcripts_for_missing_exports_are_invalid() {
    let (v1, traces) = record_calls();
    let renamed = compile_app(&CALLS.replace("pub fn main", "pub fn run"));
    let report = analyze(&renamed, ImpactBaseline::Program(&v1.program), &traces);
    assert_eq!(report.summary.invalid, 1);
    assert_eq!(report.groups.len(), 0, "{:?}", report.groups);
    assert!(report.behavior_changed());
    assert_eq!(report.executions[0].status, ExecutionStatus::Invalid);
    assert!(
        report.executions[0]
            .note
            .as_deref()
            .unwrap()
            .contains("`main`")
    );
}
