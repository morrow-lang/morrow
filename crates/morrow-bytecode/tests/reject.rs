//! Decoder and validator rejection cases.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{fix_total_len, rich_program, sig, single_func};
use morrow_bytecode::codec::TOTAL_LEN_OFFSET;
use morrow_bytecode::{
    BuiltinId, ConstValue, DebugEntry, Op, Program, ProgramBuilder, decode, encode, encode_inst,
    pack_variant, validate,
};
use morrow_core::limits::{MAX_FRAME_SLOTS, MAX_IMAGE_BYTES, MAX_TYPE_DEPTH};
use morrow_core::{ExternSig, FieldDef, TypeDef, TypeId, TypeRef, VariantDef};

#[track_caller]
fn assert_decode_err(bytes: &[u8], needle: &str) {
    match decode(bytes) {
        Ok(_) => panic!("expected decode error containing {needle:?}"),
        Err(e) => assert!(
            e.message.contains(needle),
            "error {:?} does not contain {needle:?}",
            e.message
        ),
    }
}

/// The program must fail `validate` and, once encoded, fail `decode` too.
#[track_caller]
fn assert_invalid(program: &Program, needle: &str) {
    match validate(program) {
        Ok(()) => panic!("expected validation error containing {needle:?}"),
        Err(e) => assert!(
            e.message.contains(needle),
            "error {:?} does not contain {needle:?}",
            e.message
        ),
    }
    assert!(decode(&encode(program)).is_err());
}

fn valid_image() -> Vec<u8> {
    encode(&rich_program())
}

// --- header and framing ----------------------------------------------------

#[test]
fn rejects_bad_magic() {
    let mut bytes = valid_image();
    bytes[0] = b'X';
    assert_decode_err(&bytes, "bad magic");
}

#[test]
fn rejects_bad_versions_and_flags() {
    for (offset, needle) in [
        (4, "format version"),
        (6, "fuel schedule version"),
        (8, "builtin table version"),
        (10, "flags"),
    ] {
        let mut bytes = valid_image();
        bytes[offset] = bytes[offset].wrapping_add(1);
        assert_decode_err(&bytes, needle);
    }
}

#[test]
fn rejects_total_len_mismatch() {
    let mut bytes = valid_image();
    bytes[TOTAL_LEN_OFFSET] ^= 1;
    assert_decode_err(&bytes, "total_len");
}

#[test]
fn rejects_wrong_section_count() {
    let mut bytes = valid_image();
    bytes[16] = 6;
    assert_decode_err(&bytes, "sections");
}

#[test]
fn rejects_truncated_images() {
    let full = valid_image();
    for cut in [0, 3, 11, 19, 20, 24, full.len() / 2, full.len() - 1] {
        let mut bytes = full[..cut].to_vec();
        assert!(decode(&bytes).is_err(), "cut at {cut}");
        if bytes.len() >= 16 {
            fix_total_len(&mut bytes);
            assert!(decode(&bytes).is_err(), "cut at {cut} with fixed length");
        }
    }
    // Cut inside the header's `section_count` field.
    let mut bytes = full[..18].to_vec();
    fix_total_len(&mut bytes);
    assert_decode_err(&bytes, "truncated");
    // Cut inside the last debug entry (before the two 4-byte trailing v2 section counts):
    // the count bound rejects it up front.
    let mut bytes = full[..full.len() - 9].to_vec();
    fix_total_len(&mut bytes);
    assert_decode_err(&bytes, "debug entry count 3 exceeds the remaining");
}

#[test]
fn rejects_trailing_bytes() {
    let mut bytes = valid_image();
    bytes.extend_from_slice(&[0, 0, 0]);
    assert_decode_err(&bytes, "total_len");
    fix_total_len(&mut bytes);
    assert_decode_err(&bytes, "3 trailing bytes");
}

#[test]
fn rejects_oversized_image() {
    let bytes = vec![0u8; MAX_IMAGE_BYTES + 1];
    assert_decode_err(&bytes, "limit");
}

#[test]
fn rejects_huge_counts_without_allocating() {
    let program = ProgramBuilder::new().build();
    let mut bytes = encode(&program);
    // STRINGS count starts right after the header.
    bytes[20..24].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_decode_err(&bytes, "string count");
    // CODE count is the fifth-to-last u32 in an otherwise empty v2 image
    // (followed by debug_sources, debug_entries, type_refs, tests).
    let mut bytes = encode(&program);
    let code_at = bytes.len() - 20;
    bytes[code_at..code_at + 4].copy_from_slice(&0x4000_0000u32.to_le_bytes());
    assert_decode_err(&bytes, "code word count");
}

#[test]
fn rejects_invalid_utf8() {
    let mut b = ProgramBuilder::new();
    b.add_const_string("hi").unwrap();
    let mut bytes = encode(&b.build());
    let at = bytes.windows(2).position(|w| w == b"hi").unwrap();
    bytes[at] = 0xFF;
    bytes[at + 1] = 0xFE;
    assert_decode_err(&bytes, "UTF-8");
}

#[test]
fn rejects_non_canonical_export_flag() {
    let program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    let mut bytes = encode(&program);
    let at = bytes.windows(4).position(|w| w == b"main").unwrap() + 4;
    assert_eq!(bytes[at], 1);
    bytes[at] = 2;
    assert_decode_err(&bytes, "export flag");
}

// --- constants -------------------------------------------------------------

fn with_const(c: ConstValue) -> Program {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.consts.push(c);
    program
}

#[test]
fn rejects_non_finite_float_constants() {
    for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let program = with_const(ConstValue::Float(f));
        assert_invalid(&program, "non-finite");
        assert_decode_err(&encode(&program), "not finite");
    }
}

#[test]
fn rejects_negative_zero_constant() {
    let program = with_const(ConstValue::Float(-0.0));
    assert_invalid(&program, "negative zero");
    assert_decode_err(&encode(&program), "negative zero");
}

#[test]
fn rejects_dangling_string_constant() {
    assert_invalid(&with_const(ConstValue::String(0)), "missing string");
}

// --- types -----------------------------------------------------------------

fn record(name: &str, fields: Vec<TypeRef>) -> TypeDef {
    TypeDef::Record {
        name: name.into(),
        fields: fields
            .into_iter()
            .enumerate()
            .map(|(i, ty)| FieldDef {
                name: format!("f{i}"),
                ty,
            })
            .collect(),
    }
}

fn with_types(defs: Vec<TypeDef>) -> Program {
    let mut b = ProgramBuilder::new();
    for def in defs {
        b.add_type(def).unwrap();
    }
    b.add_func(
        "main",
        true,
        sig(vec![], TypeRef::Unit),
        0,
        1,
        &[(Op::Unit, 0), (Op::Ret, 0)],
    )
    .unwrap();
    b.build()
}

#[test]
fn accepts_productive_recursive_types_and_empty_enums() {
    // Direct recursion guarded by Option, List, Map, Result, or enum base variant.
    let program = with_types(vec![
        record(
            "Node",
            vec![TypeRef::Option(Box::new(TypeRef::Record(TypeId(2))))],
        ),
        record(
            "Tree",
            vec![TypeRef::List(Box::new(TypeRef::Record(TypeId(3))))],
        ),
        record(
            "Dict",
            vec![TypeRef::Map(
                morrow_core::MapKeyType::String,
                Box::new(TypeRef::Record(TypeId(4))),
            )],
        ),
        TypeDef::Enum {
            name: "Expr".into(),
            variants: vec![
                VariantDef {
                    name: "Lit".into(),
                    payload: vec![TypeRef::Int],
                },
                VariantDef {
                    name: "Add".into(),
                    payload: vec![TypeRef::Enum(TypeId(5)), TypeRef::Enum(TypeId(5))],
                },
            ],
        },
        record(
            "TryRec",
            vec![TypeRef::Result(
                Box::new(TypeRef::Record(TypeId(6))),
                Box::new(TypeRef::String),
            )],
        ),
    ]);
    validate(&program).unwrap();
    decode(&encode(&program)).unwrap();

    // Mutual/indirect productive cycle through List/Map.
    let mutual = with_types(vec![
        record("A", vec![TypeRef::Int, TypeRef::Enum(TypeId(3))]),
        TypeDef::Enum {
            name: "B".into(),
            variants: vec![VariantDef {
                name: "V".into(),
                payload: vec![TypeRef::List(Box::new(TypeRef::Record(TypeId(4))))],
            }],
        },
        record(
            "C",
            vec![TypeRef::Map(
                morrow_core::MapKeyType::Int,
                Box::new(TypeRef::Record(TypeId(2))),
            )],
        ),
    ]);
    validate(&mutual).unwrap();
    decode(&encode(&mutual)).unwrap();

    // Legacy v1.x compatibility: acyclic empty enum and record referencing it still decode.
    let empty_enum = with_types(vec![
        TypeDef::Enum {
            name: "Empty".into(),
            variants: vec![],
        },
        record("Wrap", vec![TypeRef::Enum(TypeId(2))]),
    ]);
    validate(&empty_enum).unwrap();
    decode(&encode(&empty_enum)).unwrap();
}

#[test]
fn rejects_unproductive_recursive_types() {
    // Direct record self-cycle.
    let direct = with_types(vec![record("Loop", vec![TypeRef::Record(TypeId(2))])]);
    assert_invalid(&direct, "recursive type");

    // Mutual unguarded record cycle.
    let mutual = with_types(vec![
        record("A", vec![TypeRef::Record(TypeId(3))]),
        record("B", vec![TypeRef::Record(TypeId(2))]),
    ]);
    assert_invalid(&mutual, "recursive type");

    // Enum with only recursive variant.
    let enum_loop = with_types(vec![TypeDef::Enum {
        name: "Inf".into(),
        variants: vec![VariantDef {
            name: "Next".into(),
            payload: vec![TypeRef::Enum(TypeId(2))],
        }],
    }]);
    assert_invalid(&enum_loop, "recursive type");

    // Enum whose only non-recursive variant references an empty enum.
    let empty_escape = with_types(vec![
        TypeDef::Enum {
            name: "Never".into(),
            variants: vec![],
        },
        TypeDef::Enum {
            name: "Dead".into(),
            variants: vec![
                VariantDef {
                    name: "Loop".into(),
                    payload: vec![TypeRef::Enum(TypeId(3))],
                },
                VariantDef {
                    name: "Stop".into(),
                    payload: vec![TypeRef::Enum(TypeId(2))],
                },
            ],
        },
    ]);
    assert_invalid(&empty_escape, "recursive type");

    // Result with cycles on both sides.
    let both_sides = with_types(vec![record(
        "ResLoop",
        vec![TypeRef::Result(
            Box::new(TypeRef::Record(TypeId(2))),
            Box::new(TypeRef::Record(TypeId(2))),
        )],
    )]);
    assert_invalid(&both_sides, "recursive type");

    // Result whose non-recursive side is an empty enum.
    let res_empty = with_types(vec![
        TypeDef::Enum {
            name: "Never".into(),
            variants: vec![],
        },
        record(
            "ResNever",
            vec![TypeRef::Result(
                Box::new(TypeRef::Record(TypeId(3))),
                Box::new(TypeRef::Enum(TypeId(2))),
            )],
        ),
    ]);
    assert_invalid(&res_empty, "recursive type");

    // Partial SCC: finite enum referencing an impossible self-recursive record.
    let partial_scc = with_types(vec![
        TypeDef::Enum {
            name: "A".into(),
            variants: vec![
                VariantDef {
                    name: "Leaf".into(),
                    payload: vec![],
                },
                VariantDef {
                    name: "Node".into(),
                    payload: vec![TypeRef::Record(TypeId(3))],
                },
            ],
        },
        record(
            "B",
            vec![TypeRef::Enum(TypeId(2)), TypeRef::Record(TypeId(3))],
        ),
    ]);
    assert_invalid(&partial_scc, "recursive type");
}

#[test]
fn accepts_shared_acyclic_references() {
    // Diamond: D -> B, D -> C, B -> A, C -> A.
    let program = with_types(vec![
        record("A", vec![TypeRef::Int]),
        record("B", vec![TypeRef::Record(TypeId(2))]),
        record("C", vec![TypeRef::Record(TypeId(2))]),
        record(
            "D",
            vec![TypeRef::Record(TypeId(3)), TypeRef::Record(TypeId(4))],
        ),
    ]);
    validate(&program).unwrap();
    decode(&encode(&program)).unwrap();
}

#[test]
fn rejects_wrong_kind_and_dangling_type_refs() {
    let program = with_types(vec![
        record("A", vec![TypeRef::Int]),
        record("B", vec![TypeRef::Enum(TypeId(2))]),
    ]);
    assert_invalid(&program, "not an enum");
    let program = with_types(vec![record("A", vec![TypeRef::Record(TypeId(9))])]);
    assert_invalid(&program, "not a record");
    let program = with_types(vec![record("A", vec![TypeRef::Enum(TypeId(0))])]);
    assert_invalid(&program, "not an enum");
}

#[test]
fn rejects_type_depth_over_limit() {
    let mut ty = TypeRef::Int;
    for _ in 0..MAX_TYPE_DEPTH {
        ty = TypeRef::Option(Box::new(ty));
    }
    let program = with_types(vec![record("Deep", vec![ty.clone()])]);
    assert_invalid(&program, "maximum depth");
    assert_decode_err(&encode(&program), "maximum depth");

    // Deep types in a function signature are rejected as well.
    let mut b = ProgramBuilder::new();
    b.add_func(
        "main",
        true,
        sig(vec![ty], TypeRef::Unit),
        1,
        1,
        &[(Op::Unit, 0), (Op::Ret, 0)],
    )
    .unwrap();
    assert_invalid(&b.build(), "maximum depth");
}

#[test]
fn rejects_too_many_enum_variants() {
    let variants = (0..257)
        .map(|i| VariantDef {
            name: format!("V{i}"),
            payload: vec![],
        })
        .collect();
    let program = with_types(vec![TypeDef::Enum {
        name: "Big".into(),
        variants,
    }]);
    assert_invalid(&program, "257 variants");
}

#[test]
fn rejects_bad_extern() {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.externs.push(ExternSig {
        qualified_name: String::new(),
        sig: sig(vec![], TypeRef::Unit),
    });
    assert_invalid(&program, "empty name");
    program.externs[0].qualified_name = "host.f".into();
    program.externs[0].sig.ret = TypeRef::Record(TypeId(7));
    assert_invalid(&program, "not a record");
}

// --- functions and instructions ---------------------------------------------

#[test]
fn rejects_bad_frames() {
    // local_count smaller than the parameter count.
    assert_invalid(
        &single_func(0, 1, &[(Op::Unit, 0), (Op::Ret, 0)]),
        "less than its 1 parameters",
    );
    assert_invalid(
        &single_func(1, MAX_FRAME_SLOTS, &[(Op::Load, 0), (Op::Ret, 0)]),
        "frame slots",
    );
    assert_invalid(&single_func(1, 1, &[]), "empty code");

    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.funcs[0].code_len = 3;
    assert_invalid(&program, "code range");
    program.funcs[0].code_start = u32::MAX;
    assert_invalid(&program, "code range");
}

#[test]
fn rejects_invalid_opcodes() {
    for byte in [0x18u32, 0x31, 0x67, 0xFF] {
        let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
        program.code[0] = byte;
        assert_invalid(&program, "invalid opcode");
    }
}

#[test]
fn rejects_operand_on_operand_free_opcode() {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.code[1] = encode_inst(Op::Ret, 1).unwrap();
    assert_invalid(&program, "RET takes no operand");
}

#[test]
fn rejects_out_of_range_operands() {
    let cases: &[(&[(Op, u32)], &str)] = &[
        (&[(Op::Const, 1), (Op::Ret, 0)], "CONST 1 is out of range"),
        (&[(Op::Load, 1), (Op::Ret, 0)], "LOAD slot 1"),
        (&[(Op::Take, 5), (Op::Ret, 0)], "TAKE slot 5"),
        (
            &[(Op::Unit, 0), (Op::Store, 1), (Op::Unit, 0), (Op::Ret, 0)],
            "STORE slot 1",
        ),
        (&[(Op::Jump, 2), (Op::Ret, 0)], "JUMP target 2"),
        (
            &[
                (Op::True, 0),
                (Op::JumpIfFalse, 9),
                (Op::Unit, 0),
                (Op::Ret, 0),
            ],
            "JUMP_IF_FALSE target 9",
        ),
        (
            &[
                (Op::True, 0),
                (Op::JumpIfTrue, 4),
                (Op::Unit, 0),
                (Op::Ret, 0),
            ],
            "JUMP_IF_TRUE target 4",
        ),
        (
            &[(Op::Load, 0), (Op::Call, 1), (Op::Ret, 0)],
            "CALL 1 is out of range",
        ),
        (
            &[(Op::CallHost, 0), (Op::Ret, 0)],
            "CALL_HOST 0 is out of range",
        ),
        (
            &[(Op::Load, 0), (Op::Builtin, 67), (Op::Ret, 0)],
            "unknown builtin 67",
        ),
        (&[(Op::Trap, 0)], "unknown trap code 0"),
        (&[(Op::Trap, 13)], "unknown trap code 13"),
        (&[(Op::MakeRecord, 2), (Op::Ret, 0)], "not a record type"),
        (&[(Op::MakeRecord, 0), (Op::Ret, 0)], "not a record type"),
        (
            &[(Op::MakeVariant, pack_variant(0, 2)), (Op::Ret, 0)],
            "Option has no variant 2",
        ),
        (
            &[
                (Op::Load, 0),
                (Op::MakeVariant, pack_variant(1, 2)),
                (Op::Ret, 0),
            ],
            "Result has no variant 2",
        ),
        (
            &[(Op::MakeVariant, pack_variant(2, 0)), (Op::Ret, 0)],
            "not an enum",
        ),
        (
            &[(Op::Load, 0), (Op::IsVariant, 256), (Op::Ret, 0)],
            "not a variant index",
        ),
    ];
    for (code, needle) in cases {
        assert_invalid(&single_func(1, 4, code), needle);
    }
}

#[test]
fn rejects_bad_user_variant_and_record_kind() {
    let mut b = ProgramBuilder::new();
    let e = b
        .add_type(TypeDef::Enum {
            name: "E".into(),
            variants: vec![VariantDef {
                name: "A".into(),
                payload: vec![],
            }],
        })
        .unwrap();
    b.add_func(
        "main",
        true,
        sig(vec![], TypeRef::Enum(e)),
        0,
        1,
        &[(Op::MakeVariant, pack_variant(e.0, 1)), (Op::Ret, 0)],
    )
    .unwrap();
    assert_invalid(&b.build(), "enum `E` has no variant 1");

    let mut b = ProgramBuilder::new();
    let e = b
        .add_type(TypeDef::Enum {
            name: "E".into(),
            variants: vec![],
        })
        .unwrap();
    b.add_func(
        "main",
        true,
        sig(vec![], TypeRef::Unit),
        0,
        1,
        &[(Op::MakeRecord, u32::from(e.0)), (Op::Ret, 0)],
    )
    .unwrap();
    assert_invalid(&b.build(), "not a record type");
}

#[test]
fn rejects_stack_underflow() {
    assert_invalid(
        &single_func(1, 2, &[(Op::Pop, 0), (Op::Unit, 0), (Op::Ret, 0)]),
        "pc 0: stack underflow",
    );
    assert_invalid(&single_func(1, 2, &[(Op::Ret, 0)]), "stack underflow");
    assert_invalid(
        &single_func(1, 2, &[(Op::Load, 0), (Op::AddI, 0), (Op::Ret, 0)]),
        "pc 1: stack underflow",
    );
    // Builtin arity is taken from the builtin table.
    assert_invalid(
        &single_func(
            1,
            4,
            &[
                (Op::Load, 0),
                (Op::Load, 0),
                (Op::Builtin, BuiltinId::StringSlice.id()),
                (Op::Ret, 0),
            ],
        ),
        "pc 2: stack underflow",
    );
    // MAKE_MAP pops two values per pair.
    assert_invalid(
        &single_func(
            1,
            4,
            &[
                (Op::Load, 0),
                (Op::Load, 0),
                (Op::Load, 0),
                (Op::MakeMap, 2),
                (Op::Ret, 0),
            ],
        ),
        "pc 3: stack underflow",
    );
}

#[test]
fn rejects_stack_overflow() {
    assert_invalid(
        &single_func(
            1,
            2,
            &[(Op::Load, 0), (Op::Dup, 0), (Op::Dup, 0), (Op::Ret, 0)],
        ),
        "pc 2: stack height exceeds max_stack 2",
    );
    // Multi-push instructions count their full result.
    assert_invalid(
        &single_func(
            1,
            1,
            &[(Op::Load, 0), (Op::ListPop, 0), (Op::Pop, 0), (Op::Ret, 0)],
        ),
        "pc 1: stack height exceeds",
    );
}

#[test]
fn rejects_mismatched_heights_at_join() {
    let program = single_func(
        1,
        2,
        &[
            (Op::True, 0),
            (Op::JumpIfFalse, 3), // jumps to 3 with height 0
            (Op::Unit, 0),        // falls into 3 with height 1
            (Op::Unit, 0),
            (Op::Ret, 0),
        ],
    );
    assert_invalid(&program, "stack height mismatch at join");

    // A back edge that grows the stack on every iteration.
    let program = single_func(1, 4, &[(Op::Unit, 0), (Op::Jump, 0)]);
    assert_invalid(&program, "stack height mismatch at join");
}

#[test]
fn rejects_fallthrough_off_end() {
    assert_invalid(&single_func(1, 1, &[(Op::Load, 0)]), "falls off the end");
    assert_invalid(
        &single_func(1, 2, &[(Op::True, 0), (Op::JumpIfFalse, 0)]),
        "falls off the end",
    );
}

#[test]
fn accepts_unreachable_tail_and_trap_terminated_paths() {
    let program = single_func(
        1,
        1,
        &[
            (Op::Load, 0),
            (Op::Ret, 0),
            (Op::Pop, 0), // unreachable: not stack-checked, but still decoded
        ],
    );
    validate(&program).unwrap();
    decode(&encode(&program)).unwrap();
}

#[test]
fn rejects_duplicate_exports_and_empty_names() {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    let dup = program.funcs[0].clone();
    program.funcs.push(dup);
    assert_invalid(&program, "duplicate export `main`");
    program.funcs[1].is_export = false;
    validate(&program).unwrap();
    program.funcs[1].name.clear();
    assert_invalid(&program, "empty name");
}

#[test]
fn rejects_bad_debug_entries() {
    let entry = DebugEntry {
        func_idx: 1,
        pc: 0,
        source_id: 0,
        byte_start: 0,
        byte_end: 1,
        line: 1,
        col: 1,
    };
    let mut program = rich_program();
    program.debug_entries.push(DebugEntry {
        func_idx: 99,
        ..entry
    });
    assert_invalid(&program, "missing function");

    let mut program = rich_program();
    program.debug_entries.push(DebugEntry { pc: 12, ..entry });
    assert_invalid(&program, "outside function");

    let mut program = rich_program();
    program.debug_entries.push(DebugEntry {
        source_id: 1,
        ..entry
    });
    assert_invalid(&program, "missing source");

    let mut program = rich_program();
    program.debug_entries.push(DebugEntry {
        byte_start: 5,
        byte_end: 4,
        ..entry
    });
    assert_invalid(&program, "inverted byte range");
}
