//! `morrow replay --debug`: an interactive, line-based time-travel debugger over a recorded
//! transcript, plus the program loading shared with `morrow dap`.

use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    Breakpoint, CompileOptions, DebugSession, DebugSidecar, HostValue, Program, RenderOptions,
    SourceSet, StopState, Transcript, VmStatus,
};

use crate::args::{Lib, ReplayArgs};
use crate::commands::{discover, read_text};
use crate::report::Failure;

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

/// Compile `input` (with a debug sidecar) or decode it as `.mrb`. `source` supplies the
/// root module's text for a `.mrb` program.
pub fn load_target(
    input: &Path,
    libs: &[Lib],
    source: Option<&Path>,
) -> Result<DebugTarget, Failure> {
    load_target_with(input, libs, source, false)
}

/// Compile `input` (optionally including `test` blocks via `runnable_view`) or decode it as `.mrb`.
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

/// Open a session over the transcript at `path`.
pub fn open_session(target: &DebugTarget, path: &Path) -> Result<DebugSession, Failure> {
    let text = read_text(path)?;
    let transcript = Transcript::from_json(&text)
        .map_err(|err| Failure::Error(format!("invalid transcript `{}`: {err}", path.display())))?;
    DebugSession::from_transcript(
        Arc::clone(&target.program),
        &transcript,
        target.sidecar.clone(),
    )
    .map_err(|err| Failure::Error(err.to_string()))
}

/// `morrow replay --debug`.
pub fn replay_debug(args: &ReplayArgs) -> Result<(), Failure> {
    let target = load_target_with(&args.input, &args.libs, args.source.as_deref(), args.tests)?;
    let mut session = open_session(&target, &args.transcript)?;
    let color = io::stdout().is_terminal();
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    run_debugger(&mut session, &target, stdin, stdout, color)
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
  calls                Show the host calls answered so far
  help                 Show this help
  quit, q              Leave the debugger
";

/// Drive the debugger from `input` (one command per line) until `quit` or end of input.
pub fn run_debugger<R: BufRead, W: Write>(
    session: &mut DebugSession,
    target: &DebugTarget,
    input: R,
    mut out: W,
    color: bool,
) -> io::Result<()> {
    let mut breakpoints: Vec<Breakpoint> = Vec::new();
    writeln!(
        out,
        "morrow debugger: replaying `{}` ({} steps, {} fuel, {} host calls). Type `help` for commands.",
        session.export_name(),
        session.last_step(),
        session.total_fuel(),
        session.host_calls().len()
    )?;
    let mut stop = match session.current() {
        Ok(stop) => stop,
        Err(err) => {
            writeln!(out, "error: {err}")?;
            return Ok(());
        }
    };
    print_stop(&mut out, target, &stop, color)?;
    let mut lines = input.lines();
    loop {
        write!(
            out,
            "(morrow-dbg @ fuel {}/{}) > ",
            stop.fuel_used, stop.total_fuel
        )?;
        out.flush()?;
        let Some(line) = lines.next().transpose()? else {
            writeln!(out)?;
            return Ok(());
        };
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else {
            continue;
        };
        let rest: Vec<&str> = words.collect();
        let moved = match command {
            "quit" | "q" | "exit" => return Ok(()),
            "help" | "h" | "?" => {
                out.write_all(HELP.as_bytes())?;
                continue;
            }
            "step" | "s" => session.step_in(),
            "next" | "n" => session.step_over(),
            "out" | "finish" => session.step_out(),
            "back" | "b" => session.step_back_line(),
            "stepi" | "si" => session.step_forward(),
            "backi" | "bi" => session.step_back(),
            "continue" | "c" => session.continue_to_breakpoint(&breakpoints),
            "reverse-continue" | "rc" => session.reverse_continue_to_breakpoint(&breakpoints),
            "seek" => {
                let Some(fuel) = rest.first().and_then(|t| t.parse::<u64>().ok()) else {
                    writeln!(out, "error: usage: seek <fuel>")?;
                    continue;
                };
                session.seek(fuel)
            }
            "break" | "unbreak" => {
                edit_breakpoints(&mut out, &mut breakpoints, command == "break", &rest)?;
                continue;
            }
            "where" | "w" => {
                print_stop(&mut out, target, &stop, color)?;
                continue;
            }
            "frames" | "bt" | "backtrace" => {
                print_frames(&mut out, &stop)?;
                continue;
            }
            "locals" | "l" => {
                print_locals(&mut out, &stop, frame_arg(&rest))?;
                continue;
            }
            "stack" => {
                print_stack(&mut out, &stop, frame_arg(&rest))?;
                continue;
            }
            "calls" => {
                print_calls(&mut out, &stop)?;
                continue;
            }
            other => {
                writeln!(out, "error: unknown command `{other}` (try `help`)")?;
                continue;
            }
        };
        match moved {
            Ok(next) => {
                stop = next;
                print_stop(&mut out, target, &stop, color)?;
            }
            Err(err) => writeln!(out, "error: {err}")?,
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

fn print_calls<W: Write>(out: &mut W, stop: &StopState) -> io::Result<()> {
    if stop.call_index == 0 {
        return writeln!(out, "no host calls yet");
    }
    if stop.host_calls_omitted > 0 {
        writeln!(out, "... {} earlier call(s)", stop.host_calls_omitted)?;
    }
    for (i, call) in stop.host_calls_so_far.iter().enumerate() {
        let args: Vec<String> = call.args.iter().map(HostValue::format_canonical).collect();
        let reply = match &call.reply {
            Ok(value) => value.format_canonical(),
            Err(message) => format!("error {message:?}"),
        };
        writeln!(
            out,
            "#{} {}({}) -> {reply}  (+{} fuel)",
            stop.host_calls_omitted.saturating_add(i),
            call.extern_name,
            args.join(", "),
            call.host_fuel
        )?;
    }
    Ok(())
}
