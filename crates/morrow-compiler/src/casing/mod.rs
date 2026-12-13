//! Unicode casing for the frozen v1.x VM. Each direction is one self-contained
//! private Morrow function. Normal reachability pruning removes unused tables.

use alloc::{format, vec::Vec};
use morrow_core::{CompileLimits, SourceId, TypeRef};

use crate::{HirProgram, check::check_parsed_modules, hir::HirFn};

pub const SOURCE: SourceId = SourceId(u32::MAX);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Lower,
    Upper,
    Toggle,
}

impl Case {
    pub fn check(self) -> Option<HirFn> {
        let text = match self {
            Self::Lower => concat!(include_str!("lower.mr"), include_str!("lower.tables.mr")),
            Self::Toggle => concat!(include_str!("toggle.mr"), include_str!("toggle.tables.mr")),
            Self::Upper => concat!(include_str!("upper.mr"), include_str!("upper.tables.mr")),
        };
        // Isolate names from guest imports, declarations and compiler limits.
        let limits = CompileLimits::default();
        let mut diagnostics = Vec::new();
        let module = morrow_syntax::parse(SOURCE, text, &limits, &mut diagnostics);
        let HirProgram { mut funcs, .. } = check_parsed_modules(
            &[(SOURCE, "case", &module)],
            "case",
            &limits,
            &mut diagnostics,
        )?;
        let mut helper = funcs.pop()?;
        // Only a private leaf function can move into another program without
        // remapping function indices or resolving any imports.
        let (calls, externs) = crate::hir::direct_calls(&helper);
        if !funcs.is_empty()
            || helper.is_export
            || !calls.is_empty()
            || !externs.is_empty()
            || helper.sig.params != [TypeRef::String]
            || helper.sig.ret != TypeRef::String
        {
            return None;
        }
        helper.name = format!("<String.{}>", helper.name);
        Some(helper)
    }
}
