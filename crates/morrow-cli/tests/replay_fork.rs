//! Morrow Replay on the real binary: `morrow replay --fork`, the `fork` / `provide` /
//! `timelines` / `compare` / `save-test` debugger commands, and the `morrow/*` DAP requests,
//! all over a recorded run of `examples/agent_triage.mr`.
//!
//! The recording answers an urgent ticket with an internal note. Each fork answers
//! `read_ticket` (host call #0) with a normal-priority ticket instead: `list_orders` keeps its
//! recorded reply (same arguments), while `post_reply` now sends a customer reply the recording
//! never answered, so the fork pauses until it is given a simulated reply.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

use std::collections::VecDeque;
use std::fs;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};

use morrow::{HostError, HostValue, Limits, Linker, SourceSet};
use morrow_core::json::JsonWriter;
use morrow_lsp::json::JsonValue;
use morrow_lsp::rpc::{Frame, read_message, write_message};

const AGENT_TRIAGE: &str = include_str!("../../../examples/agent_triage.mr");
const MCP_TOOLS: &str = include_str!("../../../examples/mcp_tools.mr");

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

fn ticket(priority: &str) -> HostValue {
    ok(rec(
        "mcp_tools.ReadTicketOutput",
        vec![
            s("T-1"),
            s("Where is my order?"),
            s("I ordered a week ago."),
            var("mcp_tools.TicketStatus", "Open", vec![]),
            var("mcp_tools.ReadTicketOutputPriority", priority, vec![]),
            s("C-7"),
            var("Option", "None", vec![]),
            HostValue::List(vec![]),
        ],
    ))
}

fn posted(id: &str, status: &str) -> HostValue {
    ok(rec(
        "mcp_tools.PostReplyOutput",
        vec![
            s(id),
            var("mcp_tools.PostReplyOutputTicketStatus", status, vec![]),
        ],
    ))
}

/// Tagged transcript JSON of `value`, the form `--reply` and `replyJson` take.
fn tagged(value: &HostValue) -> String {
    let mut w = JsonWriter::new();
    morrow::transcript::write_host_value(&mut w, value);
    w.into_string()
}

/// The normal-priority ticket that each fork substitutes for host call #0.
fn normal_ticket() -> String {
    tagged(&ticket("Normal"))
}

/// The simulated `post_reply` answer for the fork.
fn solved_reply() -> String {
    tagged(&posted("R-2", "Solved"))
}

/// `agent_triage.mr`, `mcp_tools.mr`, and `urgent.json`: `triage("T-1")` recorded against a
/// fake help desk that reports an urgent ticket.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(test: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("morrow-cli-replay-fork")
            .join(test);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("mcp_tools.mr"), MCP_TOOLS).unwrap();
        fs::write(dir.join("agent_triage.mr"), AGENT_TRIAGE).unwrap();
        fs::write(dir.join("urgent.json"), record()).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).display().to_string()
    }

    fn lib(&self) -> String {
        format!("mcp_tools={}", self.path("mcp_tools.mr"))
    }

    /// `morrow <sub> --lib mcp_tools=... <extra...> agent_triage.mr urgent.json`.
    fn replay(&self, extra: &[&str]) -> Output {
        let lib = self.lib();
        let program = self.path("agent_triage.mr");
        let transcript = self.path("urgent.json");
        let mut args = vec!["replay", "--lib", &lib];
        args.extend_from_slice(extra);
        args.push(&program);
        args.push(&transcript);
        morrow(&args)
    }

    fn debug(&self, script: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_morrow"))
            .args(["replay", "--debug", "--lib", &self.lib()])
            .arg(self.path("agent_triage.mr"))
            .arg(self.path("urgent.json"))
            .env("NO_COLOR", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(script.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert_exit(&out, 0);
        stdout(&out)
    }
}

/// Record `triage("T-1")` for an urgent ticket.
fn record() -> String {
    let mut sources = SourceSet::new();
    // Root first, as `morrow` discovers them, so the program digest matches.
    sources.add("agent_triage", AGENT_TRIAGE).unwrap();
    sources.add("mcp_tools", MCP_TOOLS).unwrap();
    let program =
        morrow::compile_with_options(&sources, "agent_triage", &morrow::CompileOptions::default())
            .unwrap_or_else(|err| panic!("{err}"));
    let urgent = ticket("Urgent");
    let orders = ok(rec(
        "mcp_tools.ListOrdersOutput",
        vec![HostValue::List(vec![]), var("Option", "None", vec![])],
    ));
    let note = posted("R-1", "Pending");
    let mut linker = Linker::<()>::new();
    linker
        .bind("mcp_tools.read_ticket", move |_, (), _| Ok(urgent.clone()))
        .unwrap()
        .bind("mcp_tools.list_orders", move |_, (), _| Ok(orders.clone()))
        .unwrap()
        .bind("mcp_tools.post_reply", move |_, (), _| Ok(note.clone()))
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
            &[s("T-1")],
            Limits::default(),
        )
        .unwrap();
    assert!(result.is_ok());
    transcript.to_json()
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

#[track_caller]
fn expect(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "missing {needle:?} in:\n{haystack}"
    );
}

#[test]
fn fork_flags_write_transcript_test_and_comparison() {
    let fx = Fixture::new("fork_flags");
    let reply = normal_ticket();
    let provide = fx.path("solved.json");
    fs::write(&provide, solved_reply()).unwrap();
    let provide_arg = format!("@{provide}");
    let fork_json = fx.path("fork.json");
    let test_mr = fx.path("fork_test.mr");
    let out = fx.replay(&[
        "--fork",
        "0",
        "--reply",
        &reply,
        "--provide",
        &provide_arg,
        "--compare",
        "--out",
        &fork_json,
        "--save-test",
        &test_mr,
    ]);
    assert_exit(&out, 0);
    let text = stdout(&out);
    expect(
        &text,
        "fork #1: host call #0 mcp_tools.read_ticket overridden, 1 reply provided\n",
    );
    expect(
        &text,
        "  outcome   Ok(\"T-1: posted R-2\")  (recorded: Ok(\"T-1: posted R-1\"))\n",
    );
    expect(&text, "compare #0 (original) vs #1 (call #0 overridden)\n");
    expect(&text, "first at host call #0");
    expect(&text, "    #0 mcp_tools.read_ticket  reply_changed");
    expect(&text, "    #1 mcp_tools.list_orders  same");
    expect(&text, "    #2 mcp_tools.post_reply  both_changed");
    expect(&text, "(includes simulated host fuel)");

    // The fork transcript replays exactly against the unchanged program.
    let lib = fx.lib();
    let program = fx.path("agent_triage.mr");
    let verify = morrow(&["replay", "--lib", &lib, &program, &fork_json]);
    assert_exit(&verify, 0);
    expect(
        &stdout(&verify),
        "reproduced Ok(\"T-1: posted R-2\") with 3 host call(s)",
    );

    // The saved file is the program plus a generated test that passes.
    let saved = fs::read_to_string(&test_mr).unwrap();
    assert!(saved.starts_with(AGENT_TRIAGE.trim_end()), "{saved}");
    let tested = morrow(&["test", "--lib", &lib, &test_mr]);
    assert_exit(&tested, 0);
}

#[test]
fn fork_flags_report_json_and_unanswered_calls() {
    let fx = Fixture::new("fork_json");
    let reply = normal_ticket();
    let provide = solved_reply();
    let out = fx.replay(&[
        "--json",
        "--fork",
        "0",
        "--reply",
        &reply,
        "--provide",
        &provide,
        "--compare",
    ]);
    assert_exit(&out, 0);
    let body = JsonValue::parse(stdout(&out).trim()).unwrap();
    assert_eq!(body.get("ok").and_then(JsonValue::as_bool), Some(true));
    assert_eq!(body.get("timeline").and_then(JsonValue::as_u32), Some(1));
    assert_eq!(
        body.get("outcome").and_then(JsonValue::as_str),
        Some("Ok(\"T-1: posted R-2\")")
    );
    let provenance: Vec<&str> = body
        .get("provenance")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(provenance, ["overridden", "recorded", "simulated"]);
    let compare = body.get("compare").unwrap();
    assert_eq!(
        compare
            .get("divergence_call_index")
            .and_then(JsonValue::as_u32),
        Some(0)
    );
    assert_eq!(
        compare.get("outcome_changed").and_then(JsonValue::as_bool),
        Some(true)
    );

    // Without a `--provide`, the fork stops at the call the recording cannot answer.
    let out = fx.replay(&["--fork", "0", "--reply", &reply]);
    assert_exit(&out, 1);
    expect(
        &stderr(&out),
        "error: the fork needs a reply to host call #2 mcp_tools.post_reply(",
    );
    let out = fx.replay(&["--json", "--fork", "0", "--reply", &reply]);
    assert_exit(&out, 1);
    let body = JsonValue::parse(stdout(&out).trim()).unwrap();
    assert_eq!(
        body.get("status").and_then(JsonValue::as_str),
        Some("awaiting_reply")
    );
    assert_eq!(
        body.path(&["pending", "extern"])
            .and_then(JsonValue::as_str),
        Some("mcp_tools.post_reply")
    );

    // A reply of the wrong type and a call that does not exist are rejected up front.
    let out = fx.replay(&["--fork", "0", "--reply", "{\"string\":\"x\"}"]);
    assert_exit(&out, 1);
    expect(&stderr(&out), "is not a `Result<");
    let out = fx.replay(&["--fork", "9", "--reply-error", "down"]);
    assert_exit(&out, 1);
    expect(&stderr(&out), "host call #9 does not exist");
}

#[test]
fn debugger_forks_provides_switches_and_compares() {
    let fx = Fixture::new("debugger");
    let save_test = fx.path("dbg_test.mr");
    let save_transcript = fx.path("dbg_fork.json");
    let script = format!(
        "calls\nfork 0 {}\nwhere\nn\ncalls\nprovide {}\ntimelines\nswitch 0\nn\nswitch 1\ncompare 0 1\nsave-transcript {save_transcript}\nsave-test {save_test}\nsave-test\nfork 1 error \"help desk down\"\ntimelines\nquit\n",
        normal_ticket(),
        solved_reply()
    );
    let out = fx.debug(&script);
    // `calls` on the recording: every call, unsampled, with its provenance.
    expect(&out, "timeline #0 (original): 3 host call(s)\n");
    expect(&out, "#0 mcp_tools.read_ticket(\"T-1\") -> Ok(");
    expect(&out, ", recorded)\n");
    // The fork pauses on the reply the recording cannot give.
    expect(
        &out,
        "forked timeline #1 from #0: awaiting a reply to host call #2 mcp_tools.post_reply(",
    );
    expect(&out, "(morrow-dbg #1 awaiting call #2) > ");
    expect(
        &out,
        "error: timeline #1 is awaiting a reply to host call #2",
    );
    expect(&out, "#2 mcp_tools.post_reply(");
    expect(&out, "-> ?  (step ");
    // Answering it finishes the timeline and shows its entry.
    expect(
        &out,
        "timeline #1: complete, returned Ok(\"T-1: posted R-2\")\n",
    );
    expect(&out, "(morrow-dbg #1 @ fuel ");
    expect(
        &out,
        "  #0 original: complete, returned Ok(\"T-1: posted R-1\"); ",
    );
    expect(
        &out,
        "* #1 call #0 overridden: complete, returned Ok(\"T-1: posted R-2\"); ",
    );
    expect(&out, "forked from #0 at call #0\n");
    expect(&out, "switched to timeline #0 (original)\n");
    expect(&out, "switched to timeline #1 (call #0 overridden)\n");
    expect(&out, "compare #0 (original) vs #1 (call #0 overridden)\n");
    expect(&out, "    #0 mcp_tools.read_ticket  reply_changed");
    expect(
        &out,
        "reply 0.priority: variant_changed ReadTicketOutputPriority::Urgent -> ReadTicketOutputPriority::Normal",
    );
    expect(&out, "args arg0.close_ticket: replaced false -> true");
    expect(&out, "wrote timeline #1 transcript to ");
    expect(&out, "for timeline #1 to ");
    expect(&out, "test \"");
    // A fork of a fork: `list_orders` fails, so the run traps before `post_reply`.
    expect(
        &out,
        "forked timeline #2 from #1: complete, trapped: HostError: help desk down\n",
    );
    expect(
        &out,
        "* #2 call #1 overridden: complete, trapped: HostError: help desk down; ",
    );
    expect(&out, "2 host call(s); forked from #1 at call #1\n");

    let lib = fx.lib();
    let program = fx.path("agent_triage.mr");
    assert_exit(
        &morrow(&["replay", "--lib", &lib, &program, &save_transcript]),
        0,
    );
    assert_exit(&morrow(&["test", "--lib", &lib, &save_test]), 0);
}

/// Minimal DAP client over the adapter's stdio.
struct Dap {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    seq: u64,
    pending: VecDeque<JsonValue>,
}

impl Dap {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_morrow"))
            .arg("dap")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            seq: 0,
            pending: VecDeque::new(),
        }
    }

    fn read(&mut self) -> JsonValue {
        match read_message(&mut self.stdout).unwrap() {
            Frame::Message(body) => JsonValue::parse(&body).unwrap(),
            other => panic!("unexpected frame {other:?}"),
        }
    }

    fn request(&mut self, command: &str, arguments: &str) -> JsonValue {
        let response = self.try_request(command, arguments);
        assert_eq!(
            response.get("success").and_then(JsonValue::as_bool),
            Some(true),
            "{command} failed: {}",
            response.to_json()
        );
        response.get("body").cloned().unwrap_or_default()
    }

    fn try_request(&mut self, command: &str, arguments: &str) -> JsonValue {
        self.seq = self.seq.saturating_add(1);
        let body = format!(
            r#"{{"seq":{},"type":"request","command":"{command}","arguments":{arguments}}}"#,
            self.seq
        );
        write_message(&mut self.stdin, &body).unwrap();
        loop {
            let message = self.read();
            if message.get("type").and_then(JsonValue::as_str) == Some("response") {
                assert_eq!(
                    message.get("command").and_then(JsonValue::as_str),
                    Some(command)
                );
                return message;
            }
            self.pending.push_back(message);
        }
    }

    fn event(&mut self, name: &str) -> JsonValue {
        loop {
            let message = self.pending.pop_front().unwrap_or_else(|| self.read());
            if message.get("event").and_then(JsonValue::as_str) == Some(name) {
                return message.get("body").cloned().unwrap_or_default();
            }
        }
    }

    fn thread_names(&mut self) -> Vec<(u32, String)> {
        self.request("threads", "{}")
            .get("threads")
            .and_then(JsonValue::as_array)
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t.get("id").and_then(JsonValue::as_u32).unwrap(),
                    t.get("name")
                        .and_then(JsonValue::as_str)
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect()
    }

    fn top_frame(&mut self, thread: u32) -> (String, u32) {
        let body = self.request("stackTrace", &format!(r#"{{"threadId":{thread}}}"#));
        let top = &body
            .get("stackFrames")
            .and_then(JsonValue::as_array)
            .unwrap()[0];
        (
            top.get("name")
                .and_then(JsonValue::as_str)
                .unwrap()
                .to_owned(),
            top.get("id").and_then(JsonValue::as_u32).unwrap(),
        )
    }
}

fn json_string(text: &str) -> String {
    JsonValue::from(text).to_json()
}

#[test]
fn dap_exposes_timelines_as_threads_and_forks_them() {
    let fx = Fixture::new("dap");
    let mut dap = Dap::start();
    dap.request("initialize", r#"{"adapterID":"morrow"}"#);
    let launch = format!(
        r#"{{"program":{},"transcript":{},"libs":{{"mcp_tools":{}}}}}"#,
        json_string(&fx.path("agent_triage.mr")),
        json_string(&fx.path("urgent.json")),
        json_string(&fx.path("mcp_tools.mr")),
    );
    dap.request("launch", &launch);
    dap.event("initialized");
    dap.request("configurationDone", "{}");
    let stopped = dap.event("stopped");
    assert_eq!(stopped.get("threadId").and_then(JsonValue::as_u32), Some(1));
    assert_eq!(
        dap.thread_names(),
        [(1, String::from("timeline 0 (original)"))]
    );

    // Every host call of the recording, unsampled.
    let calls = dap.request("morrow/calls", r#"{"timelineId":0}"#);
    let list = calls.get("calls").and_then(JsonValue::as_array).unwrap();
    let externs: Vec<&str> = list
        .iter()
        .filter_map(|c| c.get("extern").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(
        externs,
        [
            "mcp_tools.read_ticket",
            "mcp_tools.list_orders",
            "mcp_tools.post_reply"
        ]
    );
    assert_eq!(
        list[0].get("provenance").and_then(JsonValue::as_str),
        Some("recorded")
    );
    let call_step = list[2].get("step").and_then(JsonValue::as_u32).unwrap();
    assert_eq!(
        list[0]
            .get("args_display")
            .and_then(JsonValue::as_array)
            .unwrap()[0]
            .as_str(),
        Some("\"T-1\"")
    );
    assert!(
        list[2]
            .get("reply_display")
            .and_then(JsonValue::as_str)
            .unwrap()
            .starts_with("Ok(mcp_tools.PostReplyOutput(")
    );

    // Scrub timeline 0 straight to the `post_reply` call.
    let seek = dap.request(
        "morrow/seek",
        &format!(r#"{{"timelineId":0,"step":{call_step}}}"#),
    );
    assert_eq!(seek.get("threadId").and_then(JsonValue::as_u32), Some(1));
    let stopped = dap.event("stopped");
    assert_eq!(
        stopped.get("reason").and_then(JsonValue::as_str),
        Some("goto")
    );
    let body = dap.request("stackTrace", r#"{"threadId":1}"#);
    let top = &body
        .get("stackFrames")
        .and_then(JsonValue::as_array)
        .unwrap()[0];
    assert_eq!(top.get("line").and_then(JsonValue::as_u32), Some(64));

    // Fork at `read_ticket` (replyJson inline): it pauses on `post_reply`.
    let fork = dap.request(
        "morrow/fork",
        &format!(
            r#"{{"fromTimelineId":0,"label":"normal ticket","callIndex":0,"replyJson":{}}}"#,
            normal_ticket()
        ),
    );
    assert_eq!(fork.get("timelineId").and_then(JsonValue::as_u32), Some(1));
    assert_eq!(
        fork.get("status").and_then(JsonValue::as_str),
        Some("awaiting_reply")
    );
    assert_eq!(
        fork.path(&["pending", "call_index"])
            .and_then(JsonValue::as_u32),
        Some(2)
    );
    // A paused timeline is not a thread yet, and cannot be compared.
    assert_eq!(dap.thread_names().len(), 1);
    let bad = dap.try_request("morrow/compare", r#"{"timelineA":0,"timelineB":1}"#);
    assert_eq!(bad.get("success").and_then(JsonValue::as_bool), Some(false));

    // Answer it (replyJson as text): the timeline finishes and appears as thread 2.
    let provided = dap.request(
        "morrow/provide",
        &format!(
            r#"{{"timelineId":1,"replyJson":{},"hostFuel":5}}"#,
            json_string(&solved_reply())
        ),
    );
    assert_eq!(
        provided.get("status").and_then(JsonValue::as_str),
        Some("complete")
    );
    let started = dap.event("thread");
    assert_eq!(started.get("threadId").and_then(JsonValue::as_u32), Some(2));
    let stopped = dap.event("stopped");
    assert_eq!(stopped.get("threadId").and_then(JsonValue::as_u32), Some(2));
    assert_eq!(
        dap.thread_names(),
        [
            (1, String::from("timeline 0 (original)")),
            (2, String::from("timeline 1 (normal ticket)"))
        ]
    );
    let calls = dap.request("morrow/calls", r#"{"timelineId":1}"#);
    let provenance: Vec<&str> = calls
        .get("calls")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(|c| c.get("provenance").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(provenance, ["overridden", "recorded", "simulated"]);

    // Standard requests work per thread: step thread 2, inspect both.
    let (name, frame) = dap.top_frame(2);
    assert_eq!(name, "triage");
    let scopes = dap.request("scopes", &format!(r#"{{"frameId":{frame}}}"#));
    assert_eq!(
        scopes
            .get("scopes")
            .and_then(JsonValue::as_array)
            .unwrap()
            .len(),
        3
    );
    dap.request("next", r#"{"threadId":2}"#);
    let stopped = dap.event("stopped");
    assert_eq!(stopped.get("threadId").and_then(JsonValue::as_u32), Some(2));
    dap.request("continue", r#"{"threadId":2}"#);
    let ended = dap.event("stopped");
    assert_eq!(ended.get("reason").and_then(JsonValue::as_str), Some("end"));
    assert_eq!(dap.top_frame(1).0, "triage");

    // Compare: diverges at the overridden call; the outcome and `post_reply` changed.
    let diff = dap.request("morrow/compare", r#"{"timelineA":0,"timelineB":1}"#);
    assert_eq!(
        diff.get("divergence_call_index")
            .and_then(JsonValue::as_u32),
        Some(0)
    );
    assert_eq!(
        diff.get("outcome_b").and_then(JsonValue::as_str),
        Some("value Ok(\"T-1: posted R-2\")")
    );
    assert_eq!(
        diff.get("fuel_simulated").and_then(JsonValue::as_bool),
        Some(true)
    );
    let statuses: Vec<&str> = diff
        .get("call_comparisons")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(|c| c.get("status").and_then(JsonValue::as_str))
        .collect();
    assert_eq!(statuses, ["reply_changed", "same", "both_changed"]);
    assert!(
        diff.get("text")
            .and_then(JsonValue::as_str)
            .unwrap()
            .contains("compare #0 (original) vs #1 (normal ticket)")
    );

    // A regression test for the fork.
    let test = dap.request(
        "morrow/saveTest",
        r#"{"timelineId":1,"testName":"normal tickets get a customer reply"}"#,
    );
    assert_eq!(
        test.get("testName").and_then(JsonValue::as_str),
        Some("normal tickets get a customer reply")
    );
    let source = test.get("source").and_then(JsonValue::as_str).unwrap();
    assert!(
        source.starts_with("test \"normal tickets get a customer reply\" {"),
        "{source}"
    );
    let file_text = test.get("fileText").and_then(JsonValue::as_str).unwrap();
    let test_mr = fx.path("dap_test.mr");
    fs::write(&test_mr, file_text).unwrap();
    assert_exit(&morrow(&["test", "--lib", &fx.lib(), &test_mr]), 0);

    // A fork whose `read_ticket` fails traps at once and becomes thread 3.
    let failed = dap.request(
        "morrow/fork",
        r#"{"callIndex":0,"replyError":"help desk down"}"#,
    );
    assert_eq!(
        failed.get("timelineId").and_then(JsonValue::as_u32),
        Some(2)
    );
    assert_eq!(
        failed.get("status").and_then(JsonValue::as_str),
        Some("complete")
    );
    assert_eq!(
        dap.event("thread")
            .get("threadId")
            .and_then(JsonValue::as_u32),
        Some(3)
    );
    let timelines = dap.request("morrow/timelines", "{}");
    let timelines = timelines
        .get("timelines")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(timelines.len(), 3);
    assert_eq!(
        timelines[0].get("current_step").and_then(JsonValue::as_u32),
        Some(call_step)
    );
    assert_eq!(
        timelines[2].get("outcome").and_then(JsonValue::as_str),
        Some("trap HostError: help desk down")
    );

    // Bad requests fail without ending the session.
    for (command, args) in [
        ("morrow/fork", r#"{"callIndex":7,"replyError":"x"}"#),
        ("morrow/fork", r#"{"callIndex":0}"#),
        ("morrow/provide", r#"{"timelineId":0,"replyError":"x"}"#),
        ("morrow/calls", r#"{"timelineId":9}"#),
        ("morrow/saveTest", r#"{"timelineId":9}"#),
    ] {
        let response = dap.try_request(command, args);
        assert_eq!(
            response.get("success").and_then(JsonValue::as_bool),
            Some(false),
            "{command} {args}"
        );
    }

    dap.request("disconnect", "{}");
    drop(dap.stdin);
    assert!(dap.child.wait().unwrap().success());
}
