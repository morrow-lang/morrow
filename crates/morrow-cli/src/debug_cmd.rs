//! `morrow replay --debug`: an interactive, line-based time-travel debugger over a recorded
//! transcript with Morrow Replay forks (what-if timelines), `morrow replay --fork`, and the
//! program loading and replay rendering shared with `morrow dap`.

use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    Breakpoint, CompileOptions, DebugError, DebugOptions, DebugSession, DebugSidecar, ForkPoint,
    GeneratedTest, HostValue, PendingHostCall, Program, RecordedOutcome, RenderOptions,
    ReplaySession, SourceSet, StopState, TestGenOptions, TimelineDiff, TimelineId, TimelineStatus,
    Transcript, ValueDiff, VmStatus, append_test_to_module,
};
use morrow_core::json::JsonWriter;

use crate::args::{Lib, ReplayArgs, ReplayForkArgs, ReplyArg};
use crate::commands::{discover, read_text};
use crate::replay_diff_cmd::describe_outcome;
use crate::report::{self, Failure};

/// A program to debug, with its sources and local-name sidecar when compiled from source.
pub struct DebugTarget {
    pub program: Arc<Program>,
    /// Every module's text (bundled `std.*` included), when known.
    pub sources: Option<SourceSet>,
    pub sidecar: Option<DebugSidecar>,
    /// The root module's name and the file it came from.
    pub root: Option<(String, PathBuf)>,
}

impl DebugTarget {
    /// Text of source line `line` (1-based) in module `name`, with the byte offset at
    /// which the line starts.
    pub fn source_line(&self, name: &str, line: u32) -> Option<(usize, &str)> {
        let text = &self.sources.as_ref()?.get_by_name(name)?.text;
        let index = usize::try_from(line).ok()?.checked_sub(1)?;
        let mut start = 0usize;
        for (i, row) in text.split('\n').enumerate() {
            if i == index {
                return Some((start, row.strip_suffix('\r').unwrap_or(row)));
            }
            start = start.saturating_add(row.len()).saturating_add(1);
        }
        None
    }

    /// File backing module `name`: the root module's path, if `name` is the root.
    pub fn path_of(&self, name: &str) -> Option<&Path> {
        self.root
            .as_ref()
            .filter(|(root, _)| root == name)
            .map(|(_, path)| path.as_path())
    }
}

/// Compile `input` with a debug sidecar (optionally including `test` blocks via
/// `runnable_view`) or decode it as `.mrb`. `source` supplies the root module's text for a
/// `.mrb` program.
pub fn load_target_with(
    input: &Path,
    libs: &[Lib],
    source: Option<&Path>,
    include_tests: bool,
) -> Result<DebugTarget, Failure> {
    let bytes = std::fs::read(input)
        .map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", input.display())))?;
    let is_bytecode = bytes.starts_with(b"MRBC") || input.extension().is_some_and(|e| e == "mrb");
    if is_bytecode {
        let program = morrow::load_program(&bytes).map_err(|err| {
            Failure::Error(format!("invalid bytecode `{}`: {err}", input.display()))
        })?;
        let program = if include_tests {
            Arc::new(morrow::runnable_view(&program))
        } else {
            program
        };
        let mut root = None;
        let mut sources = None;
        if let Some(path) = source {
            let name = program
                .debug_sources
                .first()
                .cloned()
                .unwrap_or_else(|| String::from("main"));
            let mut set = SourceSet::new();
            set.add(&name, &read_text(path)?)
                .map_err(|err| Failure::Error(err.to_string()))?;
            sources = Some(set);
            root = Some((name, path.to_path_buf()));
        }
        return Ok(DebugTarget {
            program,
            sources,
            sidecar: None,
            root,
        });
    }
    if source.is_some() {
        return Err(Failure::Error(String::from(
            "`--source` applies only to .mrb programs; a .mr program is its own source",
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", input.display())))?;
    let (set, root_name, _) = discover(input, &text, libs)?;
    let options = CompileOptions {
        include_tests,
        ..CompileOptions::default()
    };
    let (program, sources, mut sidecar) =
        morrow::compile_with_debug_sidecar(&set, &root_name, &options)
            .map_err(|err| Failure::Error(err.render(RenderOptions::plain())))?;
    let program = if include_tests {
        let view = morrow::runnable_view(&program);
        sidecar.program_sha256 = morrow::program_sha256(&view);
        Arc::new(view)
    } else {
        program
    };
    Ok(DebugTarget {
        program,
        sources: Some(sources),
        sidecar: Some(sidecar),
        root: Some((root_name, input.to_path_buf())),
    })
}

/// Open a Morrow Replay session over the transcript at `path`; timeline `#0` is the
/// recorded run.
pub fn open_replay(target: &DebugTarget, path: &Path) -> Result<ReplaySession, Failure> {
    let text = read_text(path)?;
    let transcript = Transcript::from_json(&text)
        .map_err(|err| Failure::Error(format!("invalid transcript `{}`: {err}", path.display())))?;
    ReplaySession::open(
        Arc::clone(&target.program),
        &transcript,
        target.sidecar.clone(),
        DebugOptions::default(),
    )
    .map_err(|err| Failure::Error(err.to_string()))
}

/// `morrow replay --debug`.
pub fn replay_debug(args: &ReplayArgs) -> Result<(), Failure> {
    let target = load_target_with(&args.input, &args.libs, args.source.as_deref(), args.tests)?;
    let mut replay = open_replay(&target, &args.transcript)?;
    let color = io::stdout().is_terminal();
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    run_debugger(&mut replay, &target, stdin, stdout, color)
        .map_err(|err| Failure::Error(format!("debugger I/O failed: {err}")))
}

const HELP: &str = "\
Commands (the run is replayed, so every move is exact and reversible):
  step, s              Step into: run to the next source line at any depth
  next, n              Step over: run to the next line in this frame or a caller
  out, finish          Run until the current function returns
  back, b              Step back to the previous line in this frame or a caller
  stepi, si            Execute one instruction
  backi, bi            Undo one instruction
  continue, c          Run forward to the next breakpoint (or the end)
  reverse-continue, rc Run backward to the previous breakpoint (or the start)
  seek <fuel>          Jump to the first point that has used at least <fuel> fuel
  break <line>         Stop at <line> (or <module>:<line>); `break` lists breakpoints
  unbreak <line>       Remove a breakpoint (or <module>:<line>)
  where                Show the current position
  frames, bt           Show the call stack
  locals, l [frame]    Show the locals in scope (innermost frame by default)
  stack [frame]        Show the operand stack
  calls                Show every host call of this timeline (step, reply, provenance)
Morrow Replay (what-if timelines; no live host is ever called):
  fork <call> <json>   Branch this timeline with host call <call> answered by <json>
                       (tagged transcript JSON or @file; `error <message>` fails it)
  provide <json>       Answer the host call this timeline awaits (or `error <message>`)
  timelines, tl        List every timeline with its status and parent
  switch <id>          Make timeline <id> the one you step and inspect
  compare [a] [b]      Compare two finished timelines (default: parent vs this one)
  save-transcript <f>  Write this finished timeline as a v1 transcript
  save-test [f.mr]     Generate a regression test for it (print, or write the program
                       plus the test to <f.mr>)
  help                 Show this help
  quit, q              Leave the debugger
";

/// Split `text` into its first word and the trimmed remainder.
fn first_word(text: &str) -> (&str, &str) {
    let text = text.trim();
    match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (text, ""),
    }
}

/// Drive the debugger from `input` (one command per line) until `quit` or end of input.
#[allow(clippy::too_many_lines)] // one flat command table
pub fn run_debugger<R: BufRead, W: Write>(
    replay: &mut ReplaySession,
    target: &DebugTarget,
    input: R,
    mut out: W,
    color: bool,
) -> io::Result<()> {
    let mut breakpoints: Vec<Breakpoint> = Vec::new();
    let mut active = TimelineId(0);
    let Some(root) = replay.timeline(active) else {
        return writeln!(out, "error: the recorded run is not open");
    };
    writeln!(
        out,
        "morrow debugger: replaying `{}` ({} steps, {} fuel, {} host calls). Type `help` for commands.",
        root.export_name(),
        root.last_step(),
        root.total_fuel(),
        root.host_calls().len()
    )?;
    let mut stop = match root.current() {
        Ok(stop) => Some(stop),
        Err(err) => {
            writeln!(out, "error: {err}")?;
            return Ok(());
        }
    };
    if let Some(stop) = &stop {
        print_stop(&mut out, target, stop, color)?;
    }
    let mut lines = input.lines();
    loop {
        write_prompt(&mut out, replay, active, stop.as_ref())?;
        out.flush()?;
        let Some(line) = lines.next().transpose()? else {
            writeln!(out)?;
            return Ok(());
        };
        let (command, tail) = first_word(&line);
        if command.is_empty() {
            continue;
        }
        let rest: Vec<&str> = tail.split_whitespace().collect();
        let moved = match command {
            "quit" | "q" | "exit" => return Ok(()),
            "help" | "h" | "?" => {
                out.write_all(HELP.as_bytes())?;
                continue;
            }
            "step" | "s" => motion(replay, active, DebugSession::step_in),
            "next" | "n" => motion(replay, active, DebugSession::step_over),
            "out" | "finish" => motion(replay, active, DebugSession::step_out),
            "back" | "b" => motion(replay, active, DebugSession::step_back_line),
            "stepi" | "si" => motion(replay, active, DebugSession::step_forward),
            "backi" | "bi" => motion(replay, active, DebugSession::step_back),
            "continue" | "c" => motion(replay, active, |s| s.continue_to_breakpoint(&breakpoints)),
            "reverse-continue" | "rc" => motion(replay, active, |s| {
                s.reverse_continue_to_breakpoint(&breakpoints)
            }),
            "seek" => {
                let Some(fuel) = rest.first().and_then(|t| t.parse::<u64>().ok()) else {
                    writeln!(out, "error: usage: seek <fuel>")?;
                    continue;
                };
                motion(replay, active, |s| s.seek(fuel))
            }
            "break" | "unbreak" => {
                edit_breakpoints(&mut out, &mut breakpoints, command == "break", &rest)?;
                continue;
            }
            "where" | "w" => {
                match &stop {
                    Some(stop) => print_stop(&mut out, target, stop, color)?,
                    None => writeln!(out, "{}", paused_message(replay, active))?,
                }
                continue;
            }
            "frames" | "bt" | "backtrace" | "locals" | "l" | "stack" => {
                let Some(stop) = &stop else {
                    writeln!(out, "error: {}", paused_message(replay, active))?;
                    continue;
                };
                match command {
                    "locals" | "l" => print_locals(&mut out, stop, frame_arg(&rest))?,
                    "stack" => print_stack(&mut out, stop, frame_arg(&rest))?,
                    _ => print_frames(&mut out, stop)?,
                }
                continue;
            }
            "calls" => {
                out.write_all(render_calls(replay, active).as_bytes())?;
                continue;
            }
            "timelines" | "tl" => {
                out.write_all(render_timelines(replay, Some(active)).as_bytes())?;
                continue;
            }
            "fork" => {
                let (index, answer_text) = first_word(tail);
                let Ok(call_index) = index.trim_start_matches('#').parse::<usize>() else {
                    writeln!(
                        out,
                        "error: usage: fork <call> <json> (or fork <call> error <message>)"
                    )?;
                    continue;
                };
                let forked = parse_reply_text(answer_text).and_then(|answer| {
                    replay
                        .fork(
                            active,
                            format!("call #{call_index} overridden"),
                            ForkPoint::Reply {
                                call_index,
                                reply: answer,
                                host_fuel: None,
                            },
                        )
                        .map_err(|err| err.to_string())
                });
                match forked {
                    Ok((id, status)) => {
                        writeln!(
                            out,
                            "forked timeline {id} from {active}: {}",
                            describe_status(replay, id, &status)
                        )?;
                        active = id;
                        stop = enter(&mut out, replay, target, active, color)?;
                    }
                    Err(message) => writeln!(out, "error: {message}")?,
                }
                continue;
            }
            "provide" => {
                let provided = parse_reply_text(tail).and_then(|reply| {
                    replay
                        .provide(active, reply, 0)
                        .map_err(|err| err.to_string())
                });
                match provided {
                    Ok(status) => {
                        writeln!(
                            out,
                            "timeline {active}: {}",
                            describe_status(replay, active, &status)
                        )?;
                        stop = enter(&mut out, replay, target, active, color)?;
                    }
                    Err(message) => writeln!(out, "error: {message}")?,
                }
                continue;
            }
            "switch" => {
                match rest.first().and_then(|t| parse_timeline(replay, t)) {
                    Some(id) => {
                        active = id;
                        let name = timeline_name(replay, id);
                        writeln!(out, "switched to timeline {id} ({name})")?;
                        stop = enter(&mut out, replay, target, active, color)?;
                    }
                    None => writeln!(out, "error: usage: switch <timeline> (see `timelines`)")?,
                }
                continue;
            }
            "compare" => {
                let ids: Option<Vec<TimelineId>> =
                    rest.iter().map(|t| parse_timeline(replay, t)).collect();
                let pair = match ids.as_deref() {
                    Some([a, b]) => Some((*a, *b)),
                    Some([b]) => Some((active, *b)),
                    Some([]) => {
                        let parent = replay
                            .meta(active)
                            .and_then(|m| m.parent)
                            .unwrap_or(TimelineId(0));
                        Some((parent, active))
                    }
                    _ => None,
                };
                let Some((a, b)) = pair else {
                    writeln!(out, "error: usage: compare [<a>] [<b>] (see `timelines`)")?;
                    continue;
                };
                match replay.compare(a, b) {
                    Ok(diff) => out.write_all(render_diff(replay, &diff).as_bytes())?,
                    Err(err) => writeln!(out, "error: {err}")?,
                }
                continue;
            }
            "save-transcript" => {
                let Some(path) = rest.first() else {
                    writeln!(out, "error: usage: save-transcript <file.json>")?;
                    continue;
                };
                let Some(transcript) = replay.transcript(active) else {
                    writeln!(out, "error: {}", paused_message(replay, active))?;
                    continue;
                };
                match std::fs::write(path, transcript.to_json()) {
                    Ok(()) => writeln!(out, "wrote timeline {active} transcript to {path}")?,
                    Err(err) => writeln!(out, "error: cannot write `{path}`: {err}")?,
                }
                continue;
            }
            "save-test" => {
                let test = match replay.generate_test(active, &TestGenOptions::default()) {
                    Ok(test) => test,
                    Err(err) => {
                        writeln!(out, "error: {err}")?;
                        continue;
                    }
                };
                match rest.first() {
                    Some(path) => match std::fs::write(path, test_file_text(target, &test)) {
                        Ok(()) => writeln!(
                            out,
                            "wrote test {:?} for timeline {active} to {path}",
                            test.test_name
                        )?,
                        Err(err) => writeln!(out, "error: cannot write `{path}`: {err}")?,
                    },
                    None => out.write_all(test.source.as_bytes())?,
                }
                for warning in &test.warnings {
                    writeln!(out, "warning: {warning}")?;
                }
                continue;
            }
            other => {
                writeln!(out, "error: unknown command `{other}` (try `help`)")?;
                continue;
            }
        };
        match moved {
            Ok(next) => {
                print_stop(&mut out, target, &next, color)?;
                stop = Some(next);
            }
            Err(message) => writeln!(out, "error: {message}")?,
        }
    }
}

fn frame_arg(rest: &[&str]) -> usize {
    rest.first().and_then(|t| t.parse().ok()).unwrap_or(0)
}

/// Parse `<line>` or `<module>:<line>`.
fn parse_breakpoint(text: &str) -> Option<Breakpoint> {
    match text.rsplit_once(':') {
        Some((module, line)) => Some(Breakpoint {
            line: line.parse().ok()?,
            source: Some(module.to_owned()),
        }),
        None => Some(Breakpoint::line(text.parse().ok()?)),
    }
}

fn edit_breakpoints<W: Write>(
    out: &mut W,
    breakpoints: &mut Vec<Breakpoint>,
    add: bool,
    rest: &[&str],
) -> io::Result<()> {
    let Some(arg) = rest.first() else {
        if breakpoints.is_empty() {
            return writeln!(out, "no breakpoints");
        }
        for bp in breakpoints.iter() {
            writeln!(out, "breakpoint at {}", describe_breakpoint(bp))?;
        }
        return Ok(());
    };
    let Some(bp) = parse_breakpoint(arg) else {
        return writeln!(
            out,
            "error: expected <line> or <module>:<line>, got `{arg}`"
        );
    };
    if add {
        if !breakpoints.contains(&bp) {
            breakpoints.push(bp.clone());
        }
        writeln!(out, "breakpoint set at {}", describe_breakpoint(&bp))
    } else {
        let before = breakpoints.len();
        breakpoints.retain(|b| *b != bp);
        if breakpoints.len() == before {
            writeln!(out, "no breakpoint at {}", describe_breakpoint(&bp))
        } else {
            writeln!(out, "breakpoint removed at {}", describe_breakpoint(&bp))
        }
    }
}

fn describe_breakpoint(bp: &Breakpoint) -> String {
    bp.source.as_ref().map_or_else(
        || format!("line {}", bp.line),
        |source| format!("{source}:{}", bp.line),
    )
}

/// Print where the run is, with a source excerpt and caret when the source is known.
pub fn print_stop<W: Write>(
    out: &mut W,
    target: &DebugTarget,
    stop: &StopState,
    color: bool,
) -> io::Result<()> {
    let mut header = format!(
        "[{}] step {}/{} · fuel {}/{} · mem {} B",
        stop.reason.as_str(),
        stop.step,
        stop.last_step,
        stop.fuel_used,
        stop.total_fuel,
        stop.mem_live
    );
    if let Some(frame) = stop.frames.first() {
        let _ = write!(header, " · {}", frame.func_name);
        if let (Some(source), Some(line)) = (&frame.source, frame.line) {
            let _ = write!(header, " at {source}:{line}:{}", frame.col.unwrap_or(1));
        }
    }
    writeln!(out, "{header}")?;
    match stop.status {
        VmStatus::Finished => {
            let value = stop
                .return_value
                .as_ref()
                .map_or_else(String::new, HostValue::format_canonical);
            writeln!(out, "returned {value}")?;
        }
        VmStatus::Trapped => {
            let kind = stop.trap_kind.map_or("trap", |k| k.as_str());
            let message = stop.trap_message.as_deref().unwrap_or_default();
            writeln!(out, "trapped: {kind}: {message}")?;
        }
        _ => {}
    }
    let Some(frame) = stop.frames.first() else {
        return Ok(());
    };
    let (Some(source), Some(line)) = (&frame.source, frame.line) else {
        writeln!(out, "  (no source) pc {}: {}", frame.pc, frame.op_text)?;
        return Ok(());
    };
    let Some((line_start, text)) = target.source_line(source, line) else {
        writeln!(out, "  pc {}: {}", frame.pc, frame.op_text)?;
        return Ok(());
    };
    let gutter = line.to_string();
    let pad = " ".repeat(gutter.len());
    writeln!(out, " {gutter} | {text}")?;
    let (caret_at, caret_len) = caret(text, line_start, frame.span);
    let marks = format!("{}{}", " ".repeat(caret_at), "^".repeat(caret_len.max(1)));
    if color {
        writeln!(out, " {pad} | \x1b[1;33m{marks}\x1b[0m")
    } else {
        writeln!(out, " {pad} | {marks}")
    }
}

/// Character column and width of the caret for `span` on a line starting at `line_start`.
fn caret(text: &str, line_start: usize, span: Option<(u32, u32)>) -> (usize, usize) {
    let Some((start, end)) = span else {
        return (0, 1);
    };
    let to_usize = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
    let line_end = line_start.saturating_add(text.len());
    let start = to_usize(start).clamp(line_start, line_end);
    let end = to_usize(end).clamp(start, line_end);
    let rel = |n: usize| n.saturating_sub(line_start);
    let before = text.get(..rel(start)).map_or(0, |s| s.chars().count());
    let width = text
        .get(rel(start)..rel(end))
        .map_or(1, |s| s.chars().count());
    (before, width)
}

fn print_frames<W: Write>(out: &mut W, stop: &StopState) -> io::Result<()> {
    if stop.frames.is_empty() {
        return writeln!(out, "no frames: the run has ended");
    }
    for (i, frame) in stop.frames.iter().enumerate() {
        let location = match (&frame.source, frame.line) {
            (Some(source), Some(line)) => {
                format!("{source}:{line}:{}", frame.col.unwrap_or(1))
            }
            _ => String::from("<no source>"),
        };
        writeln!(
            out,
            "#{i} {} at {location}  [pc {}: {}]",
            frame.func_name, frame.pc, frame.op_text
        )?;
    }
    Ok(())
}

fn print_locals<W: Write>(out: &mut W, stop: &StopState, frame: usize) -> io::Result<()> {
    let Some(frame) = stop.frames.get(frame) else {
        return writeln!(out, "no frame #{frame}");
    };
    if frame.locals.is_empty() {
        return writeln!(out, "no locals in scope");
    }
    for local in &frame.locals {
        writeln!(out, "{} = {}", local.name, local.value.display())?;
    }
    Ok(())
}

fn print_stack<W: Write>(out: &mut W, stop: &StopState, frame: usize) -> io::Result<()> {
    let Some(frame) = stop.frames.get(frame) else {
        return writeln!(out, "no frame #{frame}");
    };
    if frame.stack.is_empty() {
        return writeln!(out, "operand stack is empty");
    }
    for (i, value) in frame.stack.iter().enumerate() {
        writeln!(out, "[{i}] {}", value.display())?;
    }
    Ok(())
}

/// Run `mv` on the active timeline, or explain why it cannot move.
fn motion(
    replay: &mut ReplaySession,
    active: TimelineId,
    mv: impl FnOnce(&mut DebugSession) -> Result<StopState, DebugError>,
) -> Result<StopState, String> {
    if let Some(session) = replay.timeline(active) {
        return mv(session).map_err(|err| err.to_string());
    }
    Err(paused_message(replay, active))
}

fn write_prompt<W: Write>(
    out: &mut W,
    replay: &ReplaySession,
    active: TimelineId,
    stop: Option<&StopState>,
) -> io::Result<()> {
    let timeline = if active.0 == 0 {
        String::new()
    } else {
        format!("{active} ")
    };
    match (stop, replay.status(active)) {
        (_, Some(TimelineStatus::AwaitingReply(pending))) => write!(
            out,
            "(morrow-dbg {timeline}awaiting call #{}) > ",
            pending.call_index
        ),
        (Some(stop), _) => write!(
            out,
            "(morrow-dbg {timeline}@ fuel {}/{}) > ",
            stop.fuel_used, stop.total_fuel
        ),
        (None, _) => write!(out, "(morrow-dbg {timeline}) > "),
    }
}

/// Show timeline `id` after switching to it: its current stop, or the call it awaits.
fn enter<W: Write>(
    out: &mut W,
    replay: &mut ReplaySession,
    target: &DebugTarget,
    id: TimelineId,
    color: bool,
) -> io::Result<Option<StopState>> {
    let Some(session) = replay.timeline(id) else {
        writeln!(out, "{}", paused_message(replay, id))?;
        return Ok(None);
    };
    match session.current() {
        Ok(stop) => {
            print_stop(out, target, &stop, color)?;
            Ok(Some(stop))
        }
        Err(err) => {
            writeln!(out, "error: {err}")?;
            Ok(None)
        }
    }
}

/// `<id>` or `#<id>` naming an existing timeline.
fn parse_timeline(replay: &ReplaySession, text: &str) -> Option<TimelineId> {
    let id = TimelineId(text.trim_start_matches('#').parse().ok()?);
    replay.meta(id).map(|_| id)
}

/// A reply typed in the debugger: tagged JSON, `@<file>`, or `error <message>`.
fn parse_reply_text(text: &str) -> Result<Result<HostValue, String>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err(String::from(
            "missing reply: give tagged JSON such as {\"string\":\"hi\"}, @<file>, or error <message>",
        ));
    }
    let (word, message) = first_word(text);
    if word == "error" {
        let message = message
            .strip_prefix('"')
            .and_then(|m| m.strip_suffix('"'))
            .unwrap_or(message);
        return Ok(Err(message.to_owned()));
    }
    parse_reply_value(text).map(Ok)
}

/// Read a reply value: tagged transcript JSON, or `@<path>` naming a file that holds it.
pub fn parse_reply_value(text: &str) -> Result<HostValue, String> {
    let owned;
    let json = match text.trim().strip_prefix('@') {
        Some(path) => {
            owned = std::fs::read_to_string(path)
                .map_err(|err| format!("cannot read reply file `{path}`: {err}"))?;
            owned.as_str()
        }
        None => text,
    };
    morrow::transcript::read_host_value(json.trim())
        .map_err(|err| format!("invalid reply JSON: {err}"))
}

/// A command-line reply as the session takes it.
pub fn reply_from_arg(arg: &ReplyArg) -> Result<Result<HostValue, String>, String> {
    match arg {
        ReplyArg::Value(text) => parse_reply_value(text).map(Ok),
        ReplyArg::Error(message) => Ok(Err(message.clone())),
    }
}

/// Display name of a timeline: `original` for the recording, else its fork label.
pub fn timeline_name(replay: &ReplaySession, id: TimelineId) -> String {
    match replay.meta(id) {
        Some(meta) if meta.parent.is_none() => String::from("original"),
        Some(meta) => meta.label.clone(),
        None => String::from("?"),
    }
}

/// `complete` or `awaiting_reply`.
pub const fn status_str(status: &TimelineStatus) -> &'static str {
    match status {
        TimelineStatus::Complete => "complete",
        TimelineStatus::AwaitingReply(_) => "awaiting_reply",
    }
}

/// How finished timeline `id` ended (`None` while it awaits a reply).
pub fn outcome_text(replay: &ReplaySession, id: TimelineId) -> Option<String> {
    replay.transcript(id).map(|t| describe_outcome(&t.outcome))
}

/// `returned <value>` or `trapped: <kind>: <message>` for finished timeline `id`.
fn ending_text(replay: &ReplaySession, id: TimelineId) -> String {
    match replay.transcript(id).map(|t| t.outcome) {
        Some(RecordedOutcome::Value(value)) => format!("returned {}", value.format_canonical()),
        Some(RecordedOutcome::Trap { kind, message }) => format!("trapped: {kind}: {message}"),
        None => String::from("not finished"),
    }
}

fn describe_pending(pending: &PendingHostCall) -> String {
    let mut text = format!(
        "host call #{} {}({})",
        pending.call_index,
        pending.extern_name,
        pending.args_display.join(", ")
    );
    if let (Some(source), Some(line)) = (&pending.source, pending.line) {
        let _ = write!(text, " at {source}:{line}:{}", pending.col.unwrap_or(1));
    }
    text
}

fn describe_status(replay: &ReplaySession, id: TimelineId, status: &TimelineStatus) -> String {
    match status {
        TimelineStatus::Complete => format!("complete, {}", ending_text(replay, id)),
        TimelineStatus::AwaitingReply(pending) => format!(
            "awaiting a reply to {}\n  answer it with `provide <json>` (or `provide error <message>`)",
            describe_pending(pending)
        ),
    }
}

fn paused_message(replay: &ReplaySession, id: TimelineId) -> String {
    match replay.status(id) {
        Some(TimelineStatus::AwaitingReply(pending)) => format!(
            "timeline {id} is awaiting a reply to {}; answer it with `provide <json>`",
            describe_pending(pending)
        ),
        _ => format!("timeline {id} has not finished"),
    }
}

fn describe_reply(reply: &Result<HostValue, String>) -> String {
    match reply {
        Ok(value) => value.format_canonical(),
        Err(message) => format!("error {message:?}"),
    }
}

/// Every host call of timeline `id`, unsampled, with its step and reply provenance.
pub fn render_calls(replay: &ReplaySession, id: TimelineId) -> String {
    let mut out = String::new();
    let events = replay.call_events(id).unwrap_or_default();
    let provenance = replay
        .meta(id)
        .map(|m| m.reply_provenance.as_slice())
        .unwrap_or_default();
    let pending = match replay.status(id) {
        Some(TimelineStatus::AwaitingReply(pending)) => Some(pending),
        _ => None,
    };
    if events.is_empty() && pending.is_none() {
        out.push_str("no host calls on this timeline\n");
        return out;
    }
    let _ = writeln!(
        out,
        "timeline {id} ({}): {} host call(s)",
        timeline_name(replay, id),
        events.len()
    );
    for event in events {
        let args: Vec<String> = event.args.iter().map(HostValue::format_canonical).collect();
        let origin = provenance
            .get(event.call_index)
            .map_or("recorded", |p| p.as_str());
        let _ = writeln!(
            out,
            "#{} {}({}) -> {}  (+{} fuel, step {}, {origin})",
            event.call_index,
            event.extern_name,
            args.join(", "),
            describe_reply(&event.reply),
            event.host_fuel,
            event.step
        );
    }
    if let Some(pending) = pending {
        let _ = writeln!(
            out,
            "#{} {}({}) -> ?  (step {}, awaiting reply)",
            pending.call_index,
            pending.extern_name,
            pending.args_display.join(", "),
            pending.step
        );
    }
    out
}

/// One line per timeline; `active` is marked with `*`.
pub fn render_timelines(replay: &ReplaySession, active: Option<TimelineId>) -> String {
    let mut out = String::new();
    for id in replay.timeline_ids() {
        let Some(meta) = replay.meta(id) else {
            continue;
        };
        let marker = if Some(id) == active { '*' } else { ' ' };
        let _ = write!(out, "{marker} {id} {}: ", timeline_name(replay, id));
        if let Some(TimelineStatus::AwaitingReply(pending)) = replay.status(id) {
            let _ = write!(out, "awaiting reply to {}", describe_pending(pending));
        } else {
            let _ = write!(out, "complete, {}", ending_text(replay, id));
            if let Some(session) = replay.timeline_ref(id) {
                let simulated = if meta.simulated_host_fuel {
                    " (simulated)"
                } else {
                    ""
                };
                let _ = write!(
                    out,
                    "; {} steps, {} fuel{simulated}",
                    session.last_step(),
                    session.total_fuel(),
                );
            }
        }
        let calls = replay.call_events(id).map_or(0, <[_]>::len);
        let _ = write!(out, "; {calls} host call(s)");
        if let Some(parent) = meta.parent {
            let _ = write!(out, "; forked from {parent}");
            if let Some(call) = meta.fork_call_index {
                let _ = write!(out, " at call #{call}");
            }
        }
        out.push('\n');
    }
    out
}

fn push_changes(out: &mut String, label: &str, diff: Option<&ValueDiff>) {
    let Some(diff) = diff else {
        return;
    };
    for change in &diff.changes {
        let before = if change.before_display.is_empty() {
            "(none)"
        } else {
            &change.before_display
        };
        let after = if change.after_display.is_empty() {
            "(none)"
        } else {
            &change.after_display
        };
        let _ = writeln!(
            out,
            "        {label} {}: {} {before} -> {after}",
            change.path_string(),
            change.kind.as_str()
        );
    }
    if diff.truncated {
        let _ = writeln!(out, "        {label} ... more changes omitted");
    }
}

fn delta(a: u64, b: u64) -> String {
    match b.cmp(&a) {
        std::cmp::Ordering::Equal => String::from("unchanged"),
        std::cmp::Ordering::Greater => format!("+{}", b.saturating_sub(a)),
        std::cmp::Ordering::Less => format!("-{}", a.saturating_sub(b)),
    }
}

fn opt_step(step: Option<usize>) -> String {
    step.map_or_else(|| String::from("-"), |s| s.to_string())
}

/// Two timelines side by side: divergence, outcome, field-level host-call changes, costs.
pub fn render_diff(replay: &ReplaySession, diff: &TimelineDiff) -> String {
    let mut out = String::new();
    let (a, b) = (diff.timeline_a, diff.timeline_b);
    let _ = writeln!(
        out,
        "compare {a} ({}) vs {b} ({})",
        timeline_name(replay, a),
        timeline_name(replay, b)
    );
    let verdict = if diff.outcome_changed {
        "changed"
    } else {
        "same"
    };
    let _ = writeln!(
        out,
        "  outcome   {} -> {}  ({verdict})",
        diff.outcome_a, diff.outcome_b
    );
    push_changes(&mut out, "outcome", diff.outcome_diff.as_ref());
    match (diff.divergence_step_a, diff.divergence_step_b) {
        (None, None) => out.push_str("  diverges  never: the timelines are identical\n"),
        (step_a, step_b) => {
            let _ = write!(
                out,
                "  diverges  at step {} | {} after {} common step(s)",
                opt_step(step_a),
                opt_step(step_b),
                diff.common_prefix_steps
            );
            if let Some(call) = diff.divergence_call_index {
                let _ = write!(out, ", first at host call #{call}");
            }
            out.push('\n');
        }
    }
    if !diff.call_comparisons.is_empty() {
        out.push_str("  host calls\n");
    }
    for call in &diff.call_comparisons {
        let name = match (&call.extern_a, &call.extern_b) {
            (Some(x), Some(y)) if x != y => format!("{x} | {y}"),
            (Some(x), _) | (None, Some(x)) => x.clone(),
            (None, None) => String::from("?"),
        };
        let _ = writeln!(
            out,
            "    #{} {name}  {}  (step {} | {})",
            call.call_index,
            call.status.as_str(),
            opt_step(call.step_a),
            opt_step(call.step_b)
        );
        push_changes(&mut out, "args", call.arg_diff.as_ref());
        push_changes(&mut out, "reply", call.reply_diff.as_ref());
    }
    let simulated = if diff.fuel_simulated {
        "  (includes simulated host fuel)"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "  fuel      {} -> {} ({}){simulated}",
        diff.fuel_a,
        diff.fuel_b,
        delta(diff.fuel_a, diff.fuel_b)
    );
    let _ = writeln!(
        out,
        "  mem_peak  {} -> {} ({})",
        diff.mem_peak_a,
        diff.mem_peak_b,
        delta(diff.mem_peak_a, diff.mem_peak_b)
    );
    let steps = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
    let _ = writeln!(
        out,
        "  steps     {} -> {} ({})",
        diff.steps_a,
        diff.steps_b,
        delta(steps(diff.steps_a), steps(diff.steps_b))
    );
    out
}

/// The root module's text with `test` appended, so `morrow test` runs it as is; just the
/// test block when the source is unknown.
pub fn test_file_text(target: &DebugTarget, test: &GeneratedTest) -> String {
    let root = target
        .root
        .as_ref()
        .and_then(|(name, _)| target.sources.as_ref()?.get_by_name(name));
    root.map_or_else(
        || test.source.clone(),
        |file| append_test_to_module(&file.text, test),
    )
}

/// Unsampled host calls of timeline `id` as JSON, each with its reply provenance.
pub fn calls_json(replay: &ReplaySession, id: TimelineId) -> Option<String> {
    let events = replay.call_events(id)?;
    let provenance = replay
        .meta(id)
        .map(|m| m.reply_provenance.as_slice())
        .unwrap_or_default();
    let mut w = JsonWriter::new();
    w.push_raw("{\"timeline_id\":");
    w.push_u64(u64::try_from(id.0).unwrap_or(u64::MAX));
    w.push_raw(",\"name\":");
    w.push_str(&timeline_name(replay, id));
    w.push_raw(",\"status\":");
    let status = replay.status(id)?;
    w.push_str(status_str(status));
    w.push_raw(",\"calls\":[");
    for (i, event) in events.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        let json = event.to_json();
        w.push_raw(json.strip_suffix('}').unwrap_or(&json));
        w.push_raw(",\"provenance\":");
        w.push_str(
            provenance
                .get(event.call_index)
                .map_or("recorded", |p| p.as_str()),
        );
        w.push_raw(",\"args_display\":[");
        for (i, arg) in event.args.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(&arg.format_canonical());
        }
        w.push_raw("],\"reply_display\":");
        w.push_str(&describe_reply(&event.reply));
        w.push_char('}');
    }
    w.push_raw("],\"pending\":");
    match status {
        TimelineStatus::AwaitingReply(pending) => w.push_raw(&pending.to_json()),
        TimelineStatus::Complete => w.push_null(),
    }
    w.push_char('}');
    Some(w.into_string())
}

/// Every timeline's lineage and status as a JSON array.
pub fn timelines_json(replay: &ReplaySession) -> String {
    let mut w = JsonWriter::new();
    w.push_char('[');
    for (i, id) in replay.timeline_ids().into_iter().enumerate() {
        let Some(meta) = replay.meta(id) else {
            continue;
        };
        if i > 0 {
            w.push_char(',');
        }
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        w.push_raw("{\"timeline_id\":");
        w.push_u64(count(id.0));
        w.push_raw(",\"name\":");
        w.push_str(&timeline_name(replay, id));
        w.push_raw(",\"parent\":");
        match meta.parent {
            Some(parent) => w.push_u64(count(parent.0)),
            None => w.push_null(),
        }
        w.push_raw(",\"fork_call_index\":");
        match meta.fork_call_index {
            Some(call) => w.push_u64(count(call)),
            None => w.push_null(),
        }
        w.push_raw(",\"simulated_host_fuel\":");
        w.push_bool(meta.simulated_host_fuel);
        w.push_raw(",\"host_calls\":");
        w.push_u64(count(replay.call_events(id).map_or(0, <[_]>::len)));
        let status = replay.status(id);
        w.push_raw(",\"status\":");
        w.push_str(status.map_or("complete", status_str));
        w.push_raw(",\"outcome\":");
        match outcome_text(replay, id) {
            Some(text) => w.push_str(&text),
            None => w.push_null(),
        }
        let session = replay.timeline_ref(id);
        w.push_raw(",\"steps\":");
        match session {
            Some(s) => w.push_u64(count(s.last_step())),
            None => w.push_null(),
        }
        w.push_raw(",\"fuel\":");
        match session {
            Some(s) => w.push_u64(s.total_fuel()),
            None => w.push_null(),
        }
        w.push_raw(",\"pending\":");
        match status {
            Some(TimelineStatus::AwaitingReply(pending)) => w.push_raw(&pending.to_json()),
            _ => w.push_null(),
        }
        w.push_char('}');
    }
    w.push_char(']');
    w.into_string()
}

/// `morrow replay --fork <call> --reply <json> [--provide <json>]...`.
#[allow(clippy::too_many_lines)] // one linear flow: fork, answer, export, then report
pub fn replay_fork(args: &ReplayArgs, fork: &ReplayForkArgs) -> Result<(), Failure> {
    let target = load_target_with(&args.input, &args.libs, None, args.tests)?;
    let mut replay = open_replay(&target, &args.transcript)?;
    let root = TimelineId(0);
    let answer = reply_from_arg(&fork.reply).map_err(Failure::Error)?;
    let overridden = replay
        .call_events(root)
        .and_then(|events| events.get(fork.call_index))
        .map(|event| event.extern_name.clone());
    let (id, mut status) = replay
        .fork(
            root,
            format!("call #{} overridden", fork.call_index),
            ForkPoint::Reply {
                call_index: fork.call_index,
                reply: answer,
                host_fuel: None,
            },
        )
        .map_err(|err| Failure::Error(format!("cannot fork: {err}")))?;
    let mut provided = 0usize;
    let mut replies = fork.provide.iter();
    while let TimelineStatus::AwaitingReply(pending) = &status {
        let Some(arg) = replies.next() else {
            break;
        };
        let call_index = pending.call_index;
        let answer = reply_from_arg(arg).map_err(Failure::Error)?;
        status = replay.provide(id, answer, 0).map_err(|err| {
            Failure::Error(format!("cannot answer host call #{call_index}: {err}"))
        })?;
        provided = provided.saturating_add(1);
    }
    let unused = fork.provide.len().saturating_sub(provided);
    if let TimelineStatus::AwaitingReply(pending) = &status {
        if args.json {
            let mut w = JsonWriter::new();
            w.push_raw("{\"ok\":false,\"timeline\":");
            w.push_u64(u64::try_from(id.0).unwrap_or(u64::MAX));
            w.push_raw(",\"status\":\"awaiting_reply\",\"provided\":");
            w.push_u64(u64::try_from(provided).unwrap_or(u64::MAX));
            w.push_raw(",\"pending\":");
            w.push_raw(&pending.to_json());
            w.push_raw("}\n");
            report::stdout(w.as_str())?;
        } else {
            report::stderr(&format!(
                "error: the fork needs a reply to {}; add `--provide <json>` (or `--provide-error <msg>`)\n",
                describe_pending(pending)
            ));
        }
        return Err(Failure::Reported);
    }
    if let Some(path) = &fork.out {
        let transcript = replay
            .transcript(id)
            .ok_or_else(|| Failure::Error(String::from("the fork has not finished")))?;
        std::fs::write(path, transcript.to_json())
            .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    }
    let test = match &fork.save_test {
        Some(path) => {
            let test = replay
                .generate_test(id, &TestGenOptions::default())
                .map_err(|err| Failure::Error(format!("cannot generate a test: {err}")))?;
            std::fs::write(path, test_file_text(&target, &test)).map_err(|err| {
                Failure::Error(format!("cannot write `{}`: {err}", path.display()))
            })?;
            Some((path, test))
        }
        None => None,
    };
    let diff = if fork.compare {
        Some(
            replay
                .compare(root, id)
                .map_err(|err| Failure::Error(err.to_string()))?,
        )
    } else {
        None
    };
    let outcome = outcome_text(&replay, id).unwrap_or_default();
    let recorded = outcome_text(&replay, root).unwrap_or_default();
    if args.json {
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":true,\"timeline\":");
        w.push_u64(count(id.0));
        w.push_raw(",\"status\":\"complete\",\"fork_call_index\":");
        w.push_u64(count(fork.call_index));
        w.push_raw(",\"provided\":");
        w.push_u64(count(provided));
        w.push_raw(",\"unused_provides\":");
        w.push_u64(count(unused));
        w.push_raw(",\"outcome\":");
        w.push_str(&outcome);
        w.push_raw(",\"recorded_outcome\":");
        w.push_str(&recorded);
        w.push_raw(",\"provenance\":[");
        let provenance = replay
            .meta(id)
            .map(|m| m.reply_provenance.as_slice())
            .unwrap_or_default();
        for (i, p) in provenance.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(p.as_str());
        }
        w.push_raw("],\"transcript\":");
        match &fork.out {
            Some(path) => w.push_str(&path.display().to_string()),
            None => w.push_null(),
        }
        w.push_raw(",\"test\":");
        match &test {
            Some((path, test)) => {
                w.push_raw("{\"name\":");
                w.push_str(&test.test_name);
                w.push_raw(",\"path\":");
                w.push_str(&path.display().to_string());
                w.push_raw(",\"uses_call_ordinals\":");
                w.push_bool(test.uses_call_ordinals);
                w.push_raw(",\"warnings\":[");
                for (i, warning) in test.warnings.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    w.push_str(warning);
                }
                w.push_raw("]}");
            }
            None => w.push_null(),
        }
        w.push_raw(",\"compare\":");
        match &diff {
            Some(diff) => diff.write_json(&mut w),
            None => w.push_null(),
        }
        w.push_raw("}\n");
        return report::stdout(w.as_str());
    }
    let mut summary = format!(
        "fork {id}: host call #{} {} overridden, {provided} repl{} provided\n",
        fork.call_index,
        overridden.as_deref().unwrap_or("?"),
        if provided == 1 { "y" } else { "ies" }
    );
    let _ = writeln!(summary, "  outcome   {outcome}  (recorded: {recorded})");
    if let Some(path) = &fork.out {
        let _ = writeln!(summary, "  wrote fork transcript to {}", path.display());
    }
    if let Some((path, test)) = &test {
        let _ = writeln!(
            summary,
            "  wrote test {:?} to {}",
            test.test_name,
            path.display()
        );
        for warning in &test.warnings {
            let _ = writeln!(summary, "  warning: {warning}");
        }
    }
    if unused > 0 {
        let _ = writeln!(
            summary,
            "  warning: {unused} --provide value(s) were not needed"
        );
    }
    if let Some(diff) = &diff {
        summary.push_str(&render_diff(&replay, diff));
    }
    report::stdout(&summary)
}
