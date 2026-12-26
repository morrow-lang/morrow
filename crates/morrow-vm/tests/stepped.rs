//! Stepped, resumable execution: `start` / `resume` / `provide` / `cancel`.
//!
//! The central invariant: slicing a run at any fuel interval, or deferring host calls, gives
//! exactly the same value or trap (including message and trace), `fuel_used`, and `mem_peak`
//! as a blocking `Vm::call`, and every finished run leaves the arena empty.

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

use common::{BIG, P, bi, call, list_of, op, s, sig, strs};
use morrow_bytecode::{BuiltinId, Op, Program};
use morrow_core::{ExternSig, HostError, HostValue, Limits, Trap, TrapKind, TypeRef};
use morrow_vm::{FastPlan, Host, HostCtx, HostReply, NoopHost, Outcome, Step, Vm};

const SLICES: [u64; 8] = [0, 1, 2, 3, 5, 17, 19, u64::MAX];

/// Scripted host for `env.tag(String) -> String`: replies `"<s>"` and charges `3 + len(s)`
/// fuel. Fails with a `HostError` for `fail_on`, and returns a mistyped value for
/// `mistype_on`. With `defer`, every call is answered later through `Vm::provide`.
#[derive(Clone, Default)]
struct ScriptHost {
    defer: bool,
    fail_on: Option<String>,
    mistype_on: Option<String>,
    calls: u32,
}

impl ScriptHost {
    fn respond(&mut self, args: &[HostValue]) -> (Result<HostValue, HostError>, u64) {
        self.calls = self.calls.saturating_add(1);
        let [HostValue::String(text)] = args else {
            return (Err(HostError::new("bad arguments")), 0);
        };
        let fuel = u64::try_from(text.len()).unwrap().saturating_add(3);
        if self.fail_on.as_deref() == Some(text.as_str()) {
            return (Err(HostError::new(format!("refusing {text}"))), fuel);
        }
        if self.mistype_on.as_deref() == Some(text.as_str()) {
            return (Ok(HostValue::Int(7)), fuel);
        }
        (Ok(HostValue::String(format!("<{text}>"))), fuel)
    }
}

impl Host for ScriptHost {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let (reply, fuel) = self.respond(args);
        ctx.charge_fuel(fuel)
            .map_err(|_| HostError::new("host out of fuel"))?;
        reply
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        if self.defer {
            Ok(HostReply::Pending)
        } else {
            self.call(extern_idx, args, ctx).map(HostReply::Value)
        }
    }
}

/// `main(n)`: for `i` in `0..n`, push `wrap(env.tag(i.to_string()))` onto a list, where
/// `wrap(s) = s + "!"`. Exercises locals, heap values, nested frames, and host calls.
fn work_program() -> Program {
    let mut p = P::new();
    p.b.add_extern(ExternSig {
        qualified_name: "env.tag".into(),
        sig: sig(vec![TypeRef::String], TypeRef::String),
    });
    let zero = p.int(0);
    let one = p.int(1);
    let bang = p.str("!");
    let code = vec![
        (Op::MakeList, 0), // 0
        (Op::Store, 2),
        zero,
        (Op::Store, 1),
        (Op::Load, 1), // 4: loop head
        (Op::Load, 0),
        op(Op::LtI),
        (Op::JumpIfFalse, 20),
        (Op::Take, 2),
        (Op::Load, 1),
        bi(BuiltinId::IntToString),
        (Op::CallHost, 0),
        (Op::Call, 1),
        op(Op::ListPush),
        (Op::Store, 2),
        (Op::Load, 1),
        one,
        op(Op::AddI),
        (Op::Store, 1),
        (Op::Jump, 4),
        (Op::Take, 2), // 20
        op(Op::Ret),
    ];
    p.main(sig(vec![TypeRef::Int], list_of(TypeRef::String)), 3, &code);
    p.func(
        "wrap",
        sig(vec![TypeRef::String], TypeRef::String),
        1,
        &[(Op::Load, 0), bang, (Op::Concat, 2), op(Op::Ret)],
    );
    p.build()
}

/// `main()`: recurse forever through `rec(s)`, each frame holding a fresh string.
fn recursion_program() -> Program {
    let mut p = P::new();
    let x = p.str("x");
    p.main(
        sig(vec![], TypeRef::String),
        0,
        &[x, (Op::Call, 1), op(Op::Ret)],
    );
    let y = p.str("y");
    p.func(
        "rec",
        sig(vec![TypeRef::String], TypeRef::String),
        1,
        &[
            (Op::Load, 0),
            y,
            (Op::Concat, 2),
            (Op::Call, 1),
            op(Op::Ret),
        ],
    );
    p.build()
}

/// `main(n)`: build a list of `n` strings, then divide by zero while it is still live.
fn div_zero_program() -> Program {
    let mut p = P::new();
    let a = p.str("a");
    let b = p.str("b");
    let one = p.int(1);
    let zero = p.int(0);
    p.main(
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[
            a,
            b,
            (Op::MakeList, 2),
            one,
            zero,
            op(Op::DivI),
            op(Op::Ret),
        ],
    );
    p.build()
}

fn assert_empty(vm: &Vm, what: &str) {
    assert_eq!(vm.live_objects(), 0, "leaked objects: {what}");
    assert_eq!(vm.live_bytes(), 0, "leaked bytes: {what}");
    assert!(!vm.is_suspended(), "run still active: {what}");
}

/// Drive a run with `start`/`resume(slice)`, answering deferred calls through `provide`.
fn drive(
    vm: &mut Vm,
    program: &Program,
    host: &mut ScriptHost,
    args: &[HostValue],
    limits: Limits,
    slice: u64,
) -> Result<Outcome, Trap> {
    let result = (|| {
        vm.start(program, 0, args, limits)?;
        loop {
            assert!(vm.is_suspended());
            match vm.resume(program, host, slice)? {
                Step::Done(out) => return Ok(out),
                Step::Yielded => {}
                Step::HostCall(pending) => {
                    assert_eq!(pending.extern_idx, 0);
                    let (reply, fuel) = host.respond(&pending.args);
                    vm.provide(program, reply, fuel)?;
                }
            }
        }
    })();
    assert_empty(vm, &format!("{result:?}"));
    result
}

fn blocking(
    program: &Program,
    host: &ScriptHost,
    args: &[HostValue],
    limits: Limits,
) -> Result<Outcome, Trap> {
    let mut host = ScriptHost {
        defer: false,
        ..host.clone()
    };
    call(&mut Vm::new(), program, &mut host, args, limits)
}

/// Every slice size, with and without deferral, matches the blocking run exactly.
fn assert_equivalent(program: &Program, host: &ScriptHost, args: &[HostValue], limits: Limits) {
    let expected = blocking(program, host, args, limits);
    let mut vm = Vm::new();
    for defer in [false, true] {
        for slice in SLICES {
            let mut h = ScriptHost {
                defer,
                ..host.clone()
            };
            let got = drive(&mut vm, program, &mut h, args, limits, slice);
            assert_eq!(
                got, expected,
                "slice {slice}, defer {defer}, limits {limits:?}"
            );
        }
    }
}

fn stats_of(r: &Result<Outcome, Trap>) -> (u64, u64) {
    match r {
        Ok(out) => (out.stats.fuel_used, out.stats.mem_peak),
        Err(trap) => (trap.stats.fuel_used, trap.stats.mem_peak),
    }
}

#[test]
fn slices_and_deferral_match_blocking_success() {
    let prog = work_program();
    for n in [0, 1, 4] {
        assert_equivalent(&prog, &ScriptHost::default(), &[HostValue::Int(n)], BIG);
    }
    let out = blocking(&prog, &ScriptHost::default(), &[HostValue::Int(3)], BIG).unwrap();
    assert_eq!(out.value, strs(&["<0>!", "<1>!", "<2>!"]));
}

#[test]
fn slices_and_deferral_match_blocking_under_every_fuel_and_memory_budget() {
    let prog = work_program();
    let args = [HostValue::Int(3)];
    let host = ScriptHost::default();
    let (fuel, mem) = stats_of(&blocking(&prog, &host, &args, BIG));
    for budget in 0..=fuel {
        let limits = Limits {
            fuel: budget,
            ..BIG
        };
        assert_equivalent(&prog, &host, &args, limits);
    }
    for budget in (0..=mem).step_by(7).chain([mem.saturating_sub(1), mem]) {
        let limits = Limits {
            memory_bytes: budget,
            ..BIG
        };
        assert_equivalent(&prog, &host, &args, limits);
    }
}

#[test]
fn slices_and_deferral_match_blocking_traps() {
    let prog = work_program();
    // Host error part-way through the loop, with live heap values.
    let failing = ScriptHost {
        fail_on: Some("2".into()),
        ..ScriptHost::default()
    };
    assert_equivalent(&prog, &failing, &[HostValue::Int(5)], BIG);
    let t = blocking(&prog, &failing, &[HostValue::Int(5)], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!(t.message, "refusing 2");
    // Mistyped host reply.
    let mistyped = ScriptHost {
        mistype_on: Some("1".into()),
        ..ScriptHost::default()
    };
    assert_equivalent(&prog, &mistyped, &[HostValue::Int(5)], BIG);
    let t = blocking(&prog, &mistyped, &[HostValue::Int(5)], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostTypeMismatch);
    // VM traps with deep traces.
    assert_equivalent(&recursion_program(), &ScriptHost::default(), &[], BIG);
    let t = blocking(&recursion_program(), &ScriptHost::default(), &[], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::CallDepthExceeded);
    assert_equivalent(
        &div_zero_program(),
        &ScriptHost::default(),
        &[HostValue::Int(1)],
        BIG,
    );
    // Infinite loop runs out of fuel identically.
    let mut p = P::new();
    p.main(sig(vec![], TypeRef::Unit), 0, &[op(Op::Nop), (Op::Jump, 0)]);
    let looping = p.build();
    let limits = Limits { fuel: 1000, ..BIG };
    assert_equivalent(&looping, &ScriptHost::default(), &[], limits);
}

#[test]
fn yields_happen_at_slice_boundaries_without_charging_fuel() {
    let prog = work_program();
    let args = [HostValue::Int(2)];
    let expected = blocking(&prog, &ScriptHost::default(), &args, BIG).unwrap();
    let mut vm = Vm::new();
    vm.start(&prog, 0, &args, BIG).unwrap();
    let mut host = ScriptHost::default();
    let mut yields = 0u64;
    let out = loop {
        match vm.resume(&prog, &mut host, 1).unwrap() {
            Step::Done(out) => break out,
            Step::Yielded => yields += 1,
            Step::HostCall(_) => panic!("synchronous host never defers"),
        }
    };
    assert_eq!(out, expected);
    assert!(yields > 10, "slice 1 must yield often, got {yields}");
    assert_empty(&vm, "after done");
    // `slice_fuel = 0` still makes progress: exactly one instruction per resume.
    vm.start(&prog, 0, &args, BIG).unwrap();
    let mut zero_yields = 0u64;
    loop {
        match vm.resume(&prog, &mut host, 0).unwrap() {
            Step::Done(out) => {
                assert_eq!(out, expected);
                break;
            }
            Step::Yielded => zero_yields += 1,
            Step::HostCall(_) => panic!("synchronous host never defers"),
        }
    }
    assert!(zero_yields >= yields);
}

#[test]
fn deferred_host_call_exposes_arguments_and_resumes() {
    let prog = work_program();
    let mut vm = Vm::new();
    let mut host = ScriptHost {
        defer: true,
        ..ScriptHost::default()
    };
    vm.start(&prog, 0, &[HostValue::Int(1)], BIG).unwrap();
    let Step::HostCall(pending) = vm.resume(&prog, &mut host, u64::MAX).unwrap() else {
        panic!("expected a deferred host call");
    };
    assert_eq!(pending.extern_idx, 0);
    assert_eq!(pending.args, vec![s("0")]);
    assert!(vm.is_suspended());
    // Resuming before providing is rejected and leaves the run intact.
    let t = vm.resume(&prog, &mut host, u64::MAX).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert!(vm.is_suspended());
    assert!(vm.live_objects() > 0);
    vm.provide(&prog, Ok(s("zero")), 4).unwrap();
    let Step::Done(out) = vm.resume(&prog, &mut host, u64::MAX).unwrap() else {
        panic!("expected completion");
    };
    assert_eq!(out.value, strs(&["zero!"]));
    assert_empty(&vm, "after deferred run");
}

#[test]
fn provide_failures_end_the_run_with_an_empty_arena() {
    let prog = work_program();
    let deferred = ScriptHost {
        defer: true,
        ..ScriptHost::default()
    };
    let pending_vm = |limits: Limits| {
        let mut vm = Vm::new();
        let mut host = deferred.clone();
        vm.start(&prog, 0, &[HostValue::Int(2)], limits).unwrap();
        assert!(matches!(
            vm.resume(&prog, &mut host, u64::MAX).unwrap(),
            Step::HostCall(_)
        ));
        vm
    };

    // Host fuel exhaustion.
    let limits = Limits { fuel: 200, ..BIG };
    let mut vm = pending_vm(limits);
    let t = vm.provide(&prog, Ok(s("x")), 1_000_000).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_eq!(t.stats.fuel_used, 200);
    assert_eq!(t.frames[0].func_name, "main");
    assert_empty(&vm, "host fuel exhaustion");

    // Host error reply keeps its message.
    let mut vm = pending_vm(BIG);
    let t = vm
        .provide(&prog, Err(HostError::new("disk on fire")), 0)
        .unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!(t.message, "disk on fire");
    assert_empty(&vm, "host error");

    // Mistyped reply.
    let mut vm = pending_vm(BIG);
    let t = vm.provide(&prog, Ok(HostValue::Bool(true)), 0).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostTypeMismatch);
    assert_empty(&vm, "mistyped reply");

    // The VM is reusable after each failure.
    let mut host = ScriptHost::default();
    let out = drive(&mut vm, &prog, &mut host, &[HostValue::Int(1)], BIG, 3).unwrap();
    assert_eq!(out.value, strs(&["<0>!"]));
}

#[test]
fn cancel_releases_everything_mid_run() {
    let prog = work_program();
    let mut vm = Vm::new();
    let mut host = ScriptHost::default();
    // Cancel after some progress, with list, strings, and two frames live.
    vm.start(&prog, 0, &[HostValue::Int(10)], BIG).unwrap();
    for _ in 0..40 {
        assert_eq!(vm.resume(&prog, &mut host, 1).unwrap(), Step::Yielded);
    }
    assert!(vm.live_objects() > 0);
    assert!(vm.live_bytes() > 0);
    vm.cancel();
    assert_empty(&vm, "cancel mid-run");
    // Cancel while waiting on a deferred host call.
    let mut deferred = ScriptHost {
        defer: true,
        ..ScriptHost::default()
    };
    vm.start(&prog, 0, &[HostValue::Int(3)], BIG).unwrap();
    assert!(matches!(
        vm.resume(&prog, &mut deferred, u64::MAX).unwrap(),
        Step::HostCall(_)
    ));
    vm.cancel();
    assert_empty(&vm, "cancel while pending");
    // Cancel right after start, and cancel when idle, are both fine.
    vm.start(&prog, 0, &[HostValue::Int(3)], BIG).unwrap();
    assert!(vm.live_bytes() > 0, "root frame is charged at start");
    vm.cancel();
    assert_empty(&vm, "cancel after start");
    vm.cancel();
    assert_empty(&vm, "cancel idle");
    // The VM still works.
    let out = drive(&mut vm, &prog, &mut host, &[HostValue::Int(2)], BIG, 5).unwrap();
    assert_eq!(out.value, strs(&["<0>!", "<1>!"]));
}

#[test]
fn reentrancy_and_protocol_guards() {
    let prog = work_program();
    let mut vm = Vm::new();
    let mut host = ScriptHost::default();

    // No active run.
    let t = vm.resume(&prog, &mut host, 10).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    let t = vm.provide(&prog, Ok(s("x")), 0).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_empty(&vm, "guards when idle");

    // A second start (or a blocking call) while a run is active is rejected and does not
    // disturb the active run.
    vm.start(&prog, 0, &[HostValue::Int(2)], BIG).unwrap();
    assert_eq!(vm.resume(&prog, &mut host, 5).unwrap(), Step::Yielded);
    let live = (vm.live_objects(), vm.live_bytes());
    let t = vm.start(&prog, 0, &[HostValue::Int(1)], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!(t.message, "VM already has an active run");
    let t = vm
        .call(&prog, &mut host, 0, &[HostValue::Int(1)], BIG)
        .unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    // Providing without a pending host call is rejected too.
    let t = vm.provide(&prog, Ok(s("x")), 0).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!((vm.live_objects(), vm.live_bytes()), live);
    assert!(vm.is_suspended());
    let out = loop {
        match vm.resume(&prog, &mut host, 5).unwrap() {
            Step::Done(out) => break out,
            Step::Yielded => {}
            Step::HostCall(_) => panic!("synchronous host never defers"),
        }
    };
    assert_eq!(out.value, strs(&["<0>!", "<1>!"]));
    assert_empty(&vm, "after guarded run");
}

#[test]
fn start_failures_leave_no_active_run() {
    let prog = work_program();
    let mut vm = Vm::new();
    let t = vm.start(&prog, 9, &[], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_empty(&vm, "bad export");
    let t = vm.start(&prog, 0, &[], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostTypeMismatch);
    assert_empty(&vm, "bad arity");
    let t = vm.start(&prog, 0, &[s("x")], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostTypeMismatch);
    assert_empty(&vm, "bad argument type");
    let tiny = Limits { fuel: 0, ..BIG };
    let t = vm.start(&prog, 0, &[HostValue::Int(1)], tiny).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_empty(&vm, "no fuel for the root frame");
    let t = vm
        .start(
            &prog,
            0,
            &[HostValue::Int(1)],
            Limits {
                memory_bytes: 8,
                ..BIG
            },
        )
        .unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfMemory);
    assert_empty(&vm, "no memory for the root frame");
}

#[test]
fn blocking_call_rejects_pending_host_replies() {
    let prog = work_program();
    let mut vm = Vm::new();
    let mut host = ScriptHost {
        defer: true,
        ..ScriptHost::default()
    };
    let t = vm
        .call(&prog, &mut host, 0, &[HostValue::Int(2)], BIG)
        .unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert!(t.message.contains("pending"), "{}", t.message);
    assert_eq!(t.frames[0].func_name, "main");
    assert_empty(&vm, "pending in blocking call");
    // `NoopHost` keeps working through the default `call_step`.
    let mut p = P::new();
    let seven = p.int(7);
    p.main(sig(vec![], TypeRef::Int), 0, &[seven, op(Op::Ret)]);
    let out = vm.call(&p.build(), &mut NoopHost, 0, &[], BIG).unwrap();
    assert_eq!(out.value, HostValue::Int(7));
}

fn drive_planned(
    vm: &mut Vm,
    prog: &Program,
    plan: &FastPlan,
    args: &[HostValue],
    limits: Limits,
    slice: u64,
) -> Result<Outcome, Trap> {
    vm.start(prog, 0, args, limits)?;
    loop {
        match vm.resume_planned(prog, plan, &mut NoopHost, slice)? {
            Step::Done(out) => {
                assert_empty(vm, "planned done");
                return Ok(out);
            }
            Step::Yielded => {}
            Step::HostCall(_) => panic!("unexpected host call"),
        }
    }
}

fn assert_planned_parity(prog: &Program, args: &[HostValue], limits: Limits) {
    let plan = FastPlan::compile(prog);
    let mut raw_vm = Vm::new();
    let expected = raw_vm.call(prog, &mut NoopHost, 0, args, limits);
    assert_empty(&raw_vm, "raw baseline");
    let mut vm = Vm::new();
    for slice in [1u64, 7, u64::MAX] {
        let got = drive_planned(&mut vm, prog, &plan, args, limits, slice);
        assert_eq!(got, expected, "parity mismatch for slice={slice}");
    }
}

#[test]
fn fast_leaf_call_and_return_parity_across_slices() {
    // Recursive fib exercises AddConstCall1, LeafPlan (Lt + JumpIfFalse -> ReturnArg / Enter),
    // and AddIRet in-place return across slices 1, 7, and unlimited.
    let mut p = P::new();
    let c2 = p.int(2);
    let c1 = p.int(1);
    p.main(
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[
            (Op::Load, 0),
            c2,
            op(Op::LtI),
            (Op::JumpIfFalse, 6),
            (Op::Load, 0),
            op(Op::Ret),
            (Op::Load, 0),
            c1,
            op(Op::SubI),
            (Op::Call, 0),
            (Op::Load, 0),
            c2,
            op(Op::SubI),
            (Op::Call, 0),
            op(Op::AddI),
            op(Op::Ret),
        ],
    );
    let fib = p.build();
    for n in [0, 1, 2, 7] {
        assert_planned_parity(&fib, &[HostValue::Int(n)], BIG);
    }
    // Exact fuel and call-depth traps along the fast leaf path.
    assert_planned_parity(&fib, &[HostValue::Int(7)], Limits { fuel: 55, ..BIG });
    assert_planned_parity(
        &fib,
        &[HostValue::Int(7)],
        Limits {
            call_depth: 4,
            ..BIG
        },
    );

    // LeafPlan edge cases: `<= i64::MAX` (always true) with JumpIfTrue -> ReturnImm,
    // and `<= 0` with JumpIfFalse -> ReturnImm, plus multi-local + leftover-stack Ret.
    let mut p = P::new();
    let cmax = p.int(i64::MAX);
    let c99 = p.int(99);
    let c0 = p.int(0);
    let c1 = p.int(1);
    let c7 = p.int(7);
    let s_hi = p.str("hi");
    // fn 0: main(x: Int) -> Int
    p.main(
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[
            (Op::Load, 0),
            (Op::Call, 1), // always returns 99 via `<= i64::MAX`
            (Op::Load, 0),
            (Op::Call, 2), // `<= 0` -> 7, else returns x + 1 with extra stack & multi-local
            op(Op::AddI),
            op(Op::Ret),
        ],
    );
    // fn 1: always_99(x: Int) -> Int (1 local, `x <= i64::MAX` -> ReturnImm(99))
    p.func(
        "always_99",
        sig(vec![TypeRef::Int], TypeRef::Int),
        1,
        &[
            (Op::Load, 0),
            cmax,
            op(Op::LeI),
            (Op::JumpIfTrue, 6),
            (Op::Load, 0),
            op(Op::Ret),
            c99,
            op(Op::Ret),
        ],
    );
    // fn 2: helper(x: Int) -> Int (2 locals, leftover string on stack before Ret)
    p.func(
        "helper",
        sig(vec![TypeRef::Int], TypeRef::Int),
        2,
        &[
            s_hi,
            (Op::Store, 1),
            (Op::Load, 0),
            c0,
            op(Op::LeI),
            (Op::JumpIfFalse, 8),
            c7,
            op(Op::Ret),
            (Op::Load, 1), // leftover stack value released by Ret slow path
            (Op::Load, 0),
            c1,
            op(Op::AddI),
            op(Op::Ret),
        ],
    );
    let edge = p.build();
    for x in [i64::MIN, -1, 0, 1, 42, i64::MAX - 1] {
        assert_planned_parity(&edge, &[HostValue::Int(x)], BIG);
    }
}

#[test]
fn glob_sort_and_reclaim_parity_across_slices() {
    // Exercises single-pass `glob_match` (`*`, `**`, prefix/suffix, plain literal),
    // `ListSort` / `ListSortByKeys`, and shared-child `Heap::free_tree` reclamation at
    // slice sizes 1, 7, and unlimited, including OOM rollback on `List<String>` host import.
    let mut p = P::new();
    let ext =
        p.b.add_extern(ExternSig {
            qualified_name: "env.words".into(),
            sig: sig(vec![], list_of(TypeRef::String)),
        })
        .unwrap();
    let pat_double = p.str("f**");
    let pat_single = p.str("f*");
    let pat_mid = p.str("a**z");
    let pat_lit = p.str("main");
    let c0 = p.int(0);
    let c1 = p.int(1);
    let c2 = p.int(2);
    // main() -> List<String>: fetch words via host, check glob patterns, sort, sort_by_keys.
    p.main(
        sig(vec![], list_of(TypeRef::String)),
        3,
        &[
            (Op::CallHost, ext),
            (Op::Store, 0),
            // Exercise glob patterns on element 0 and discard bools
            (Op::Load, 0),
            c0,
            op(Op::ListGet),
            pat_double,
            bi(BuiltinId::StringMatchesGlob),
            op(Op::Pop),
            (Op::Load, 0),
            c0,
            op(Op::ListGet),
            pat_single,
            bi(BuiltinId::StringMatchesGlob),
            op(Op::Pop),
            (Op::Load, 0),
            c1,
            op(Op::ListGet),
            pat_mid,
            bi(BuiltinId::StringMatchesGlob),
            op(Op::Pop),
            (Op::Load, 0),
            c2,
            op(Op::ListGet),
            pat_lit,
            bi(BuiltinId::StringMatchesGlob),
            op(Op::Pop),
            // Sort strings (retaining shared children), then sort by keys, then return.
            (Op::Load, 0),
            bi(BuiltinId::ListSort),
            (Op::Store, 1),
            (Op::Load, 1),
            (Op::Load, 0),
            bi(BuiltinId::ListSortByKeys),
            (Op::Store, 2),
            (Op::Load, 2),
            op(Op::Ret),
        ],
    );
    let prog = p.build();
    let plan = FastPlan::compile(&prog);
    let reply = strs(&["feat/a", "a/mid/z", "main", "fix/b"]);

    let run_with = |planned: bool, limits: Limits, slice: u64| -> Result<Outcome, Trap> {
        let mut vm = Vm::new();
        let mut host =
            common::FnHost(|_: u32, _: &[HostValue], _: &mut HostCtx<'_>| Ok(reply.clone()));
        vm.start(&prog, 0, &[], limits)?;
        loop {
            let step = if planned {
                vm.resume_planned(&prog, &plan, &mut host, slice)?
            } else {
                vm.resume(&prog, &mut host, slice)?
            };
            match step {
                Step::Done(out) => {
                    assert_empty(&vm, "glob_sort_reclaim");
                    return Ok(out);
                }
                Step::Yielded => {}
                Step::HostCall(_) => panic!("synchronous host"),
            }
        }
    };

    let expected = run_with(false, BIG, u64::MAX);
    assert!(expected.is_ok());
    for slice in [1u64, 7, u64::MAX] {
        assert_eq!(run_with(true, BIG, slice), expected, "slice={slice}");
    }
    // Tight memory limit traps cleanly mid-import of `List<String>` without leaking.
    let tight = Limits {
        memory_bytes: 160,
        ..BIG
    };
    let expected_oom = run_with(false, tight, u64::MAX);
    assert_eq!(
        expected_oom.as_ref().unwrap_err().kind,
        TrapKind::OutOfMemory
    );
    for slice in [1u64, 7, u64::MAX] {
        assert_eq!(
            run_with(true, tight, slice),
            expected_oom,
            "oom slice={slice}"
        );
    }
}
