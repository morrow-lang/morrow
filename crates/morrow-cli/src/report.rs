//! Human and JSON rendering of diagnostics, traps, and CLI errors.

use std::fmt::Write as _;
use std::io::{self, IsTerminal as _, Write as _};

use morrow::{Diagnostic, RenderOptions, Severity, SourceSet, Trap};
use morrow_core::json::JsonWriter;

/// Why a command did not succeed.
#[derive(Debug)]
pub enum Failure {
    /// A message not yet shown to the user.
    Error(String),
    /// Output describing the failure was already written.
    Reported,
    /// The script asked to exit with this status (`sys.exit`); nothing more to report.
    Exit(u8),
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

/// Which standard stream a rendering is written to (for color detection).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// ANSI colors only for a terminal, and never when `NO_COLOR` is set.
pub fn render_options(stream: Stream) -> RenderOptions {
    let terminal = match stream {
        Stream::Stdout => io::stdout().is_terminal(),
        Stream::Stderr => io::stderr().is_terminal(),
    };
    RenderOptions {
        color: terminal && std::env::var_os("NO_COLOR").is_none(),
    }
}

/// Print `diags` as JSON (stdout) or rustc-style human text (stderr).
pub fn diagnostics(diags: &[Diagnostic], sources: &SourceSet, json: bool, action: &str) {
    if json {
        let mut text = morrow::diagnostics_to_json(diags, Some(sources));
        text.push('\n');
        // A failure to print is still a failure; the exit code already says so.
        let _ = stdout(&text);
        return;
    }
    stderr(&render_diagnostics_text(
        diags,
        sources,
        action,
        render_options(Stream::Stderr),
    ));
}

/// Every diagnostic in rustc style, followed by a one-line summary.
pub fn render_diagnostics_text(
    diags: &[Diagnostic],
    sources: &SourceSet,
    action: &str,
    opts: RenderOptions,
) -> String {
    let mut text = morrow::render_diagnostics(diags, Some(sources), opts);
    if !diags.is_empty() {
        text.push('\n');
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
    text
}

/// `1 error`, `2 errors`.
pub fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Render a trap with its source line, stack trace, resource stats, and help hint.
pub fn render_trap(trap: &Trap, sources: Option<&SourceSet>, stream: Stream) -> String {
    morrow::render_trap(trap, sources, render_options(stream))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use morrow::{SourceId, Span};

    use super::*;

    #[test]
    fn renders_rustc_style_with_labels_hint_and_summary() {
        let mut sources = SourceSet::new();
        sources
            .add_with_origin(
                "demo",
                "pub fn main() -> Int {\n    let x = 1\n    x = 2\n}\n",
                "src/demo.mr",
            )
            .unwrap();
        let diag = Diagnostic::error(
            "E0210",
            Span::new(SourceId(0), 41, 42),
            "cannot assign to immutable binding `x`",
        )
        .with_label("cannot mutate an immutable binding")
        .with_secondary_label(
            Span::new(SourceId(0), 27, 30),
            "`x` is declared immutable here",
        )
        .with_hint("declare it with `let mut x`");
        let out = render_diagnostics_text(&[diag], &sources, "check", RenderOptions::plain());
        assert_eq!(
            out,
            "error[E0210]: cannot assign to immutable binding `x`\n \
             --> src/demo.mr:3:5\n  \
             |\n\
             3 |     x = 2\n  \
             |     ^ cannot mutate an immutable binding\n\
             2 |     let x = 1\n  \
             |     --- `x` is declared immutable here\n  \
             = help: declare it with `let mut x`\n\
             \n\
             error: could not check `demo` due to 1 error\n"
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
