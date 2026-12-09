//! Side-effect-free inspection (`Vm::inspect`), postmortem trap snapshots, and `Clone`
//! checkpoints (feature `inspect`).

#![cfg(feature = "inspect")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::missing_const_for_fn,
    clippy::panic_in_result_fn
)]

mod common;

use common::{P, op, sig};
use morrow_bytecode::{Op, Program};
use morrow_core::{HostValue, Limits, TrapKind, TypeRef};
use morrow_vm::{DebugValue, NoopHost, Step, Vm, VmStatus};

/// `main(x: Int) -> Int { let y = x + 1; let xs = [y, y]; f(y) }` where
/// `f(n: Int) -> Int { n / 0 }` traps with `DivisionByZero`.
fn crashing() -> Program {
    let mut p = P::new();
    let one = p.int(1);
    let zero = p.int(0);
    let main = vec![
        (Op::Load, 0),
        one,
        op(Op::AddI),
        (Op::Store, 1),
        (Op::Load, 1),
        (Op::Load, 1),
        (Op::MakeList, 2),
        (Op::Store, 2),
        (Op::Load, 1),
        (Op::Call, 1),
        op(Op::Ret),
    ];
    p.main(sig(vec![TypeRef::Int], TypeRef::Int), 3, &main);
    let f = vec![(Op::Load, 0), zero, op(Op::DivI), op(Op::Ret)];
    p.func("f", sig(vec![TypeRef::Int], TypeRef::Int), 1, &f);
    p.build()
}

/// `main() -> List<Int>` building a 100-element list.
fn big_list() -> Program {
    let mut p = P::new();
    let mut code = Vec::new();
    for i in 0..100 {
        code.push(p.int(i));
    }
    code.push((Op::MakeList, 100));
    code.push(op(Op::Ret));
    let ret = TypeRef::List(Box::new(TypeRef::Int));
    p.b.add_func("main", true, sig(vec![], ret), 0, 128, &code)
        .unwrap();
    p.build()
}

#[test]
fn inspect_never_charges_fuel_or_touches_refcounts() {
    let program = crashing();
    let mut vm = Vm::new();
    vm.start(&program, 0, &[HostValue::Int(41)], Limits::default())
        .unwrap();
    let mut seen_list = false;
    loop {
        let before = (vm.stats(), vm.live_objects(), vm.live_bytes());
        let snap = vm.inspect(&program, 1000);
        let again = vm.inspect(&program, 1000);
        assert_eq!(snap, again, "inspection is deterministic");
        assert_eq!(
            before,
            (vm.stats(), vm.live_objects(), vm.live_bytes()),
            "inspection must not change counters"
        );
        assert_eq!(snap.fuel_used, vm.stats().fuel_used);
        assert_eq!(snap.status, VmStatus::Yielded);
        let main = snap.frames.last().unwrap();
        assert_eq!(main.func_name, "main");
        assert_eq!(main.locals[0], DebugValue::Int(41));
        if let DebugValue::List(items) = &main.locals[2] {
            assert_eq!(items, &[DebugValue::Int(42), DebugValue::Int(42)]);
            seen_list = true;
        }
        match vm.resume(&program, &mut NoopHost, 1) {
            Ok(Step::Yielded) => {}
            Ok(other) => panic!("unexpected step {other:?}"),
            Err(trap) => {
                assert_eq!(trap.kind, TrapKind::DivisionByZero);
                break;
            }
        }
    }
    assert!(seen_list, "the list local became visible while stepping");
    // Postmortem capture is off by default.
    assert!(vm.last_trap_inspection().is_none());
    assert_eq!(vm.inspect(&program, 10).status, VmStatus::Finished);
}

#[test]
fn stepping_one_instruction_at_a_time_matches_a_blocking_call() {
    let program = crashing();
    let blocking = Vm::new()
        .call(
            &program,
            &mut NoopHost,
            0,
            &[HostValue::Int(1)],
            Limits::default(),
        )
        .unwrap_err();
    let mut vm = Vm::new();
    vm.start(&program, 0, &[HostValue::Int(1)], Limits::default())
        .unwrap();
    let mut fuel = vm.stats().fuel_used;
    let trap = loop {
        let pos = vm.position().unwrap();
        assert!(pos.depth >= 1);
        match vm.resume(&program, &mut NoopHost, 1) {
            Ok(Step::Yielded) => {
                assert!(vm.stats().fuel_used > fuel, "every step charges fuel");
                fuel = vm.stats().fuel_used;
            }
            Ok(other) => panic!("unexpected step {other:?}"),
            Err(trap) => break trap,
        }
    };
    assert_eq!(trap, blocking);
    assert!(vm.position().is_none());
}

#[test]
fn postmortem_snapshot_shows_the_crashing_frame() {
    let program = crashing();
    let mut vm = Vm::new();
    vm.set_postmortem_capture(Some(1000));
    let trap = vm
        .call(
            &program,
            &mut NoopHost,
            0,
            &[HostValue::Int(9)],
            Limits::default(),
        )
        .unwrap_err();
    assert_eq!(trap.kind, TrapKind::DivisionByZero);
    assert_eq!(vm.live_objects(), 0, "the run still unwinds fully");
    let post = vm.last_trap_inspection().expect("postmortem captured");
    assert_eq!(post.status, VmStatus::Trapped);
    assert_eq!(post.fuel_used, trap.stats.fuel_used);
    assert_eq!(post.frames.len(), 2);
    let crashed = &post.frames[0];
    assert_eq!(crashed.func_name, "f");
    assert_eq!(crashed.locals, vec![DebugValue::Int(10)]);
    assert!(crashed.op_text.starts_with("DIV_I"), "{}", crashed.op_text);
    assert_eq!(crashed.at_pc, crashed.last_pc);
    let caller = &post.frames[1];
    assert_eq!(caller.func_name, "main");
    assert!(caller.op_text.starts_with("CALL 1"), "{}", caller.op_text);
    assert_eq!(
        caller.locals[2],
        DebugValue::List(vec![DebugValue::Int(10), DebugValue::Int(10)])
    );
    assert_eq!(vm.inspect(&program, 10).status, VmStatus::Trapped);
    // The next run clears the snapshot.
    vm.start(&program, 0, &[HostValue::Int(1)], Limits::default())
        .unwrap();
    assert!(vm.last_trap_inspection().is_none());
    vm.cancel();
}

#[test]
fn node_budget_truncates_large_values() {
    let program = big_list();
    let mut vm = Vm::new();
    vm.start(&program, 0, &[], Limits::default()).unwrap();
    // Run until the list is on the stack (100 consts + make_list).
    for _ in 0..101 {
        assert_eq!(vm.resume(&program, &mut NoopHost, 1), Ok(Step::Yielded));
    }
    let snap = vm.inspect(&program, 10);
    let [DebugValue::List(items)] = snap.frames[0].stack.as_slice() else {
        panic!("expected one list on the stack: {:?}", snap.frames[0].stack);
    };
    assert_eq!(items.len(), 10);
    assert_eq!(items.last(), Some(&DebugValue::Truncated { omitted: 91 }));
    assert!(snap.frames[0].stack[0].display().ends_with("…(91 more)]"));
    let json = snap.frames[0].stack[0].to_json();
    assert!(json.starts_with(r#"{"kind":"List","items":[{"kind":"Int","value":"0"}"#));
    vm.cancel();
}

#[test]
fn cloned_vm_is_an_independent_checkpoint() {
    let program = crashing();
    let mut vm = Vm::new();
    vm.start(&program, 0, &[HostValue::Int(3)], Limits::default())
        .unwrap();
    for _ in 0..8 {
        assert_eq!(vm.resume(&program, &mut NoopHost, 1), Ok(Step::Yielded));
    }
    let checkpoint = vm.clone();
    let original = vm.resume(&program, &mut NoopHost, u64::MAX).unwrap_err();
    assert_eq!(vm.live_objects(), 0);
    let mut restored = checkpoint;
    assert_eq!(restored.inspect(&program, 100).status, VmStatus::Yielded);
    let replayed = restored
        .resume(&program, &mut NoopHost, u64::MAX)
        .unwrap_err();
    assert_eq!(original, replayed);
}
