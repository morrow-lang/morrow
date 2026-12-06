use alloc::vec::Vec;
use morrow_core::{CompileLimits, Diagnostic, SourceId, Span};

use crate::ast::Module;

/// Parse UTF-8 Morrow source text into an AST `Module`.
pub fn parse(
    source: SourceId,
    _text: &str,
    _limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Module {
    diags.push(Diagnostic::error(
        "E0001",
        Span::new(source, 0, 0),
        "parser not yet implemented",
    ));
    Module {
        items: Vec::new(),
        span: Span::new(source, 0, 0),
    }
}
