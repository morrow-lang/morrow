use alloc::string::String;
use alloc::vec::Vec;

use crate::json::JsonWriter;
use crate::render::{RenderOptions, render_diagnostic};
use crate::source::SourceSet;
use crate::span::{Span, compute_line_col};

/// Severity of a compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
        }
    }
}

/// Secondary span attached to a diagnostic to explain cause/effect relationships.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagLabel {
    pub span: Span,
    pub message: String,
}

impl DiagLabel {
    pub fn new(span: Span, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
        }
    }
}

/// Confidence level for a structured source fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applicability {
    /// Safe to apply automatically without human review.
    MachineApplicable,
    /// Likely right (for example a fuzzy typo rename), should be confirmed.
    MaybeIncorrect,
    /// Contains placeholders the author needs to fill in (for example missing match arms).
    HasPlaceholders,
}

impl Applicability {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MachineApplicable => "machine_applicable",
            Self::MaybeIncorrect => "maybe_incorrect",
            Self::HasPlaceholders => "has_placeholders",
        }
    }
}

/// Half-open UTF-8 byte edit against the diagnosed snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub span: Span,
    pub new_text: String,
}

impl TextEdit {
    pub fn new(span: Span, new_text: impl Into<String>) -> Self {
        Self {
            span,
            new_text: new_text.into(),
        }
    }
}

/// Atomic set of non-overlapping text edits that resolve or mitigate a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub title: String,
    pub applicability: Applicability,
    pub edits: Vec<TextEdit>,
}

impl Fix {
    pub fn new(
        title: impl Into<String>,
        applicability: Applicability,
        edits: Vec<TextEdit>,
    ) -> Self {
        Self {
            title: title.into(),
            applicability,
            edits,
        }
    }

    pub fn single(
        title: impl Into<String>,
        applicability: Applicability,
        span: Span,
        new_text: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            applicability,
            edits: alloc::vec![TextEdit::new(span, new_text)],
        }
    }
}

/// Structured compiler diagnostic with stable code, spans, notes, and actionable fixes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub label: Option<String>,
    pub labels: Vec<DiagLabel>,
    pub notes: Vec<String>,
    pub hint: Option<String>,
    pub fixes: Vec<Fix>,
}

impl Diagnostic {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            label: None,
            labels: Vec::new(),
            notes: Vec::new(),
            hint: None,
            fixes: Vec::new(),
        }
    }

    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Warning,
            message: message.into(),
            span,
            label: None,
            labels: Vec::new(),
            notes: Vec::new(),
            hint: None,
            fixes: Vec::new(),
        }
    }

    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn with_secondary_label(mut self, span: Span, message: impl Into<String>) -> Self {
        if self.labels.len() < 12 {
            self.labels.push(DiagLabel::new(span, message));
        }
        self
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        if self.notes.len() < 4 {
            self.notes.push(note.into());
        }
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_fix(mut self, fix: Fix) -> Self {
        if self.fixes.len() < 4 {
            self.fixes.push(fix);
        }
        self
    }
}

/// Deterministically sort diagnostics by source, start offset, code, and message.
pub fn sort_diagnostics(diags: &mut [Diagnostic]) {
    diags.sort_by(|a, b| {
        (
            a.span.source.0,
            a.span.start,
            a.span.end,
            a.code,
            &a.message,
        )
            .cmp(&(
                b.span.source.0,
                b.span.start,
                b.span.end,
                b.code,
                &b.message,
            ))
    });
}

fn push_span_fields(w: &mut JsonWriter, span: Span, sources: Option<&SourceSet>) {
    w.push_raw("\"source_id\":");
    w.push_u32(span.source.0);
    if let Some(src) = sources.and_then(|s| s.get_by_id(span.source)) {
        let start_pos = compute_line_col(&src.text, span.start);
        let end_pos = compute_line_col(&src.text, span.end);
        w.push_raw(",\"module\":");
        w.push_str(&src.name);
        if let Some(origin) = &src.origin {
            w.push_raw(",\"path\":");
            w.push_str(origin);
        }
        w.push_raw(",\"line\":");
        w.push_u32(start_pos.line);
        w.push_raw(",\"col\":");
        w.push_u32(start_pos.col);
        w.push_raw(",\"end_line\":");
        w.push_u32(end_pos.line);
        w.push_raw(",\"end_col\":");
        w.push_u32(end_pos.col);
    }
    w.push_raw(",\"start\":");
    w.push_u32(span.start);
    w.push_raw(",\"end\":");
    w.push_u32(span.end);
}

/// Serialize a slice of diagnostics to canonical JSON (schema version 1).
pub fn diagnostics_to_json(diags: &[Diagnostic], sources: Option<&SourceSet>) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"ok\":");
    let has_error = diags.iter().any(|d| d.severity == Severity::Error);
    w.push_bool(!has_error);
    w.push_raw(",\"diagnostics\":[");
    for (idx, diag) in diags.iter().enumerate() {
        if idx > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"code\":");
        w.push_str(diag.code);
        w.push_raw(",\"severity\":");
        w.push_str(diag.severity.as_str());
        w.push_raw(",\"message\":");
        w.push_str(&diag.message);
        w.push_char(',');
        push_span_fields(&mut w, diag.span, sources);
        if let Some(label) = &diag.label {
            w.push_raw(",\"label\":");
            w.push_str(label);
        }
        if !diag.labels.is_empty() {
            w.push_raw(",\"labels\":[");
            for (l_idx, lbl) in diag.labels.iter().enumerate() {
                if l_idx > 0 {
                    w.push_char(',');
                }
                w.push_char('{');
                push_span_fields(&mut w, lbl.span, sources);
                w.push_raw(",\"message\":");
                w.push_str(&lbl.message);
                w.push_char('}');
            }
            w.push_char(']');
        }
        if !diag.notes.is_empty() {
            w.push_raw(",\"notes\":[");
            for (n_idx, note) in diag.notes.iter().enumerate() {
                if n_idx > 0 {
                    w.push_char(',');
                }
                w.push_str(note);
            }
            w.push_char(']');
        }
        if let Some(hint) = &diag.hint {
            w.push_raw(",\"hint\":");
            w.push_str(hint);
        }
        if !diag.fixes.is_empty() {
            w.push_raw(",\"fixes\":[");
            for (f_idx, fix) in diag.fixes.iter().enumerate() {
                if f_idx > 0 {
                    w.push_char(',');
                }
                w.push_raw("{\"title\":");
                w.push_str(&fix.title);
                w.push_raw(",\"applicability\":");
                w.push_str(fix.applicability.as_str());
                w.push_raw(",\"edits\":[");
                for (e_idx, edit) in fix.edits.iter().enumerate() {
                    if e_idx > 0 {
                        w.push_char(',');
                    }
                    w.push_char('{');
                    push_span_fields(&mut w, edit.span, sources);
                    w.push_raw(",\"new_text\":");
                    w.push_str(&edit.new_text);
                    w.push_char('}');
                }
                w.push_raw("]}");
            }
            w.push_char(']');
        }
        let rendered = render_diagnostic(diag, sources, RenderOptions::plain());
        w.push_raw(",\"rendered\":");
        w.push_str(&rendered);
        w.push_char('}');
    }
    w.push_raw("],\"schema_version\":1}");
    w.into_string()
}
