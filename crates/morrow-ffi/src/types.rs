//! Plain C types shared with `c/include/morrow.h`.

use core::ffi::c_char;
use core::ptr;

use morrow::{HostValue, Limits, RunStats, TrapKind};

/// Status code returned by fallible entry points (`morrow_status`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum morrow_status {
    MORROW_OK = 0,
    MORROW_ERR_INVALID_ARG = 1,
    MORROW_ERR_COMPILE = 2,
    MORROW_ERR_LINK = 3,
    MORROW_ERR_TRAP = 4,
    MORROW_ERR_TYPE = 5,
    MORROW_ERR_NOT_FOUND = 6,
    MORROW_ERR_REENTRANT = 7,
    MORROW_ERR_BAD_BYTECODE = 8,
    MORROW_ERR_UTF8 = 9,
    MORROW_ERR_NON_FINITE = 10,
    MORROW_ERR_BAD_STATE = 11,
    MORROW_ERR_CHECKPOINT = 12,
    MORROW_ERR_CONFIG = 13,
    MORROW_ERR_INTERNAL = 255,
}

/// Runtime trap category (`morrow_trap_kind`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum morrow_trap_kind {
    MORROW_TRAP_NONE = 0,
    MORROW_TRAP_OUT_OF_FUEL = 1,
    MORROW_TRAP_OUT_OF_MEMORY = 2,
    MORROW_TRAP_CALL_DEPTH_EXCEEDED = 3,
    MORROW_TRAP_INTEGER_OVERFLOW = 4,
    MORROW_TRAP_DIVISION_BY_ZERO = 5,
    MORROW_TRAP_FLOAT_NOT_FINITE = 6,
    MORROW_TRAP_INDEX_OUT_OF_BOUNDS = 7,
    MORROW_TRAP_KEY_NOT_FOUND = 8,
    MORROW_TRAP_HOST_ERROR = 9,
    MORROW_TRAP_HOST_TYPE_MISMATCH = 10,
    MORROW_TRAP_BAD_BYTECODE = 11,
    MORROW_TRAP_ASSERTION_FAILED = 12,
}

/// Outcome of a stepped `morrow_vm_resume` call (`morrow_step_kind`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum morrow_step_kind {
    MORROW_STEP_DONE = 0,
    MORROW_STEP_YIELDED = 1,
    MORROW_STEP_HOST_CALL = 2,
}

impl From<TrapKind> for morrow_trap_kind {
    fn from(kind: TrapKind) -> Self {
        match kind {
            TrapKind::OutOfFuel => Self::MORROW_TRAP_OUT_OF_FUEL,
            TrapKind::OutOfMemory => Self::MORROW_TRAP_OUT_OF_MEMORY,
            TrapKind::CallDepthExceeded => Self::MORROW_TRAP_CALL_DEPTH_EXCEEDED,
            TrapKind::IntegerOverflow => Self::MORROW_TRAP_INTEGER_OVERFLOW,
            TrapKind::DivisionByZero => Self::MORROW_TRAP_DIVISION_BY_ZERO,
            TrapKind::FloatNotFinite => Self::MORROW_TRAP_FLOAT_NOT_FINITE,
            TrapKind::IndexOutOfBounds => Self::MORROW_TRAP_INDEX_OUT_OF_BOUNDS,
            TrapKind::KeyNotFound => Self::MORROW_TRAP_KEY_NOT_FOUND,
            TrapKind::HostError => Self::MORROW_TRAP_HOST_ERROR,
            TrapKind::HostTypeMismatch => Self::MORROW_TRAP_HOST_TYPE_MISMATCH,
            TrapKind::BadBytecode => Self::MORROW_TRAP_BAD_BYTECODE,
            TrapKind::AssertionFailed => Self::MORROW_TRAP_ASSERTION_FAILED,
        }
    }
}

/// Shape of a host value (`morrow_value_kind`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum morrow_value_kind {
    MORROW_VAL_UNIT = 0,
    MORROW_VAL_BOOL = 1,
    MORROW_VAL_INT = 2,
    MORROW_VAL_FLOAT = 3,
    MORROW_VAL_STRING = 4,
    MORROW_VAL_LIST = 5,
    MORROW_VAL_MAP = 6,
    MORROW_VAL_RECORD = 7,
    MORROW_VAL_VARIANT = 8,
}

impl morrow_value_kind {
    pub const fn of(value: &HostValue) -> Self {
        match value {
            HostValue::Unit => Self::MORROW_VAL_UNIT,
            HostValue::Bool(_) => Self::MORROW_VAL_BOOL,
            HostValue::Int(_) => Self::MORROW_VAL_INT,
            HostValue::Float(_) => Self::MORROW_VAL_FLOAT,
            HostValue::String(_) => Self::MORROW_VAL_STRING,
            HostValue::List(_) => Self::MORROW_VAL_LIST,
            HostValue::Map(_) => Self::MORROW_VAL_MAP,
            HostValue::Record { .. } => Self::MORROW_VAL_RECORD,
            HostValue::Variant { .. } => Self::MORROW_VAL_VARIANT,
        }
    }
}

/// UTF-8 byte slice, not NUL-terminated (`morrow_str`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct morrow_str {
    pub ptr: *const c_char,
    pub len: usize,
}

impl morrow_str {
    /// The empty view `{ NULL, 0 }`.
    pub const EMPTY: Self = Self {
        ptr: ptr::null(),
        len: 0,
    };

    /// Borrow `text` as a view. The view is valid while `text` is alive and unchanged.
    pub const fn borrow(text: &str) -> Self {
        Self {
            ptr: text.as_ptr().cast::<c_char>(),
            len: text.len(),
        }
    }
}

/// Byte slice view (`morrow_bytes`).
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct morrow_bytes {
    pub ptr: *const u8,
    pub len: usize,
}

impl morrow_bytes {
    /// The empty view `{ NULL, 0 }`.
    pub const EMPTY: Self = Self {
        ptr: ptr::null(),
        len: 0,
    };
}

/// Per-call resource budgets (`morrow_limits`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct morrow_limits {
    pub fuel: u64,
    pub memory_bytes: u64,
    pub call_depth: u32,
}

impl From<morrow_limits> for Limits {
    fn from(limits: morrow_limits) -> Self {
        Self {
            fuel: limits.fuel,
            memory_bytes: limits.memory_bytes,
            call_depth: limits.call_depth,
        }
    }
}

/// Deterministic resource counters (`morrow_stats`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct morrow_stats {
    pub fuel_used: u64,
    pub mem_peak: u64,
}

impl From<RunStats> for morrow_stats {
    fn from(stats: RunStats) -> Self {
        Self {
            fuel_used: stats.fuel_used,
            mem_peak: stats.mem_peak,
        }
    }
}
