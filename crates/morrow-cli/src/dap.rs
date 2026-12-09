//! `morrow dap`: a Debug Adapter Protocol server over stdio for offline, replay-backed
//! time-travel debugging. It shares the LSP's bounded `Content-Length` framing and JSON
//! value type, but runs a separate lifecycle (one launch per process).

use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use morrow::{
    Breakpoint, DebugError, DebugSession, DebugValue, HostValue, StopReason, StopState, VmStatus,
};
use morrow_lsp::json::JsonValue;
use morrow_lsp::rpc::{Frame, read_message, write_message};

use crate::debug_cmd::{DebugTarget, load_target, open_session};
use crate::report::Failure;

/// The adapter has exactly one thread.
const THREAD_ID: u32 = 1;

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

/// What a `variablesReference` points at.
#[derive(Debug, Clone)]
enum VarNode {
    Locals(usize),
    Stack(usize),
    Run,
    Value(DebugValue),
}

#[derive(Default)]
struct Adapter {
    seq: u64,
    outbox: Vec<JsonValue>,
    target: Option<DebugTarget>,
    session: Option<DebugSession>,
    stop: Option<StopState>,
    stop_on_entry: bool,
    /// Breakpoint lines per client source path.
    breakpoints: BTreeMap<String, (Option<String>, Vec<u32>)>,
    /// Variable references of the current stop (index + 1).
    refs: Vec<VarNode>,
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
                if self.stop_on_entry {
                    self.report(|s, _| s.current());
                } else {
                    self.report(|s, bps| {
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
                let thread = obj(vec![
                    ("id", JsonValue::from(THREAD_ID)),
                    ("name", JsonValue::from("main")),
                ]);
                self.respond(
                    message,
                    Ok(obj(vec![("threads", JsonValue::Array(vec![thread]))])),
                );
            }
            "stackTrace" => {
                let body = self.stack_trace();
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
                self.motion(message, &command);
            }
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

    fn launch(&mut self, args: &JsonValue) -> Result<JsonValue, String> {
        let path = |key: &str| args.get(key).and_then(JsonValue::as_str).map(PathBuf::from);
        let program = path("program").ok_or("launch needs `program` (a .mr or .mrb file)")?;
        let transcript = path("transcript").ok_or("launch needs `transcript` (a recorded run)")?;
        let source = path("source");
        let failed = |err: Failure| match err {
            Failure::Error(message) => message,
            Failure::Reported | Failure::Exit(_) => String::from("cannot load the program"),
        };
        let target = load_target(&program, &[], source.as_deref()).map_err(failed)?;
        let session = open_session(&target, &transcript).map_err(failed)?;
        self.stop_on_entry = args
            .get("stopOnEntry")
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        self.target = Some(target);
        self.session = Some(session);
        Ok(obj(vec![]))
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

    fn motion(&mut self, request: &JsonValue, command: &str) {
        if self.session.is_none() {
            self.respond(request, Err(String::from("no program launched")));
            return;
        }
        let body = if command == "continue" {
            obj(vec![("allThreadsContinued", JsonValue::from(true))])
        } else {
            obj(vec![])
        };
        self.respond(request, Ok(body));
        match command {
            "next" => self.report(|s, _| s.step_over()),
            "stepIn" => self.report(|s, _| s.step_in()),
            "stepOut" => self.report(|s, _| s.step_out()),
            "stepBack" => self.report(|s, _| s.step_back_line()),
            "continue" => self.report(DebugSession::continue_to_breakpoint),
            _ => self.report(DebugSession::reverse_continue_to_breakpoint),
        }
    }

    /// Move the session and announce the new stop with a `stopped` event.
    fn report(
        &mut self,
        mv: impl FnOnce(&mut DebugSession, &[Breakpoint]) -> Result<StopState, DebugError>,
    ) {
        let breakpoints = self.active_breakpoints();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        match mv(session, &breakpoints) {
            Ok(stop) => {
                self.refs.clear();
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
                    ("threadId", JsonValue::from(THREAD_ID)),
                    ("allThreadsStopped", JsonValue::from(true)),
                ];
                if let Some(text) = text {
                    body.push(("description", JsonValue::from(text.clone())));
                    body.push(("text", JsonValue::from(text)));
                }
                self.stop = Some(stop);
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

    fn stack_trace(&self) -> Result<JsonValue, String> {
        let stop = self.stop.as_ref().ok_or("not stopped")?;
        let target = self.target.as_ref().ok_or("no program launched")?;
        let frames: Vec<JsonValue> = stop
            .frames
            .iter()
            .enumerate()
            .map(|(i, frame)| {
                let mut pairs = vec![
                    ("id", num(i.saturating_add(1))),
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
        let index = usize::try_from(frame_id)
            .ok()
            .and_then(|i| i.checked_sub(1))
            .ok_or("unknown frame")?;
        let stop = self.stop.as_ref().ok_or("not stopped")?;
        if stop.frames.get(index).is_none() {
            return Err(String::from("unknown frame"));
        }
        let locals = self.alloc(VarNode::Locals(index));
        let stack = self.alloc(VarNode::Stack(index));
        let run = self.alloc(VarNode::Run);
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
        let stop = self.stop.clone().ok_or("not stopped")?;
        let entries: Vec<(String, DebugValue)> = match node {
            VarNode::Locals(frame) => stop
                .frames
                .get(frame)
                .map(|f| {
                    f.locals
                        .iter()
                        .map(|l| (l.name.clone(), l.value.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            VarNode::Stack(frame) => stop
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
            VarNode::Run => {
                let variables = run_values(&stop)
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
