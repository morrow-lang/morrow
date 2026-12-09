//! Optional local-variable debug sidecar.
//!
//! A [`DebugSidecar`] names the local slots of each function together with the source byte
//! range in which each name is in scope. It travels next to a [`Program`](crate::Program),
//! never inside the `MRBC` image, so production bytecode and its digest stay unchanged.

use alloc::string::String;
use alloc::vec::Vec;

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

/// Local-name tables for every function of one compiled program.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugSidecar {
    /// Lowercase hex SHA-256 of the encoded `MRBC` image these tables describe.
    pub program_sha256: String,
    /// Named locals per function, indexed by function index.
    pub funcs: Vec<Vec<LocalSymbol>>,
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
}
