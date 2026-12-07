//! Human and JSON rendering of diagnostics, traps, and CLI errors.

use std::fmt::Write as _;
use std::io::{self, Write as _};

use morrow::{Diagnostic, Severity, SourceSet, Trap};
use morrow_core::compute_line_col;
use morrow_core::json::JsonWriter;

/// Why a command did not succeed.
#[derive(Debug)]
pub enum Failure {
    /// A message not yet shown to the user.
    Error(String),
    /// Output describing the failure was already written.
    Reported,
}

/// Write `text` to stdout. A closed pipe (e.g. `| head`) is not an error.
pub fn stdout(text: &str) -> Result<(), Failure> {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(Failure::Error(format!("cannot write to stdout: {err}"))),
    }
}

/// Write `text` to stderr, ignoring failures (there is nowhere left to report them).
pub fn stderr(text: &str) {
    let mut err = io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

/// Encode `value` as a JSON string literal.
pub fn json_str(value: &str) -> String {
    let mut w = JsonWriter::new();
    w.push_str(value);
    w.into_string()
}

/// `{"ok":false,"error":"..."}` for failures outside the compiler and VM.
pub fn error_json(message: &str) -> String {
    format!("{{\"ok\":false,\"error\":{}}}\n", json_str(message))
}

/// Trap JSON with a leading `"ok":false` so every `--json` result has an `ok` key.
pub fn trap_json(trap: &Trap) -> String {
    let body = trap.to_json();
    let rest = body.strip_prefix('{').unwrap_or(&body);
    format!("{{\"ok\":false,{rest}\n")
}

/// Print `diags` as JSON (stdout) or human text (stderr).
pub fn diagnostics(diags: &[Diagnostic], sources: &SourceSet, json: bool, action: &str) {
    if json {
        let mut text = morrow::diagnostics_to_json(diags, Some(sources));
        text.push('\n');
        // A failure to print is still a failure; the exit code already says so.
        let _ = stdout(&text);
        return;
    }
    let mut text = String::new();
    for diag in diags {
        render_diagnostic(&mut text, diag, sources);
    }
    let errors = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diags.len().saturating_sub(errors);
    let root = sources.files().first().map_or("main", |f| f.name.as_str());
    let _ = write!(
        text,
        "error: could not {action} `{root}` due to {}",
        plural(errors, "error")
    );
    if warnings > 0 {
        let _ = write!(text, "; {} emitted", plural(warnings, "warning"));
    }
    text.push('\n');
    stderr(&text);
}

/// `1 error`, `2 errors`.
pub fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Render one diagnostic as `error[CODE] module:line:col: message` plus a source excerpt.
pub fn render_diagnostic(out: &mut String, diag: &Diagnostic, sources: &SourceSet) {
    let severity = diag.severity.as_str();
    let Some(src) = sources.get_by_id(diag.span.source) else {
        let _ = writeln!(out, "{severity}[{}]: {}", diag.code, diag.message);
        render_hint(out, diag);
        return;
    };
    let pos = compute_line_col(&src.text, diag.span.start);
    let _ = writeln!(
        out,
        "{severity}[{}] {}:{}:{}: {}",
        diag.code, src.name, pos.line, pos.col, diag.message
    );
    let line_idx = usize::try_from(pos.line.saturating_sub(1)).unwrap_or(usize::MAX);
    if let Some(line) = src.text.lines().nth(line_idx) {
        let number = pos.line.to_string();
        let gutter = " ".repeat(number.len());
        let col_idx = usize::try_from(pos.col.saturating_sub(1)).unwrap_or(usize::MAX);
        // Keep tabs so the caret lines up with the excerpt.
        let pad: String = line
            .chars()
            .take(col_idx)
            .map(|c| if c == '\t' { '\t' } else { ' ' })
            .collect();
        let span_len = span_chars(&src.text, diag.span.start, diag.span.end);
        let remaining = line.chars().count().saturating_sub(col_idx);
        let carets = "^".repeat(span_len.min(remaining).max(1));
        let _ = writeln!(out, "  {number} | {line}");
        let _ = writeln!(out, "  {gutter} | {pad}{carets}");
    }
    render_hint(out, diag);
}

fn render_hint(out: &mut String, diag: &Diagnostic) {
    if let Some(hint) = &diag.hint {
        let _ = writeln!(out, "  hint: {hint}");
    }
}

fn span_chars(text: &str, start: u32, end: u32) -> usize {
    let (Ok(start), Ok(end)) = (usize::try_from(start), usize::try_from(end)) else {
        return 1;
    };
    text.get(start..end).map_or(1, |s| s.chars().count())
}

/// Render a trap with its stack trace for stderr.
pub fn render_trap(trap: &Trap) -> String {
    let mut out = format!("{trap}\n");
    for frame in &trap.frames {
        match &frame.module {
            Some(module) => {
                let _ = writeln!(
                    out,
                    "  at {} ({module}:{}:{})",
                    frame.func_name, frame.line, frame.col
                );
            }
            None => {
                let _ = writeln!(out, "  at {} (pc {})", frame.func_name, frame.pc);
            }
        }
    }
    if trap.omitted_frames > 0 {
        let _ = writeln!(out, "  ... {} more frames", trap.omitted_frames);
    }
    let _ = writeln!(
        out,
        "  fuel_used={} mem_peak={}",
        trap.stats.fuel_used, trap.stats.mem_peak
    );
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use morrow::{SourceId, Span};

    use super::*;

    #[test]
    fn renders_excerpt_with_carets_and_hint() {
        let mut sources = SourceSet::new();
        sources
            .add("demo", "pub fn main() -> Int {\n\tfoo + 1\n}\n")
            .unwrap();
        let diag = Diagnostic::error(
            "E0301",
            Span::new(SourceId(0), 24, 27),
            "unknown name `foo`",
        )
        .with_hint("declare it with `let`");
        let mut out = String::new();
        render_diagnostic(&mut out, &diag, &sources);
        assert_eq!(
            out,
            "error[E0301] demo:2:2: unknown name `foo`\n  2 | \tfoo + 1\n    | \t^^^\n  hint: declare it with `let`\n"
        );
    }

    #[test]
    fn trap_json_has_ok_false() {
        let trap = Trap {
            kind: morrow::TrapKind::OutOfFuel,
            message: String::from("out of fuel"),
            frames: Vec::new(),
            omitted_frames: 0,
            stats: morrow::RunStats::default(),
        };
        assert!(trap_json(&trap).starts_with("{\"ok\":false,\"trap\":\"OutOfFuel\""));
    }
}
