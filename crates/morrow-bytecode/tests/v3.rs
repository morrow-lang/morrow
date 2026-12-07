//! `MRBC` v3: lowest-version encoding, `PUBLIC_CONSTS`, and builtin table v3.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

mod common;

use common::{
    assert_same_program, fix_total_len, pub_const_program, rich_program, sig, single_func,
};
use morrow_bytecode::codec::{SECTION_COUNT_V2, SECTION_COUNT_V3};
use morrow_bytecode::{
    BUILTIN_TABLE_V2, BUILTIN_TABLE_V3, BuiltinId, FORMAT_VERSION_V2, FORMAT_VERSION_V3, Op,
    Program, ProgramBuilder, PublicConst, PublicConstValue, decode, disassemble, encode,
    required_versions, validate,
};
use morrow_core::TypeRef;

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

fn header(bytes: &[u8]) -> (u16, u16, u32) {
    (
        u16::from_le_bytes([bytes[4], bytes[5]]),
        u16::from_le_bytes([bytes[8], bytes[9]]),
        u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
    )
}

fn round_trip(program: &Program) -> Program {
    validate(program).unwrap();
    let bytes = encode(program);
    let decoded = decode(&bytes).unwrap();
    assert_same_program(program, &decoded);
    assert_eq!(decoded.pub_consts, program.pub_consts);
    assert_eq!(encode(&decoded), bytes, "encoding must be canonical");
    decoded
}

/// `main(String, String) -> Result<Bool, String>` calling one builtin.
fn regex_program(builtin: BuiltinId) -> Program {
    let mut b = ProgramBuilder::new();
    let (params, code): (Vec<TypeRef>, Vec<(Op, u32)>) = match builtin {
        BuiltinId::RegexFind => (
            vec![TypeRef::String, TypeRef::String, TypeRef::Int],
            vec![
                (Op::Load, 0),
                (Op::Load, 1),
                (Op::Load, 2),
                (Op::Builtin, builtin.id()),
                (Op::Ret, 0),
            ],
        ),
        _ => (
            vec![TypeRef::String, TypeRef::String],
            vec![
                (Op::Load, 0),
                (Op::Load, 1),
                (Op::Builtin, builtin.id()),
                (Op::Ret, 0),
            ],
        ),
    };
    let locals = u32::try_from(params.len()).unwrap();
    let ret = TypeRef::Result(Box::new(TypeRef::Bool), Box::new(TypeRef::String));
    b.add_func("main", true, sig(params, ret), locals, locals, &code)
        .unwrap();
    b.build()
}

// --- lowest-version encoding -------------------------------------------------

#[test]
fn programs_without_v3_features_encode_as_v2() {
    for program in [
        rich_program(),
        single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]),
    ] {
        assert_eq!(
            required_versions(&program),
            (FORMAT_VERSION_V2, BUILTIN_TABLE_V2)
        );
        let bytes = encode(&program);
        assert_eq!(
            header(&bytes),
            (FORMAT_VERSION_V2, BUILTIN_TABLE_V2, SECTION_COUNT_V2)
        );
        let decoded = round_trip(&program);
        assert_eq!(decoded.pub_consts, []);
    }
}

#[test]
fn v3_image_is_the_v2_image_plus_a_public_consts_section() {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    let v2 = encode(&program);
    program.strings.push("git".into());
    program.pub_consts.push(PublicConst {
        name: "COMMANDS".into(),
        value: PublicConstValue::StringList(vec![0]),
    });
    let v3 = encode(&program);
    assert_eq!(
        header(&v3),
        (FORMAT_VERSION_V3, BUILTIN_TABLE_V2, SECTION_COUNT_V3)
    );

    // Same sections 1..9 except the extra interned string, then section 10.
    let mut expected: Vec<u8> = Vec::new();
    expected.extend_from_slice(b"MRBC");
    expected.extend_from_slice(&[3, 0, 1, 0, 2, 0, 0, 0]);
    expected.extend_from_slice(&0u32.to_le_bytes()); // total_len placeholder
    expected.extend_from_slice(&10u32.to_le_bytes());
    expected.extend_from_slice(&1u32.to_le_bytes()); // one string
    expected.extend_from_slice(&3u32.to_le_bytes());
    expected.extend_from_slice(b"git");
    expected.extend_from_slice(&v2[24..]); // consts .. tests, unchanged
    expected.extend_from_slice(&1u32.to_le_bytes()); // one public constant
    expected.extend_from_slice(&8u32.to_le_bytes());
    expected.extend_from_slice(b"COMMANDS");
    expected.push(5); // List<String>
    expected.extend_from_slice(&1u32.to_le_bytes());
    expected.extend_from_slice(&0u32.to_le_bytes());
    fix_total_len(&mut expected);
    assert_eq!(v3, expected);
    round_trip(&program);
}

#[test]
fn every_public_const_kind_round_trips() {
    let program = pub_const_program();
    let names: Vec<&str> = program.pub_consts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "COMMANDS", "EMPTY", "ENABLED", "MAX_ROWS", "RATIO", "TITLE", "UNIT"
        ]
    );
    let decoded = round_trip(&program);
    let bytes = encode(&decoded);
    assert_eq!(
        header(&bytes),
        (FORMAT_VERSION_V3, BUILTIN_TABLE_V2, SECTION_COUNT_V3)
    );
    assert_eq!(
        decoded.pub_const_strings("COMMANDS"),
        Some(vec!["git", "gh"])
    );
    assert_eq!(decoded.pub_const_strings("EMPTY"), Some(vec![]));
    assert_eq!(decoded.pub_const_strings("TITLE"), None);
    assert_eq!(decoded.pub_const_strings("MISSING"), None);
    assert_eq!(
        decoded.find_pub_const("MAX_ROWS").map(|c| &c.value),
        Some(&PublicConstValue::Int(-12))
    );
    assert!(decoded.find_pub_const("main").is_none());
    assert!(
        program.logical_size() > single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]).logical_size()
    );
}

#[test]
fn regex_builtins_need_builtin_table_v3() {
    for builtin in [BuiltinId::RegexIsMatch, BuiltinId::RegexFind] {
        let program = regex_program(builtin);
        assert_eq!(
            required_versions(&program),
            (FORMAT_VERSION_V3, BUILTIN_TABLE_V3)
        );
        let bytes = encode(&program);
        assert_eq!(
            header(&bytes),
            (FORMAT_VERSION_V3, BUILTIN_TABLE_V3, SECTION_COUNT_V3)
        );
        round_trip(&program);
    }
    // Other builtins stay on table v2.
    let program = single_func(
        1,
        2,
        &[
            (Op::Load, 0),
            (Op::Load, 0),
            (Op::Builtin, BuiltinId::IntMin.id()),
            (Op::Ret, 0),
        ],
    );
    assert_eq!(
        required_versions(&program),
        (FORMAT_VERSION_V2, BUILTIN_TABLE_V2)
    );
}

#[test]
fn disassembly_lists_public_consts_and_versions() {
    let text = disassemble(&pub_const_program());
    for needle in [
        "; MRBC v3 fuel_schedule=v1 builtin_table=v2",
        ".pub_consts",
        "  pub const COMMANDS: List<String> = [\"git\", \"gh\"]",
        "  pub const EMPTY: List<String> = []",
        "  pub const ENABLED: Bool = true",
        "  pub const MAX_ROWS: Int = -12",
        "  pub const RATIO: Float = 1.5",
        "  pub const TITLE: String = \"demo\"",
        "  pub const UNIT: Unit = ()",
    ] {
        assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
    }
    let text = disassemble(&regex_program(BuiltinId::RegexFind));
    assert!(
        text.starts_with("; MRBC v3 fuel_schedule=v1 builtin_table=v3"),
        "{text}"
    );
    assert!(text.contains("BUILTIN 60 ; Regex.find/3"), "{text}");
}

// --- malformed v3 ----------------------------------------------------------

fn with_pub_consts(consts: Vec<PublicConst>) -> Program {
    let mut program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    program.strings.push("git".into());
    program.pub_consts = consts;
    program
}

fn pc(name: &str, value: PublicConstValue) -> PublicConst {
    PublicConst {
        name: name.into(),
        value,
    }
}

#[test]
fn rejects_unsorted_duplicate_and_empty_names() {
    assert_invalid(
        &with_pub_consts(vec![
            pc("B", PublicConstValue::Unit),
            pc("A", PublicConstValue::Unit),
        ]),
        "not strictly sorted",
    );
    assert_invalid(
        &with_pub_consts(vec![
            pc("A", PublicConstValue::Unit),
            pc("A", PublicConstValue::Int(1)),
        ]),
        "not strictly sorted",
    );
    assert_invalid(
        &with_pub_consts(vec![pc("", PublicConstValue::Unit)]),
        "empty name",
    );
}

#[test]
fn rejects_bad_string_indices() {
    assert_invalid(
        &with_pub_consts(vec![pc("S", PublicConstValue::String(1))]),
        "references missing string s1",
    );
    assert_invalid(
        &with_pub_consts(vec![pc("L", PublicConstValue::StringList(vec![0, 7]))]),
        "references missing string s7",
    );
}

#[test]
fn rejects_non_canonical_floats() {
    for f in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.0] {
        assert_invalid(
            &with_pub_consts(vec![pc("F", PublicConstValue::Float(f))]),
            "canonical finite float",
        );
    }
    // The decoder rejects them before validation, too.
    for (f, needle) in [(f64::NAN, "not a finite float"), (-0.0, "negative zero")] {
        let mut bytes = encode(&with_pub_consts(vec![pc(
            "F",
            PublicConstValue::Float(1.0),
        )]));
        let at = bytes.len() - 8;
        bytes[at..].copy_from_slice(&f.to_bits().to_le_bytes());
        assert_decode_err(&bytes, needle);
    }
}

#[test]
fn rejects_bad_tags_and_bool_bytes() {
    let good = encode(&with_pub_consts(vec![pc(
        "B",
        PublicConstValue::Bool(true),
    )]));
    decode(&good).unwrap();
    let mut bytes = good.clone();
    let tag_at = bytes.len() - 2;
    assert_eq!(bytes[tag_at], 1);
    bytes[tag_at] = 6;
    assert_decode_err(&bytes, "invalid tag 6");
    let mut bytes = good;
    let last = bytes.len() - 1;
    bytes[last] = 2;
    assert_decode_err(&bytes, "invalid Bool byte 2");
}

#[test]
fn rejects_truncated_lists_and_huge_counts() {
    let good = encode(&with_pub_consts(vec![pc(
        "L",
        PublicConstValue::StringList(vec![0, 0]),
    )]));
    decode(&good).unwrap();
    // Drop the last list item.
    let mut bytes = good[..good.len() - 4].to_vec();
    fix_total_len(&mut bytes);
    assert_decode_err(&bytes, "public constant list item count 2 exceeds");
    // Claim far more list items than bytes remain.
    let mut bytes = good.clone();
    let len_at = bytes.len() - 12;
    bytes[len_at..len_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_decode_err(&bytes, "public constant list item count");
    // Claim far more constants than bytes remain.
    let mut bytes = good;
    let count_at = bytes.len() - 4 - 4 - 1 - 1 - 4 - 8;
    bytes[count_at..count_at + 4].copy_from_slice(&0x0100_0000u32.to_le_bytes());
    assert_decode_err(&bytes, "public constant count");
}

#[test]
fn rejects_non_canonical_headers() {
    // A v2 program written as v3 with an empty PUBLIC_CONSTS section.
    let program = single_func(1, 1, &[(Op::Load, 0), (Op::Ret, 0)]);
    let mut bytes = encode(&program);
    bytes[4] = 3;
    assert_decode_err(&bytes, "format version 3 expects 10 sections, found 9");
    bytes[16] = 10;
    bytes.extend_from_slice(&0u32.to_le_bytes());
    fix_total_len(&mut bytes);
    assert_decode_err(&bytes, "non-canonical header: format version 3");
    // ... and with builtin table v3.
    bytes[8] = 3;
    assert_decode_err(&bytes, "non-canonical header: builtin table version 3");

    // A regex program whose header claims builtin table v2.
    let mut bytes = encode(&regex_program(BuiltinId::RegexIsMatch));
    bytes[8] = 2;
    assert_decode_err(&bytes, "requires builtin table version 3");

    // Builtin table v3 is only valid in a v3 image.
    let mut bytes = encode(&program);
    bytes[8] = 3;
    assert_decode_err(&bytes, "builtin table version 3 requires format version 3");

    // Unknown versions.
    let mut bytes = encode(&program);
    bytes[4] = 4;
    assert_decode_err(&bytes, "unsupported format version 4");
    let mut bytes = encode(&program);
    bytes[8] = 4;
    assert_decode_err(&bytes, "unsupported builtin table version 4");
}
