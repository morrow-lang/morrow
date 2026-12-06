use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use morrow_core::{ExternSig, FnSig, TypeDef, TypeId, TypeTable};

use crate::opcode::{Op, encode_inst};

/// Constant pool entry inside a compiled `Program`.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstValue {
    Int(i64),
    Float(f64),
    /// Index into `Program::strings`.
    String(u32),
}

/// Compiled function metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncDesc {
    pub name: String,
    pub is_export: bool,
    pub sig: FnSig,
    pub local_count: u32,
    pub max_stack: u32,
    pub code_start: u32,
    pub code_len: u32,
}

/// Optional debug location entry mapping `(func_idx, pc)` to source line/col.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DebugEntry {
    pub func_idx: u32,
    pub pc: u32,
    pub source_id: u32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub line: u32,
    pub col: u32,
}

/// Bytecode decode / validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodeError {
    pub message: String,
}

impl DecodeError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Immutable compiled and verified Morrow bytecode program.
#[derive(Debug, Clone)]
pub struct Program {
    pub strings: Vec<String>,
    pub consts: Vec<ConstValue>,
    pub types: TypeTable,
    pub externs: Vec<ExternSig>,
    pub funcs: Vec<FuncDesc>,
    pub code: Vec<u32>,
    pub debug_sources: Vec<String>,
    pub debug_entries: Vec<DebugEntry>,
}

impl Program {
    /// Approximate logical footprint of the loaded immutable program.
    pub fn logical_size(&self) -> u64 {
        let str_bytes: u64 = self.strings.iter().fold(0u64, |acc, s| {
            acc.saturating_add(u64::try_from(s.len()).unwrap_or(u64::MAX))
        });
        let const_bytes = u64::try_from(self.consts.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(16);
        let code_bytes = u64::try_from(self.code.len())
            .unwrap_or(u64::MAX)
            .saturating_mul(4);
        str_bytes
            .saturating_add(const_bytes)
            .saturating_add(code_bytes)
    }

    /// Look up an exported function index and descriptor by name.
    pub fn find_export(&self, name: &str) -> Option<(u32, &FuncDesc)> {
        for (i, func) in self.funcs.iter().enumerate() {
            if func.is_export && func.name == name {
                let idx = u32::try_from(i).ok()?;
                return Some((idx, func));
            }
        }
        None
    }

    /// Look up source location for `(func_idx, pc)` using the latest entry at or before `pc`.
    pub fn lookup_debug(&self, func_idx: u32, pc: u32) -> Option<(Option<&str>, u32, u32)> {
        let mut best: Option<&DebugEntry> = None;
        for entry in &self.debug_entries {
            if entry.func_idx == func_idx && entry.pc <= pc {
                if let Some(prev) = best {
                    if entry.pc >= prev.pc {
                        best = Some(entry);
                    }
                } else {
                    best = Some(entry);
                }
            }
        }
        best.map(|e| {
            let src = usize::try_from(e.source_id)
                .ok()
                .and_then(|i| self.debug_sources.get(i))
                .map(String::as_str);
            (src, e.line, e.col)
        })
    }
}

/// Checked builder for constructing `Program` instances in the compiler and unit tests.
#[derive(Debug, Default)]
pub struct ProgramBuilder {
    strings: Vec<String>,
    consts: Vec<ConstValue>,
    types: TypeTable,
    externs: Vec<ExternSig>,
    funcs: Vec<FuncDesc>,
    code: Vec<u32>,
    debug_sources: Vec<String>,
    debug_entries: Vec<DebugEntry>,
}

impl ProgramBuilder {
    pub const fn new() -> Self {
        Self {
            strings: Vec::new(),
            consts: Vec::new(),
            types: TypeTable::new(),
            externs: Vec::new(),
            funcs: Vec::new(),
            code: Vec::new(),
            debug_sources: Vec::new(),
            debug_entries: Vec::new(),
        }
    }

    pub fn intern_string(&mut self, value: &str) -> Option<u32> {
        for (i, existing) in self.strings.iter().enumerate() {
            if existing == value {
                return u32::try_from(i).ok();
            }
        }
        let idx = u32::try_from(self.strings.len()).ok()?;
        self.strings.push(String::from(value));
        Some(idx)
    }

    pub fn add_const_int(&mut self, value: i64) -> Option<u32> {
        let idx = u32::try_from(self.consts.len()).ok()?;
        self.consts.push(ConstValue::Int(value));
        Some(idx)
    }

    pub fn add_const_float(&mut self, value: f64) -> Option<u32> {
        let canonical = morrow_core::canonicalize_float(value).ok()?;
        let idx = u32::try_from(self.consts.len()).ok()?;
        self.consts.push(ConstValue::Float(canonical));
        Some(idx)
    }

    pub fn add_const_string(&mut self, value: &str) -> Option<u32> {
        let str_idx = self.intern_string(value)?;
        let idx = u32::try_from(self.consts.len()).ok()?;
        self.consts.push(ConstValue::String(str_idx));
        Some(idx)
    }

    pub fn add_type(&mut self, def: TypeDef) -> Option<TypeId> {
        self.types.push(def)
    }

    pub fn add_extern(&mut self, ext: ExternSig) -> Option<u32> {
        let idx = u32::try_from(self.externs.len()).ok()?;
        self.externs.push(ext);
        Some(idx)
    }

    pub fn add_debug_source(&mut self, name: impl Into<String>) -> Option<u32> {
        let idx = u32::try_from(self.debug_sources.len()).ok()?;
        self.debug_sources.push(name.into());
        Some(idx)
    }

    pub fn add_debug_entry(&mut self, entry: DebugEntry) {
        self.debug_entries.push(entry);
    }

    pub fn add_func(
        &mut self,
        name: impl Into<String>,
        is_export: bool,
        sig: FnSig,
        local_count: u32,
        max_stack: u32,
        instructions: &[(Op, u32)],
    ) -> Option<u32> {
        let code_start = u32::try_from(self.code.len()).ok()?;
        let code_len = u32::try_from(instructions.len()).ok()?;
        for &(op, operand) in instructions {
            let word = encode_inst(op, operand)?;
            self.code.push(word);
        }
        let func_idx = u32::try_from(self.funcs.len()).ok()?;
        self.funcs.push(FuncDesc {
            name: name.into(),
            is_export,
            sig,
            local_count,
            max_stack,
            code_start,
            code_len,
        });
        Some(func_idx)
    }

    pub fn build(self) -> Program {
        Program {
            strings: self.strings,
            consts: self.consts,
            types: self.types,
            externs: self.externs,
            funcs: self.funcs,
            code: self.code,
            debug_sources: self.debug_sources,
            debug_entries: self.debug_entries,
        }
    }
}
