//! Optional local-variable, provenance, and branch debug sidecar.
//!
//! A [`DebugSidecar`] names the local slots of each function together with the source byte
//! range in which each name is in scope, plus optional provenance tables (record construction
//! sites with omitted defaults, declared record field defaults, and source-level branch sites).
//! It travels next to a [`Program`](crate::Program), never inside the `MRBC` image, so
//! production bytecode and its digest stay unchanged.

use alloc::string::String;
use alloc::vec::Vec;

use morrow_core::{HostValue, TypeId};

/// One named local slot and the source byte range where the name is in scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSymbol {
    pub slot: u16,
    pub name: String,
    /// First source byte (inclusive) of the function's module at which the binding is live.
    pub scope_start: u32,
    /// Source byte (exclusive) at which the binding goes out of scope.
    pub scope_end: u32,
}

impl LocalSymbol {
    /// Whether the binding is in scope at source byte `offset`.
    pub const fn in_scope(&self, offset: u32) -> bool {
        self.scope_start <= offset && offset < self.scope_end
    }
}

/// Source provenance for one emitted `MakeRecord` instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstructionSite {
    pub func_idx: u32,
    pub pc: u32,
    pub type_id: TypeId,
    /// Field indices (in declaration order) that were omitted at this constructor and filled
    /// from the record declaration's default expression.
    pub defaulted_fields: Vec<u32>,
    /// Source file index in `Program::debug_sources`.
    pub source_idx: u16,
    /// Source byte span `(start, end)` of the record construction expression.
    pub span: (u32, u32),
}

/// Declared default value and declaration location for one record field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDefaultInfo {
    pub type_id: TypeId,
    pub field_idx: u32,
    /// Source file index in `Program::debug_sources` of the record declaration.
    pub source_idx: u16,
    /// Source byte span `(start, end)` of the field's default expression.
    pub span: (u32, u32),
    /// Constant default value when statically evaluable without the VM.
    pub default_value: Option<HostValue>,
}

/// Kind of source-level conditional branch recorded in [`DebugSidecar::branches`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BranchKind {
    If,
    MatchArm,
    While,
    ShortCircuitAnd,
    ShortCircuitOr,
    Synthetic,
}

impl BranchKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::If => "if",
            Self::MatchArm => "match_arm",
            Self::While => "while",
            Self::ShortCircuitAnd => "and",
            Self::ShortCircuitOr => "or",
            Self::Synthetic => "synthetic",
        }
    }

    pub const fn is_source_branch(self) -> bool {
        !matches!(self, Self::Synthetic)
    }
}

/// One conditional jump instruction mapped back to its source branch construct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchSite {
    pub func_idx: u32,
    pub pc: u32,
    pub kind: BranchKind,
    /// Source file index in `Program::debug_sources`.
    pub source_idx: u16,
    /// Source byte span `(start, end)` of the branch condition or arm.
    pub span: (u32, u32),
}

/// Local-name, provenance, and branch tables for one compiled program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugSidecar {
    /// Lowercase hex SHA-256 of the encoded `MRBC` image these tables describe.
    pub program_sha256: String,
    /// Named locals per function, indexed by function index.
    pub funcs: Vec<Vec<LocalSymbol>>,
    /// Record construction sites (especially those with omitted defaulted fields).
    pub constructions: Vec<ConstructionSite>,
    /// Declared record field defaults and their source spans.
    pub defaults: Vec<FieldDefaultInfo>,
    /// Conditional branch sites mapped to source locations.
    pub branches: Vec<BranchSite>,
}

impl DebugSidecar {
    /// Named locals of function `func_idx` (empty when unknown).
    pub fn locals(&self, func_idx: u32) -> &[LocalSymbol] {
        usize::try_from(func_idx)
            .ok()
            .and_then(|i| self.funcs.get(i))
            .map_or(&[], Vec::as_slice)
    }

    /// Name of `slot` in function `func_idx` at source byte `offset`.
    ///
    /// With `offset = None` (no source location), any binding of the slot matches. Slots are
    /// never reused for two names, so at most one binding can match.
    pub fn name_at(&self, func_idx: u32, slot: u16, offset: Option<u32>) -> Option<&str> {
        self.locals(func_idx)
            .iter()
            .find(|l| l.slot == slot && offset.is_none_or(|o| l.in_scope(o)))
            .map(|l| l.name.as_str())
    }

    /// Whether `slot` of `func_idx` has any name at all (named slots that are out of scope
    /// are hidden by debuggers; unnamed slots are compiler temporaries).
    pub fn is_named(&self, func_idx: u32, slot: u16) -> bool {
        self.locals(func_idx).iter().any(|l| l.slot == slot)
    }

    /// Look up the [`ConstructionSite`] emitted at `(func_idx, pc)`.
    pub fn construction_at(&self, func_idx: u32, pc: u32) -> Option<&ConstructionSite> {
        self.constructions
            .iter()
            .find(|c| c.func_idx == func_idx && c.pc == pc)
    }

    /// Look up declared default info for `(type_id, field_idx)`.
    pub fn field_default(&self, type_id: TypeId, field_idx: u32) -> Option<&FieldDefaultInfo> {
        self.defaults
            .iter()
            .find(|d| d.type_id == type_id && d.field_idx == field_idx)
    }

    /// Look up the [`BranchSite`] at `(func_idx, pc)`.
    pub fn branch_at(&self, func_idx: u32, pc: u32) -> Option<&BranchSite> {
        self.branches
            .iter()
            .find(|b| b.func_idx == func_idx && b.pc == pc)
    }
}
