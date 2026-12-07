//! Encode/decode round trips and disassembly output.
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{assert_same_program, rich_program, sig, single_func};
use morrow_bytecode::codec::{HEADER_LEN, SECTION_COUNT};
use morrow_bytecode::{
    BUILTIN_TABLE_VERSION, ConstValue, FORMAT_VERSION, MAGIC, Op, Program, ProgramBuilder, decode,
    disassemble, encode, validate,
};
use morrow_core::costs::FUEL_SCHEDULE_VERSION;
use morrow_core::limits::MAX_TYPE_DEPTH;
use morrow_core::{FieldDef, TypeDef, TypeRef};

fn round_trip(program: &Program) -> Program {
    validate(program).unwrap();
    let bytes = encode(program);
    let decoded = decode(&bytes).unwrap();
    assert_same_program(program, &decoded);
    assert_eq!(encode(&decoded), bytes, "encoding must be canonical");
    decoded
}

#[test]
fn rich_program_round_trips() {
    round_trip(&rich_program());
}

#[test]
fn header_layout_matches_spec() {
    let bytes = encode(&rich_program());
    assert!(bytes.len() > HEADER_LEN);
    assert_eq!(bytes[0..4], MAGIC);
    assert_eq!(bytes[4..6], FORMAT_VERSION.to_le_bytes());
    assert_eq!(bytes[6..8], FUEL_SCHEDULE_VERSION.to_le_bytes());
    assert_eq!(bytes[8..10], BUILTIN_TABLE_VERSION.to_le_bytes());
    assert_eq!(bytes[10..12], [0, 0]);
    let total = u32::from_le_bytes(bytes[12..16].try_into().unwrap());
    assert_eq!(usize::try_from(total).unwrap(), bytes.len());
    assert_eq!(bytes[16..20], SECTION_COUNT.to_le_bytes());
}

#[test]
fn minimal_program_has_exact_byte_layout() {
    let program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    let bytes = encode(&program);

    let mut expected: Vec<u8> = Vec::new();
    expected.extend_from_slice(b"MRBC");
    expected.extend_from_slice(&[2, 0, 1, 0, 2, 0, 0, 0]);
    expected.extend_from_slice(&0u32.to_le_bytes()); // total_len placeholder
    expected.extend_from_slice(&9u32.to_le_bytes());
    expected.extend_from_slice(&0u32.to_le_bytes()); // strings
    expected.extend_from_slice(&1u32.to_le_bytes()); // consts
    expected.push(0);
    expected.extend_from_slice(&1i64.to_le_bytes());
    expected.extend_from_slice(&0u32.to_le_bytes()); // types
    expected.extend_from_slice(&0u32.to_le_bytes()); // externs
    expected.extend_from_slice(&1u32.to_le_bytes()); // funcs
    expected.extend_from_slice(&4u32.to_le_bytes());
    expected.extend_from_slice(b"main");
    expected.push(1); // is_export
    expected.extend_from_slice(&1u32.to_le_bytes()); // params
    expected.push(2); // Int
    expected.push(2); // ret Int
    for v in [1u32, 1, 0, 2] {
        expected.extend_from_slice(&v.to_le_bytes());
    }
    expected.extend_from_slice(&2u32.to_le_bytes()); // code words
    expected.extend_from_slice(&0x0000_0007u32.to_le_bytes()); // LOAD 0
    expected.extend_from_slice(&0x0000_0016u32.to_le_bytes()); // RET
    expected.extend_from_slice(&0u32.to_le_bytes()); // debug sources
    expected.extend_from_slice(&0u32.to_le_bytes()); // debug entries
    expected.extend_from_slice(&0u32.to_le_bytes()); // type_refs
    expected.extend_from_slice(&0u32.to_le_bytes()); // tests
    let total = u32::try_from(expected.len()).unwrap();
    expected[12..16].copy_from_slice(&total.to_le_bytes());

    assert_eq!(bytes, expected);
    round_trip(&program);
}

#[test]
fn float_constants_keep_exact_bits() {
    let mut b = ProgramBuilder::new();
    let values = [
        0.0,
        -0.0, // canonicalised to +0.0 by the builder
        1.0,
        -1.5,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        5e-324,
    ];
    for v in values {
        b.add_const_float(v).unwrap();
    }
    b.add_func(
        "main",
        true,
        sig(vec![], TypeRef::Float),
        0,
        1,
        &[(Op::Const, 7), (Op::Ret, 0)],
    )
    .unwrap();
    let decoded = round_trip(&b.build());
    let ConstValue::Float(neg_zero) = decoded.consts[1] else {
        panic!("expected float");
    };
    assert_eq!(neg_zero.to_bits(), 0);
}

#[test]
fn branches_and_loops_round_trip() {
    // Countdown loop with an early-exit branch and a join point.
    let program = single_func(
        2,
        2,
        &[
            (Op::Load, 0), // 0: loop head
            (Op::Const, 0),
            (Op::LtI, 0),
            (Op::JumpIfTrue, 9),
            (Op::Load, 0),
            (Op::Const, 0),
            (Op::SubI, 0),
            (Op::Store, 0),
            (Op::Jump, 0),
            (Op::Load, 0), // 9
            (Op::Ret, 0),
        ],
    );
    round_trip(&program);
}

#[test]
fn type_nesting_at_max_depth_round_trips() {
    let mut ty = TypeRef::Int;
    for _ in 1..MAX_TYPE_DEPTH {
        ty = TypeRef::List(Box::new(ty));
    }
    let mut b = ProgramBuilder::new();
    b.add_type(TypeDef::Record {
        name: "Deep".into(),
        fields: vec![FieldDef {
            name: "v".into(),
            ty: ty.clone(),
        }],
    })
    .unwrap();
    b.add_func(
        "main",
        true,
        sig(vec![ty], TypeRef::Unit),
        1,
        1,
        &[(Op::Unit, 0), (Op::Ret, 0)],
    )
    .unwrap();
    round_trip(&b.build());
}

#[test]
fn empty_tables_round_trip() {
    let program = ProgramBuilder::new().build();
    round_trip(&program);
}

#[test]
fn disassembly_is_deterministic_and_annotated() {
    let program = rich_program();
    let text = disassemble(&program);
    assert_eq!(text, disassemble(&program));
    assert_eq!(text, disassemble(&decode(&encode(&program)).unwrap()));

    for needle in [
        "; MRBC v2 fuel_schedule=v1 builtin_table=v2",
        "  t2 record Point { x: Int, y: Float }",
        "  t3 enum Shape { Circle(Float), Rect(Point, Point), Empty }",
        "shapes: List<Shape>",
        "tags: Map<String, Option<Int>>",
        "  e0 host.log(String) -> Unit",
        ".func f1 export main(Int) -> Int locals=2 max_stack=2 code=4+12",
        "  0000  CONST 0 ; int 42",
        "  0005  JUMP_IF_FALSE 10 ; -> 0010",
        "  0007  CALL 0 ; helper",
        "CONST 1 ; float 1.5",
        "MAKE_VARIANT 768 ; Shape::Circle",
        "MAKE_RECORD 2 ; Point",
        "MAKE_VARIANT 0 ; Option::None",
        "MAKE_VARIANT 256 ; Result::Ok",
        "CALL_HOST 0 ; host.log",
        "TRAP 5 ; DivisionByZero",
        "BUILTIN 3 ; Int.min/2",
        "CONST 2 ; str s0 \"hello\"",
        "  source 0 \"main.mrw\"",
        "  f1 pc 5 -> source 0 bytes 20..23 line 2 col 5",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
}

#[test]
fn disassembly_golden_for_small_program() {
    let program = single_func(
        1,
        2,
        &[(Op::Load, 0), (Op::Const, 0), (Op::AddI, 0), (Op::Ret, 0)],
    );
    let expected = "\
; MRBC v2 fuel_schedule=v1 builtin_table=v2
; strings=0 consts=1 types=0 externs=0 funcs=1 code_words=4

.consts
  k0 int 1

.func f0 export main(Int) -> Int locals=1 max_stack=2 code=0+4
  0000  LOAD 0
  0001  CONST 0 ; int 1
  0002  ADD_I
  0003  RET
";
    assert_eq!(disassemble(&program), expected);
}

#[test]
fn disassembly_tolerates_invalid_programs() {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.code.push(0xFFFF_FFFF);
    program.code[1] = 0x0000_0116; // RET with a stray operand
    program.funcs[0].code_len = 3;
    let text = disassemble(&program);
    assert!(text.contains(".word 0xffffffff ; invalid opcode"), "{text}");
    assert!(text.contains("RET 1 ; unexpected operand"), "{text}");

    program.funcs[0].code_start = 100;
    assert!(disassemble(&program).contains("code range is out of bounds"));
}
