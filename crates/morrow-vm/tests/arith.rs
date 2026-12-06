//! Scalar opcodes: checked integers, finite floats, booleans, strings, and control flow.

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

use common::{Code, P, ok, op, run, sig, single, trap_kind};
use morrow_bytecode::Op;
use morrow_core::{HostValue, TrapKind, TypeRef};

fn int_op(a: i64, b: i64, o: Op) -> Result<i64, TrapKind> {
    let prog = single(vec![], TypeRef::Int, 0, |p| {
        vec![p.int(a), p.int(b), op(o), op(Op::Ret)]
    });
    match run(&prog, &[]) {
        Ok(out) => match out.value {
            HostValue::Int(n) => Ok(n),
            other => panic!("expected Int, got {other:?}"),
        },
        Err(trap) => Err(trap.kind),
    }
}

fn float_op(a: f64, b: f64, o: Op) -> Result<f64, TrapKind> {
    let prog = single(vec![], TypeRef::Float, 0, |p| {
        vec![p.float(a), p.float(b), op(o), op(Op::Ret)]
    });
    match run(&prog, &[]) {
        Ok(out) => match out.value {
            HostValue::Float(f) => Ok(f),
            other => panic!("expected Float, got {other:?}"),
        },
        Err(trap) => Err(trap.kind),
    }
}

fn bool_result(f: impl FnOnce(&mut P) -> Code) -> bool {
    let prog = single(vec![], TypeRef::Bool, 0, f);
    match ok(&prog, &[]) {
        HostValue::Bool(b) => b,
        other => panic!("expected Bool, got {other:?}"),
    }
}

#[test]
fn integer_arithmetic_is_checked() {
    assert_eq!(int_op(7, 5, Op::AddI), Ok(12));
    assert_eq!(int_op(7, 5, Op::SubI), Ok(2));
    assert_eq!(int_op(7, -5, Op::MulI), Ok(-35));
    assert_eq!(
        int_op(i64::MAX, 1, Op::AddI),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(
        int_op(i64::MIN, 1, Op::SubI),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(
        int_op(i64::MAX, 2, Op::MulI),
        Err(TrapKind::IntegerOverflow)
    );
}

#[test]
fn integer_division_truncates_and_traps() {
    assert_eq!(int_op(-7, 2, Op::DivI), Ok(-3));
    assert_eq!(int_op(-7, 2, Op::RemI), Ok(-1));
    assert_eq!(int_op(7, -2, Op::RemI), Ok(1));
    assert_eq!(int_op(1, 0, Op::DivI), Err(TrapKind::DivisionByZero));
    assert_eq!(int_op(1, 0, Op::RemI), Err(TrapKind::DivisionByZero));
    assert_eq!(
        int_op(i64::MIN, -1, Op::DivI),
        Err(TrapKind::IntegerOverflow)
    );
    assert_eq!(int_op(i64::MIN, -1, Op::RemI), Ok(0));
}

#[test]
fn integer_negation_and_comparison() {
    let neg = |n: i64| {
        let prog = single(vec![], TypeRef::Int, 0, |p| {
            vec![p.int(n), op(Op::NegI), op(Op::Ret)]
        });
        run(&prog, &[]).map(|o| o.value).map_err(|t| t.kind)
    };
    assert_eq!(neg(5), Ok(HostValue::Int(-5)));
    assert_eq!(neg(i64::MIN), Err(TrapKind::IntegerOverflow));
    assert!(bool_result(|p| vec![
        p.int(1),
        p.int(2),
        op(Op::LtI),
        op(Op::Ret)
    ]));
    assert!(!bool_result(|p| vec![
        p.int(2),
        p.int(2),
        op(Op::LtI),
        op(Op::Ret)
    ]));
    assert!(bool_result(|p| vec![
        p.int(2),
        p.int(2),
        op(Op::LeI),
        op(Op::Ret)
    ]));
}

#[test]
fn float_arithmetic_is_finite_and_canonical() {
    assert_eq!(float_op(1.5, 2.25, Op::AddF), Ok(3.75));
    assert_eq!(float_op(1.5, 2.25, Op::SubF), Ok(-0.75));
    assert_eq!(float_op(1.5, 2.0, Op::MulF), Ok(3.0));
    assert_eq!(float_op(1.0, 4.0, Op::DivF), Ok(0.25));
    assert_eq!(float_op(1.0, 0.0, Op::DivF), Err(TrapKind::FloatNotFinite));
    assert_eq!(float_op(0.0, 0.0, Op::DivF), Err(TrapKind::FloatNotFinite));
    assert_eq!(
        float_op(f64::MAX, 2.0, Op::MulF),
        Err(TrapKind::FloatNotFinite)
    );
    assert_eq!(
        float_op(f64::MAX, f64::MAX, Op::AddF),
        Err(TrapKind::FloatNotFinite)
    );
    // -1e-300 * 1e-300 underflows to -0.0, which must normalize to +0.0.
    let r = float_op(-1e-300, 1e-300, Op::MulF).unwrap();
    assert_eq!(r.to_bits(), 0);
    let r = float_op(-1.0, 1.0, Op::AddF).unwrap();
    assert_eq!(r.to_bits(), 0);
}

#[test]
fn float_negation_never_produces_negative_zero() {
    let prog = single(vec![], TypeRef::Float, 0, |p| {
        vec![p.float(0.0), op(Op::NegF), op(Op::Ret)]
    });
    let HostValue::Float(f) = ok(&prog, &[]) else {
        panic!("expected float")
    };
    assert_eq!(f.to_bits(), 0);
    assert!(bool_result(|p| vec![
        p.float(-1.0),
        p.float(0.5),
        op(Op::LtF),
        op(Op::Ret)
    ]));
    assert!(bool_result(|p| vec![
        p.float(0.5),
        p.float(0.5),
        op(Op::LeF),
        op(Op::Ret)
    ]));
    assert!(!bool_result(|p| vec![
        p.float(0.5),
        p.float(0.5),
        op(Op::LtF),
        op(Op::Ret)
    ]));
}

#[test]
fn booleans_and_branches() {
    assert!(bool_result(|_| vec![
        op(Op::False),
        op(Op::Not),
        op(Op::Ret)
    ]));
    // if false { 1 } else { 2 }
    let prog = single(vec![], TypeRef::Int, 0, |p| {
        vec![
            op(Op::False),
            (Op::JumpIfFalse, 4),
            p.int(1),
            op(Op::Ret),
            p.int(2),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), HostValue::Int(2));
    let prog = single(vec![], TypeRef::Int, 0, |p| {
        vec![
            op(Op::True),
            (Op::JumpIfTrue, 4),
            p.int(1),
            op(Op::Ret),
            p.int(2),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), HostValue::Int(2));
}

#[test]
fn loop_sums_with_locals() {
    // let mut i = 0; let mut acc = 0; while i < 10 { acc = acc + i; i = i + 1 } acc
    let prog = single(vec![], TypeRef::Int, 2, |p| {
        vec![
            p.int(0),
            (Op::Store, 0),
            p.int(0),
            (Op::Store, 1),
            (Op::Load, 0), // 4
            p.int(10),
            op(Op::LtI),
            (Op::JumpIfFalse, 18),
            (Op::Load, 1),
            (Op::Load, 0),
            op(Op::AddI),
            (Op::Store, 1),
            (Op::Load, 0),
            p.int(1),
            op(Op::AddI),
            (Op::Store, 0),
            (Op::Jump, 4),
            op(Op::Nop),
            (Op::Load, 1), // 18
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), HostValue::Int(45));
}

#[test]
fn explicit_trap_opcode() {
    let prog = single(vec![], TypeRef::Unit, 0, |_| {
        vec![(Op::Trap, TrapKind::KeyNotFound.code())]
    });
    assert_eq!(trap_kind(&prog, &[]), TrapKind::KeyNotFound);
    let prog = single(vec![], TypeRef::Unit, 0, |_| vec![(Op::Trap, 999)]);
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
}

#[test]
fn string_comparison_concat_and_display() {
    assert!(bool_result(|p| vec![
        p.str("abc"),
        p.str("abd"),
        op(Op::LtS),
        op(Op::Ret)
    ]));
    assert!(bool_result(|p| vec![
        p.str("ab"),
        p.str("abc"),
        op(Op::LtS),
        op(Op::Ret)
    ]));
    assert!(bool_result(|p| vec![
        p.str("abc"),
        p.str("abc"),
        op(Op::LeS),
        op(Op::Ret)
    ]));
    // Unsigned byte order: "é" (0xC3..) sorts after "z".
    assert!(bool_result(|p| vec![
        p.str("z"),
        p.str("é"),
        op(Op::LtS),
        op(Op::Ret)
    ]));

    let prog = single(vec![], TypeRef::String, 0, |p| {
        vec![
            p.str("n="),
            p.int(-12),
            op(Op::ToDisplay),
            p.str(", f="),
            p.float(2.0),
            op(Op::ToDisplay),
            p.str(", b="),
            op(Op::True),
            op(Op::ToDisplay),
            p.str("!"),
            op(Op::ToDisplay),
            (Op::Concat, 7),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), common::s("n=-12, f=2.0, b=true!"));

    let prog = single(vec![], TypeRef::String, 0, |_| {
        vec![(Op::Concat, 0), op(Op::Ret)]
    });
    assert_eq!(ok(&prog, &[]), common::s(""));
}

#[test]
fn locals_take_and_store_move_values() {
    // let a = "x" + "y"; let b = take a; b
    let prog = single(vec![], TypeRef::String, 2, |p| {
        vec![
            p.str("x"),
            p.str("y"),
            (Op::Concat, 2),
            (Op::Store, 0),
            (Op::Take, 0),
            (Op::Store, 1),
            (Op::Load, 1),
            op(Op::Dup),
            op(Op::Pop),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), common::s("xy"));
}

#[test]
fn internal_calls_pass_arguments_and_return() {
    let mut p = P::new();
    // main(a, b) = sub(a, b) * 2 where sub is function 1.
    let two = p.int(2);
    p.main(
        sig(vec![TypeRef::Int, TypeRef::Int], TypeRef::Int),
        2,
        &[
            (Op::Load, 0),
            (Op::Load, 1),
            (Op::Call, 1),
            two,
            op(Op::MulI),
            op(Op::Ret),
        ],
    );
    p.func(
        "sub",
        sig(vec![TypeRef::Int, TypeRef::Int], TypeRef::Int),
        2,
        &[(Op::Load, 0), (Op::Load, 1), op(Op::SubI), op(Op::Ret)],
    );
    let prog = p.build();
    assert_eq!(
        ok(&prog, &[HostValue::Int(10), HostValue::Int(3)]),
        HostValue::Int(14)
    );
}

#[test]
fn malformed_bytecode_traps_cleanly() {
    // Stack underflow.
    let prog = single(vec![], TypeRef::Int, 0, |_| vec![op(Op::AddI), op(Op::Ret)]);
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
    // Falling off the end of the function.
    let prog = single(vec![], TypeRef::Int, 0, |p| vec![p.int(1)]);
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
    // Wrong operand type with a heap value on the stack (must still be released).
    let prog = single(vec![], TypeRef::Int, 0, |p| {
        vec![
            p.str("a"),
            p.str("b"),
            (Op::Concat, 2),
            p.int(1),
            op(Op::AddI),
            op(Op::Ret),
        ]
    });
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
    // Local slot out of range.
    let prog = single(vec![], TypeRef::Int, 1, |_| {
        vec![(Op::Load, 1), op(Op::Ret)]
    });
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
    // Jump out of range.
    let prog = single(vec![], TypeRef::Int, 0, |_| vec![(Op::Jump, 9)]);
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
    // Returning a value of the wrong type.
    let prog = single(vec![], TypeRef::String, 0, |p| vec![p.int(1), op(Op::Ret)]);
    assert_eq!(trap_kind(&prog, &[]), TrapKind::BadBytecode);
}
