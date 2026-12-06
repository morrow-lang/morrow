use alloc::string::String;

use crate::json::JsonWriter;
use crate::source::SourceSet;
use crate::span::{Span, compute_line_col};

/// Severity of a compiler diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

/// Structured compiler diagnostic with stable code and exact UTF-8 byte span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub code: &'static str,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Error,
            message: message.into(),
            span,
            hint: None,
        }
    }

    pub fn warning(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            severity: Severity::Warning,
            message: message.into(),
            span,
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

/// Serialize a slice of diagnostics to canonical JSON.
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
        w.push_raw(",\"source_id\":");
        w.push_u32(diag.span.source.0);
        if let Some(src) = sources.and_then(|s| s.get_by_id(diag.span.source)) {
            let pos = compute_line_col(&src.text, diag.span.start);
            w.push_raw(",\"module\":");
            w.push_str(&src.name);
            w.push_raw(",\"line\":");
            w.push_u32(pos.line);
            w.push_raw(",\"col\":");
            w.push_u32(pos.col);
        }
        w.push_raw(",\"start\":");
        w.push_u32(diag.span.start);
        w.push_raw(",\"end\":");
        w.push_u32(diag.span.end);
        if let Some(hint) = &diag.hint {
            w.push_raw(",\"hint\":");
            w.push_str(hint);
        }
        w.push_char('}');
    }
    w.push_raw("]}");
    w.into_string()
}
