//! Shared helpers for `morrow-vm` integration tests.
#![allow(dead_code)]

use morrow_bytecode::{BuiltinId, Op, Program, ProgramBuilder};
use morrow_core::{
    FnSig, HostError, HostValue, Limits, MapKey, Trap, TrapKind, TypeDef, TypeId, TypeRef,
};
use morrow_vm::{Host, HostCtx, NoopHost, Outcome, Vm};

/// Generous limits for functional tests.
pub const BIG: Limits = Limits {
    fuel: 10_000_000,
    memory_bytes: 16 * 1024 * 1024,
    call_depth: 64,
};

pub type Code = Vec<(Op, u32)>;

pub fn sig(params: Vec<TypeRef>, ret: TypeRef) -> FnSig {
    FnSig { params, ret }
}

pub const fn bi(id: BuiltinId) -> (Op, u32) {
    (Op::Builtin, id.id())
}

pub const fn op(op: Op) -> (Op, u32) {
    (op, 0)
}

pub fn list_of(t: TypeRef) -> TypeRef {
    TypeRef::List(Box::new(t))
}

pub fn option_of(t: TypeRef) -> TypeRef {
    TypeRef::Option(Box::new(t))
}

pub fn result_of(ok: TypeRef, err: TypeRef) -> TypeRef {
    TypeRef::Result(Box::new(ok), Box::new(err))
}

pub fn s(v: &str) -> HostValue {
    HostValue::String(v.to_owned())
}

pub fn some(v: HostValue) -> HostValue {
    HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "Some".into(),
        fields: vec![v],
    }
}

pub fn none() -> HostValue {
    HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "None".into(),
        fields: vec![],
    }
}

pub fn ok_v(v: HostValue) -> HostValue {
    HostValue::Variant {
        type_name: "Result".into(),
        variant_name: "Ok".into(),
        fields: vec![v],
    }
}

pub fn err_v(v: HostValue) -> HostValue {
    HostValue::Variant {
        type_name: "Result".into(),
        variant_name: "Err".into(),
        fields: vec![v],
    }
}

pub fn ints(xs: &[i64]) -> HostValue {
    HostValue::List(xs.iter().map(|&x| HostValue::Int(x)).collect())
}

pub fn strs(xs: &[&str]) -> HostValue {
    HostValue::List(xs.iter().map(|x| s(x)).collect())
}

pub fn smap(entries: &[(&str, i64)]) -> HostValue {
    HostValue::map_from_entries(
        entries
            .iter()
            .map(|&(k, v)| (MapKey::String(k.to_owned()), HostValue::Int(v)))
            .collect(),
    )
}

/// Program builder wrapper with terse constant helpers.
#[derive(Default)]
pub struct P {
    pub b: ProgramBuilder,
}

impl P {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn int(&mut self, n: i64) -> (Op, u32) {
        (Op::Const, self.b.add_const_int(n).unwrap())
    }

    pub fn float(&mut self, f: f64) -> (Op, u32) {
        (Op::Const, self.b.add_const_float(f).unwrap())
    }

    pub fn str(&mut self, v: &str) -> (Op, u32) {
        (Op::Const, self.b.add_const_string(v).unwrap())
    }

    pub fn ty(&mut self, def: TypeDef) -> TypeId {
        self.b.add_type(def).unwrap()
    }

    /// Add a non-exported helper function and return its index.
    pub fn func(&mut self, name: &str, sig: FnSig, locals: u32, code: &[(Op, u32)]) -> u32 {
        self.b.add_func(name, false, sig, locals, 32, code).unwrap()
    }

    /// Add the exported entry function `main` (must be the first function added).
    pub fn main(&mut self, sig: FnSig, locals: u32, code: &[(Op, u32)]) -> u32 {
        self.b
            .add_func("main", true, sig, locals, 32, code)
            .unwrap()
    }

    pub fn build(self) -> Program {
        self.b.build()
    }
}

/// Build a program whose only function is `main`.
pub fn single(
    params: Vec<TypeRef>,
    ret: TypeRef,
    locals: u32,
    f: impl FnOnce(&mut P) -> Code,
) -> Program {
    let mut p = P::new();
    let code = f(&mut p);
    p.main(sig(params, ret), locals, &code);
    p.build()
}

/// Call `main` (function 0) and assert the arena is empty afterwards.
pub fn call(
    vm: &mut Vm,
    program: &Program,
    host: &mut dyn Host,
    args: &[HostValue],
    limits: Limits,
) -> Result<Outcome, Trap> {
    let r = vm.call(program, host, 0, args, limits);
    assert_eq!(vm.live_objects(), 0, "leaked objects after {r:?}");
    assert_eq!(vm.live_bytes(), 0, "leaked bytes after {r:?}");
    r
}

pub fn run_host(
    program: &Program,
    host: &mut dyn Host,
    args: &[HostValue],
) -> Result<Outcome, Trap> {
    call(&mut Vm::new(), program, host, args, BIG)
}

pub fn run(program: &Program, args: &[HostValue]) -> Result<Outcome, Trap> {
    run_host(program, &mut NoopHost, args)
}

pub fn ok(program: &Program, args: &[HostValue]) -> HostValue {
    match run(program, args) {
        Ok(out) => out.value,
        Err(trap) => panic!("unexpected trap: {trap:?}"),
    }
}

pub fn trap(program: &Program, args: &[HostValue]) -> Trap {
    match run(program, args) {
        Ok(out) => panic!("expected trap, got {out:?}"),
        Err(trap) => trap,
    }
}

pub fn trap_kind(program: &Program, args: &[HostValue]) -> TrapKind {
    trap(program, args).kind
}

/// Host built from a closure.
pub struct FnHost<F>(pub F);

impl<F> Host for FnHost<F>
where
    F: FnMut(u32, &[HostValue], &mut HostCtx<'_>) -> Result<HostValue, HostError>,
{
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        (self.0)(extern_idx, args, ctx)
    }
}

/// Run `program` under every fuel budget `0..=F` and every memory budget `0..=M`, where
/// `F`/`M` are the exact needs of an unconstrained run. Each constrained run must trap with
/// exactly `OutOfFuel`/`OutOfMemory`, report the budget it hit, and leave the arena empty;
/// the run at exactly `F`/`M` must succeed with the same value.
pub fn sweep_limits(program: &Program, host: &mut dyn Host, args: &[HostValue]) -> Outcome {
    let mut vm = Vm::new();
    let baseline = call(&mut vm, program, host, args, BIG).expect("unconstrained run must succeed");
    let fuel = baseline.stats.fuel_used;
    let mem = baseline.stats.mem_peak;
    for budget in 0..=fuel {
        let limits = Limits {
            fuel: budget,
            ..BIG
        };
        match call(&mut vm, program, host, args, limits) {
            Ok(out) => {
                assert_eq!(budget, fuel, "succeeded below the exact fuel need");
                assert_eq!(out, baseline);
            }
            Err(trap) => {
                assert!(budget < fuel, "trapped at exact fuel: {trap:?}");
                assert_eq!(trap.kind, TrapKind::OutOfFuel, "fuel {budget}: {trap:?}");
                assert_eq!(trap.stats.fuel_used, budget);
            }
        }
    }
    for budget in 0..=mem {
        let limits = Limits {
            memory_bytes: budget,
            ..BIG
        };
        match call(&mut vm, program, host, args, limits) {
            Ok(out) => {
                assert_eq!(budget, mem, "succeeded below the exact memory need");
                assert_eq!(out, baseline);
            }
            Err(trap) => {
                assert!(budget < mem, "trapped at exact memory: {trap:?}");
                assert_eq!(
                    trap.kind,
                    TrapKind::OutOfMemory,
                    "memory {budget}: {trap:?}"
                );
                assert!(trap.stats.mem_peak <= budget);
            }
        }
    }
    baseline
}
