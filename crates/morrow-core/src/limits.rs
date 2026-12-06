/// Hard specification bounds for v0.1 compilation, bytecode loading, and execution.
pub const MAX_SOURCE_BYTES: usize = 1024 * 1024;
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SYNTAX_DEPTH: u32 = 64;
pub const MAX_TYPE_DEPTH: u32 = 32;
pub const MAX_FRAME_SLOTS: u32 = 4096;
pub const MAX_CALL_DEPTH: u32 = 256;
pub const MAX_RUN_MEMORY_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TRAP_FRAMES: usize = 32;

/// Limits applied during source parsing and typechecking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompileLimits {
    pub max_source_bytes: usize,
    pub max_syntax_depth: u32,
    pub max_type_depth: u32,
    pub max_diagnostics: usize,
}

impl Default for CompileLimits {
    fn default() -> Self {
        Self {
            max_source_bytes: MAX_SOURCE_BYTES,
            max_syntax_depth: MAX_SYNTAX_DEPTH,
            max_type_depth: MAX_TYPE_DEPTH,
            max_diagnostics: 64,
        }
    }
}

/// Runtime resource budgets for a single VM invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub fuel: u64,
    pub memory_bytes: u64,
    pub call_depth: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            fuel: 100_000,
            memory_bytes: 1024 * 1024,
            call_depth: 64,
        }
    }
}

/// Deterministic resource counters reported after every run (success or trap).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStats {
    pub fuel_used: u64,
    pub mem_peak: u64,
}
