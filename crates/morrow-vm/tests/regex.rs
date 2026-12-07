//! `Regex.is_match` and `Regex.find` builtins called through the `Builtin` opcode: result
//! shapes, error messages, `from` handling, exact fuel and memory, and no leaks.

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

use common::{bi, op, single};
use morrow_bytecode::{BuiltinId, Op, Program};
use morrow_core::TypeRef;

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

#[cfg(not(feature = "regex"))]
#[test]
fn regex_builtins_are_bad_bytecode_without_the_feature() {
    use common::{s, trap_kind};
    use morrow_core::TrapKind;

    let p = builtin_prog(
        BuiltinId::RegexIsMatch,
        vec![TypeRef::String, TypeRef::String],
        TypeRef::Bool,
    );
    assert_eq!(trap_kind(&p, &[s("a"), s("a")]), TrapKind::BadBytecode);
}

#[cfg(feature = "regex")]
mod enabled {
    use super::*;
    use common::{BIG, call, ints, list_of, ok_v, result_of, run, s, sweep_limits};
    use morrow_core::HostValue;
    use morrow_core::costs::{REGEX_MAX_PATTERN_BYTES, regex_fuel};
    use morrow_core::{Limits, TrapKind};
    use morrow_vm::{NoopHost, Vm};

    fn is_match_prog() -> Program {
        builtin_prog(
            BuiltinId::RegexIsMatch,
            vec![TypeRef::String, TypeRef::String],
            result_of(TypeRef::Bool, TypeRef::String),
        )
    }

    fn find_prog() -> Program {
        builtin_prog(
            BuiltinId::RegexFind,
            vec![TypeRef::String, TypeRef::String, TypeRef::Int],
            result_of(list_of(TypeRef::Int), TypeRef::String),
        )
    }

    fn is_match(text: &str, pattern: &str) -> HostValue {
        run(&is_match_prog(), &[s(text), s(pattern)]).unwrap().value
    }

    fn find(text: &str, pattern: &str, from: i64) -> HostValue {
        run(&find_prog(), &[s(text), s(pattern), HostValue::Int(from)])
            .unwrap()
            .value
    }

    fn err_text(v: &HostValue) -> String {
        match v {
            HostValue::Variant {
                variant_name,
                fields,
                ..
            } if variant_name == "Err" => match fields.as_slice() {
                [HostValue::String(msg)] => msg.clone(),
                other => panic!("unexpected Err payload {other:?}"),
            },
            other => panic!("expected Err, got {other:?}"),
        }
    }

    #[test]
    fn is_match_results() {
        assert_eq!(
            is_match("release-v1.2.3", r"v\d+\.\d+\.\d+$"),
            ok_v(HostValue::Bool(true))
        );
        assert_eq!(
            is_match("release-v1.2", r"v\d+\.\d+\.\d+$"),
            ok_v(HostValue::Bool(false))
        );
        assert_eq!(is_match("", ""), ok_v(HostValue::Bool(true)));
        assert_eq!(is_match("日本語", "^.本.$"), ok_v(HostValue::Bool(true)));
    }

    #[test]
    fn find_results_are_byte_offsets() {
        assert_eq!(find("a1b22c333", "[0-9]+", 0), ok_v(ints(&[1, 2])));
        assert_eq!(find("a1b22c333", "[0-9]+", 2), ok_v(ints(&[3, 5])));
        assert_eq!(find("a1b22c333", "[0-9]+", 6), ok_v(ints(&[6, 9])));
        assert_eq!(find("a1b22c333", "x", 0), ok_v(ints(&[])));
        // Leftmost, then longest.
        assert_eq!(find("xabcd", "a|abcd|ab", 0), ok_v(ints(&[1, 5])));
        // UTF-8 byte offsets.
        assert_eq!(find("café au lait", "é", 0), ok_v(ints(&[3, 5])));
        assert_eq!(find("日本語", "語", 0), ok_v(ints(&[6, 9])));
        // Empty match at the end of the text.
        assert_eq!(find("abc", "$", 0), ok_v(ints(&[3, 3])));
        assert_eq!(find("abc", "", 3), ok_v(ints(&[3, 3])));
    }

    #[test]
    fn find_with_out_of_range_from_is_no_match() {
        assert_eq!(find("abc", "", -1), ok_v(ints(&[])));
        assert_eq!(find("abc", "", 4), ok_v(ints(&[])));
        assert_eq!(find("abc", "", i64::MAX), ok_v(ints(&[])));
        assert_eq!(find("abc", "", i64::MIN), ok_v(ints(&[])));
        // Byte 1 is inside `é`.
        assert_eq!(find("é", "", 1), ok_v(ints(&[])));
        // An invalid pattern is still reported.
        assert!(err_text(&find("abc", "(", -1)).contains("unclosed group"));
    }

    #[test]
    fn invalid_patterns_are_err_values() {
        for (pattern, needle) in [
            ("(", "unclosed group"),
            ("[a", "unclosed character class"),
            ("+", "nothing to repeat"),
            (r"(a)\1", "backreferences are not supported"),
            ("(?=a)", "lookaround is not supported"),
            ("a{1,2}", "counted repetition"),
        ] {
            let msg = err_text(&is_match("aaa", pattern));
            assert!(msg.contains(needle), "{pattern}: {msg}");
            assert_eq!(err_text(&find("aaa", pattern, 0)), msg);
        }
        let deep = "(".repeat(33) + &")".repeat(33);
        assert!(err_text(&is_match("", &deep)).contains("deeper than 32"));
        let long = "a".repeat(REGEX_MAX_PATTERN_BYTES + 1);
        assert_eq!(
            err_text(&is_match("", &long)),
            "invalid regex: pattern is 1025 bytes, the limit is 1024"
        );
    }

    #[test]
    fn fuel_is_precharged_by_the_published_formula() {
        let p = is_match_prog();
        let text = "x".repeat(40);
        let fuel = |pattern: &str| run(&p, &[s(&text), s(pattern)]).unwrap().stats.fuel_used;
        // Same import and result costs (same 64-byte allocation bucket), so the difference
        // is exactly the regex charge difference.
        let (short, long) = ("a", "a(b|c)*d+");
        assert_eq!(
            fuel(long) - fuel(short),
            regex_fuel(9, 40) - regex_fuel(1, 40)
        );
        // Fuel depends only on lengths, never on whether or where the pattern matches.
        assert_eq!(fuel("x"), fuel("y"));

        // `find` charges only the scanned suffix.
        let f = find_prog();
        let find_fuel = |from: i64| {
            run(&f, &[s(&text), s("q"), HostValue::Int(from)])
                .unwrap()
                .stats
                .fuel_used
        };
        assert_eq!(
            find_fuel(0) - find_fuel(30),
            regex_fuel(1, 40) - regex_fuel(1, 10)
        );
        assert_eq!(find_fuel(-1), find_fuel(40));

        // An over-long pattern is rejected before the regex charge.
        let long_pattern = "a".repeat(REGEX_MAX_PATTERN_BYTES + 1);
        let rejected = run(&p, &[s(""), s(&long_pattern)]).unwrap().stats.fuel_used;
        assert!(rejected < regex_fuel(1025, 0), "{rejected}");
    }

    #[test]
    fn every_fuel_and_memory_budget_traps_exactly_without_leaks() {
        sweep_limits(&is_match_prog(), &mut NoopHost, &[s("aXbXc"), s("b|X+")]);
        sweep_limits(&is_match_prog(), &mut NoopHost, &[s("abc"), s("(")]);
        sweep_limits(
            &find_prog(),
            &mut NoopHost,
            &[s("id=42;id=7"), s(r"\d+"), HostValue::Int(4)],
        );
        sweep_limits(
            &find_prog(),
            &mut NoopHost,
            &[s("abc"), s("z"), HostValue::Int(0)],
        );
        sweep_limits(
            &find_prog(),
            &mut NoopHost,
            &[s("abc"), s("[z"), HostValue::Int(9)],
        );
    }

    #[test]
    fn redos_patterns_run_in_linear_time() {
        let p = is_match_prog();
        let mut vm = Vm::new();
        let text = "a".repeat(60);
        let started = std::time::Instant::now();
        let out = call(&mut vm, &p, &mut NoopHost, &[s(&text), s("(a+)+$")], BIG).unwrap();
        assert_eq!(out.value, ok_v(HostValue::Bool(true)));
        let out = call(
            &mut vm,
            &p,
            &mut NoopHost,
            &[s(&(text + "!")), s("^(a+)+$")],
            BIG,
        )
        .unwrap();
        assert_eq!(out.value, ok_v(HostValue::Bool(false)));
        // Backtracking engines take minutes here; the NFA needs microseconds.
        assert!(
            started.elapsed().as_millis() < 100,
            "{:?}",
            started.elapsed()
        );

        // On a large input the charge is exactly the published linear formula: the same
        // run with a 1-byte pattern differs only by the regex charge.
        let big = s(&("a".repeat(50_000) + "!"));
        let fuel = |vm: &mut Vm, pattern: &str| {
            call(vm, &p, &mut NoopHost, &[big.clone(), s(pattern)], BIG)
                .unwrap()
                .stats
                .fuel_used
        };
        let baseline = fuel(&mut vm, "b");
        assert_eq!(
            fuel(&mut vm, "^(a+)+$"),
            baseline - regex_fuel(1, 50_001) + regex_fuel(7, 50_001)
        );
    }

    #[test]
    fn out_of_fuel_inside_the_regex_charge() {
        let p = is_match_prog();
        let need = run(&p, &[s("abc"), s("b")]).unwrap().stats.fuel_used;
        let mut vm = Vm::new();
        let limits = Limits {
            fuel: need - 1,
            ..BIG
        };
        let trap = call(&mut vm, &p, &mut NoopHost, &[s("abc"), s("b")], limits).unwrap_err();
        assert_eq!(trap.kind, TrapKind::OutOfFuel);
        assert_eq!(trap.stats.fuel_used, need - 1);
    }
}
