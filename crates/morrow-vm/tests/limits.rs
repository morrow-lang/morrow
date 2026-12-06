//! Fuel, memory, and call-depth limits, trap stack traces, and the empty-arena guarantee.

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

use common::{BIG, P, call, ints, list_of, op, run, sig, single, sweep_limits};
use morrow_bytecode::{DebugEntry, Op};
use morrow_core::limits::{MAX_CALL_DEPTH, MAX_RUN_MEMORY_BYTES, MAX_TRAP_FRAMES};
use morrow_core::{HostValue, Limits, TrapKind, TypeRef};
use morrow_vm::{NoopHost, Vm};

#[test]
fn simple_program_fuel_and_memory_are_exact() {
    // Frame: 32 + 16 * (0 locals + 32 stack) = 544 bytes -> alloc_fuel 9.
    // Const, Const, AddI, Ret = 4. Export Int = 1.
    let prog = single(vec![], TypeRef::Int, 0, |p| {
        vec![p.int(1), p.int(2), op(Op::AddI), op(Op::Ret)]
    });
    let out = run(&prog, &[]).unwrap();
    assert_eq!(out.value, HostValue::Int(3));
    assert_eq!(out.stats.fuel_used, 9 + 4 + 1);
    assert_eq!(out.stats.mem_peak, 544);

    let mut vm = Vm::new();
    let exact = Limits {
        fuel: 14,
        memory_bytes: 544,
        call_depth: 1,
    };
    assert!(call(&mut vm, &prog, &mut NoopHost, &[], exact).is_ok());
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits { fuel: 13, ..exact },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_eq!(t.stats.fuel_used, 13);
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits {
            memory_bytes: 543,
            ..exact
        },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfMemory);
    assert_eq!(t.stats.mem_peak, 0);
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits {
            call_depth: 0,
            ..exact
        },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::CallDepthExceeded);
}

#[test]
fn infinite_loop_runs_out_of_fuel() {
    let prog = single(vec![], TypeRef::Unit, 0, |_| {
        vec![op(Op::Nop), (Op::Jump, 0)]
    });
    let mut vm = Vm::new();
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits { fuel: 1_000, ..BIG },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_eq!(t.stats.fuel_used, 1_000);
    assert_eq!(t.frames.len(), 1);
    assert_eq!(t.frames[0].func_name, "main");
}

#[test]
fn growing_list_runs_out_of_memory_without_leaking() {
    // loop { xs.push("x" + "y") }
    let prog = single(vec![], TypeRef::Unit, 1, |p| {
        vec![
            (Op::MakeList, 0),
            (Op::Store, 0),
            (Op::Take, 0), // 2
            p.str("x"),
            p.str("y"),
            (Op::Concat, 2),
            op(Op::ListPush),
            (Op::Store, 0),
            (Op::Jump, 2),
        ]
    });
    let mut vm = Vm::new();
    let limits = Limits {
        memory_bytes: 10_000,
        ..BIG
    };
    let t = call(&mut vm, &prog, &mut NoopHost, &[], limits).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfMemory);
    assert!(t.stats.mem_peak <= 10_000);
}

/// `main` calls `rec(0)`; `rec(n)` calls `rec(n + 1)` forever.
fn recursion() -> morrow_bytecode::Program {
    let mut p = P::new();
    let zero = p.int(0);
    let one = p.int(1);
    p.main(
        sig(vec![], TypeRef::Int),
        0,
        &[zero, (Op::Call, 1), op(Op::Ret)],
    );
    p.func(
        "rec",
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[(Op::Load, 0), one, op(Op::AddI), (Op::Call, 1), op(Op::Ret)],
    );
    let src = p.b.add_debug_source("rec.mw").unwrap();
    p.b.add_debug_entry(DebugEntry {
        func_idx: 1,
        pc: 3,
        source_id: src,
        byte_start: 10,
        byte_end: 20,
        line: 7,
        col: 5,
    });
    p.build()
}

#[test]
fn call_depth_is_enforced_with_stack_trace() {
    let prog = recursion();
    let mut vm = Vm::new();
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits {
            call_depth: 10,
            ..BIG
        },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::CallDepthExceeded);
    assert_eq!(t.frames.len(), 10);
    assert_eq!(t.omitted_frames, 0);
    let inner = &t.frames[0];
    assert_eq!(
        (inner.func_id, inner.func_name.as_str(), inner.pc),
        (1, "rec", 3)
    );
    assert_eq!(inner.module.as_deref(), Some("rec.mw"));
    assert_eq!((inner.line, inner.col), (7, 5));
    let outer = t.frames.last().unwrap();
    assert_eq!(
        (outer.func_id, outer.func_name.as_str(), outer.pc),
        (0, "main", 1)
    );
    assert_eq!(outer.module, None);
}

#[test]
fn deep_traces_are_capped_and_depth_is_clamped() {
    let prog = recursion();
    let mut vm = Vm::new();
    let limits = Limits {
        call_depth: u32::MAX,
        memory_bytes: u64::MAX,
        ..BIG
    };
    let t = call(&mut vm, &prog, &mut NoopHost, &[], limits).unwrap_err();
    assert_eq!(t.kind, TrapKind::CallDepthExceeded);
    assert_eq!(t.frames.len(), MAX_TRAP_FRAMES);
    let depth = usize::try_from(MAX_CALL_DEPTH).unwrap();
    assert_eq!(
        usize::try_from(t.omitted_frames).unwrap(),
        depth - MAX_TRAP_FRAMES
    );
    assert!(t.stats.mem_peak <= MAX_RUN_MEMORY_BYTES);
}

#[test]
fn recursion_has_exact_limits() {
    // Bounded recursion: sum(n) = n + sum(n - 1), sum(0) = 0.
    let mut p = P::new();
    let five = p.int(5);
    let zero = p.int(0);
    let one = p.int(1);
    p.main(
        sig(vec![], TypeRef::Int),
        0,
        &[five, (Op::Call, 1), op(Op::Ret)],
    );
    p.func(
        "sum",
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[
            (Op::Load, 0),
            zero,
            op(Op::LeI),
            (Op::JumpIfFalse, 6),
            zero,
            op(Op::Ret),
            (Op::Load, 0), // 6
            (Op::Load, 0),
            one,
            op(Op::SubI),
            (Op::Call, 1),
            op(Op::AddI),
            op(Op::Ret),
        ],
    );
    let prog = p.build();
    let out = sweep_limits(&prog, &mut NoopHost, &[]);
    assert_eq!(out.value, HostValue::Int(15));

    let mut vm = Vm::new();
    // main + sum(5..=0) = 7 frames.
    assert!(
        call(
            &mut vm,
            &prog,
            &mut NoopHost,
            &[],
            Limits {
                call_depth: 7,
                ..BIG
            }
        )
        .is_ok()
    );
    let t = call(
        &mut vm,
        &prog,
        &mut NoopHost,
        &[],
        Limits {
            call_depth: 6,
            ..BIG
        },
    )
    .unwrap_err();
    assert_eq!(t.kind, TrapKind::CallDepthExceeded);
}

#[test]
fn traps_release_frames_holding_heap_values() {
    // Each frame holds a list in a local and a string on its operand stack when the
    // innermost frame divides by zero.
    let mut p = P::new();
    let zero = p.int(0);
    let one = p.int(1);
    let text = p.str("held");
    p.main(
        sig(vec![list_of(TypeRef::Int)], TypeRef::Int),
        1,
        &[
            text,
            (Op::Concat, 1),
            (Op::Load, 0),
            (Op::Call, 1),
            op(Op::Ret),
        ],
    );
    p.func(
        "boom",
        sig(vec![list_of(TypeRef::Int)], TypeRef::Int),
        1,
        &[
            (Op::Load, 0),
            (Op::Load, 0),
            (Op::MakeList, 2),
            one,
            zero,
            op(Op::DivI),
            op(Op::Ret),
        ],
    );
    let prog = p.build();
    let mut vm = Vm::new();
    let t = call(&mut vm, &prog, &mut NoopHost, &[ints(&[1, 2, 3])], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::DivisionByZero);
    assert_eq!(t.frames.len(), 2);
    assert_eq!(t.frames[0].pc, 5);
}
