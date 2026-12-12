//! End-to-end tests of `morrow impact` on the real binary, using the `agent_triage` example:
//! dropping `visibility: Internal` (line 59) makes urgent notes public.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use morrow::{HostError, HostValue, Limits, Linker, SourceSet};

const AGENT_TRIAGE: &str = include_str!("../../../examples/agent_triage.mr");
const MCP_TOOLS: &str = include_str!("../../../examples/mcp_tools.mr");

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-impact")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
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

fn s(text: &str) -> HostValue {
    HostValue::String(text.to_owned())
}

fn var(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: variant_name.to_owned(),
        fields,
    }
}

fn rec(type_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Record {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn ok(v: HostValue) -> HostValue {
    var("Result", "Ok", vec![v])
}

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

/// Record `triage(id)` of the original agent against a fake help desk.
fn record(id: &str, priority: &str) -> String {
    let mut sources = SourceSet::new();
    sources.add("mcp_tools", MCP_TOOLS).unwrap();
    sources.add("agent", AGENT_TRIAGE).unwrap();
    let program =
        morrow::compile_with_options(&sources, "agent", &morrow::CompileOptions::default())
            .unwrap_or_else(|err| panic!("{err}"));
    let ticket = ok(rec(
        "mcp_tools.ReadTicketOutput",
        vec![
            s(id),
            s("Where is my order?"),
            s("I ordered a week ago."),
            var("mcp_tools.TicketStatus", "Open", vec![]),
            var("mcp_tools.ReadTicketOutputPriority", priority, vec![]),
            s("C-7"),
            var("Option", "None", vec![]),
            HostValue::List(vec![]),
        ],
    ));
    let orders = ok(rec(
        "mcp_tools.ListOrdersOutput",
        vec![HostValue::List(vec![]), var("Option", "None", vec![])],
    ));
    let posted = ok(rec(
        "mcp_tools.PostReplyOutput",
        vec![
            s("R-1"),
            var("mcp_tools.PostReplyOutputTicketStatus", "Pending", vec![]),
        ],
    ));
    let mut linker = Linker::<()>::new();
    linker
        .bind("mcp_tools.read_ticket", move |_, (), _| Ok(ticket.clone()))
        .unwrap()
        .bind("mcp_tools.list_orders", move |_, (), _| Ok(orders.clone()))
        .unwrap()
        .bind("mcp_tools.post_reply", move |_, (), _| Ok(posted.clone()))
        .unwrap()
        .bind("mcp_tools.delete_database", |_, (), _| {
            Err(HostError::new("never"))
        })
        .unwrap();
    let instance = linker.instantiate(&program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "triage",
            &[s(id)],
            Limits::default(),
        )
        .unwrap();
    assert!(result.is_ok());
    transcript.to_json()
}

/// `agent.mr` (original), `agent_new.mr` (line 59 dropped), `mcp_tools.mr`, and five recorded
/// runs in `traces/`: three urgent tickets, two normal ones.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(test: &str) -> Self {
        let dir = scratch(test);
        fs::create_dir_all(dir.join("traces")).unwrap();
        fs::write(dir.join("mcp_tools.mr"), MCP_TOOLS).unwrap();
        fs::write(dir.join("agent.mr"), AGENT_TRIAGE).unwrap();
        fs::write(dir.join("agent_new.mr"), regressed_agent()).unwrap();
        for (id, priority) in [
            ("T-1", "Urgent"),
            ("T-2", "Urgent"),
            ("T-3", "Urgent"),
            ("T-4", "Normal"),
            ("T-5", "Normal"),
        ] {
            let name = format!("{}-{id}.json", priority.to_lowercase());
            fs::write(dir.join("traces").join(name), record(id, priority)).unwrap();
        }
        Self { dir }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    fn lib(&self) -> String {
        format!("mcp_tools={}", self.path("mcp_tools.mr"))
    }

    /// `morrow impact --against traces --lib mcp_tools=... <extra...> <script>`.
    fn impact(&self, script: &str, extra: &[&str]) -> Output {
        let traces = self.path("traces");
        let lib = self.lib();
        let script = self.path(script);
        let mut args = vec!["impact", "--against", &traces, "--lib", &lib];
        args.extend_from_slice(extra);
        args.push(&script);
        morrow(&args)
    }
}

#[test]
fn report_groups_the_urgent_tickets_and_explains_the_omitted_default() {
    let fx = Fixture::new("report");
    let baseline = fx.path("agent.mr");
    let out = fx.impact("agent_new.mr", &["--baseline", &baseline]);
    // Default gate: any behavior change fails CI.
    assert_exit(&out, 1);
    let text = stdout(&out);
    let expected = "  5 recorded executions replayed offline
  3 changed behavior
  0 additional permissions required

  ⚠ mcp_tools.post_reply visibility changed (g1)
    3 affected executions

    agent_new.mr:63 -> mcp_tools.post_reply

  - visibility: PostReplyInputVisibility::Internal
  + visibility: PostReplyInputVisibility::Public

    The omitted field defaults to PostReplyInputVisibility::Public (constructed at agent_new.mr:56, default at mcp_tools.mr:44).
";
    assert!(text.starts_with(expected), "{text}");

    // Reporting only.
    let out = fx.impact(
        "agent_new.mr",
        &["--baseline", &baseline, "--fail-on", "none"],
    );
    assert_exit(&out, 0);
    // No new capability, so the permission gate passes.
    let out = fx.impact(
        "agent_new.mr",
        &["--baseline", &baseline, "--fail-on", "permissions"],
    );
    assert_exit(&out, 0);
    let out = fx.impact(
        "agent_new.mr",
        &["--baseline", &baseline, "--fail-on", "behavior"],
    );
    assert_exit(&out, 1);
}

#[test]
fn unchanged_script_passes_and_permissions_are_unknown_without_a_baseline() {
    let fx = Fixture::new("clean");
    let out = fx.impact("agent.mr", &[]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(text.contains("  0 changed behavior\n"), "{text}");
    assert!(
        text.contains("  permissions unknown (pass --baseline)\n"),
        "{text}"
    );
    assert!(!text.contains('⚠'), "{text}");

    // `--fail-on permissions` cannot be judged without a baseline: usage error.
    let out = fx.impact("agent.mr", &["--fail-on", "permissions"]);
    assert_exit(&out, 2);
    assert!(
        stderr(&out).contains("needs `--baseline`"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_new_capability_fails_the_permission_gate_even_without_behavior_change() {
    let fx = Fixture::new("permissions");
    let widened = format!(
        "{AGENT_TRIAGE}\npub fn cleanup() -> Result<String, String> {{\n    mcp_tools.delete_database(\"tickets\", true)\n}}\n"
    );
    fs::write(fx.dir.join("agent_wide.mr"), widened).unwrap();
    let baseline = fx.path("agent.mr");
    let out = fx.impact("agent_wide.mr", &["--baseline", &baseline]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(text.contains("  0 changed behavior\n"), "{text}");
    assert!(
        text.contains("+1 additional permission (cleanup -> mcp_tools.delete_database)"),
        "{text}"
    );
    let out = fx.impact(
        "agent_wide.mr",
        &["--baseline", &baseline, "--fail-on", "behavior"],
    );
    assert_exit(&out, 0);

    // A saved reach snapshot is a baseline too.
    let reach = morrow(&["reach", "--json", "--lib", &fx.lib(), &baseline]);
    assert_exit(&reach, 0);
    fs::write(fx.dir.join("reach.json"), stdout(&reach)).unwrap();
    let snapshot = fx.path("reach.json");
    let out = fx.impact(
        "agent_wide.mr",
        &["--baseline", &snapshot, "--fail-on", "permissions"],
    );
    assert_exit(&out, 1);
}

#[test]
fn json_report_is_the_morrow_impact_v1_format() {
    let fx = Fixture::new("json");
    let baseline = fx.path("agent.mr");
    let out = fx.impact("agent_new.mr", &["--baseline", &baseline, "--json"]);
    assert_exit(&out, 1);
    let text = stdout(&out);
    assert!(
        text.starts_with("{\"format\":\"morrow-impact\",\"schema_version\":1,\"summary\":{\"total\":5,\"changed\":3,\"unchanged\":2,\"invalid\":0,\"incomplete\":0},\"permissions\":{\"status\":\"known\""),
        "{text}"
    );
    assert!(text.contains("\"id\":\"g1\""), "{text}");
    assert!(
        text.contains("\"kind\":\"host_argument_changed\""),
        "{text}"
    );
    assert!(text.contains("\"path_text\":\"visibility\""), "{text}");
    assert!(text.contains("\"kind\":\"omitted_default\""), "{text}");
    assert!(text.ends_with("}\n"));
}

#[test]
fn inspect_prints_the_representative_run() {
    let fx = Fixture::new("inspect");
    let out = fx.impact("agent_new.mr", &["--inspect", "g1"]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    assert!(
        text.starts_with("g1 host_argument_changed  mcp_tools.post_reply visibility changed\n"),
        "{text}"
    );
    assert!(text.contains("representative run urgent-T-"), "{text}");
    assert!(text.contains("  export       triage(\"T-"), "{text}");
    assert!(text.contains("    #2 mcp_tools.post_reply("), "{text}");
    assert!(
        text.contains("  - visibility: PostReplyInputVisibility::Internal\n"),
        "{text}"
    );
    assert!(
        text.contains("  constructed  agent_new.mr:56:9\n"),
        "{text}"
    );
    assert!(text.contains("  default      mcp_tools.mr:44:"), "{text}");

    let json = fx.impact("agent_new.mr", &["--inspect", "g1", "--json"]);
    assert_exit(&json, 0);
    let text = stdout(&json);
    assert!(text.starts_with("{\"group\":{\"id\":\"g1\""), "{text}");
    assert!(text.contains(",\"transcript\":{\"version\":"), "{text}");

    let missing = fx.impact("agent_new.mr", &["--inspect", "g9"]);
    assert_exit(&missing, 1);
    assert!(
        stderr(&missing).contains("no impact group `g9` (groups: g1)"),
        "{}",
        stderr(&missing)
    );
}

#[test]
fn saved_test_passes_on_the_original_and_fails_on_the_edit() {
    let fx = Fixture::new("save-test");
    let baseline = fx.path("agent.mr");

    // Printed to stdout.
    let out = fx.impact(
        "agent_new.mr",
        &["--baseline", &baseline, "--save-test", "g1"],
    );
    assert_exit(&out, 0);
    let printed = stdout(&out);
    assert!(
        printed.starts_with("test \"impact g1: mcp_tools.post_reply visibility changed (urgent-T-"),
        "{printed}"
    );
    assert!(
        printed.contains("visibility: mcp_tools.PostReplyInputVisibility::Internal"),
        "{printed}"
    );

    // Appended to copies of both versions.
    fs::copy(fx.dir.join("agent.mr"), fx.dir.join("keep.mr")).unwrap();
    fs::copy(fx.dir.join("agent_new.mr"), fx.dir.join("edit.mr")).unwrap();
    for target in ["keep.mr", "edit.mr"] {
        let out_path = fx.path(target);
        let out = fx.impact(
            "agent_new.mr",
            &[
                "--baseline",
                &baseline,
                "--save-test",
                "g1",
                "--out",
                &out_path,
            ],
        );
        assert_exit(&out, 0);
        assert!(
            stdout(&out).starts_with("wrote test \"impact g1"),
            "{}",
            stdout(&out)
        );
    }
    // A second save must leave both tests runnable and return the actual name in JSON.
    let out = fx.impact(
        "agent_new.mr",
        &[
            "--baseline",
            &baseline,
            "--save-test",
            "g1",
            "--out",
            &fx.path("keep.mr"),
            "--json",
        ],
    );
    assert_exit(&out, 0);
    let name = "impact g1: mcp_tools.post_reply visibility changed (urgent-T-1.json) 2";
    assert!(
        stdout(&out).contains(&format!("\"test_name\":\"{name}\"")),
        "{}",
        stdout(&out)
    );
    let lib = fx.lib();
    let keep = morrow(&["test", "--lib", &lib, &fx.path("keep.mr")]);
    assert_exit(&keep, 0);
    assert!(stdout(&keep).contains(name), "{}", stdout(&keep));
    let edit = morrow(&["test", "--lib", &lib, &fx.path("edit.mr")]);
    assert_exit(&edit, 1);
    assert!(stdout(&edit).contains("impact g1"), "{}", stdout(&edit));

    // A new file holds just the test block.
    let fresh = fx.path("fresh_test.mr");
    let out = fx.impact("agent_new.mr", &["--save-test", "g1", "--out", &fresh]);
    assert_exit(&out, 0);
    assert!(
        fs::read_to_string(&fresh)
            .unwrap()
            .starts_with("test \"impact g1")
    );
}

#[test]
fn usage_errors_exit_two() {
    let fx = Fixture::new("usage");
    let missing_against = morrow(&["impact", &fx.path("agent.mr")]);
    assert_exit(&missing_against, 2);
    assert!(stderr(&missing_against).contains("`--against <trace.json|dir>` is required"));
    let out = fx.impact("agent.mr", &["--out", "x.mr"]);
    assert_exit(&out, 2);
    let out = fx.impact("agent.mr", &["--inspect", "g1", "--save-test", "g1"]);
    assert_exit(&out, 2);
    let out = fx.impact("agent.mr", &["--fail-on", "sometimes"]);
    assert_exit(&out, 2);
    let help = morrow(&["impact", "--help"]);
    assert_exit(&help, 0);
    assert!(stdout(&help).contains("--save-test <group>"));
}
