use alloc::string::String;
use alloc::vec::Vec;
use morrow_core::{CompileLimits, Diagnostic, SourceId, Span};

/// Canonically format Morrow source text (4-space indent, idempotent).
pub fn format_source(
    source: SourceId,
    _text: &str,
    _limits: &CompileLimits,
) -> Result<String, Vec<Diagnostic>> {
    Err(alloc::vec![Diagnostic::error(
        "E0001",
        Span::new(source, 0, 0),
        "formatter not yet implemented",
    )])
}
