#![no_std]

extern crate alloc;

pub mod codec;
pub mod disasm;
pub mod opcode;
pub mod program;
pub mod validate;

pub use codec::required_versions;
pub use codec::{decode, encode, program_sha256};
pub use disasm::disassemble;
pub use opcode::{
    BUILTIN_TABLE_V2, BUILTIN_TABLE_V3, BUILTIN_TABLE_VERSION, BuiltinId, FORMAT_VERSION,
    FORMAT_VERSION_V2, FORMAT_VERSION_V3, MAGIC, Op, decode_inst, encode_inst, pack_variant,
    unpack_variant,
};
pub use program::{
    ConstValue, DebugEntry, DecodeError, FuncDesc, Program, ProgramBuilder, PublicConst,
    PublicConstValue, TestDesc,
};
pub use validate::{stack_heights, validate};
