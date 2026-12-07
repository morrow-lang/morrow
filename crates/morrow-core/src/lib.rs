#![no_std]

extern crate alloc;

pub mod costs;
pub mod diag;
pub mod json;
pub mod limits;
pub mod sha256;
pub mod source;
pub mod span;
pub mod trap;
pub mod types;
pub mod value;

pub use diag::{Diagnostic, Severity, diagnostics_to_json};
pub use limits::{CompileLimits, Limits, RunStats};
pub use source::{SourceError, SourceFile, SourceSet};
pub use span::{LineCol, SourceId, Span, compute_line_col};
pub use trap::{Trap, TrapFrame, TrapKind};
pub use types::{
    ExternSig, FieldDef, FnSig, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, TypeDef, TypeId,
    TypeRef, TypeTable, USER_TYPE_START, VariantDef,
};
pub use value::{HostError, HostValue, MapKey, canonicalize_float, format_float_canonical};
