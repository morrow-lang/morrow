//! `morrow replay --debug` (scripted stdin) and `morrow dap` (Debug Adapter Protocol over
//! stdio), both driving the real binary.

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
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use morrow_lsp::json::JsonValue;
use morrow_lsp::rpc::{Frame, read_message, write_message};

const GREET: &str = "\
import sys

fn shout(word: String) -> String {
    let loud = f\"{word}!\"
    loud
}

pub fn main() -> String {
    let name = match sys.env(\"MORROW_DBG_NAME\") {
        Some(v) => v,
        None => \"nobody\",
    }
    let greeting = shout(name)
    let parts = [greeting, name]
    parts.len().to_string()
}
";

fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-cli-debug")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Write the program and record a transcript of it (one `sys.env` host call).
fn recorded(test: &str) -> (PathBuf, PathBuf) {
    let dir = scratch(test);
    let program = dir.join("greet.mr");
    fs::write(&program, GREET).unwrap();
    let transcript = dir.join("greet.json");
    let out = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(["run", "--allow-env=MORROW_DBG_NAME", "--record"])
        .arg(&transcript)
        .arg(&program)
        .env("MORROW_DBG_NAME", "ada")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    (program, transcript)
}

fn debug_script(program: &Path, transcript: &Path, script: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(["replay", "--debug"])
        .arg(program)
        .arg(transcript)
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
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn replay_debug_steps_forward_and_backward_from_stdin() {
    let (program, transcript) = recorded("replay_debug");
    let out = debug_script(
        &program,
        &transcript,
        "break 4\nc\nlocals\nbt\ncalls\nrc\nwhere\nn\nn\nn\nlocals\nb\nlocals\nseek 999999\nquit\n",
    );
    let expect = |needle: &str| assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
    expect("morrow debugger: replaying `main`");
    expect("1 host calls)");
    // Entry, with a source excerpt and caret.
    expect("[entry] step 0/");
    expect(" 9 |     let name = match sys.env(\"MORROW_DBG_NAME\") {\n");
    expect("   |                              ^^^^^^^^^^^^^^^^^\n");
    expect("(morrow-dbg @ fuel 3/");
    // Breakpoint inside the callee, with its named locals and the caller below it.
    expect("breakpoint set at line 4");
    expect("[breakpoint] step");
    expect("shout at greet:4:");
    expect("word = \"ada\"\n");
    expect("#0 shout at greet:4:");
    expect("#1 main at greet:13:");
    expect("#0 sys.env(\"MORROW_DBG_NAME\") -> Some(\"ada\")");
    // Reverse-continue with no earlier hit rewinds to the start.
    // Start, `rc`, and `where` all show the entry point.
    assert_eq!(out.matches("[entry] step 0/").count(), 3, "{out}");
    // Stepping over to line 13 shows `name`; stepping back hides it again.
    expect("name = \"ada\"\n");
    expect("no locals in scope\n");
    expect("returned \"2\"\n");
}

#[test]
fn replay_debug_rejects_json_mode() {
    let out = Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(["replay", "--debug", "--json", "a.mr", "t.json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot be combined with `--json`"));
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

    /// Send a request and return its (successful) response body, queueing any events.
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
            match message.get("type").and_then(JsonValue::as_str) {
                Some("response") => {
                    assert_eq!(
                        message.get("request_seq").and_then(JsonValue::as_i64),
                        Some(i64::try_from(self.seq).unwrap())
                    );
                    assert_eq!(
                        message.get("command").and_then(JsonValue::as_str),
                        Some(command)
                    );
                    return message;
                }
                _ => self.pending.push_back(message),
            }
        }
    }

    fn event(&mut self, name: &str) -> JsonValue {
        loop {
            let queued = self.pending.pop_front();
            let message = queued.unwrap_or_else(|| self.read());
            if message.get("event").and_then(JsonValue::as_str) == Some(name) {
                return message.get("body").cloned().unwrap_or_default();
            }
        }
    }

    /// Run a motion request and return the `stopped` event body.
    fn motion(&mut self, command: &str) -> JsonValue {
        self.request(command, r#"{"threadId":1}"#);
        self.event("stopped")
    }

    fn top_frame(&mut self) -> (String, u32, u32) {
        let body = self.request("stackTrace", r#"{"threadId":1}"#);
        let frames = body
            .get("stackFrames")
            .and_then(JsonValue::as_array)
            .unwrap();
        let top = &frames[0];
        (
            top.get("name")
                .and_then(JsonValue::as_str)
                .unwrap()
                .to_owned(),
            top.get("line").and_then(JsonValue::as_u32).unwrap(),
            top.get("id").and_then(JsonValue::as_u32).unwrap(),
        )
    }

    /// `name = value` pairs of the innermost frame's locals.
    fn locals(&mut self) -> Vec<(String, String)> {
        let (_, _, frame_id) = self.top_frame();
        let scopes = self.request("scopes", &format!(r#"{{"frameId":{frame_id}}}"#));
        let scopes = scopes.get("scopes").and_then(JsonValue::as_array).unwrap();
        assert_eq!(
            scopes[0].get("name").and_then(JsonValue::as_str),
            Some("Locals")
        );
        let reference = scopes[0]
            .get("variablesReference")
            .and_then(JsonValue::as_u32)
            .unwrap();
        let vars = self.request(
            "variables",
            &format!(r#"{{"variablesReference":{reference}}}"#),
        );
        vars.get("variables")
            .and_then(JsonValue::as_array)
            .unwrap()
            .iter()
            .map(|v| {
                (
                    v.get("name")
                        .and_then(JsonValue::as_str)
                        .unwrap()
                        .to_owned(),
                    v.get("value")
                        .and_then(JsonValue::as_str)
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect()
    }
}

fn reason(stopped: &JsonValue) -> &str {
    stopped.get("reason").and_then(JsonValue::as_str).unwrap()
}

fn pair(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

#[test]
fn dap_steps_breaks_and_reverses_over_a_transcript() {
    let (program, transcript) = recorded("dap");
    let mut dap = Dap::start();
    let caps = dap.request(
        "initialize",
        r#"{"adapterID":"morrow","linesStartAt1":true}"#,
    );
    assert_eq!(
        caps.get("supportsStepBack").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        caps.get("supportsConfigurationDoneRequest")
            .and_then(JsonValue::as_bool),
        Some(true)
    );

    let program_path = program.display().to_string();
    let launch = format!(
        r#"{{"program":{},"transcript":{}}}"#,
        JsonValue::from(program_path.clone()).to_json(),
        JsonValue::from(transcript.display().to_string()).to_json()
    );
    dap.request("launch", &launch);
    dap.event("initialized");
    let bps = dap.request(
        "setBreakpoints",
        &format!(
            r#"{{"source":{{"path":{}}},"breakpoints":[{{"line":4}},{{"line":2}}]}}"#,
            JsonValue::from(program_path.clone()).to_json()
        ),
    );
    let bps = bps
        .get("breakpoints")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(
        bps[0].get("verified").and_then(JsonValue::as_bool),
        Some(true)
    );
    assert_eq!(
        bps[1].get("verified").and_then(JsonValue::as_bool),
        Some(false),
        "line 2 has no code"
    );
    dap.request("configurationDone", "{}");
    assert_eq!(reason(&dap.event("stopped")), "entry");

    let threads = dap.request("threads", "{}");
    let threads = threads
        .get("threads")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(
        threads[0].get("name").and_then(JsonValue::as_str),
        Some("timeline 0 (original)")
    );

    let body = dap.request("stackTrace", r#"{"threadId":1}"#);
    let frame = &body
        .get("stackFrames")
        .and_then(JsonValue::as_array)
        .unwrap()[0];
    assert_eq!(
        frame.path(&["source", "path"]).and_then(JsonValue::as_str),
        Some(program_path.as_str())
    );
    assert_eq!(dap.top_frame().1, 9);
    assert_eq!(dap.locals(), Vec::<(String, String)>::new());

    // Forward step over the `match`.
    assert_eq!(reason(&dap.motion("next")), "step");
    assert_eq!(dap.top_frame().1, 10);

    // Breakpoint hit inside `shout`, with named locals.
    assert_eq!(reason(&dap.motion("continue")), "breakpoint");
    let (name, line, _) = dap.top_frame();
    assert_eq!((name.as_str(), line), ("shout", 4));
    assert_eq!(dap.locals(), vec![pair("word", "\"ada\"")]);

    // Step back out of the callee to the caller's previous line.
    assert_eq!(reason(&dap.motion("stepBack")), "step");
    let (name, line, _) = dap.top_frame();
    assert_eq!((name.as_str(), line), ("main", 13));
    assert_eq!(dap.locals(), vec![pair("name", "\"ada\"")]);

    // Time travel: continuing from before the call hits the breakpoint again.
    assert_eq!(reason(&dap.motion("continue")), "breakpoint");
    assert_eq!(dap.top_frame().0, "shout");

    // Run to the end, then reverse-continue back onto the breakpoint.
    let end = dap.motion("continue");
    assert_eq!(reason(&end), "end");
    let rc = dap.motion("reverseContinue");
    assert_eq!(reason(&rc), "breakpoint");
    let (name, line, _) = dap.top_frame();
    assert_eq!((name.as_str(), line), ("shout", 4));

    // Step out returns to `main`.
    assert_eq!(reason(&dap.motion("stepOut")), "step");
    assert_eq!(dap.top_frame().0, "main");

    // The "Run" scope exposes fuel and host calls.
    let (_, _, frame_id) = dap.top_frame();
    let scopes = dap.request("scopes", &format!(r#"{{"frameId":{frame_id}}}"#));
    let run_ref = scopes.get("scopes").and_then(JsonValue::as_array).unwrap()[2]
        .get("variablesReference")
        .and_then(JsonValue::as_u32)
        .unwrap();
    let run = dap.request(
        "variables",
        &format!(r#"{{"variablesReference":{run_ref}}}"#),
    );
    let text = run.to_json();
    assert!(text.contains(r#""name":"fuel_used""#), "{text}");
    assert!(
        text.contains(r#"sys.env(\"MORROW_DBG_NAME\") -> Some(\"ada\")"#),
        "{text}"
    );

    let unsupported = dap.try_request("evaluate", r#"{"expression":"1"}"#);
    assert_eq!(
        unsupported.get("success").and_then(JsonValue::as_bool),
        Some(false)
    );

    dap.request("disconnect", "{}");
    assert!(dap.child.wait().unwrap().success());
}

#[test]
fn dap_without_stop_on_entry_runs_to_the_first_breakpoint() {
    let (program, transcript) = recorded("dap_no_entry");
    let program_path = program.display().to_string();
    for (line, function) in [(9, "main"), (5, "shout")] {
        let mut dap = Dap::start();
        dap.request("initialize", "{}");
        let launch = format!(
            r#"{{"program":{},"transcript":{},"stopOnEntry":false}}"#,
            JsonValue::from(program_path.clone()).to_json(),
            JsonValue::from(transcript.display().to_string()).to_json()
        );
        dap.request("launch", &launch);
        dap.request(
            "setBreakpoints",
            &format!(
                r#"{{"source":{{"path":{}}},"breakpoints":[{{"line":{line}}}]}}"#,
                JsonValue::from(program_path.clone()).to_json()
            ),
        );
        dap.request("configurationDone", "{}");
        assert_eq!(reason(&dap.event("stopped")), "breakpoint");
        let (name, at, _) = dap.top_frame();
        assert_eq!((name.as_str(), at), (function, line));
        dap.request("disconnect", "{}");
        assert!(dap.child.wait().unwrap().success());
    }
}

#[test]
fn dap_reports_launch_errors() {
    let mut dap = Dap::start();
    dap.request("initialize", "{}");
    let response = dap.try_request(
        "launch",
        r#"{"program":"/nonexistent/x.mr","transcript":"t.json"}"#,
    );
    assert_eq!(
        response.get("success").and_then(JsonValue::as_bool),
        Some(false)
    );
    assert!(
        response
            .get("message")
            .and_then(JsonValue::as_str)
            .unwrap()
            .contains("cannot read")
    );
    let response = dap.try_request("next", r#"{"threadId":1}"#);
    assert_eq!(
        response.get("success").and_then(JsonValue::as_bool),
        Some(false)
    );
    dap.request("disconnect", "{}");
    assert!(dap.child.wait().unwrap().success());
}
