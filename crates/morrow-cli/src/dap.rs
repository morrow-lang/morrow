//! `morrow dap`: a Debug Adapter Protocol server over stdio for offline, replay-backed
//! time-travel debugging. It shares the LSP's bounded `Content-Length` framing and JSON
//! value type, but runs a separate lifecycle (one launch per process).
//!
//! The launched run is a Morrow Replay session: every finished timeline is a DAP thread
//! (`id = timeline + 1`), and the custom `morrow/*` requests list host calls, fork and answer
//! timelines, compare two of them, and export a regression test.

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use morrow::{
    Breakpoint, DebugError, DebugSession, DebugValue, ForkPoint, HostValue, ReplaySession,
    StopReason, StopState, TestGenOptions, TimelineId, TimelineStatus, VmStatus,
};
use morrow_lsp::json::JsonValue;
use morrow_lsp::rpc::{Frame, read_message, write_message};

use crate::args::Lib;
use crate::debug_cmd::{
    DebugTarget, calls_json, load_target_with, open_replay, parse_reply_value, render_diff,
    status_str, test_file_text, timeline_name, timelines_json,
};
use crate::report::Failure;

/// Longest value text sent in a `variables` response.
const MAX_VALUE_TEXT: usize = 4096;

/// Run the adapter on stdin and stdout until `disconnect` or end of input.
pub fn serve() -> Result<(), Failure> {
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    run(stdin, stdout).map_err(|err| Failure::Error(format!("debug adapter: {err}")))
}

/// Run the adapter over arbitrary streams (used by tests).
pub fn run<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> io::Result<()> {
    let mut adapter = Adapter::default();
    loop {
        let body = match read_message(&mut reader)? {
            Frame::Eof => return Ok(()),
            Frame::Invalid(_) => continue,
            Frame::Message(body) => body,
        };
        let Ok(message) = JsonValue::parse(&body) else {
            continue;
        };
        let done = adapter.handle(&message);
        for out in adapter.outbox.drain(..) {
            write_message(&mut writer, &out.to_json())?;
        }
        if done {
            return Ok(());
        }
    }
}

/// What a `variablesReference` points at: a timeline's frame, run counters, or a value.
#[derive(Debug, Clone)]
enum VarNode {
    Locals(TimelineId, usize),
    Stack(TimelineId, usize),
    Run(TimelineId),
    Value(DebugValue),
}

#[derive(Default)]
struct Adapter {
    seq: u64,
    outbox: Vec<JsonValue>,
    target: Option<DebugTarget>,
    replay: Option<ReplaySession>,
    /// The latest stop of each timeline that has been shown.
    stops: BTreeMap<TimelineId, StopState>,
    stop_on_entry: bool,
    /// Breakpoint lines per client source path.
    breakpoints: BTreeMap<String, (Option<String>, Vec<u32>)>,
    /// Variable references handed out since the last stop (index + 1).
    refs: Vec<VarNode>,
    /// Stack frame ids handed out since the last stop (index + 1): timeline and frame.
    frames: Vec<(TimelineId, usize)>,
}

/// DAP thread id of a timeline.
fn thread_id(id: TimelineId) -> JsonValue {
    num(id.0.saturating_add(1))
}

/// Timeline named by `threadId` (the root timeline when absent).
fn thread_timeline(args: &JsonValue) -> TimelineId {
    args.get("threadId")
        .and_then(JsonValue::as_u32)
        .and_then(|t| usize::try_from(t).ok())
        .and_then(|t| t.checked_sub(1))
        .map_or(TimelineId(0), TimelineId)
}

/// Timeline named by the 0-based `key` of a custom request.
fn timeline_arg(args: &JsonValue, key: &str) -> Option<TimelineId> {
    args.get(key)
        .and_then(JsonValue::as_u32)
        .and_then(|t| usize::try_from(t).ok())
        .map(TimelineId)
}

/// A reply given as `replyJson` (tagged JSON, as text or inline) or `replyError`.
fn reply_arg(args: &JsonValue) -> Result<Result<HostValue, String>, String> {
    if let Some(message) = args.get("replyError").and_then(JsonValue::as_str) {
        return Ok(Err(message.to_owned()));
    }
    match args.get("replyJson") {
        Some(JsonValue::String(text)) => parse_reply_value(text).map(Ok),
        Some(value @ JsonValue::Object(_)) => parse_reply_value(&value.to_json()).map(Ok),
        _ => Err(String::from(
            "needs `replyJson` (tagged transcript JSON) or `replyError`",
        )),
    }
}

fn host_fuel_arg(args: &JsonValue) -> Option<u64> {
    args.get("hostFuel")
        .and_then(JsonValue::as_i64)
        .and_then(|n| u64::try_from(n).ok())
}

fn parse_json(text: &str) -> Result<JsonValue, String> {
    JsonValue::parse(text).map_err(|err| format!("internal JSON error: {err:?}"))
}

/// `{ timelineId, status, pending }` after a fork or reply.
fn fork_body(id: TimelineId, status: &TimelineStatus) -> Result<JsonValue, String> {
    let pending = match status {
        TimelineStatus::AwaitingReply(pending) => parse_json(&pending.to_json())?,
        TimelineStatus::Complete => JsonValue::Null,
    };
    Ok(obj(vec![
        ("timelineId", num(id.0)),
        ("threadId", thread_id(id)),
        ("status", JsonValue::from(status_str(status))),
        ("pending", pending),
    ]))
}

fn obj(pairs: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::object(pairs)
}

fn num(n: usize) -> JsonValue {
    JsonValue::from(u64::try_from(n).unwrap_or(u64::MAX))
}

impl Adapter {
    fn next_seq(&mut self) -> JsonValue {
        self.seq = self.seq.saturating_add(1);
        JsonValue::from(self.seq)
    }

    fn respond(&mut self, request: &JsonValue, result: Result<JsonValue, String>) {
        let seq = self.next_seq();
        let command = request.get("command").cloned().unwrap_or_default();
        let request_seq = request.get("seq").cloned().unwrap_or_default();
        let mut pairs = vec![
            ("seq", seq),
            ("type", JsonValue::from("response")),
            ("request_seq", request_seq),
            ("command", command),
        ];
        match result {
            Ok(body) => {
                pairs.push(("success", JsonValue::from(true)));
                pairs.push(("body", body));
            }
            Err(message) => {
                pairs.push(("success", JsonValue::from(false)));
                pairs.push(("message", JsonValue::from(message.clone())));
                pairs.push((
                    "body",
                    obj(vec![(
                        "error",
                        obj(vec![
                            ("id", JsonValue::from(1u32)),
                            ("format", JsonValue::from(message)),
                        ]),
                    )]),
                ));
            }
        }
        self.outbox.push(obj(pairs));
    }

    fn event(&mut self, event: &str, body: JsonValue) {
        let seq = self.next_seq();
        self.outbox.push(obj(vec![
            ("seq", seq),
            ("type", JsonValue::from("event")),
            ("event", JsonValue::from(event)),
            ("body", body),
        ]));
    }

    /// Handle one message; `true` ends the adapter.
    fn handle(&mut self, message: &JsonValue) -> bool {
        if message.get("type").and_then(JsonValue::as_str) != Some("request") {
            return false;
        }
        let command = message
            .get("command")
            .and_then(JsonValue::as_str)
            .unwrap_or_default()
            .to_owned();
        let args = message.get("arguments").cloned().unwrap_or_default();
        match command.as_str() {
            "initialize" => {
                let body = capabilities();
                self.respond(message, Ok(body));
            }
            "launch" => {
                let result = self.launch(&args);
                let ok = result.is_ok();
                self.respond(message, result);
                if ok {
                    self.event("initialized", obj(vec![]));
                }
            }
            "setBreakpoints" => {
                let body = self.set_breakpoints(&args);
                self.respond(message, Ok(body));
            }
            "setExceptionBreakpoints" => {
                self.respond(
                    message,
                    Ok(obj(vec![("breakpoints", JsonValue::Array(vec![]))])),
                );
            }
            "configurationDone" => {
                self.respond(message, Ok(obj(vec![])));
                let root = TimelineId(0);
                if self.stop_on_entry {
                    self.report(root, |s, _| s.current());
                } else {
                    self.report(root, |s, bps| {
                        if s.at_breakpoint(bps) {
                            s.current().map(|stop| StopState {
                                reason: StopReason::Breakpoint,
                                ..stop
                            })
                        } else {
                            s.continue_to_breakpoint(bps)
                        }
                    });
                }
            }
            "threads" => {
                let body = self.threads();
                self.respond(message, Ok(body));
            }
            "stackTrace" => {
                let body = self.stack_trace(&args);
                self.respond(message, body);
            }
            "scopes" => {
                let body = self.scopes(&args);
                self.respond(message, body);
            }
            "variables" => {
                let body = self.variables(&args);
                self.respond(message, body);
            }
            "next" | "stepIn" | "stepOut" | "stepBack" | "continue" | "reverseContinue" => {
                self.motion(message, &command, thread_timeline(&args));
            }
            custom if custom.starts_with("morrow/") => self.custom(message, custom, &args),
            "pause" => self.respond(message, Ok(obj(vec![]))),
            "terminate" => {
                self.respond(message, Ok(obj(vec![])));
                self.event("terminated", obj(vec![]));
            }
            "disconnect" => {
                self.respond(message, Ok(obj(vec![])));
                return true;
            }
            other => {
                self.respond(message, Err(format!("unsupported request `{other}`")));
            }
        }
        false
    }

    /// The Morrow Replay requests: `morrow/timelines`, `morrow/calls`, `morrow/seek`,
    /// `morrow/fork`, `morrow/provide`, `morrow/compare`, and `morrow/saveTest`.
    fn custom(&mut self, message: &JsonValue, command: &str, args: &JsonValue) {
        match command {
            "morrow/timelines" => {
                let body = self
                    .with_replay(|replay| parse_json(&timelines_json(replay)))
                    .map(|mut timelines| {
                        // Where each shown timeline stands now, for scrub controls.
                        if let JsonValue::Array(items) = &mut timelines {
                            for (i, item) in items.iter_mut().enumerate() {
                                let step = self
                                    .stops
                                    .get(&TimelineId(i))
                                    .map_or(JsonValue::Null, |stop| num(stop.step));
                                if let JsonValue::Object(map) = item {
                                    map.insert(String::from("current_step"), step);
                                }
                            }
                        }
                        obj(vec![("timelines", timelines)])
                    });
                self.respond(message, body);
            }
            "morrow/calls" => {
                let id = timeline_arg(args, "timelineId").unwrap_or(TimelineId(0));
                let body = self.with_replay(|replay| {
                    let json = calls_json(replay, id).ok_or_else(|| format!("no timeline {id}"))?;
                    parse_json(&json)
                });
                self.respond(message, body);
            }
            "morrow/seek" => self.seek(message, args),
            "morrow/fork" => self.fork(message, args),
            "morrow/provide" => self.provide(message, args),
            "morrow/compare" => {
                let body = self.with_replay(|replay| {
                    let a = timeline_arg(args, "timelineA").ok_or("compare needs `timelineA`")?;
                    let b = timeline_arg(args, "timelineB").ok_or("compare needs `timelineB`")?;
                    let diff = replay.compare(a, b).map_err(|err| err.to_string())?;
                    let mut body = parse_json(&diff.to_json())?;
                    if let JsonValue::Object(map) = &mut body {
                        map.insert(
                            String::from("text"),
                            JsonValue::from(render_diff(replay, &diff)),
                        );
                    }
                    Ok(body)
                });
                self.respond(message, body);
            }
            "morrow/saveTest" => {
                let body = self.save_test(args);
                self.respond(message, body);
            }
            other => {
                self.respond(message, Err(format!("unsupported request `{other}`")));
            }
        }
    }

    /// `morrow/seek`: jump timeline `timelineId` to `step` and report the stop on its thread.
    fn seek(&mut self, message: &JsonValue, args: &JsonValue) {
        let id = timeline_arg(args, "timelineId").unwrap_or(TimelineId(0));
        let step = args
            .get("step")
            .and_then(JsonValue::as_u32)
            .and_then(|n| usize::try_from(n).ok());
        let ready = self
            .replay
            .as_mut()
            .is_some_and(|replay| replay.timeline(id).is_some());
        match step {
            Some(step) if ready => {
                self.respond(message, Ok(obj(vec![("threadId", thread_id(id))])));
                self.report(id, |s, _| s.seek_step(step));
            }
            Some(_) => self.respond(
                message,
                Err(format!("timeline {id} is not a finished timeline")),
            ),
            None => self.respond(message, Err(String::from("seek needs `step`"))),
        }
    }

    /// `morrow/saveTest`: a `test` block reproducing timeline `timelineId`, alone and
    /// appended to the program's source (`fileText`).
    fn save_test(&self, args: &JsonValue) -> Result<JsonValue, String> {
        let replay = self.replay.as_ref().ok_or("no program launched")?;
        let id = timeline_arg(args, "timelineId").unwrap_or(TimelineId(0));
        let options = TestGenOptions {
            test_name: args
                .get("testName")
                .and_then(JsonValue::as_str)
                .unwrap_or_default()
                .to_owned(),
            ..TestGenOptions::default()
        };
        let test = replay
            .generate_test(id, &options)
            .map_err(|err| err.to_string())?;
        let file_text = self
            .target
            .as_ref()
            .map_or_else(|| test.source.clone(), |t| test_file_text(t, &test));
        let warnings = test.warnings.iter().cloned().map(JsonValue::from).collect();
        Ok(obj(vec![
            ("testName", JsonValue::from(test.test_name.clone())),
            ("source", JsonValue::from(test.source.clone())),
            ("fileText", JsonValue::from(file_text)),
            ("usesCallOrdinals", JsonValue::from(test.uses_call_ordinals)),
            ("warnings", JsonValue::Array(warnings)),
        ]))
    }

    fn launch(&mut self, args: &JsonValue) -> Result<JsonValue, String> {
        let path = |key: &str| args.get(key).and_then(JsonValue::as_str).map(PathBuf::from);
        let program = path("program").ok_or("launch needs `program` (a .mr or .mrb file)")?;
        let transcript = path("transcript").ok_or("launch needs `transcript` (a recorded run)")?;
        let source = path("source");
        let tests = args
            .get("tests")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let libs: Vec<Lib> = match args.get("libs") {
            Some(JsonValue::Object(map)) => map
                .iter()
                .filter_map(|(name, path)| {
                    Some(Lib {
                        name: name.clone(),
                        path: PathBuf::from(path.as_str()?),
                    })
                })
                .collect(),
            _ => Vec::new(),
        };
        let failed = |err: Failure| match err {
            Failure::Error(message) => message,
            Failure::Reported | Failure::Exit(_) => String::from("cannot load the program"),
        };
        let target = load_target_with(&program, &libs, source.as_deref(), tests).map_err(failed)?;
        let replay = open_replay(&target, &transcript).map_err(failed)?;
        self.stop_on_entry = args
            .get("stopOnEntry")
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        self.target = Some(target);
        self.replay = Some(replay);
        Ok(obj(vec![]))
    }

    fn with_replay(
        &self,
        f: impl FnOnce(&ReplaySession) -> Result<JsonValue, String>,
    ) -> Result<JsonValue, String> {
        self.replay
            .as_ref()
            .ok_or_else(|| String::from("no program launched"))
            .and_then(f)
    }

    /// Every finished timeline as a thread.
    fn threads(&self) -> JsonValue {
        let threads = self
            .replay
            .as_ref()
            .map(|replay| {
                replay
                    .timeline_ids()
                    .into_iter()
                    .filter(|&id| replay.timeline_ref(id).is_some())
                    .map(|id| {
                        obj(vec![
                            ("id", thread_id(id)),
                            (
                                "name",
                                JsonValue::from(format!(
                                    "timeline {} ({})",
                                    id.0,
                                    timeline_name(replay, id)
                                )),
                            ),
                        ])
                    })
                    .collect()
            })
            .unwrap_or_default();
        obj(vec![("threads", JsonValue::Array(threads))])
    }

    /// After a fork or reply: announce a finished timeline as a new thread stopped at entry.
    fn announce(&mut self, id: TimelineId, status: &TimelineStatus) {
        if *status != TimelineStatus::Complete {
            return;
        }
        self.event(
            "thread",
            obj(vec![
                ("reason", JsonValue::from("started")),
                ("threadId", thread_id(id)),
            ]),
        );
        self.report(id, |s, _| s.current());
    }

    fn fork(&mut self, request: &JsonValue, args: &JsonValue) {
        let result = (|| {
            let replay = self.replay.as_mut().ok_or("no program launched")?;
            let from = timeline_arg(args, "fromTimelineId").unwrap_or(TimelineId(0));
            let call_index = args
                .get("callIndex")
                .and_then(JsonValue::as_u32)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("fork needs `callIndex`")?;
            let answer = reply_arg(args)?;
            let label = args
                .get("label")
                .and_then(JsonValue::as_str)
                .map_or_else(|| format!("call #{call_index} overridden"), str::to_owned);
            replay
                .fork(
                    from,
                    label,
                    ForkPoint::Reply {
                        call_index,
                        reply: answer,
                        host_fuel: host_fuel_arg(args),
                    },
                )
                .map_err(|err| err.to_string())
        })();
        self.finish_fork(request, result);
    }

    fn provide(&mut self, request: &JsonValue, args: &JsonValue) {
        let result = (|| {
            let replay = self.replay.as_mut().ok_or("no program launched")?;
            let id = timeline_arg(args, "timelineId").ok_or("provide needs `timelineId`")?;
            let answer = reply_arg(args)?;
            let status = replay
                .provide(id, answer, host_fuel_arg(args).unwrap_or(0))
                .map_err(|err| err.to_string())?;
            Ok((id, status))
        })();
        self.finish_fork(request, result);
    }

    fn finish_fork(
        &mut self,
        request: &JsonValue,
        result: Result<(TimelineId, TimelineStatus), String>,
    ) {
        match result {
            Ok((id, status)) => {
                let body = fork_body(id, &status);
                self.respond(request, body);
                self.announce(id, &status);
            }
            Err(message) => self.respond(request, Err(message)),
        }
    }

    /// Module name for a client source (`path` and/or `name`).
    fn module_for(&self, path: Option<&str>, name: Option<&str>) -> Option<String> {
        let target = self.target.as_ref()?;
        if let (Some(path), Some((root, root_path))) = (path, &target.root)
            && same_file(Path::new(path), root_path)
        {
            return Some(root.clone());
        }
        let stem = path
            .and_then(|p| Path::new(p).file_stem())
            .and_then(|s| s.to_str())
            .or(name)?;
        target
            .program
            .debug_sources
            .iter()
            .find(|s| s.as_str() == stem || s.rsplit('.').next() == Some(stem))
            .cloned()
    }

    fn set_breakpoints(&mut self, args: &JsonValue) -> JsonValue {
        let source = args.get("source");
        let path = source
            .and_then(|s| s.get("path"))
            .and_then(JsonValue::as_str);
        let name = source
            .and_then(|s| s.get("name"))
            .and_then(JsonValue::as_str);
        let mut lines: Vec<u32> = args
            .get("breakpoints")
            .and_then(JsonValue::as_array)
            .unwrap_or_default()
            .iter()
            .filter_map(|bp| bp.get("line").and_then(JsonValue::as_u32))
            .collect();
        if lines.is_empty() {
            lines = args
                .get("lines")
                .and_then(JsonValue::as_array)
                .unwrap_or_default()
                .iter()
                .filter_map(JsonValue::as_u32)
                .collect();
        }
        let module = self.module_for(path, name);
        let key = path.or(name).unwrap_or_default().to_owned();
        let verified: Vec<JsonValue> = lines
            .iter()
            .map(|&line| {
                let ok = module.as_deref().is_some_and(|m| self.has_line(m, line));
                obj(vec![
                    ("verified", JsonValue::from(ok)),
                    ("line", JsonValue::from(line)),
                ])
            })
            .collect();
        self.breakpoints.insert(key, (module, lines));
        obj(vec![("breakpoints", JsonValue::Array(verified))])
    }

    fn has_line(&self, module: &str, line: u32) -> bool {
        let Some(target) = &self.target else {
            return false;
        };
        let program = &target.program;
        let Some(source_id) = program.debug_sources.iter().position(|s| s == module) else {
            return false;
        };
        program
            .debug_entries
            .iter()
            .any(|e| e.line == line && usize::try_from(e.source_id).ok() == Some(source_id))
    }

    fn active_breakpoints(&self) -> Vec<Breakpoint> {
        self.breakpoints
            .values()
            .filter_map(|(module, lines)| module.as_ref().map(|m| (m, lines)))
            .flat_map(|(module, lines)| {
                lines.iter().map(|&line| Breakpoint {
                    line,
                    source: Some(module.clone()),
                })
            })
            .collect()
    }

    fn motion(&mut self, request: &JsonValue, command: &str, id: TimelineId) {
        let Some(replay) = self.replay.as_mut() else {
            self.respond(request, Err(String::from("no program launched")));
            return;
        };
        if replay.timeline(id).is_none() {
            self.respond(
                request,
                Err(format!("timeline {id} is not a finished timeline")),
            );
            return;
        }
        let body = if command == "continue" {
            obj(vec![("allThreadsContinued", JsonValue::from(true))])
        } else {
            obj(vec![])
        };
        self.respond(request, Ok(body));
        match command {
            "next" => self.report(id, |s, _| s.step_over()),
            "stepIn" => self.report(id, |s, _| s.step_in()),
            "stepOut" => self.report(id, |s, _| s.step_out()),
            "stepBack" => self.report(id, |s, _| s.step_back_line()),
            "continue" => self.report(id, DebugSession::continue_to_breakpoint),
            _ => self.report(id, DebugSession::reverse_continue_to_breakpoint),
        }
    }

    /// Move timeline `id` and announce the new stop with a `stopped` event on its thread.
    fn report(
        &mut self,
        id: TimelineId,
        mv: impl FnOnce(&mut DebugSession, &[Breakpoint]) -> Result<StopState, DebugError>,
    ) {
        let breakpoints = self.active_breakpoints();
        let Some(session) = self.replay.as_mut().and_then(|r| r.timeline(id)) else {
            return;
        };
        match mv(session, &breakpoints) {
            Ok(stop) => {
                self.refs.clear();
                self.frames.clear();
                let (reason, text) = stop_reason(&stop);
                if stop.status == VmStatus::Finished
                    && let Some(value) = &stop.return_value
                {
                    let line = format!("returned {}\n", value.format_canonical());
                    self.event(
                        "output",
                        obj(vec![
                            ("category", JsonValue::from("console")),
                            ("output", JsonValue::from(line)),
                        ]),
                    );
                }
                let mut body = vec![
                    ("reason", JsonValue::from(reason)),
                    ("threadId", thread_id(id)),
                    ("allThreadsStopped", JsonValue::from(true)),
                ];
                if let Some(text) = text {
                    body.push(("description", JsonValue::from(text.clone())));
                    body.push(("text", JsonValue::from(text)));
                }
                self.stops.insert(id, stop);
                self.event("stopped", obj(body));
            }
            Err(err) => {
                self.event(
                    "output",
                    obj(vec![
                        ("category", JsonValue::from("stderr")),
                        ("output", JsonValue::from(format!("{err}\n"))),
                    ]),
                );
            }
        }
    }

    fn stack_trace(&mut self, args: &JsonValue) -> Result<JsonValue, String> {
        let id = thread_timeline(args);
        let target = self.target.as_ref().ok_or("no program launched")?;
        let stop = self.stops.get(&id).ok_or("not stopped")?;
        let first = self.frames.len();
        self.frames
            .extend((0..stop.frames.len()).map(|index| (id, index)));
        let frames: Vec<JsonValue> = stop
            .frames
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let mut pairs = vec![
                    ("id", num(first.saturating_add(i).saturating_add(1))),
                    ("name", JsonValue::from(frame.func_name.clone())),
                    ("line", JsonValue::from(frame.line.unwrap_or(0))),
                    ("column", JsonValue::from(frame.col.unwrap_or(0))),
                    (
                        "instructionPointerReference",
                        JsonValue::from(format!("{}", frame.pc)),
                    ),
                ];
                if let Some(module) = &frame.source {
                    let mut source = vec![("name", JsonValue::from(module.clone()))];
                    if let Some(path) = target.path_of(module) {
                        source.push(("path", JsonValue::from(path.display().to_string())));
                    }
                    pairs.push(("source", obj(source)));
                }
                obj(pairs)
            })
            .collect();
        let total = frames.len();
        Ok(obj(vec![
            ("stackFrames", JsonValue::Array(frames)),
            ("totalFrames", num(total)),
        ]))
    }

    fn alloc(&mut self, node: VarNode) -> usize {
        self.refs.push(node);
        self.refs.len()
    }

    fn scopes(&mut self, args: &JsonValue) -> Result<JsonValue, String> {
        let frame_id = args
            .get("frameId")
            .and_then(JsonValue::as_u32)
            .ok_or("scopes needs `frameId`")?;
        let (id, index) = usize::try_from(frame_id)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .and_then(|i| self.frames.get(i).copied())
            .ok_or("unknown frame")?;
        let stop = self.stops.get(&id).ok_or("not stopped")?;
        if stop.frames.get(index).is_none() {
            return Err(String::from("unknown frame"));
        }
        let locals = self.alloc(VarNode::Locals(id, index));
        let stack = self.alloc(VarNode::Stack(id, index));
        let run = self.alloc(VarNode::Run(id));
        let scope = |name: &str, hint: &str, reference: usize| {
            obj(vec![
                ("name", JsonValue::from(name)),
                ("presentationHint", JsonValue::from(hint)),
                ("variablesReference", num(reference)),
                ("expensive", JsonValue::from(false)),
            ])
        };
        Ok(obj(vec![(
            "scopes",
            JsonValue::Array(vec![
                scope("Locals", "locals", locals),
                scope("Operand stack", "registers", stack),
                scope("Run", "registers", run),
            ]),
        )]))
    }

    fn variables(&mut self, args: &JsonValue) -> Result<JsonValue, String> {
        let reference = args
            .get("variablesReference")
            .and_then(JsonValue::as_u32)
            .ok_or("variables needs `variablesReference`")?;
        let node = usize::try_from(reference)
            .ok()
            .and_then(|r| r.checked_sub(1))
            .and_then(|i| self.refs.get(i))
            .cloned()
            .ok_or("unknown variables reference")?;
        let stop_of = |id: &TimelineId| self.stops.get(id).ok_or("not stopped");
        let entries: Vec<(String, DebugValue)> = match node {
            VarNode::Locals(id, frame) => stop_of(&id)?
                .frames
                .get(frame)
                .map(|f| {
                    f.locals
                        .iter()
                        .map(|l| (l.name.clone(), l.value.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            VarNode::Stack(id, frame) => stop_of(&id)?
                .frames
                .get(frame)
                .map(|f| {
                    f.stack
                        .iter()
                        .enumerate()
                        .map(|(i, v)| (format!("[{i}]"), v.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            VarNode::Run(id) => {
                let variables = run_values(stop_of(&id)?)
                    .into_iter()
                    .map(|(name, text)| {
                        obj(vec![
                            ("name", JsonValue::from(name)),
                            ("value", JsonValue::from(text)),
                            ("variablesReference", JsonValue::from(0u32)),
                        ])
                    })
                    .collect();
                return Ok(obj(vec![("variables", JsonValue::Array(variables))]));
            }
            VarNode::Value(value) => children(&value),
        };
        let variables: Vec<JsonValue> = entries
            .into_iter()
            .map(|(name, value)| {
                let reference = if value.is_compound() {
                    self.alloc(VarNode::Value(value.clone()))
                } else {
                    0
                };
                let mut text = value.display();
                if text.len() > MAX_VALUE_TEXT {
                    let mut cut = MAX_VALUE_TEXT;
                    while !text.is_char_boundary(cut) {
                        cut = cut.saturating_sub(1);
                    }
                    text.truncate(cut);
                    text.push('…');
                }
                obj(vec![
                    ("name", JsonValue::from(name)),
                    ("value", JsonValue::from(text)),
                    ("type", JsonValue::from(value.kind())),
                    ("variablesReference", num(reference)),
                ])
            })
            .collect();
        Ok(obj(vec![("variables", JsonValue::Array(variables))]))
    }
}

fn capabilities() -> JsonValue {
    obj(vec![
        ("supportsConfigurationDoneRequest", JsonValue::from(true)),
        ("supportsStepBack", JsonValue::from(true)),
        ("supportsTerminateRequest", JsonValue::from(true)),
        ("supportsSteppingGranularity", JsonValue::from(false)),
        ("supportsEvaluateForHovers", JsonValue::from(false)),
        ("supportsRestartRequest", JsonValue::from(false)),
    ])
}

fn stop_reason(stop: &StopState) -> (&'static str, Option<String>) {
    match stop.status {
        VmStatus::Trapped => {
            let kind = stop.trap_kind.map_or("trap", |k| k.as_str());
            let message = stop.trap_message.clone().unwrap_or_default();
            ("exception", Some(format!("{kind}: {message}")))
        }
        VmStatus::Finished => ("end", Some(String::from("run returned"))),
        _ => match stop.reason {
            StopReason::Entry => ("entry", None),
            StopReason::Breakpoint => ("breakpoint", None),
            StopReason::End => ("end", None),
            StopReason::Seek => ("goto", None),
            StopReason::Step => ("step", None),
        },
    }
}

/// Run counters and host calls of `stop`, as display text.
fn run_values(stop: &StopState) -> Vec<(String, String)> {
    let mut out = vec![
        (String::from("fuel_used"), stop.fuel_used.to_string()),
        (String::from("total_fuel"), stop.total_fuel.to_string()),
        (String::from("mem_live"), stop.mem_live.to_string()),
        (String::from("mem_peak"), stop.mem_peak.to_string()),
        (String::from("step"), stop.step.to_string()),
        (String::from("host_calls"), stop.call_index.to_string()),
    ];
    if let Some(value) = &stop.return_value {
        out.push((String::from("return_value"), value.format_canonical()));
    }
    if let Some(message) = &stop.trap_message {
        out.push((String::from("trap"), message.clone()));
    }
    for (i, call) in stop.host_calls_so_far.iter().enumerate() {
        let args: Vec<String> = call.args.iter().map(HostValue::format_canonical).collect();
        let reply = match &call.reply {
            Ok(value) => value.format_canonical(),
            Err(message) => format!("error {message:?}"),
        };
        out.push((
            format!("call #{}", stop.host_calls_omitted.saturating_add(i)),
            format!("{}({}) -> {reply}", call.extern_name, args.join(", ")),
        ));
    }
    out
}

fn children(value: &DebugValue) -> Vec<(String, DebugValue)> {
    match value {
        DebugValue::List(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("[{i}]"), v.clone()))
            .collect(),
        DebugValue::Map(entries) => entries
            .iter()
            .map(|(k, v)| (k.display(), v.clone()))
            .collect(),
        DebugValue::Record { fields, .. } => fields.clone(),
        DebugValue::Variant { fields, .. } => fields
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("{i}"), v.clone()))
            .collect(),
        _ => Vec::new(),
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
