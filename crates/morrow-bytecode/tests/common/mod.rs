//! Shared program fixtures for `morrow-bytecode` integration tests.
#![allow(dead_code)]

use morrow_bytecode::codec::TOTAL_LEN_OFFSET;
use morrow_bytecode::{
    BuiltinId, DebugEntry, Op, Program, ProgramBuilder, PublicConstValue, pack_variant,
};
use morrow_core::{
    ExternSig, FieldDef, FnSig, MapKeyType, TrapKind, TypeDef, TypeId, TypeRef, VariantDef,
};

pub const POINT: TypeId = TypeId(2);
pub const SHAPE: TypeId = TypeId(3);
pub const WRAPPER: TypeId = TypeId(4);

pub const fn sig(params: Vec<TypeRef>, ret: TypeRef) -> FnSig {
    FnSig { params, ret }
}

/// A program exercising every section: records, enums, externs, floats,
/// strings, branches, a loop, calls, builtins, collections, and debug info.
#[allow(clippy::too_many_lines)]
pub fn rich_program() -> Program {
    let mut b = ProgramBuilder::new();
    let k_42 = b.add_const_int(42).unwrap();
    let k_float = b.add_const_float(1.5).unwrap();
    let k_hello = b.add_const_string("hello").unwrap();
    let k_neg = b.add_const_int(-7).unwrap();
    let k_zero = b.add_const_float(0.0).unwrap();
    let k_unicode = b.add_const_string("grüße\n\"q\"").unwrap();
    assert_eq!(b.intern_string("world"), Some(2));

    let point = b
        .add_type(TypeDef::Record {
            name: "Point".into(),
            fields: vec![
                FieldDef {
                    name: "x".into(),
                    ty: TypeRef::Int,
                },
                FieldDef {
                    name: "y".into(),
                    ty: TypeRef::Float,
                },
            ],
        })
        .unwrap();
    let shape = b
        .add_type(TypeDef::Enum {
            name: "Shape".into(),
            variants: vec![
                VariantDef {
                    name: "Circle".into(),
                    payload: vec![TypeRef::Float],
                },
                VariantDef {
                    name: "Rect".into(),
                    payload: vec![TypeRef::Record(POINT), TypeRef::Record(POINT)],
                },
                VariantDef {
                    name: "Empty".into(),
                    payload: vec![],
                },
            ],
        })
        .unwrap();
    let wrapper = b
        .add_type(TypeDef::Record {
            name: "Wrapper".into(),
            fields: vec![
                FieldDef {
                    name: "shapes".into(),
                    ty: TypeRef::List(Box::new(TypeRef::Enum(SHAPE))),
                },
                FieldDef {
                    name: "tags".into(),
                    ty: TypeRef::Map(
                        MapKeyType::String,
                        Box::new(TypeRef::Option(Box::new(TypeRef::Int))),
                    ),
                },
                FieldDef {
                    name: "by_id".into(),
                    ty: TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Bool)),
                },
                FieldDef {
                    name: "status".into(),
                    ty: TypeRef::Result(Box::new(TypeRef::Unit), Box::new(TypeRef::String)),
                },
            ],
        })
        .unwrap();
    assert_eq!((point, shape, wrapper), (POINT, SHAPE, WRAPPER));

    let host_log = b
        .add_extern(ExternSig {
            qualified_name: "host.log".into(),
            sig: sig(vec![TypeRef::String], TypeRef::Unit),
        })
        .unwrap();
    b.add_extern(ExternSig {
        qualified_name: "host.add".into(),
        sig: sig(vec![TypeRef::Int, TypeRef::Int], TypeRef::Int),
    })
    .unwrap();

    // f0: helper(n) = n + n
    let helper = b
        .add_func(
            "helper",
            false,
            sig(vec![TypeRef::Int], TypeRef::Int),
            1,
            2,
            &[(Op::Load, 0), (Op::Load, 0), (Op::AddI, 0), (Op::Ret, 0)],
        )
        .unwrap();

    // f1: main(limit) { acc = 42; while acc < limit { acc = helper(acc) }; acc }
    b.add_func(
        "main",
        true,
        sig(vec![TypeRef::Int], TypeRef::Int),
        2,
        2,
        &[
            (Op::Const, k_42),
            (Op::Store, 1),
            (Op::Load, 1), // 2: loop head
            (Op::Load, 0),
            (Op::LtI, 0),
            (Op::JumpIfFalse, 10),
            (Op::Load, 1),
            (Op::Call, helper),
            (Op::Store, 1),
            (Op::Jump, 2),
            (Op::Load, 1), // 10: exit
            (Op::Ret, 0),
        ],
    )
    .unwrap();

    // f2: circle() -> Shape
    b.add_func(
        "circle",
        true,
        sig(vec![], TypeRef::Enum(SHAPE)),
        0,
        1,
        &[
            (Op::Const, k_float),
            (Op::MakeVariant, pack_variant(SHAPE.0, 0)),
            (Op::Ret, 0),
        ],
    )
    .unwrap();

    // f3: rect() -> Shape
    b.add_func(
        "rect",
        true,
        sig(vec![], TypeRef::Enum(SHAPE)),
        0,
        3,
        &[
            (Op::Const, k_42),
            (Op::Const, k_zero),
            (Op::MakeRecord, u32::from(POINT.0)),
            (Op::Dup, 0),
            (Op::MakeVariant, pack_variant(SHAPE.0, 1)),
            (Op::IsVariant, 1),
            (Op::JumpIfTrue, 8),
            (Op::Trap, TrapKind::BadBytecode.code()),
            (Op::Ret, 0), // 8
        ],
    )
    .unwrap();

    // f4: log() calls the host.
    b.add_func(
        "log",
        true,
        sig(vec![], TypeRef::Unit),
        0,
        2,
        &[
            (Op::Const, k_hello),
            (Op::Const, k_unicode),
            (Op::Concat, 2),
            (Op::CallHost, host_log),
            (Op::Ret, 0),
        ],
    )
    .unwrap();

    // f5: options/results and a conditional trap.
    b.add_func(
        "variants",
        false,
        sig(
            vec![TypeRef::Bool],
            TypeRef::Result(Box::new(TypeRef::Int), Box::new(TypeRef::String)),
        ),
        1,
        2,
        &[
            (Op::MakeVariant, pack_variant(0, 0)),
            (Op::Pop, 0),
            (Op::Load, 0),
            (Op::JumpIfFalse, 7),
            (Op::Const, k_neg),
            (Op::MakeVariant, pack_variant(1, 0)),
            (Op::Ret, 0),
            (Op::Trap, TrapKind::DivisionByZero.code()), // 7
        ],
    )
    .unwrap();

    // f6: lists, maps, and builtins.
    b.add_func(
        "collections",
        false,
        sig(vec![], TypeRef::Int),
        1,
        3,
        &[
            (Op::Const, k_42),
            (Op::Const, k_neg),
            (Op::Builtin, BuiltinId::IntMin.id()),
            (Op::MakeList, 1),
            (Op::ListPop, 0),
            (Op::Pop, 0),
            (Op::Store, 0),
            (Op::Const, k_hello),
            (Op::Const, k_42),
            (Op::MakeMap, 1),
            (Op::Const, k_hello),
            (Op::MapRemove, 0),
            (Op::Pop, 0),
            (Op::MapLen, 0),
            (Op::Take, 0),
            (Op::ListLen, 0),
            (Op::AddI, 0),
            (Op::Ret, 0),
        ],
    )
    .unwrap();

    let src = b.add_debug_source("main.mrw").unwrap();
    for (pc, line) in [(0, 1), (5, 2), (10, 4)] {
        b.add_debug_entry(DebugEntry {
            func_idx: 1,
            pc,
            source_id: src,
            byte_start: pc * 4,
            byte_end: pc * 4 + 3,
            line,
            col: 5,
        });
    }
    b.build()
}

/// A program with one exported function `main(Int) -> Int` built from `code`.
pub fn single_func(local_count: u32, max_stack: u32, code: &[(Op, u32)]) -> Program {
    let mut b = ProgramBuilder::new();
    b.add_const_int(1).unwrap();
    b.add_func(
        "main",
        true,
        sig(vec![TypeRef::Int], TypeRef::Int),
        local_count,
        max_stack,
        code,
    )
    .unwrap();
    b.build()
}

/// A small program with one of every public constant kind.
pub fn pub_const_program() -> Program {
    let mut b = ProgramBuilder::new();
    b.add_const_int(1).unwrap();
    b.add_func(
        "main",
        true,
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        1,
        &[(Op::Load, 0), (Op::Ret, 0)],
    )
    .unwrap();
    b.add_pub_const_strings("COMMANDS", &["git", "gh"]).unwrap();
    b.add_pub_const("UNIT", PublicConstValue::Unit);
    b.add_pub_const("ENABLED", PublicConstValue::Bool(true));
    b.add_pub_const("MAX_ROWS", PublicConstValue::Int(-12));
    b.add_pub_const("RATIO", PublicConstValue::Float(1.5));
    let title = b.intern_string("demo").unwrap();
    b.add_pub_const("TITLE", PublicConstValue::String(title));
    b.add_pub_const_strings("EMPTY", &[]).unwrap();
    b.build()
}

/// Field-wise equality (`Program` does not implement `PartialEq`).
pub fn assert_same_program(a: &Program, b: &Program) {
    assert_eq!(a.strings, b.strings);
    assert_eq!(a.consts.len(), b.consts.len());
    for (x, y) in a.consts.iter().zip(&b.consts) {
        match (x, y) {
            (morrow_bytecode::ConstValue::Float(x), morrow_bytecode::ConstValue::Float(y)) => {
                assert_eq!(x.to_bits(), y.to_bits());
            }
            _ => assert_eq!(x, y),
        }
    }
    assert_eq!(a.types, b.types);
    assert_eq!(a.externs, b.externs);
    assert_eq!(a.funcs, b.funcs);
    assert_eq!(a.code, b.code);
    assert_eq!(a.debug_sources, b.debug_sources);
    assert_eq!(a.debug_entries, b.debug_entries);
    assert_eq!(a.pub_consts, b.pub_consts);
}

/// Rewrite the header `total_len` field to match `image.len()`.
pub fn fix_total_len(image: &mut [u8]) {
    let len = u32::try_from(image.len()).unwrap_or(u32::MAX).to_le_bytes();
    if let Some(slot) = image.get_mut(TOTAL_LEN_OFFSET..TOTAL_LEN_OFFSET + 4) {
        slot.copy_from_slice(&len);
    }
}

/// Deterministic `SplitMix64` generator for reproducible fuzzing.
pub struct SplitMix64(pub u64);

impl SplitMix64 {
    pub const fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform-ish value in `0..bound` (`bound > 0`).
    pub fn below(&mut self, bound: usize) -> usize {
        let bound = u64::try_from(bound).unwrap();
        usize::try_from(self.next_u64() % bound).unwrap()
    }

    pub const fn byte(&mut self) -> u8 {
        self.next_u64().to_le_bytes()[0]
    }
}
