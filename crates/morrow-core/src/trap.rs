use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::json::JsonWriter;
use crate::limits::RunStats;

/// Stable trap kind codes shared with `c/include/morrow.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum TrapKind {
    OutOfFuel = 1,
    OutOfMemory = 2,
    CallDepthExceeded = 3,
    IntegerOverflow = 4,
    DivisionByZero = 5,
    FloatNotFinite = 6,
    IndexOutOfBounds = 7,
    KeyNotFound = 8,
    HostError = 9,
    HostTypeMismatch = 10,
    BadBytecode = 11,
    AssertionFailed = 12,
}

impl TrapKind {
    pub const fn code(self) -> u32 {
        match self {
            Self::OutOfFuel => 1,
            Self::OutOfMemory => 2,
            Self::CallDepthExceeded => 3,
            Self::IntegerOverflow => 4,
            Self::DivisionByZero => 5,
            Self::FloatNotFinite => 6,
            Self::IndexOutOfBounds => 7,
            Self::KeyNotFound => 8,
            Self::HostError => 9,
            Self::HostTypeMismatch => 10,
            Self::BadBytecode => 11,
            Self::AssertionFailed => 12,
        }
    }

    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::OutOfFuel),
            2 => Some(Self::OutOfMemory),
            3 => Some(Self::CallDepthExceeded),
            4 => Some(Self::IntegerOverflow),
            5 => Some(Self::DivisionByZero),
            6 => Some(Self::FloatNotFinite),
            7 => Some(Self::IndexOutOfBounds),
            8 => Some(Self::KeyNotFound),
            9 => Some(Self::HostError),
            10 => Some(Self::HostTypeMismatch),
            11 => Some(Self::BadBytecode),
            12 => Some(Self::AssertionFailed),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OutOfFuel => "OutOfFuel",
            Self::OutOfMemory => "OutOfMemory",
            Self::CallDepthExceeded => "CallDepthExceeded",
            Self::IntegerOverflow => "IntegerOverflow",
            Self::DivisionByZero => "DivisionByZero",
            Self::FloatNotFinite => "FloatNotFinite",
            Self::IndexOutOfBounds => "IndexOutOfBounds",
            Self::KeyNotFound => "KeyNotFound",
            Self::HostError => "HostError",
            Self::HostTypeMismatch => "HostTypeMismatch",
            Self::BadBytecode => "BadBytecode",
            Self::AssertionFailed => "AssertionFailed",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "OutOfFuel" => Some(Self::OutOfFuel),
            "OutOfMemory" => Some(Self::OutOfMemory),
            "CallDepthExceeded" => Some(Self::CallDepthExceeded),
            "IntegerOverflow" => Some(Self::IntegerOverflow),
            "DivisionByZero" => Some(Self::DivisionByZero),
            "FloatNotFinite" => Some(Self::FloatNotFinite),
            "IndexOutOfBounds" => Some(Self::IndexOutOfBounds),
            "KeyNotFound" => Some(Self::KeyNotFound),
            "HostError" => Some(Self::HostError),
            "HostTypeMismatch" => Some(Self::HostTypeMismatch),
            "BadBytecode" => Some(Self::BadBytecode),
            "AssertionFailed" => Some(Self::AssertionFailed),
            _ => None,
        }
    }
}

impl fmt::Display for TrapKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One frame in a deterministic trap stack trace (innermost first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrapFrame {
    pub func_id: u32,
    pub func_name: String,
    pub pc: u32,
    pub module: Option<String>,
    pub line: u32,
    pub col: u32,
}

/// Terminal runtime trap with stack trace and exact resource counters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trap {
    pub kind: TrapKind,
    pub message: String,
    pub frames: Vec<TrapFrame>,
    pub omitted_frames: u32,
    pub stats: RunStats,
}

impl Trap {
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"trap\":");
        w.push_str(self.kind.as_str());
        w.push_raw(",\"code\":");
        w.push_u32(self.kind.code());
        w.push_raw(",\"message\":");
        w.push_str(&self.message);
        w.push_raw(",\"fuel_used\":");
        w.push_u64(self.stats.fuel_used);
        w.push_raw(",\"mem_peak\":");
        w.push_u64(self.stats.mem_peak);
        w.push_raw(",\"frames\":[");
        for (idx, frame) in self.frames.iter().enumerate() {
            if idx > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"func\":");
            w.push_str(&frame.func_name);
            w.push_raw(",\"func_id\":");
            w.push_u32(frame.func_id);
            w.push_raw(",\"pc\":");
            w.push_u32(frame.pc);
            if let Some(module) = &frame.module {
                w.push_raw(",\"module\":");
                w.push_str(module);
            }
            w.push_raw(",\"line\":");
            w.push_u32(frame.line);
            w.push_raw(",\"col\":");
            w.push_u32(frame.col);
            w.push_char('}');
        }
        w.push_raw("],\"omitted_frames\":");
        w.push_u32(self.omitted_frames);
        w.push_char('}');
        w.into_string()
    }
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "trap {}: {}", self.kind, self.message)
    }
}
