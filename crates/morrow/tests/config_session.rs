//! Result reuse is available on images. These tests compile their own fixtures.
#![cfg(all(feature = "compiler", feature = "config-cache"))]
#![allow(clippy::unwrap_used)]
use morrow::{
    ConfigError, HostValue, Limits, TrapKind, compile_single,
    config::{ConfigSession, Lookup},
};

const LIMITS: Limits = Limits {
    fuel: 1_000_000,
    memory_bytes: 4 << 20,
    call_depth: 64,
};

const MIXED: &str = r"
extern fn secret() -> Int

pub fn leak() -> Int { secret() }

pub fn square(x: Int) -> Int { x * x }

pub fn spin(n: Int) -> Int {
    let mut total = 0
    for i in 0..n {
        total = total + i
    }
    total
}
";

#[test]
fn memo_keys_are_exact() {
    let a = compile_single("a", MIXED).unwrap();
    let mut session = ConfigSession::new(a, 8);
    let args = [HostValue::Int(2)];
    for limits in [
        LIMITS,
        Limits {
            fuel: 1000,
            ..LIMITS
        },
        Limits {
            memory_bytes: 65536,
            ..LIMITS
        },
        Limits {
            call_depth: 2,
            ..LIMITS
        },
    ] {
        assert_eq!(
            session.eval("square", &args, limits).unwrap().1,
            Lookup::Miss
        );
        assert_eq!(
            session.eval("square", &args, limits).unwrap().1,
            Lookup::Hit
        );
    }
    assert_eq!(session.eval("spin", &args, LIMITS).unwrap().1, Lookup::Miss);
    session.clear();
    assert_eq!(session.cached_results(), 0);
    assert_eq!(
        session.eval("square", &args, LIMITS).unwrap().1,
        Lookup::Miss
    );
}

#[test]
fn memo_cannot_bypass_limits_or_host_permissions() {
    let program = compile_single("mixed", MIXED).unwrap();
    let mut memo = ConfigSession::new(program, 8);

    let err = memo.eval("leak", &[], LIMITS).unwrap_err();
    assert!(matches!(err, ConfigError::ImpureExport { ref reaches, .. } if reaches == &["secret"]));
    assert_eq!(memo.stats().refused, 1);
    assert_eq!(memo.cached_results(), 0);

    let args = [HostValue::Int(500)];
    let (done, lookup) = memo.eval("spin", &args, LIMITS).unwrap();
    assert_eq!(lookup, Lookup::Miss);
    let (hit, lookup) = memo.eval("spin", &args, LIMITS).unwrap();
    assert_eq!((hit, lookup), (done.clone(), Lookup::Hit));

    // The cached result needs more fuel than this call allows: it runs again and traps.
    let tight = Limits {
        fuel: done.stats.fuel_used / 2,
        ..LIMITS
    };
    let err = memo.eval("spin", &args, tight).unwrap_err();
    assert!(matches!(err, ConfigError::Trap(ref t) if t.kind == TrapKind::OutOfFuel));
    let small = Limits {
        memory_bytes: 0,
        ..LIMITS
    };
    assert!(memo.eval("spin", &args, small).is_err());
    assert_eq!(memo.cached_results(), 1, "traps are never cached");
    assert_eq!((memo.stats().hits, memo.stats().misses), (1, 3));
}

#[test]
fn memo_is_bounded_and_evicts_the_least_recently_used() {
    let program = compile_single("mixed", MIXED).unwrap();
    let mut memo = ConfigSession::new(program.clone(), 2);
    let square = |memo: &mut ConfigSession, n: i64| {
        memo.eval("square", &[HostValue::Int(n)], LIMITS).unwrap().1
    };
    assert_eq!(square(&mut memo, 1), Lookup::Miss);
    assert_eq!(square(&mut memo, 2), Lookup::Miss);
    assert_eq!(square(&mut memo, 1), Lookup::Hit);
    let weight = memo.retained_bytes();
    for _ in 0..8 {
        assert_eq!(square(&mut memo, 1), Lookup::Hit);
    }
    assert_eq!(memo.stats().hits, 9);
    assert_eq!(memo.retained_bytes(), weight);
    assert_eq!(square(&mut memo, 3), Lookup::Miss);
    assert_eq!(memo.cached_results(), 2);
    assert_eq!(memo.stats().evictions, 1);
    assert_eq!(square(&mut memo, 1), Lookup::Hit);
    assert_eq!(square(&mut memo, 2), Lookup::Miss);
    let mut none = ConfigSession::new(program, 0);
    assert_eq!(square(&mut none, 1), Lookup::Miss);
    assert_eq!(square(&mut none, 1), Lookup::Miss);
    assert_eq!(none.cached_results(), 0);
}

#[test]
fn a_nested_none_has_a_distinct_cache_key() {
    let program = compile_single(
        "x",
        "pub pure fn main(x: Option<Option<String>>) -> Bool { x.is_some() }",
    )
    .unwrap();
    let mut session = ConfigSession::new(program, 2);
    let none = HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "None".into(),
        fields: vec![],
    };
    let clear = HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "Some".into(),
        fields: vec![none.clone()],
    };
    for (arg, expected) in [(none, false), (clear, true)] {
        let (output, lookup) = session.eval("main", &[arg], LIMITS).unwrap();
        assert_eq!(lookup, Lookup::Miss);
        assert_eq!(output.value, HostValue::Bool(expected));
    }
}

#[test]
fn memory_weight_evicts_or_skips_entries_before_retaining_them() {
    let p = compile_single("app", "pub pure fn main(x: String) -> String { x }").unwrap();
    let mut session = ConfigSession::with_budget(p, 64, 400);
    for (text, expected) in [
        ("abc", Lookup::Miss),
        ("def", Lookup::Miss),
        ("a very large input", Lookup::Miss),
        ("def", Lookup::Hit),
    ] {
        let (_, status) = session
            .eval("main", &[HostValue::String(text.into())], LIMITS)
            .unwrap();
        assert_eq!(status, expected);
        assert_eq!(session.cached_results(), 1);
        assert!(session.retained_bytes() <= 400);
    }
    assert_eq!(session.stats().evictions, 1);
    assert_eq!(session.stats().oversized, 1);
    session.clear();
    assert_eq!(session.retained_bytes(), 0);
}
