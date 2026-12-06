//! Every v1 builtin, called through the `Builtin` opcode with imported (heap) arguments,
//! plus bit-exact checks of the `no_std` float helpers against the platform `f64` methods.

// Integration-test crate: helper functions outside `#[test]` bodies assert by panicking, and
// clippy.toml's test allowances only cover `#[test]` functions themselves.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::indexing_slicing,
    clippy::missing_const_for_fn,
    clippy::unnecessary_wraps
)]

mod common;

use common::{
    bi, err_v, ints, list_of, none, ok_v, op, option_of, result_of, run, s, single, smap, some,
    strs, sweep_limits,
};
use morrow_bytecode::{BuiltinId, Op, ProgramBuilder};
use morrow_core::{HostValue, Limits, MapKey, MapKeyType, TrapKind, TypeRef};
use morrow_vm::builtins::call_builtin;
use morrow_vm::{Heap, NoopHost, Value};

/// Call builtin `id` with `args` (loaded from imported parameters) and return its result.
fn call(id: BuiltinId, args: &[(TypeRef, HostValue)], ret: TypeRef) -> Result<HostValue, TrapKind> {
    let params: Vec<TypeRef> = args.iter().map(|(t, _)| t.clone()).collect();
    let values: Vec<HostValue> = args.iter().map(|(_, v)| v.clone()).collect();
    let n = u32::try_from(args.len()).unwrap();
    let prog = single(params, ret, n, |_| {
        let mut code: Vec<(Op, u32)> = (0..n).map(|i| (Op::Load, i)).collect();
        code.push(bi(id));
        code.push(op(Op::Ret));
        code
    });
    run(&prog, &values).map(|o| o.value).map_err(|t| t.kind)
}

fn int(n: i64) -> (TypeRef, HostValue) {
    (TypeRef::Int, HostValue::Int(n))
}

fn flt(f: f64) -> (TypeRef, HostValue) {
    (TypeRef::Float, HostValue::Float(f))
}

fn st(v: &str) -> (TypeRef, HostValue) {
    (TypeRef::String, s(v))
}

fn int_list(xs: &[i64]) -> (TypeRef, HostValue) {
    (list_of(TypeRef::Int), ints(xs))
}

fn smap_ty() -> TypeRef {
    TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int))
}

const I: TypeRef = TypeRef::Int;
const F: TypeRef = TypeRef::Float;
const B: TypeRef = TypeRef::Bool;
const S: TypeRef = TypeRef::String;

fn hi(n: i64) -> Result<HostValue, TrapKind> {
    Ok(HostValue::Int(n))
}

fn hf(f: f64) -> Result<HostValue, TrapKind> {
    Ok(HostValue::Float(f))
}

fn hb(b: bool) -> Result<HostValue, TrapKind> {
    Ok(HostValue::Bool(b))
}

fn hs(v: &str) -> Result<HostValue, TrapKind> {
    Ok(s(v))
}

#[test]
fn int_builtins() {
    assert_eq!(call(BuiltinId::IntToString, &[int(-42)], S), hs("-42"));
    assert_eq!(
        call(BuiltinId::IntToString, &[int(i64::MIN)], S),
        hs("-9223372036854775808")
    );
    assert_eq!(call(BuiltinId::IntToFloat, &[int(-3)], F), hf(-3.0));
    assert_eq!(call(BuiltinId::IntToFloat, &[int(0)], F), hf(0.0));
    assert_eq!(
        call(BuiltinId::IntToFloat, &[int(i64::MAX)], F),
        hf(9_223_372_036_854_775_808.0)
    );
    assert_eq!(
        call(BuiltinId::IntToFloat, &[int(i64::MIN)], F),
        hf(-9_223_372_036_854_775_808.0)
    );
    // Ties round to even: 2^53 + 1 -> 2^53, 2^53 + 3 -> 2^53 + 4.
    assert_eq!(
        call(BuiltinId::IntToFloat, &[int(9_007_199_254_740_993)], F),
        hf(9_007_199_254_740_992.0)
    );
    assert_eq!(
        call(BuiltinId::IntToFloat, &[int(9_007_199_254_740_995)], F),
        hf(9_007_199_254_740_996.0)
    );
    assert_eq!(call(BuiltinId::IntAbs, &[int(-5)], I), hi(5));
    assert_eq!(
        call(BuiltinId::IntAbs, &[int(i64::MIN)], I),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(call(BuiltinId::IntMin, &[int(3), int(-2)], I), hi(-2));
    assert_eq!(call(BuiltinId::IntMax, &[int(3), int(-2)], I), hi(3));
}

#[test]
fn int_to_float_matches_platform_conversion() {
    let program = ProgramBuilder::new().build();
    let mut heap = Heap::new(Limits::default());
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    for _ in 0..20_000 {
        x = x
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let n = i64::from_ne_bytes(x.to_ne_bytes()) >> (x % 60);
        let Value::Float(f) =
            call_builtin(BuiltinId::IntToFloat, &program, &mut heap, &[Value::Int(n)]).unwrap()
        else {
            panic!("expected float");
        };
        #[allow(clippy::cast_precision_loss, clippy::as_conversions)]
        let expected = n as f64;
        assert_eq!(f.to_bits(), expected.to_bits(), "{n}");
    }
}

#[test]
fn float_builtins() {
    assert_eq!(call(BuiltinId::FloatToString, &[flt(1.0)], S), hs("1.0"));
    assert_eq!(call(BuiltinId::FloatToString, &[flt(0.1)], S), hs("0.1"));
    assert_eq!(call(BuiltinId::FloatToString, &[flt(-2.5)], S), hs("-2.5"));
    assert_eq!(call(BuiltinId::FloatToInt, &[flt(-3.9)], I), hi(-3));
    assert_eq!(call(BuiltinId::FloatToInt, &[flt(3.9)], I), hi(3));
    assert_eq!(call(BuiltinId::FloatToInt, &[flt(0.5)], I), hi(0));
    assert_eq!(
        call(
            BuiltinId::FloatToInt,
            &[flt(-9_223_372_036_854_775_808.0)],
            I
        ),
        hi(i64::MIN)
    );
    assert_eq!(
        call(
            BuiltinId::FloatToInt,
            &[flt(9_223_372_036_854_774_784.0)],
            I
        ),
        hi(9_223_372_036_854_774_784)
    );
    assert_eq!(
        call(
            BuiltinId::FloatToInt,
            &[flt(9_223_372_036_854_775_808.0)],
            I
        ),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(
        call(BuiltinId::FloatToInt, &[flt(-1e19)], I),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(call(BuiltinId::FloatAbs, &[flt(-1.5)], F), hf(1.5));
    assert_eq!(call(BuiltinId::FloatFloor, &[flt(-1.5)], F), hf(-2.0));
    assert_eq!(call(BuiltinId::FloatCeil, &[flt(-1.5)], F), hf(-1.0));
    assert_eq!(call(BuiltinId::FloatRound, &[flt(-2.5)], F), hf(-3.0));
    assert_eq!(call(BuiltinId::FloatRound, &[flt(2.5)], F), hf(3.0));
    assert_eq!(call(BuiltinId::FloatTrunc, &[flt(-2.7)], F), hf(-2.0));
    assert_eq!(
        call(BuiltinId::FloatSqrt, &[flt(2.0)], F),
        hf(std::f64::consts::SQRT_2)
    );
    assert_eq!(call(BuiltinId::FloatSqrt, &[flt(0.0)], F), hf(0.0));
    assert_eq!(
        call(BuiltinId::FloatSqrt, &[flt(-1.0)], F),
        Err(TrapKind::FloatNotFinite)
    );
    // Rounding results in (-1, 0) are normalized to +0.0.
    for id in [
        BuiltinId::FloatCeil,
        BuiltinId::FloatRound,
        BuiltinId::FloatTrunc,
    ] {
        let Ok(HostValue::Float(f)) = call(id, &[flt(-0.3)], F) else {
            panic!("expected float");
        };
        assert_eq!(f.to_bits(), 0, "{id:?}");
    }
    assert_eq!(
        call(BuiltinId::BoolToString, &[(B, HostValue::Bool(true))], S),
        hs("true")
    );
    assert_eq!(
        call(BuiltinId::BoolToString, &[(B, HostValue::Bool(false))], S),
        hs("false")
    );
}

/// Deterministic pseudo-random finite `f64` bit patterns plus hand-picked edge cases.
fn float_samples() -> Vec<f64> {
    let mut out = vec![
        0.0,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        f64::from_bits(0x000F_FFFF_FFFF_FFFF),
        f64::MAX,
        f64::EPSILON,
        0.5,
        1.5,
        2.5,
        0.499_999_999_999_999_94,
        4_503_599_627_370_495.5,
        4_503_599_627_370_496.0,
        9_007_199_254_740_993.0,
        1e300,
        123_456.789,
    ];
    let negatives: Vec<f64> = out.iter().filter(|f| **f != 0.0).map(|f| -f).collect();
    out.extend(negatives);
    let mut x: u64 = 0x2545_F491_4F6C_DD1D;
    while out.len() < 60_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let f = f64::from_bits(x);
        if f.is_finite() {
            out.push(f);
        }
        // Also bias toward values with a small exponent, where rounding is interesting.
        let small =
            f64::from_bits((x & 0x800F_FFFF_FFFF_FFFF) | ((x >> 58).wrapping_add(1023) << 52));
        out.push(small);
    }
    out
}

/// A builtin and the platform `f64` method it must match bit for bit.
type Case = (BuiltinId, fn(f64) -> f64);

fn canonical(f: f64) -> f64 {
    if f == 0.0 { 0.0 } else { f }
}

#[test]
fn float_helpers_match_platform_bit_for_bit() {
    let program = ProgramBuilder::new().build();
    let mut heap = Heap::new(Limits {
        fuel: u64::MAX,
        ..Limits::default()
    });
    let cases: [Case; 5] = [
        (BuiltinId::FloatFloor, f64::floor),
        (BuiltinId::FloatCeil, f64::ceil),
        (BuiltinId::FloatRound, f64::round),
        (BuiltinId::FloatTrunc, f64::trunc),
        (BuiltinId::FloatAbs, f64::abs),
    ];
    for x in float_samples() {
        let x = canonical(x);
        for (id, reference) in cases {
            let got = call_builtin(id, &program, &mut heap, &[Value::Float(x)]).unwrap();
            let Value::Float(got) = got else {
                panic!("expected float")
            };
            assert_eq!(
                got.to_bits(),
                canonical(reference(x)).to_bits(),
                "{id:?}({x:e})"
            );
        }
        let got = call_builtin(
            BuiltinId::FloatSqrt,
            &program,
            &mut heap,
            &[Value::Float(x)],
        );
        if x < 0.0 {
            assert_eq!(got.unwrap_err(), TrapKind::FloatNotFinite);
        } else {
            let Ok(Value::Float(got)) = got else {
                panic!("expected float")
            };
            assert_eq!(got.to_bits(), x.sqrt().to_bits(), "sqrt({x:e})");
        }
        let got = call_builtin(
            BuiltinId::FloatToInt,
            &program,
            &mut heap,
            &[Value::Float(x)],
        );
        if (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&x) {
            #[allow(clippy::cast_possible_truncation, clippy::as_conversions)]
            let expected = x as i64;
            let Ok(Value::Int(got)) = got else {
                panic!("expected int for {x:e}")
            };
            assert_eq!(got, expected, "to_int({x:e})");
        } else {
            assert_eq!(got.unwrap_err(), TrapKind::IntegerOverflow);
        }
    }
    assert_eq!(heap.live_objects(), 0);
}

#[test]
fn string_queries() {
    assert_eq!(call(BuiltinId::StringByteLen, &[st("héllo")], I), hi(6));
    assert_eq!(call(BuiltinId::StringCharLen, &[st("héllo")], I), hi(5));
    assert_eq!(call(BuiltinId::StringIsEmpty, &[st("")], B), hb(true));
    assert_eq!(call(BuiltinId::StringIsEmpty, &[st("x")], B), hb(false));
    assert_eq!(
        call(BuiltinId::StringStartsWith, &[st("hello"), st("he")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::StringStartsWith, &[st("he"), st("hello")], B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::StringEndsWith, &[st("hello"), st("llo")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::StringEndsWith, &[st("hello"), st("he")], B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::StringContains, &[st("hello"), st("ell")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::StringContains, &[st("hello"), st("")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::StringContains, &[st("hello"), st("lol")], B),
        hb(false)
    );
}

#[test]
fn string_slice_uses_byte_offsets() {
    let slice = |lo, hi| {
        call(
            BuiltinId::StringSlice,
            &[st("héllo"), int(lo), int(hi)],
            option_of(S),
        )
    };
    assert_eq!(slice(0, 1), Ok(some(s("h"))));
    assert_eq!(slice(1, 3), Ok(some(s("é"))));
    assert_eq!(slice(0, 6), Ok(some(s("héllo"))));
    assert_eq!(slice(3, 3), Ok(some(s(""))));
    assert_eq!(slice(1, 2), Ok(none()), "not a char boundary");
    assert_eq!(slice(-1, 2), Ok(none()));
    assert_eq!(slice(3, 2), Ok(none()));
    assert_eq!(slice(0, 7), Ok(none()));
}

#[test]
fn string_split_matches_rust_semantics() {
    let split = |v: &str, sep: &str| call(BuiltinId::StringSplit, &[st(v), st(sep)], list_of(S));
    assert_eq!(split("a,b,,c", ","), Ok(strs(&["a", "b", "", "c"])));
    assert_eq!(split("a--b", "--"), Ok(strs(&["a", "b"])));
    assert_eq!(split("", ","), Ok(strs(&[""])));
    assert_eq!(split("abc", ""), Ok(strs(&["", "a", "b", "c", ""])));
    assert_eq!(split("é", ""), Ok(strs(&["", "é", ""])));
}

#[test]
fn string_transformations() {
    assert_eq!(
        call(BuiltinId::StringTrim, &[st("\t\x0B hi there \n\r\x0C")], S),
        hs("hi there")
    );
    assert_eq!(
        call(BuiltinId::StringTrim, &[st("\u{a0}x\u{a0}")], S),
        hs("\u{a0}x\u{a0}")
    );
    assert_eq!(
        call(BuiltinId::StringToAsciiLower, &[st("ÀbC")], S),
        hs("Àbc")
    );
    assert_eq!(
        call(BuiltinId::StringToAsciiUpper, &[st("àbC")], S),
        hs("àBC")
    );
    let replace = |v: &str, from: &str, to: &str| {
        call(BuiltinId::StringReplace, &[st(v), st(from), st(to)], S)
    };
    assert_eq!(replace("aaa", "a", "bb"), hs("bbbbbb"));
    assert_eq!(replace("hello world", "o", ""), hs("hell wrld"));
    assert_eq!(replace("abc", "", "-"), hs("-a-b-c-"));
    assert_eq!(replace("abc", "x", "y"), hs("abc"));
}

#[test]
fn string_parsing() {
    let parse_int = |v: &str| call(BuiltinId::StringParseInt, &[st(v)], option_of(I));
    assert_eq!(parse_int("42"), Ok(some(HostValue::Int(42))));
    assert_eq!(parse_int("-7"), Ok(some(HostValue::Int(-7))));
    assert_eq!(parse_int("+3"), Ok(some(HostValue::Int(3))));
    assert_eq!(
        parse_int("-9223372036854775808"),
        Ok(some(HostValue::Int(i64::MIN)))
    );
    assert_eq!(parse_int("9223372036854775808"), Ok(none()));
    assert_eq!(parse_int(" 1"), Ok(none()));
    assert_eq!(parse_int(""), Ok(none()));
    assert_eq!(parse_int("1.0"), Ok(none()));

    let parse_float = |v: &str| call(BuiltinId::StringParseFloat, &[st(v)], option_of(F));
    assert_eq!(parse_float("1.5"), Ok(some(HostValue::Float(1.5))));
    assert_eq!(parse_float("1e3"), Ok(some(HostValue::Float(1000.0))));
    assert_eq!(parse_float("1e-400"), Ok(some(HostValue::Float(0.0))));
    let Ok(HostValue::Variant { fields, .. }) = parse_float("-0.0") else {
        panic!("expected Some");
    };
    assert_eq!(fields, vec![HostValue::Float(0.0)]);
    let HostValue::Float(zero) = fields[0] else {
        panic!("expected float")
    };
    assert_eq!(zero.to_bits(), 0);
    for bad in ["NaN", "inf", "-infinity", "1e400", "abc", ""] {
        assert_eq!(parse_float(bad), Ok(none()), "{bad}");
    }
}

#[test]
fn list_builtins() {
    assert_eq!(call(BuiltinId::ListIsEmpty, &[int_list(&[])], B), hb(true));
    assert_eq!(
        call(BuiltinId::ListIsEmpty, &[int_list(&[1])], B),
        hb(false)
    );
    let get = |i| {
        call(
            BuiltinId::ListGetOpt,
            &[int_list(&[10, 20]), int(i)],
            option_of(I),
        )
    };
    assert_eq!(get(1), Ok(some(HostValue::Int(20))));
    assert_eq!(get(2), Ok(none()));
    assert_eq!(get(-1), Ok(none()));
    let slice = |lo, hi| {
        call(
            BuiltinId::ListSlice,
            &[int_list(&[1, 2, 3, 4]), int(lo), int(hi)],
            list_of(I),
        )
    };
    assert_eq!(slice(1, 3), Ok(ints(&[2, 3])));
    assert_eq!(slice(-5, 100), Ok(ints(&[1, 2, 3, 4])));
    assert_eq!(slice(3, 1), Ok(ints(&[])));
    assert_eq!(slice(10, 20), Ok(ints(&[])));
    assert_eq!(
        call(
            BuiltinId::ListConcat,
            &[int_list(&[1]), int_list(&[2, 3])],
            list_of(I)
        ),
        Ok(ints(&[1, 2, 3]))
    );
    assert_eq!(
        call(BuiltinId::ListReverse, &[int_list(&[1, 2, 3])], list_of(I)),
        Ok(ints(&[3, 2, 1]))
    );
    let words = (list_of(S), strs(&["a", "b", "c"]));
    assert_eq!(
        call(BuiltinId::ListJoin, &[words.clone(), st(", ")], S),
        hs("a, b, c")
    );
    assert_eq!(
        call(BuiltinId::ListJoin, &[(list_of(S), strs(&[])), st(",")], S),
        hs("")
    );
    assert_eq!(
        call(BuiltinId::ListContains, &[words.clone(), st("b")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::ListContains, &[words, st("z")], B),
        hb(false)
    );
    let nested = list_of(list_of(I));
    assert_eq!(
        call(
            BuiltinId::ListContains,
            &[
                (nested, HostValue::List(vec![ints(&[1]), ints(&[2, 3])])),
                int_list(&[2, 3])
            ],
            B
        ),
        hb(true)
    );
}

#[test]
fn map_builtins() {
    let m = (smap_ty(), smap(&[("a", 1), ("b", 2)]));
    assert_eq!(
        call(BuiltinId::MapIsEmpty, std::slice::from_ref(&m), B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::MapIsEmpty, &[(smap_ty(), smap(&[]))], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::MapGetOpt, &[m.clone(), st("b")], option_of(I)),
        Ok(some(HostValue::Int(2)))
    );
    assert_eq!(
        call(BuiltinId::MapGetOpt, &[m.clone(), st("c")], option_of(I)),
        Ok(none())
    );
    assert_eq!(
        call(BuiltinId::MapContainsKey, &[m.clone(), st("a")], B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::MapContainsKey, &[m.clone(), st("z")], B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::MapKeys, std::slice::from_ref(&m), list_of(S)),
        Ok(strs(&["a", "b"]))
    );
    assert_eq!(
        call(BuiltinId::MapValues, &[m], list_of(I)),
        Ok(ints(&[1, 2]))
    );
    let imap = (
        TypeRef::Map(MapKeyType::Int, Box::new(S)),
        HostValue::Map(vec![(MapKey::Int(-3), s("x")), (MapKey::Int(9), s("y"))]),
    );
    assert_eq!(
        call(BuiltinId::MapGetOpt, &[imap.clone(), int(9)], option_of(S)),
        Ok(some(s("y")))
    );
    assert_eq!(
        call(BuiltinId::MapKeys, &[imap], list_of(I)),
        Ok(ints(&[-3, 9]))
    );
}

#[test]
fn option_and_result_builtins() {
    let opt = option_of(S);
    let some_a = (opt.clone(), some(s("a")));
    let no = (opt, none());
    assert_eq!(
        call(BuiltinId::OptionIsSome, std::slice::from_ref(&some_a), B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::OptionIsSome, std::slice::from_ref(&no), B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::OptionIsNone, std::slice::from_ref(&no), B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::OptionIsNone, std::slice::from_ref(&some_a), B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::OptionUnwrapOr, &[some_a, st("d")], S),
        hs("a")
    );
    assert_eq!(call(BuiltinId::OptionUnwrapOr, &[no, st("d")], S), hs("d"));

    let res = result_of(S, I);
    let ok_a = (res.clone(), ok_v(s("a")));
    let err_1 = (res, err_v(HostValue::Int(1)));
    assert_eq!(
        call(BuiltinId::ResultIsOk, std::slice::from_ref(&ok_a), B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::ResultIsOk, std::slice::from_ref(&err_1), B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::ResultIsErr, std::slice::from_ref(&err_1), B),
        hb(true)
    );
    assert_eq!(
        call(BuiltinId::ResultIsErr, std::slice::from_ref(&ok_a), B),
        hb(false)
    );
    assert_eq!(
        call(BuiltinId::ResultUnwrapOr, &[ok_a, st("d")], S),
        hs("a")
    );
    assert_eq!(
        call(BuiltinId::ResultUnwrapOr, &[err_1, st("d")], S),
        hs("d")
    );
}

#[test]
fn builtins_work_on_constant_pool_strings() {
    let prog = single(vec![], list_of(S), 0, |p| {
        vec![
            p.str("a b c"),
            p.str(" "),
            bi(BuiltinId::StringSplit),
            op(Op::Dup),
            bi(BuiltinId::ListReverse),
            bi(BuiltinId::ListConcat),
            op(Op::Ret),
        ]
    });
    assert_eq!(
        run(&prog, &[]).unwrap().value,
        strs(&["a", "b", "c", "c", "b", "a"])
    );
}

#[test]
fn string_builtin_fuel_is_exact() {
    // `"abc".to_ascii_upper()` on a 100-byte string: work_fuel(100) = 2 for the scan,
    // alloc_fuel(116) = 2 for the result.
    let long = "a".repeat(100);
    let base = single(vec![S], S, 1, |_| vec![(Op::Load, 0), op(Op::Ret)]);
    let upper = single(vec![S], S, 1, |_| {
        vec![
            (Op::Load, 0),
            bi(BuiltinId::StringToAsciiUpper),
            op(Op::Ret),
        ]
    });
    let base = run(&base, &[s(&long)]).unwrap().stats;
    let upper = run(&upper, &[s(&long)]).unwrap().stats;
    assert_eq!(upper.fuel_used - base.fuel_used, 1 + 2 + 2);
    assert_eq!(upper.mem_peak - base.mem_peak, 116);
}

#[test]
fn builtin_programs_have_exact_limits() {
    let prog = single(vec![S], S, 1, |p| {
        vec![
            (Op::Load, 0),
            p.str(","),
            bi(BuiltinId::StringSplit),
            p.str("-"),
            bi(BuiltinId::ListJoin),
            p.str("-"),
            p.str("+"),
            bi(BuiltinId::StringReplace),
            bi(BuiltinId::StringToAsciiUpper),
            p.int(0),
            p.int(3),
            bi(BuiltinId::StringSlice),
            p.str("none"),
            bi(BuiltinId::OptionUnwrapOr),
            op(Op::Ret),
        ]
    });
    let out = sweep_limits(&prog, &mut NoopHost, &[s("ab,cd,ef")]);
    assert_eq!(out.value, s("AB+"));

    let prog = single(vec![list_of(S)], B, 1, |p| {
        vec![
            (Op::Load, 0),
            p.int(1),
            p.int(3),
            bi(BuiltinId::ListSlice),
            (Op::Load, 0),
            bi(BuiltinId::ListConcat),
            bi(BuiltinId::ListReverse),
            p.str("zz"),
            bi(BuiltinId::ListContains),
            op(Op::Ret),
        ]
    });
    let out = sweep_limits(&prog, &mut NoopHost, &[strs(&["a", "b", "c", "zz"])]);
    assert_eq!(out.value, HostValue::Bool(true));
}

#[test]
fn builtins_release_arguments_on_trap() {
    let program = ProgramBuilder::new().build();
    let mut heap = Heap::new(Limits {
        fuel: 1_000,
        memory_bytes: 60,
        call_depth: 8,
    });
    let a = heap.alloc_string("hello".into()).unwrap();
    let b = heap.alloc_string("ll".into()).unwrap();
    // 21 + 18 bytes of input; the first piece "he" (18) fits, the second "o" (17) does not,
    // so the partial result and both arguments must be released.
    let err = call_builtin(BuiltinId::StringSplit, &program, &mut heap, &[a, b]);
    assert_eq!(err.unwrap_err(), TrapKind::OutOfMemory);
    assert_eq!(heap.live_objects(), 0);
    assert_eq!(heap.live_bytes(), 0);
}
