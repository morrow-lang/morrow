//! v0.2 opcodes and builtins: `AssertEq`, typed JSON, and the builtin table version 2.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::indexing_slicing,
    clippy::missing_const_for_fn,
    clippy::unnecessary_wraps,
    clippy::too_many_lines
)]

mod common;

use common::{
    BIG, P, bi, call, err_v, ints, list_of, none, ok_v, op, option_of, result_of, run, s, sig,
    single, some, strs, sweep_limits, trap,
};
use morrow_bytecode::{BuiltinId, Op, Program};
use morrow_core::costs::sort_fuel;
use morrow_core::{
    FieldDef, HostValue, Limits, MapKey, MapKeyType, TrapKind, TypeDef, TypeId, TypeRef, VariantDef,
};
use morrow_vm::{NoopHost, Vm};

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

fn value(prog: &Program, args: &[HostValue]) -> HostValue {
    match run(prog, args) {
        Ok(out) => out.value,
        Err(t) => panic!("unexpected trap: {t:?}"),
    }
}

/// `main(a: T1, b: T2, ..) -> ret` that calls one builtin on its arguments.
fn builtin_prog(id: BuiltinId, params: Vec<TypeRef>, ret: TypeRef) -> Program {
    let n = u32::try_from(params.len()).unwrap();
    single(params, ret, n, |_| {
        let mut code: Vec<(Op, u32)> = (0..n).map(|i| (Op::Load, i)).collect();
        code.push(bi(id));
        code.push(op(Op::Ret));
        code
    })
}

fn float(f: f64) -> HostValue {
    HostValue::Float(f)
}

fn floats(xs: &[f64]) -> HostValue {
    HostValue::List(xs.iter().map(|&x| HostValue::Float(x)).collect())
}

/// Nominal types used by the JSON tests.
struct Types {
    user: TypeId,
    shape: TypeId,
}

fn add_types(p: &mut P) -> Types {
    let user = p.ty(TypeDef::Record {
        name: "User".into(),
        fields: vec![
            FieldDef {
                name: "name".into(),
                ty: TypeRef::String,
            },
            FieldDef {
                name: "age".into(),
                ty: TypeRef::Int,
            },
            FieldDef {
                name: "email".into(),
                ty: option_of(TypeRef::String),
            },
            FieldDef {
                name: "tags".into(),
                ty: list_of(TypeRef::String),
            },
        ],
    });
    let shape = p.ty(TypeDef::Enum {
        name: "Shape".into(),
        variants: vec![
            VariantDef {
                name: "Point".into(),
                payload: vec![],
            },
            VariantDef {
                name: "Circle".into(),
                payload: vec![TypeRef::Float],
            },
            VariantDef {
                name: "Rect".into(),
                payload: vec![TypeRef::Float, TypeRef::Float],
            },
        ],
    });
    Types { user, shape }
}

/// `main(text: String) -> Result<T, String>` decoding `text` as `T`.
fn decoder(ty: impl FnOnce(&Types) -> TypeRef) -> Program {
    let mut p = P::new();
    let types = add_types(&mut p);
    let ty = ty(&types);
    let tr = p.b.add_type_ref(ty.clone()).unwrap();
    p.main(
        sig(vec![TypeRef::String], result_of(ty, TypeRef::String)),
        1,
        &[(Op::Load, 0), (Op::JsonDecode, tr), op(Op::Ret)],
    );
    p.build()
}

/// `main(v: T) -> String` encoding `v`.
fn encoder(ty: impl FnOnce(&Types) -> TypeRef) -> Program {
    let mut p = P::new();
    let types = add_types(&mut p);
    let ty = ty(&types);
    let tr = p.b.add_type_ref(ty.clone()).unwrap();
    p.main(
        sig(vec![ty], TypeRef::String),
        1,
        &[(Op::Load, 0), (Op::JsonEncode, tr), op(Op::Ret)],
    );
    p.build()
}

fn decode_ok(prog: &Program, text: &str) -> HostValue {
    match value(prog, &[s(text)]) {
        HostValue::Variant {
            variant_name,
            mut fields,
            ..
        } if variant_name == "Ok" => fields.remove(0),
        other => panic!("decode of {text:?} failed: {other:?}"),
    }
}

fn decode_err(prog: &Program, text: &str) -> String {
    match value(prog, &[s(text)]) {
        HostValue::Variant {
            variant_name,
            fields,
            ..
        } if variant_name == "Err" => match &fields[..] {
            [HostValue::String(msg)] => msg.clone(),
            other => panic!("bad Err payload {other:?}"),
        },
        other => panic!("decode of {text:?} unexpectedly succeeded: {other:?}"),
    }
}

fn encode(prog: &Program, v: HostValue) -> String {
    match value(prog, &[v]) {
        HostValue::String(text) => text,
        other => panic!("encode returned {other:?}"),
    }
}

fn user(name: &str, age: i64, email: Option<&str>, tags: &[&str]) -> HostValue {
    HostValue::Record {
        type_name: "User".into(),
        fields: vec![
            s(name),
            HostValue::Int(age),
            email.map_or_else(none, |e| some(s(e))),
            strs(tags),
        ],
    }
}

fn shape(variant: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: "Shape".into(),
        variant_name: variant.into(),
        fields,
    }
}

// ---------------------------------------------------------------------------------------
// AssertEq
// ---------------------------------------------------------------------------------------

#[test]
fn assert_eq_passes_on_structural_equality() {
    let ty = list_of(list_of(TypeRef::String));
    let prog = single(vec![ty.clone(), ty], TypeRef::Int, 2, |p| {
        let one = p.int(1);
        vec![
            (Op::Load, 0),
            (Op::Load, 1),
            op(Op::AssertEq),
            one,
            op(Op::Ret),
        ]
    });
    let v = HostValue::List(vec![strs(&["a", "b"]), strs(&[])]);
    assert_eq!(value(&prog, &[v.clone(), v]), HostValue::Int(1));
}

#[test]
fn assert_eq_charges_exactly_like_eq() {
    let ty = list_of(TypeRef::String);
    let with_assert = single(vec![ty.clone(), ty.clone()], TypeRef::Unit, 2, |_| {
        vec![
            (Op::Load, 0),
            (Op::Load, 1),
            op(Op::AssertEq),
            op(Op::Unit),
            op(Op::Ret),
        ]
    });
    let with_eq = single(vec![ty.clone(), ty], TypeRef::Unit, 2, |_| {
        vec![
            (Op::Load, 0),
            (Op::Load, 1),
            op(Op::Eq),
            op(Op::Pop),
            op(Op::Unit),
            op(Op::Ret),
        ]
    });
    let v = strs(&["hello world, this string is long enough", "x"]);
    let a = run(&with_assert, &[v.clone(), v.clone()]).unwrap();
    let b = run(&with_eq, &[v.clone(), v]).unwrap();
    // `Eq` + `Pop` is one instruction more than `AssertEq`.
    assert_eq!(a.stats.fuel_used + 1, b.stats.fuel_used);
    assert_eq!(a.stats.mem_peak, b.stats.mem_peak);
}

#[test]
fn assert_eq_failure_traps_and_releases_operands() {
    let ty = list_of(TypeRef::String);
    let prog = single(vec![ty.clone(), ty], TypeRef::Unit, 2, |_| {
        vec![
            (Op::Load, 0),
            (Op::Load, 1),
            op(Op::AssertEq),
            op(Op::Unit),
            op(Op::Ret),
        ]
    });
    let t = trap(&prog, &[strs(&["a"]), strs(&["b"])]);
    assert_eq!(t.kind, TrapKind::AssertionFailed);
    assert_eq!(t.message, "assertion failed: left != right");
    assert_eq!(t.frames[0].func_name, "main");
    let t = trap(&prog, &[strs(&["a"]), strs(&["a", "b"])]);
    assert_eq!(t.kind, TrapKind::AssertionFailed);
    sweep_limits(
        &prog,
        &mut NoopHost,
        &[strs(&["x", "y"]), strs(&["x", "y"])],
    );
}

// ---------------------------------------------------------------------------------------
// JSON decode
// ---------------------------------------------------------------------------------------

#[test]
fn json_decodes_scalars() {
    let unit = decoder(|_| TypeRef::Unit);
    assert_eq!(decode_ok(&unit, " null "), HostValue::Unit);
    let b = decoder(|_| TypeRef::Bool);
    assert_eq!(decode_ok(&b, "true"), HostValue::Bool(true));
    assert_eq!(decode_ok(&b, "false"), HostValue::Bool(false));
    let int = decoder(|_| TypeRef::Int);
    assert_eq!(decode_ok(&int, "42"), HostValue::Int(42));
    assert_eq!(decode_ok(&int, "-0"), HostValue::Int(0));
    assert_eq!(
        decode_ok(&int, "-9223372036854775808"),
        HostValue::Int(i64::MIN)
    );
    assert_eq!(
        decode_ok(&int, "9223372036854775807"),
        HostValue::Int(i64::MAX)
    );
    assert!(decode_err(&int, "9223372036854775808").contains("out of range"));
    assert!(decode_err(&int, "1.0").contains("fraction or exponent"));
    assert!(decode_err(&int, "1e2").contains("fraction or exponent"));
    assert_eq!(decode_err(&int, "\"1\""), "$: expected Int, found string");
    let f = decoder(|_| TypeRef::Float);
    assert_eq!(decode_ok(&f, "1.5"), float(1.5));
    assert_eq!(decode_ok(&f, "1e2"), float(100.0));
    assert_eq!(decode_ok(&f, "7"), float(7.0));
    assert_eq!(decode_ok(&f, "2.5E-3"), float(0.0025));
    let HostValue::Float(z) = decode_ok(&f, "-0.0") else {
        panic!("expected a float")
    };
    assert_eq!(z.to_bits(), 0, "-0.0 canonicalizes to +0.0");
    assert!(decode_err(&f, "1e400").contains("out of range"));
    assert!(decode_err(&f, "NaN").contains("invalid JSON"));
}

#[test]
fn json_decodes_strings_and_escapes() {
    let st = decoder(|_| TypeRef::String);
    assert_eq!(
        decode_ok(&st, r#""a\n\t\"\\\/\b\f\ré😀é""#),
        s("a\n\t\"\\/\u{8}\u{c}\ré😀é")
    );
    assert_eq!(decode_ok(&st, r#""""#), s(""));
    for bad in [
        r#""\ud800""#,
        r#""\ud800A""#,
        r#""\udc00x""#,
        r#""\x""#,
        r#""\u12""#,
        "\"a\nb\"",
        r#""abc"#,
    ] {
        let msg = decode_err(&st, bad);
        assert!(msg.starts_with("$: invalid JSON at byte"), "{bad}: {msg}");
    }
    assert!(decode_err(&st, r#""\ud800""#).contains("lone UTF-16 surrogate"));
}

#[test]
fn json_rejects_malformed_documents() {
    let prog = decoder(|_| list_of(TypeRef::Int));
    for bad in [
        "", " ", "[", "[1,", "[1 2]", "[1,]", "[,1]", "01", "[01]", "[1.]", "[1e]", "[-]", "[1]x",
        "[1] [2]", "tru", "[nul]", "[+1]", "[.5]", "[1]\u{0}",
    ] {
        let msg = decode_err(&prog, bad);
        assert!(
            msg.contains("invalid JSON") || msg.contains("expected"),
            "{bad:?}: {msg}"
        );
    }
    assert_eq!(
        decode_err(&prog, "[1]x"),
        "$: invalid JSON at byte 3: trailing characters after the JSON value"
    );
    assert_eq!(decode_ok(&prog, " [ 1 , 2 ]\n"), ints(&[1, 2]));
}

#[test]
fn json_decodes_nested_lists_and_maps() {
    let nested = decoder(|_| list_of(list_of(TypeRef::Int)));
    assert_eq!(
        decode_ok(&nested, "[[1,2],[],[3]]"),
        HostValue::List(vec![ints(&[1, 2]), ints(&[]), ints(&[3])])
    );
    assert_eq!(
        decode_err(&nested, "[[1],[2,\"x\"]]"),
        "$[1][1]: expected Int, found string"
    );
    let map = decoder(|_| TypeRef::Map(MapKeyType::String, Box::new(list_of(TypeRef::Int))));
    assert_eq!(
        decode_ok(&map, r#"{"b":[1],"a":[],"ab":[2,3]}"#),
        HostValue::map_from_entries(vec![
            (MapKey::String("a".into()), ints(&[])),
            (MapKey::String("ab".into()), ints(&[2, 3])),
            (MapKey::String("b".into()), ints(&[1])),
        ])
    );
    assert_eq!(decode_ok(&map, "{}"), HostValue::Map(vec![]));
    assert_eq!(
        decode_err(&map, r#"{"a":[1],"a":[2]}"#),
        "$: duplicate key `a`"
    );
    // Duplicates are detected after unescaping.
    assert_eq!(
        decode_err(&map, r#"{"a":[1],"a":[2]}"#),
        "$: duplicate key `a`"
    );
    assert_eq!(
        decode_err(&map, r#"{"k":[true]}"#),
        "$.k[0]: expected Int, found boolean"
    );
    let int_map = decoder(|_| TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Bool)));
    assert_eq!(
        decode_ok(&int_map, r#"{"10":true,"-3":false,"9":true}"#),
        HostValue::map_from_entries(vec![
            (MapKey::Int(-3), HostValue::Bool(false)),
            (MapKey::Int(9), HostValue::Bool(true)),
            (MapKey::Int(10), HostValue::Bool(true)),
        ])
    );
    assert!(decode_err(&int_map, r#"{"01":true}"#).contains("not a canonical Int"));
    assert!(decode_err(&int_map, r#"{"x":true}"#).contains("not a canonical Int"));
}

#[test]
fn json_decodes_records() {
    let prog = decoder(|t| TypeRef::Record(t.user));
    assert_eq!(
        decode_ok(
            &prog,
            r#"{"tags":["a","b"],"age":30,"name":"Ada","email":"ada@example.com"}"#
        ),
        user("Ada", 30, Some("ada@example.com"), &["a", "b"])
    );
    // Missing and explicit-null Option fields are `None`; unknown fields are skipped.
    assert_eq!(
        decode_ok(
            &prog,
            r#"{"name":"Bo","age":1,"tags":[],"extra":{"deep":[1,{"x":null}],"s":"é"}}"#
        ),
        user("Bo", 1, None, &[])
    );
    assert_eq!(
        decode_ok(&prog, r#"{"name":"Bo","age":1,"tags":[],"email":null}"#),
        user("Bo", 1, None, &[])
    );
    assert_eq!(
        decode_err(&prog, r#"{"name":"Bo","tags":[]}"#),
        "$: missing field `age`"
    );
    assert_eq!(
        decode_err(&prog, r#"{"name":"Bo","age":1,"tags":[],"age":2}"#),
        "$: duplicate key `age`"
    );
    assert_eq!(
        decode_err(&prog, r#"{"name":"Bo","age":1,"tags":[],"x":1,"x":2}"#),
        "$: duplicate key `x`"
    );
    assert_eq!(
        decode_err(&prog, r#"{"name":"Bo","age":1,"tags":["a",2]}"#),
        "$.tags[1]: expected String, found number"
    );
    assert_eq!(decode_err(&prog, "[]"), "$: expected User, found array");
    // Unknown fields are still syntax-checked.
    assert!(
        decode_err(&prog, r#"{"name":"Bo","age":1,"tags":[],"x":[1,]}"#).contains("invalid JSON")
    );
    // List of records with a nested error path.
    let users = decoder(|t| list_of(TypeRef::Record(t.user)));
    assert_eq!(
        decode_err(
            &users,
            r#"[{"name":"A","age":1,"tags":[]},{"name":"B","age":"x","tags":[]}]"#
        ),
        "$[1].age: expected Int, found string"
    );
}

#[test]
fn json_decodes_enums_options_and_results() {
    let prog = decoder(|t| list_of(TypeRef::Enum(t.shape)));
    assert_eq!(
        decode_ok(&prog, r#"["Point",{"Circle":1.5},{"Rect":[2,3.5]}]"#),
        HostValue::List(vec![
            shape("Point", vec![]),
            shape("Circle", vec![float(1.5)]),
            shape("Rect", vec![float(2.0), float(3.5)]),
        ])
    );
    for (bad, want) in [
        (
            r#"["Circle"]"#,
            "$[0]: variant `Circle` has a payload; expected an object",
        ),
        (
            r#"[{"Point":null}]"#,
            "$[0].Point: variant `Point` has no payload; expected a string",
        ),
        (r#"["Square"]"#, "$[0]: unknown variant `Square`"),
        (
            r#"[{"Circle":1,"Point":2}]"#,
            "$[0].Point: expected exactly one variant key",
        ),
        ("[{}]", "$[0]: expected exactly one variant key"),
        (
            r#"[{"Rect":[1]}]"#,
            "$[0].Rect: expected exactly 2 payload values",
        ),
        (
            r#"[{"Rect":[1,2,3]}]"#,
            "$[0].Rect: expected exactly 2 payload values",
        ),
        (
            r#"[{"Rect":1}]"#,
            "$[0].Rect: expected an array of 2 payload values",
        ),
        (
            r#"[{"Rect":[1,"x"]}]"#,
            "$[0].Rect[1]: expected Float, found string",
        ),
        ("[3]", "$[0]: expected Shape, found number"),
    ] {
        assert_eq!(decode_err(&prog, bad), want, "{bad}");
    }
    let opt = decoder(|_| option_of(TypeRef::Int));
    assert_eq!(decode_ok(&opt, "null"), none());
    assert_eq!(decode_ok(&opt, "5"), some(HostValue::Int(5)));
    let res = decoder(|_| result_of(TypeRef::Int, TypeRef::String));
    assert_eq!(decode_ok(&res, r#"{"Ok":1}"#), ok_v(HostValue::Int(1)));
    assert_eq!(decode_ok(&res, r#"{"Err":"no"}"#), err_v(s("no")));
    assert_eq!(
        decode_err(&res, r#"{"Maybe":1}"#),
        "$.Maybe: unknown variant `Maybe`"
    );
}

#[test]
fn json_decode_depth_is_bounded() {
    let mut deep = TypeRef::Int;
    for _ in 0..40 {
        deep = list_of(deep);
    }
    let prog = decoder(|_| deep);
    let text = format!("{}1{}", "[".repeat(40), "]".repeat(40));
    assert!(decode_err(&prog, &text).contains("maximum depth"));
    // 31 lists inside the `Result` wrapper is the deepest value the host boundary exports.
    let ok_depth = {
        let mut ty = TypeRef::Int;
        for _ in 0..31 {
            ty = list_of(ty);
        }
        decoder(|_| ty)
    };
    let text = format!("{}1{}", "[".repeat(31), "]".repeat(31));
    decode_ok(&ok_depth, &text);
    // Skipped unknown fields are depth-bounded too (and never recurse natively).
    let rec = decoder(|t| TypeRef::Record(t.user));
    let text = format!(
        r#"{{"name":"a","age":1,"tags":[],"junk":{}{}}}"#,
        "[".repeat(5000),
        "]".repeat(5000)
    );
    assert!(decode_err(&rec, &text).contains("maximum depth"));
}

#[test]
fn json_decode_limits_are_exact_and_leak_free() {
    let rec = decoder(|t| list_of(TypeRef::Record(t.user)));
    let ok_text = s(
        r#"[{"name":"Ada","age":3,"tags":["x","yy"],"email":"e"},{"name":"B","age":4,"tags":[]}]"#,
    );
    sweep_limits(&rec, &mut NoopHost, &[ok_text]);
    // Failing documents allocate partial values that must be rolled back.
    let bad_text = s(r#"[{"name":"Ada","age":3,"tags":["x","yy"]},{"name":"B","tags":[]}]"#);
    sweep_limits(&rec, &mut NoopHost, &[bad_text]);
    let map = decoder(|_| TypeRef::Map(MapKeyType::String, Box::new(TypeRef::String)));
    sweep_limits(&map, &mut NoopHost, &[s(r#"{"z":"1","a":"2","m":"3"}"#)]);
    sweep_limits(&map, &mut NoopHost, &[s(r#"{"z":"1","a":"2","z":"3"}"#)]);
    let shapes = decoder(|t| list_of(TypeRef::Enum(t.shape)));
    sweep_limits(
        &shapes,
        &mut NoopHost,
        &[s(r#"["Point",{"Rect":[1,2]},{"Circle":3}]"#)],
    );
}

#[test]
fn json_decode_of_constant_and_heap_strings_agree() {
    // Input from the constant pool (borrowed) and from the heap (copied) behave the same.
    let mut p = P::new();
    let tr = p.b.add_type_ref(list_of(TypeRef::Int)).unwrap();
    let text = p.str("[1,2,3]");
    let empty = p.str("");
    p.main(
        sig(vec![], result_of(list_of(TypeRef::Int), TypeRef::String)),
        0,
        &[
            text,
            empty,
            (Op::Concat, 2),
            (Op::JsonDecode, tr),
            op(Op::Ret),
        ],
    );
    let heap_prog = p.build();
    let mut p = P::new();
    let tr = p.b.add_type_ref(list_of(TypeRef::Int)).unwrap();
    let text = p.str("[1,2,3]");
    p.main(
        sig(vec![], result_of(list_of(TypeRef::Int), TypeRef::String)),
        0,
        &[text, (Op::JsonDecode, tr), op(Op::Ret)],
    );
    let const_prog = p.build();
    assert_eq!(value(&heap_prog, &[]), ok_v(ints(&[1, 2, 3])));
    assert_eq!(value(&const_prog, &[]), ok_v(ints(&[1, 2, 3])));
}

// ---------------------------------------------------------------------------------------
// JSON encode
// ---------------------------------------------------------------------------------------

#[test]
fn json_encodes_canonically() {
    let rec = encoder(|t| TypeRef::Record(t.user));
    assert_eq!(
        encode(&rec, user("Ada \"A\"\n", 30, Some("é"), &["x", "y"])),
        r#"{"name":"Ada \"A\"\n","age":30,"email":"é","tags":["x","y"]}"#
    );
    assert_eq!(
        encode(&rec, user("B", -1, None, &[])),
        r#"{"name":"B","age":-1,"email":null,"tags":[]}"#
    );
    let shapes = encoder(|t| list_of(TypeRef::Enum(t.shape)));
    assert_eq!(
        encode(
            &shapes,
            HostValue::List(vec![
                shape("Point", vec![]),
                shape("Circle", vec![float(1.5)]),
                shape("Rect", vec![float(2.0), float(-0.25)]),
            ])
        ),
        r#"["Point",{"Circle":1.5},{"Rect":[2.0,-0.25]}]"#
    );
    let map = encoder(|_| TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int)));
    assert_eq!(
        encode(
            &map,
            HostValue::map_from_entries(vec![
                (MapKey::String("b".into()), HostValue::Int(1)),
                (MapKey::String("B".into()), HostValue::Int(2)),
                (MapKey::String("a".into()), HostValue::Int(3)),
            ])
        ),
        r#"{"B":2,"a":3,"b":1}"#
    );
    let int_map = encoder(|_| TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Unit)));
    assert_eq!(
        encode(
            &int_map,
            HostValue::map_from_entries(vec![
                (MapKey::Int(10), HostValue::Unit),
                (MapKey::Int(-2), HostValue::Unit),
            ])
        ),
        r#"{"-2":null,"10":null}"#
    );
    let res = encoder(|_| list_of(result_of(option_of(TypeRef::Int), TypeRef::String)));
    assert_eq!(
        encode(
            &res,
            HostValue::List(vec![
                ok_v(some(HostValue::Int(1))),
                ok_v(none()),
                err_v(s("bad")),
            ])
        ),
        r#"[{"Ok":1},{"Ok":null},{"Err":"bad"}]"#
    );
    let scalars = encoder(|_| list_of(TypeRef::Float));
    assert_eq!(
        encode(&scalars, floats(&[0.0, 1e21, 1e-7, 123.456])),
        "[0.0,1000000000000000000000.0,0.0000001,123.456]"
    );
    let control = encoder(|_| TypeRef::String);
    assert_eq!(encode(&control, s("\u{1}\u{1f}/")), r#""\u0001\u001f/""#);
}

#[test]
fn json_round_trips() {
    let ty = |t: &Types| {
        TypeRef::Map(
            MapKeyType::String,
            Box::new(list_of(result_of(
                TypeRef::Record(t.user),
                TypeRef::Enum(t.shape),
            ))),
        )
    };
    let enc = encoder(ty);
    let dec = decoder(ty);
    let v = HostValue::map_from_entries(vec![
        (
            MapKey::String("k\"ey".into()),
            HostValue::List(vec![
                ok_v(user("Ada", 3, Some("x@y"), &["t"])),
                err_v(shape("Rect", vec![float(1.0), float(2.5)])),
            ]),
        ),
        (
            MapKey::String(String::new()),
            HostValue::List(vec![err_v(shape("Point", vec![]))]),
        ),
    ]);
    let text = encode(&enc, v.clone());
    assert_eq!(decode_ok(&dec, &text), v);
    // Encoding the decoded value reproduces the canonical text byte for byte.
    assert_eq!(encode(&enc, decode_ok(&dec, &text)), text);
}

#[test]
fn json_encode_limits_are_exact_and_leak_free() {
    let rec = encoder(|t| list_of(TypeRef::Record(t.user)));
    let v = HostValue::List(vec![
        user("Ada", 3, Some("e"), &["x", "yy"]),
        user("B", 4, None, &[]),
    ]);
    sweep_limits(&rec, &mut NoopHost, &[v]);
}

#[test]
fn json_encode_of_exponentially_shared_value_is_bounded() {
    // xs = [0]; repeat 30 times: xs = [xs, xs]. The logical value has 2^30 leaves but only
    // 31 heap objects; encoding must stop once the partial output is unaffordable.
    let mut ty = TypeRef::Int;
    for _ in 0..31 {
        ty = list_of(ty);
    }
    let mut p = P::new();
    let tr = p.b.add_type_ref(ty).unwrap();
    let zero = p.int(0);
    let mut code = vec![zero, (Op::MakeList, 1)];
    for _ in 0..30 {
        code.push(op(Op::Dup));
        code.push((Op::MakeList, 2));
    }
    code.push((Op::JsonEncode, tr));
    code.push(op(Op::Ret));
    p.main(sig(vec![], TypeRef::String), 0, &code);
    let prog = p.build();
    let mut vm = Vm::new();
    let limits = Limits {
        fuel: 100_000,
        ..BIG
    };
    let t = call(&mut vm, &prog, &mut NoopHost, &[], limits).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_eq!(t.stats.fuel_used, 100_000);
    let limits = Limits {
        memory_bytes: 4096,
        ..BIG
    };
    let t = call(&mut vm, &prog, &mut NoopHost, &[], limits).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfMemory);
}

// ---------------------------------------------------------------------------------------
// Builtins: sorting and list ends
// ---------------------------------------------------------------------------------------

#[test]
fn sort_orders_ints_floats_and_strings() {
    let p = builtin_prog(
        BuiltinId::ListSort,
        vec![list_of(TypeRef::Int)],
        list_of(TypeRef::Int),
    );
    assert_eq!(
        value(&p, &[ints(&[3, -1, 2, 2, i64::MIN])]),
        ints(&[i64::MIN, -1, 2, 2, 3])
    );
    assert_eq!(value(&p, &[ints(&[])]), ints(&[]));
    assert_eq!(value(&p, &[ints(&[5])]), ints(&[5]));
    let p = builtin_prog(
        BuiltinId::ListSort,
        vec![list_of(TypeRef::Float)],
        list_of(TypeRef::Float),
    );
    assert_eq!(
        value(&p, &[floats(&[2.5, -1.0, 0.0, 1e300, -3.5])]),
        floats(&[-3.5, -1.0, 0.0, 2.5, 1e300])
    );
    let p = builtin_prog(
        BuiltinId::ListSort,
        vec![list_of(TypeRef::String)],
        list_of(TypeRef::String),
    );
    assert_eq!(
        value(&p, &[strs(&["b", "a", "B", "", "ab", "é"])]),
        strs(&["", "B", "a", "ab", "b", "é"])
    );
    sweep_limits(
        &p,
        &mut NoopHost,
        &[strs(&["delta", "alpha", "charlie", "bravo"])],
    );
}

#[test]
fn sort_fuel_follows_the_schedule() {
    // `sort` and `reverse` allocate the same list; the difference is exactly `sort_fuel`.
    let items = strs(&[
        "a fairly long string number one to cross a 64-byte boundary....",
        "b",
        "c",
    ]);
    let bytes: u64 = 64 + 1 + 1;
    let sort = builtin_prog(
        BuiltinId::ListSort,
        vec![list_of(TypeRef::String)],
        list_of(TypeRef::String),
    );
    let rev = builtin_prog(
        BuiltinId::ListReverse,
        vec![list_of(TypeRef::String)],
        list_of(TypeRef::String),
    );
    let a = run(&sort, std::slice::from_ref(&items)).unwrap().stats;
    let b = run(&rev, &[items]).unwrap().stats;
    assert_eq!(a.fuel_used - b.fuel_used, sort_fuel(3, bytes));
    assert_eq!(a.mem_peak, b.mem_peak);
}

#[test]
fn sort_by_keys_is_stable() {
    let p = builtin_prog(
        BuiltinId::ListSortByKeys,
        vec![list_of(TypeRef::String), list_of(TypeRef::Int)],
        list_of(TypeRef::String),
    );
    assert_eq!(
        value(
            &p,
            &[strs(&["a", "b", "c", "d", "e"]), ints(&[2, 1, 2, 1, 0])]
        ),
        strs(&["e", "b", "d", "a", "c"])
    );
    assert_eq!(value(&p, &[strs(&[]), ints(&[])]), strs(&[]));
    assert_eq!(
        trap(&p, &[strs(&["a"]), ints(&[1, 2])]).kind,
        TrapKind::BadBytecode
    );
    let by_str = builtin_prog(
        BuiltinId::ListSortByKeys,
        vec![list_of(TypeRef::Int), list_of(TypeRef::String)],
        list_of(TypeRef::Int),
    );
    assert_eq!(
        value(&by_str, &[ints(&[1, 2, 3, 4]), strs(&["y", "x", "y", "x"])]),
        ints(&[2, 4, 1, 3])
    );
    let by_float = builtin_prog(
        BuiltinId::ListSortByKeys,
        vec![list_of(TypeRef::Int), list_of(TypeRef::Float)],
        list_of(TypeRef::Int),
    );
    assert_eq!(
        value(&by_float, &[ints(&[1, 2, 3]), floats(&[0.5, -0.5, 0.5])]),
        ints(&[2, 1, 3])
    );
    sweep_limits(
        &p,
        &mut NoopHost,
        &[strs(&["q", "w", "e"]), ints(&[3, 1, 2])],
    );
}

#[test]
fn first_and_last() {
    let first = builtin_prog(
        BuiltinId::ListFirst,
        vec![list_of(TypeRef::String)],
        option_of(TypeRef::String),
    );
    let last = builtin_prog(
        BuiltinId::ListLast,
        vec![list_of(TypeRef::String)],
        option_of(TypeRef::String),
    );
    assert_eq!(value(&first, &[strs(&["a", "b"])]), some(s("a")));
    assert_eq!(value(&last, &[strs(&["a", "b"])]), some(s("b")));
    assert_eq!(value(&first, &[strs(&[])]), none());
    assert_eq!(value(&last, &[strs(&[])]), none());
    sweep_limits(&last, &mut NoopHost, &[strs(&["a", "b"])]);
}

// ---------------------------------------------------------------------------------------
// Builtins: strings
// ---------------------------------------------------------------------------------------

#[test]
fn strip_prefix_and_suffix() {
    let pre = builtin_prog(
        BuiltinId::StringStripPrefix,
        vec![TypeRef::String, TypeRef::String],
        option_of(TypeRef::String),
    );
    let suf = builtin_prog(
        BuiltinId::StringStripSuffix,
        vec![TypeRef::String, TypeRef::String],
        option_of(TypeRef::String),
    );
    assert_eq!(value(&pre, &[s("foobar"), s("foo")]), some(s("bar")));
    assert_eq!(value(&pre, &[s("foobar"), s("bar")]), none());
    assert_eq!(value(&pre, &[s("foo"), s("")]), some(s("foo")));
    assert_eq!(value(&pre, &[s("fo"), s("foo")]), none());
    assert_eq!(value(&suf, &[s("foobar"), s("bar")]), some(s("foo")));
    assert_eq!(value(&suf, &[s("héé"), s("é")]), some(s("hé")));
    assert_eq!(value(&suf, &[s("foobar"), s("foo")]), none());
    sweep_limits(
        &pre,
        &mut NoopHost,
        &[s("prefix-and-the-rest"), s("prefix-")],
    );
}

#[test]
fn find_returns_byte_offsets() {
    let p = builtin_prog(
        BuiltinId::StringFind,
        vec![TypeRef::String, TypeRef::String],
        option_of(TypeRef::Int),
    );
    assert_eq!(value(&p, &[s("hello"), s("l")]), some(HostValue::Int(2)));
    assert_eq!(value(&p, &[s("aéb"), s("b")]), some(HostValue::Int(3)));
    assert_eq!(value(&p, &[s("hello"), s("")]), some(HostValue::Int(0)));
    assert_eq!(value(&p, &[s("hello"), s("z")]), none());
    assert_eq!(value(&p, &[s("hi"), s("hih")]), none());
    sweep_limits(&p, &mut NoopHost, &[s("needle in a haystack"), s("hay")]);
}

#[test]
fn lines_match_rust_str_lines() {
    let p = builtin_prog(
        BuiltinId::StringLines,
        vec![TypeRef::String],
        list_of(TypeRef::String),
    );
    for text in [
        "",
        "\n",
        "a",
        "a\n",
        "a\nb",
        "a\r\nb\r\n",
        "a\r",
        "a\rb\n",
        "\r\n",
        "\n\n",
        "a\n\nb",
        "a\r\n\r\n",
        "x\r\r\n",
        "é\nü",
    ] {
        let expected: Vec<&str> = text.lines().collect();
        assert_eq!(value(&p, &[s(text)]), strs(&expected), "{text:?}");
    }
    sweep_limits(&p, &mut NoopHost, &[s("one\r\ntwo\nthree")]);
}

#[test]
fn glob_matching() {
    let p = builtin_prog(
        BuiltinId::StringMatchesGlob,
        vec![TypeRef::String, TypeRef::String],
        TypeRef::Bool,
    );
    let cases: &[(&str, &str, bool)] = &[
        ("src/main.rs", "src/*.rs", true),
        ("src/a/main.rs", "src/*.rs", false),
        ("src/a/main.rs", "src/**/*.rs", true),
        ("src/main.rs", "src/**/*.rs", true),
        ("src/a/b/c/main.rs", "src/**/*.rs", true),
        ("srcx/main.rs", "src/**/*.rs", false),
        ("a/b/c", "**", true),
        ("a/b/c", "a/**", true),
        ("a/b/c", "*", false),
        ("abc", "a?c", true),
        ("a/c", "a?c", false),
        ("ac", "a?c", false),
        ("b", "[a-c]", true),
        ("d", "[a-c]", false),
        ("d", "[!a-c]", true),
        ("b", "[^a-c]", false),
        ("/", "[!a]", false),
        ("-", "[a-]", true),
        ("]", "[]]", true),
        ("x", "[]x]", true),
        ("*", "\\*", true),
        ("a", "\\*", false),
        ("[", "[", true),
        ("[ab", "[ab", true),
        ("é", "?", true),
        ("éa", "[é]a", true),
        ("", "", true),
        ("", "*", true),
        ("", "**", true),
        ("a", "", false),
        ("abc", "abc", true),
        ("abd", "abc", false),
        ("x.rs", "*.{rs}", false),
        ("\\", "\\", true),
        ("a.tar.gz", "*.gz", true),
        ("a.tar.gz", "*.tar", false),
    ];
    for &(text, pattern, want) in cases {
        assert_eq!(
            value(&p, &[s(text), s(pattern)]),
            HostValue::Bool(want),
            "{text:?} ~ {pattern:?}"
        );
    }
    // Patterns that make backtracking matchers explode stay linear here.
    let text = format!("{}b", "a".repeat(200));
    let pattern = format!("{}c", "a*".repeat(50));
    assert_eq!(value(&p, &[s(&text), s(&pattern)]), HostValue::Bool(false));
    let pattern = format!("{}b", "**a".repeat(50));
    assert_eq!(value(&p, &[s(&text), s(&pattern)]), HostValue::Bool(true));
    sweep_limits(
        &p,
        &mut NoopHost,
        &[s("src/deep/file.rs"), s("src/**/*.rs")],
    );
}

#[test]
fn sha256_matches_fips_vectors() {
    let p = builtin_prog(
        BuiltinId::StringSha256,
        vec![TypeRef::String],
        TypeRef::String,
    );
    for (input, digest) in [
        (
            String::new(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc".to_owned(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".to_owned(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
        (
            "a".repeat(1_000_000),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        ),
    ] {
        assert_eq!(value(&p, &[s(&input)]), s(digest));
    }
    sweep_limits(&p, &mut NoopHost, &[s("hash me")]);
}

#[test]
fn new_builtins_reject_mismatched_operands() {
    let sort = builtin_prog(
        BuiltinId::ListSort,
        vec![list_of(TypeRef::Bool)],
        list_of(TypeRef::Bool),
    );
    let t = trap(
        &sort,
        &[HostValue::List(vec![
            HostValue::Bool(true),
            HostValue::Bool(false),
        ])],
    );
    assert_eq!(t.kind, TrapKind::BadBytecode);
}
