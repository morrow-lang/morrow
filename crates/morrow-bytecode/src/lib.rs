#![no_std]

extern crate alloc;

pub mod codec;
pub mod disasm;
pub mod opcode;
pub mod program;
pub mod sidecar;
pub mod validate;

pub use codec::required_versions;
pub use codec::{decode, encode, program_sha256};
pub use disasm::{disassemble, instruction_text};
pub use opcode::{
    BUILTIN_TABLE_V2, BUILTIN_TABLE_V3, BUILTIN_TABLE_VERSION, BuiltinId, FORMAT_ALIGN_CENTER,
    FORMAT_ALIGN_DEFAULT, FORMAT_ALIGN_LEFT, FORMAT_ALIGN_RIGHT, FORMAT_MAX_PRECISION,
    FORMAT_MAX_WIDTH, FORMAT_RADIX_BIN, FORMAT_RADIX_DEC, FORMAT_RADIX_LOWER_HEX, FORMAT_RADIX_OCT,
    FORMAT_RADIX_UPPER_HEX, FORMAT_VERSION, FORMAT_VERSION_V2, FORMAT_VERSION_V3, MAGIC, Op,
    PackedFormatSpec, decode_inst, encode_inst, pack_variant, unpack_variant,
};
pub use program::{
    ConstValue, DebugEntry, DebugLocation, DecodeError, FuncDesc, Program, ProgramBuilder,
    PublicConst, PublicConstValue, TestDesc,
};
pub use sidecar::{
    BranchKind, BranchSite, ConstructionSite, DebugSidecar, FieldDefaultInfo, LocalSymbol,
};
pub use validate::{stack_heights, validate};
