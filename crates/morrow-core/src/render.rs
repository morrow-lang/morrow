use alloc::string::String;
use core::fmt::Write as _;

use crate::diag::{Diagnostic, Severity};
use crate::source::{SourceFile, SourceSet};
use crate::span::{Span, compute_line_col};
use crate::trap::Trap;

/// Options controlling human-readable diagnostic and trap rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenderOptions {
    pub color: bool,
}

impl RenderOptions {
    pub const fn plain() -> Self {
        Self { color: false }
    }

    pub const fn colored() -> Self {
        Self { color: true }
    }
}

const fn ansi(opts: RenderOptions, code: &'static str) -> &'static str {
    if opts.color { code } else { "" }
}

const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const RED_BOLD: &str = "\x1b[1;31m";
const YELLOW_BOLD: &str = "\x1b[1;33m";
const BLUE_BOLD: &str = "\x1b[1;34m";
const CYAN_BOLD: &str = "\x1b[1;36m";
const GREEN_BOLD: &str = "\x1b[1;32m";

fn display_name(src: &SourceFile) -> &str {
    src.origin.as_deref().unwrap_or(src.name.as_str())
}

fn line_at(text: &str, one_based_line: u32) -> Option<&str> {
    let idx = usize::try_from(one_based_line.checked_sub(1)?).ok()?;
    text.lines().nth(idx)
}

const fn digits(n: u32) -> usize {
    if n == 0 {
        return 1;
    }
    let mut v = n;
    let mut count = 0usize;
    while v > 0 {
        v /= 10;
        count = count.saturating_add(1);
    }
    count
}

fn push_spaces(out: &mut String, count: usize) {
    for _ in 0..count {
        out.push(' ');
    }
}

fn push_repeat(out: &mut String, ch: char, count: usize) {
    for _ in 0..count {
        out.push(ch);
    }
}

struct SnippetStyle<'a> {
    marker: char,
    color_code: &'static str,
    inline_msg: Option<&'a str>,
    gutter_width: usize,
    opts: RenderOptions,
}

fn render_span_snippet(out: &mut String, src: &SourceFile, span: Span, style: &SnippetStyle<'_>) {
    let start_pos = compute_line_col(&src.text, span.start);
    let end_pos = compute_line_col(&src.text, span.end);
    let Some(line_str) = line_at(&src.text, start_pos.line) else {
        return;
    };

    let col_idx = usize::try_from(start_pos.col.saturating_sub(1)).unwrap_or(0);
    let line_chars = line_str.chars().count();
    let caret_len = if start_pos.line == end_pos.line && end_pos.col > start_pos.col {
        usize::try_from(end_pos.col.saturating_sub(start_pos.col))
            .unwrap_or(1)
            .max(1)
    } else {
        line_chars.saturating_sub(col_idx).max(1)
    };
    let caret_len = caret_len.min(line_chars.saturating_sub(col_idx).max(1));

    let num_digits = digits(start_pos.line);
    push_spaces(out, style.gutter_width.saturating_sub(num_digits));
    let _ = writeln!(
        out,
        "{}{}{} {}|{} {}",
        ansi(style.opts, BLUE_BOLD),
        start_pos.line,
        ansi(style.opts, RESET),
        ansi(style.opts, BLUE_BOLD),
        ansi(style.opts, RESET),
        line_str
    );

    push_spaces(out, style.gutter_width);
    let _ = write!(
        out,
        " {}|{} ",
        ansi(style.opts, BLUE_BOLD),
        ansi(style.opts, RESET)
    );
    push_spaces(out, col_idx);
    out.push_str(ansi(style.opts, style.color_code));
    push_repeat(out, style.marker, caret_len);
    if let Some(msg) = style.inline_msg {
        out.push(' ');
        out.push_str(msg);
    }
    out.push_str(ansi(style.opts, RESET));
    out.push('\n');
}

fn render_footer(out: &mut String, diag: &Diagnostic, gutter: usize, opts: RenderOptions) {
    for note in &diag.notes {
        push_spaces(out, gutter);
        let _ = writeln!(
            out,
            " {}={} {}note{}: {}",
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            ansi(opts, BOLD),
            ansi(opts, RESET),
            note
        );
    }

    if let Some(hint) = &diag.hint {
        push_spaces(out, gutter);
        let _ = writeln!(
            out,
            " {}={} {}help{}: {}",
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            ansi(opts, GREEN_BOLD),
            ansi(opts, RESET),
            hint
        );
    }

    for fix in &diag.fixes {
        push_spaces(out, gutter);
        let _ = writeln!(
            out,
            " {}={} {}fix{} ({}): {}",
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            ansi(opts, GREEN_BOLD),
            ansi(opts, RESET),
            fix.applicability.as_str(),
            fix.title
        );
    }
}

/// Render a single compiler diagnostic in multi-span rustc style (`#![no_std]`).
pub fn render_diagnostic(
    diag: &Diagnostic,
    sources: Option<&SourceSet>,
    opts: RenderOptions,
) -> String {
    let mut out = String::new();
    let sev_color = match diag.severity {
        Severity::Error => RED_BOLD,
        Severity::Warning => YELLOW_BOLD,
    };

    let _ = writeln!(
        out,
        "{}{}[{}]{}: {}{}{}",
        ansi(opts, sev_color),
        diag.severity.as_str(),
        diag.code,
        ansi(opts, RESET),
        ansi(opts, BOLD),
        diag.message,
        ansi(opts, RESET)
    );

    let mut max_line = 1u32;
    if let Some(set) = sources {
        if let Some(src) = set.get_by_id(diag.span.source) {
            max_line = max_line.max(compute_line_col(&src.text, diag.span.start).line);
        }
        for lbl in &diag.labels {
            if let Some(src) = set.get_by_id(lbl.span.source) {
                max_line = max_line.max(compute_line_col(&src.text, lbl.span.start).line);
            }
        }
    }
    let gutter = digits(max_line).max(1);

    if let Some(src) = sources.and_then(|s| s.get_by_id(diag.span.source)) {
        let pos = compute_line_col(&src.text, diag.span.start);
        push_spaces(&mut out, gutter);
        let _ = writeln!(
            out,
            "{}-->{} {}:{}:{}",
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            display_name(src),
            pos.line,
            pos.col
        );
        push_spaces(&mut out, gutter);
        let _ = writeln!(out, " {}|{}", ansi(opts, BLUE_BOLD), ansi(opts, RESET));
        let style = SnippetStyle {
            marker: '^',
            color_code: sev_color,
            inline_msg: diag.label.as_deref(),
            gutter_width: gutter,
            opts,
        };
        render_span_snippet(&mut out, src, diag.span, &style);
    }

    for lbl in &diag.labels {
        if let Some(src) = sources.and_then(|s| s.get_by_id(lbl.span.source)) {
            if lbl.span.source != diag.span.source {
                let pos = compute_line_col(&src.text, lbl.span.start);
                push_spaces(&mut out, gutter);
                let _ = writeln!(
                    out,
                    "{}:::{} {}:{}:{}",
                    ansi(opts, BLUE_BOLD),
                    ansi(opts, RESET),
                    display_name(src),
                    pos.line,
                    pos.col
                );
            }
            let style = SnippetStyle {
                marker: '-',
                color_code: CYAN_BOLD,
                inline_msg: Some(lbl.message.as_str()),
                gutter_width: gutter,
                opts,
            };
            render_span_snippet(&mut out, src, lbl.span, &style);
        }
    }

    render_footer(&mut out, diag, gutter, opts);
    out
}

/// Render every diagnostic in order, separated by blank lines.
pub fn render_diagnostics(
    diags: &[Diagnostic],
    sources: Option<&SourceSet>,
    opts: RenderOptions,
) -> String {
    let mut out = String::new();
    for (idx, diag) in diags.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&render_diagnostic(diag, sources, opts));
    }
    out
}

/// Render a runtime trap with source snippet (when available), stack trace, limits, and help.
pub fn render_trap(trap: &Trap, sources: Option<&SourceSet>, opts: RenderOptions) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{}trap [{}]{}: {}{}{}",
        ansi(opts, RED_BOLD),
        trap.kind,
        ansi(opts, RESET),
        ansi(opts, BOLD),
        trap.message,
        ansi(opts, RESET)
    );

    if let Some(top) = trap.frames.first()
        && let Some(mod_name) = top.module.as_deref()
        && top.line > 0
        && let Some(src) = sources.and_then(|s| s.get_by_name(mod_name))
        && let Some(line_str) = line_at(&src.text, top.line)
    {
        let gutter = digits(top.line).max(1);
        push_spaces(&mut out, gutter);
        let _ = writeln!(
            out,
            "{}-->{} {}:{}:{}",
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            display_name(src),
            top.line,
            top.col
        );
        push_spaces(&mut out, gutter);
        let _ = writeln!(out, " {}|{}", ansi(opts, BLUE_BOLD), ansi(opts, RESET));
        let _ = writeln!(
            out,
            "{}{}{} {}|{} {}",
            ansi(opts, BLUE_BOLD),
            top.line,
            ansi(opts, RESET),
            ansi(opts, BLUE_BOLD),
            ansi(opts, RESET),
            line_str
        );
        let col_idx = usize::try_from(top.col.saturating_sub(1)).unwrap_or(0);
        push_spaces(&mut out, gutter);
        let _ = write!(out, " {}|{} ", ansi(opts, BLUE_BOLD), ansi(opts, RESET));
        push_spaces(&mut out, col_idx);
        let _ = writeln!(out, "{}^{}", ansi(opts, RED_BOLD), ansi(opts, RESET));
    }

    for frame in &trap.frames {
        match (&frame.module, frame.line) {
            (Some(module), line) if line > 0 => {
                let _ = writeln!(
                    out,
                    "  at {} ({}:{}:{})",
                    frame.func_name, module, line, frame.col
                );
            }
            _ => {
                let _ = writeln!(out, "  at {} (pc {})", frame.func_name, frame.pc);
            }
        }
    }
    if trap.omitted_frames > 0 {
        let _ = writeln!(out, "  ... ({} omitted frames)", trap.omitted_frames);
    }

    let _ = writeln!(
        out,
        "  {}={} {}stats{}: fuel_used={}, mem_peak={} bytes",
        ansi(opts, BLUE_BOLD),
        ansi(opts, RESET),
        ansi(opts, BOLD),
        ansi(opts, RESET),
        trap.stats.fuel_used,
        trap.stats.mem_peak
    );
    let _ = writeln!(
        out,
        "  {}={} {}help{}: {}",
        ansi(opts, BLUE_BOLD),
        ansi(opts, RESET),
        ansi(opts, GREEN_BOLD),
        ansi(opts, RESET),
        trap.kind.help()
    );
    out
}
