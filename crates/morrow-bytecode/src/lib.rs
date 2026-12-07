#![no_std]

extern crate alloc;

pub mod codec;
pub mod disasm;
pub mod opcode;
pub mod program;
pub mod validate;

pub use codec::{decode, encode};
pub use disasm::disassemble;
pub use opcode::{
    BUILTIN_TABLE_VERSION, BuiltinId, FORMAT_VERSION, MAGIC, Op, decode_inst, encode_inst,
    pack_variant, unpack_variant,
};
pub use program::{
    ConstValue, DebugEntry, DecodeError, FuncDesc, Program, ProgramBuilder, TestDesc,
};
pub use validate::validate;
