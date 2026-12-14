#![no_std]

extern crate alloc;

pub mod costs;
pub mod diag;
pub mod json;
pub mod limits;
pub mod render;
pub mod sha256;
pub mod source;
pub mod span;
pub mod suggest;
pub mod trap;
pub mod type_graph;
pub mod types;
pub mod value;

pub use diag::{
    Applicability, DiagLabel, Diagnostic, Fix, Severity, TextEdit, diagnostics_to_json,
    sort_diagnostics,
};
pub use limits::{CompileLimits, Limits, RunStats};
pub use render::{RenderOptions, render_diagnostic, render_diagnostics, render_trap};
pub use source::{SourceError, SourceFile, SourceSet, is_reserved_std_module};
pub use span::{LineCol, SourceId, Span, compute_line_col};
pub use suggest::{closest, damerau_levenshtein, unique_closest};
pub use trap::{Trap, TrapFrame, TrapKind};
pub use type_graph::TypeGraph;
pub use types::{
    ExternSig, FieldDef, FnSig, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, TypeDef, TypeId,
    TypeRef, TypeTable, USER_TYPE_START, VariantDef,
};
pub use value::{HostError, HostValue, MapKey, canonicalize_float, format_float_canonical};
