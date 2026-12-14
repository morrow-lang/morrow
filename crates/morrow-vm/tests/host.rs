//! Host boundary: entry arguments, return values, and `CallHost` marshaling.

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
    BIG, FnHost, P, call, ints, list_of, none, op, option_of, run, run_host, s, sig, single, smap,
    some, strs, sweep_limits, trap,
};
use morrow_bytecode::Op;
use morrow_core::{
    ExternSig, FieldDef, HostError, HostValue, MapKey, MapKeyType, TrapKind, TypeDef, TypeId,
    TypeRef, VariantDef,
};
use morrow_vm::{HostCtx, NoopHost, Vm};

fn echo(ty: TypeRef, v: HostValue) -> Result<HostValue, TrapKind> {
    let prog = single(vec![ty.clone()], ty, 1, |_| {
        vec![(Op::Load, 0), op(Op::Ret)]
    });
    run(&prog, &[v]).map(|o| o.value).map_err(|t| t.kind)
}

/// Program with one extern `env.f(params) -> ret` whose `main` forwards its arguments.
fn forward(params: Vec<TypeRef>, ret: TypeRef) -> morrow_bytecode::Program {
    let mut p = P::new();
    p.b.add_extern(ExternSig {
        qualified_name: "env.f".into(),
        sig: sig(params.clone(), ret.clone()),
    });
    let n = u32::try_from(params.len()).unwrap();
    let mut code: Vec<(Op, u32)> = (0..n).map(|i| (Op::Load, i)).collect();
    code.push((Op::CallHost, 0));
    code.push(op(Op::Ret));
    p.main(sig(params, ret), n, &code);
    p.build()
}

fn nominal_types(p: &mut P) -> (TypeId, TypeId) {
    let rec = p.ty(TypeDef::Record {
        name: "User".into(),
        fields: vec![
            FieldDef {
                name: "name".into(),
                ty: TypeRef::String,
            },
            FieldDef {
                name: "tags".into(),
                ty: list_of(TypeRef::String),
            },
        ],
    });
    let en = p.ty(TypeDef::Enum {
        name: "Status".into(),
        variants: vec![
            VariantDef {
                name: "Idle".into(),
                payload: vec![],
            },
            VariantDef {
                name: "Busy".into(),
                payload: vec![TypeRef::Int, TypeRef::String],
            },
        ],
    });
    (rec, en)
}

#[test]
fn entry_values_round_trip() {
    assert_eq!(echo(TypeRef::Unit, HostValue::Unit), Ok(HostValue::Unit));
    assert_eq!(
        echo(TypeRef::Int, HostValue::Int(-9)),
        Ok(HostValue::Int(-9))
    );
    assert_eq!(echo(TypeRef::String, s("héllo")), Ok(s("héllo")));
    let nested = HostValue::List(vec![strs(&["a"]), strs(&[])]);
    assert_eq!(
        echo(list_of(list_of(TypeRef::String)), nested.clone()),
        Ok(nested)
    );
    let m = smap(&[("a", 1), ("b", 2)]);
    let mty = TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int));
    assert_eq!(echo(mty, m.clone()), Ok(m));
    assert_eq!(echo(option_of(TypeRef::Int), none()), Ok(none()));
    assert_eq!(
        echo(option_of(TypeRef::Int), some(HostValue::Int(1))),
        Ok(some(HostValue::Int(1)))
    );

    let mut p = P::new();
    let (rec, en) = nominal_types(&mut p);
    let ty = list_of(TypeRef::Record(rec));
    p.main(
        sig(vec![ty.clone(), TypeRef::Enum(en)], ty),
        2,
        &[(Op::Load, 0), op(Op::Ret)],
    );
    let prog = p.build();
    let users = HostValue::List(vec![HostValue::Record {
        type_name: "User".into(),
        fields: vec![s("ada"), strs(&["x", "y"])],
    }]);
    let status = HostValue::Variant {
        type_name: "Status".into(),
        variant_name: "Busy".into(),
        fields: vec![HostValue::Int(1), s("job")],
    };
    assert_eq!(run(&prog, &[users.clone(), status]).unwrap().value, users);
}

#[test]
fn entry_floats_are_canonicalized_or_rejected() {
    let HostValue::Float(f) = echo(TypeRef::Float, HostValue::Float(-0.0)).unwrap() else {
        panic!("expected float")
    };
    assert_eq!(f.to_bits(), 0);
    assert_eq!(
        echo(TypeRef::Float, HostValue::Float(f64::NAN)),
        Err(TrapKind::FloatNotFinite)
    );
    assert_eq!(
        echo(
            list_of(TypeRef::Float),
            HostValue::List(vec![HostValue::Float(1.0), HostValue::Float(f64::INFINITY)])
        ),
        Err(TrapKind::FloatNotFinite)
    );
}

#[test]
fn entry_type_mismatches_are_rejected() {
    let mismatch = Err(TrapKind::HostTypeMismatch);
    assert_eq!(echo(TypeRef::Int, s("1")), mismatch);
    assert_eq!(
        echo(
            list_of(TypeRef::Int),
            HostValue::List(vec![HostValue::Int(1), s("x")])
        ),
        mismatch
    );
    let mty = TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int));
    // Unsorted, duplicate, or wrongly typed keys.
    let unsorted = HostValue::Map(vec![
        (MapKey::String("b".into()), HostValue::Int(1)),
        (MapKey::String("a".into()), HostValue::Int(2)),
    ]);
    assert_eq!(echo(mty.clone(), unsorted), mismatch);
    let dup = HostValue::Map(vec![
        (MapKey::String("a".into()), HostValue::Int(1)),
        (MapKey::String("a".into()), HostValue::Int(2)),
    ]);
    assert_eq!(echo(mty.clone(), dup), mismatch);
    let int_key = HostValue::Map(vec![(MapKey::Int(1), HostValue::Int(1))]);
    assert_eq!(echo(mty, int_key), mismatch);
    let bad_variant = HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "Maybe".into(),
        fields: vec![],
    };
    assert_eq!(echo(option_of(TypeRef::Int), bad_variant), mismatch);
    let wrong_arity = HostValue::Variant {
        type_name: "Option".into(),
        variant_name: "Some".into(),
        fields: vec![],
    };
    assert_eq!(echo(option_of(TypeRef::Int), wrong_arity), mismatch);

    let mut p = P::new();
    let (rec, _) = nominal_types(&mut p);
    p.main(
        sig(vec![TypeRef::Record(rec)], TypeRef::Unit),
        1,
        &[op(Op::Unit), op(Op::Ret)],
    );
    let prog = p.build();
    let wrong_name = HostValue::Record {
        type_name: "Admin".into(),
        fields: vec![s("a"), strs(&[])],
    };
    assert_eq!(trap(&prog, &[wrong_name]).kind, TrapKind::HostTypeMismatch);
    // Failing partway through a record releases the fields already imported.
    let wrong_field = HostValue::Record {
        type_name: "User".into(),
        fields: vec![s("a"), ints(&[1])],
    };
    assert_eq!(trap(&prog, &[wrong_field]).kind, TrapKind::HostTypeMismatch);
}

#[test]
fn wrong_export_index_or_argument_count() {
    let prog = single(vec![TypeRef::Int], TypeRef::Int, 1, |_| {
        vec![(Op::Load, 0), op(Op::Ret)]
    });
    let t = trap(&prog, &[]);
    assert_eq!(t.kind, TrapKind::HostTypeMismatch);
    let mut vm = Vm::new();
    let t = vm.call(&prog, &mut NoopHost, 7, &[], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert!(t.message.contains("export index 7"), "{}", t.message);

    // Non-exported functions cannot be called directly.
    let mut p = P::new();
    p.func(
        "hidden",
        sig(vec![], TypeRef::Unit),
        0,
        &[op(Op::Unit), op(Op::Ret)],
    );
    let prog = p.build();
    let t = vm.call(&prog, &mut NoopHost, 0, &[], BIG).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!(vm.live_objects(), 0);
}

#[test]
fn host_call_receives_and_returns_values() {
    let prog = forward(vec![TypeRef::Int, TypeRef::String], TypeRef::String);
    let mut host = FnHost(|idx: u32, args: &[HostValue], _: &mut HostCtx<'_>| {
        assert_eq!(idx, 0);
        match args {
            [HostValue::Int(n), HostValue::String(v)] => Ok(HostValue::String(format!("{v}{n}"))),
            other => Err(HostError::new(format!("bad args {other:?}"))),
        }
    });
    let out = run_host(&prog, &mut host, &[HostValue::Int(7), s("x")]).unwrap();
    assert_eq!(out.value, s("x7"));
}

#[test]
fn host_call_marshals_nominal_types() {
    let mut p = P::new();
    let (rec, en) = nominal_types(&mut p);
    let params = vec![TypeRef::Record(rec), TypeRef::Enum(en)];
    let ret = option_of(TypeRef::Enum(en));
    p.b.add_extern(ExternSig {
        qualified_name: "env.f".into(),
        sig: sig(params.clone(), ret.clone()),
    });
    p.main(
        sig(params, ret),
        2,
        &[(Op::Load, 0), (Op::Load, 1), (Op::CallHost, 0), op(Op::Ret)],
    );
    let prog = p.build();
    let user = HostValue::Record {
        type_name: "User".into(),
        fields: vec![s("ada"), strs(&["x"])],
    };
    let idle = HostValue::Variant {
        type_name: "Status".into(),
        variant_name: "Idle".into(),
        fields: vec![],
    };
    let mut seen = Vec::new();
    let mut host = FnHost(|_: u32, args: &[HostValue], _: &mut HostCtx<'_>| {
        seen.extend_from_slice(args);
        Ok(some(HostValue::Variant {
            type_name: "Status".into(),
            variant_name: "Busy".into(),
            fields: vec![HostValue::Int(3), s("run")],
        }))
    });
    let out = run_host(&prog, &mut host, &[user.clone(), idle.clone()]).unwrap();
    assert_eq!(seen, vec![user, idle]);
    assert_eq!(
        out.value,
        some(HostValue::Variant {
            type_name: "Status".into(),
            variant_name: "Busy".into(),
            fields: vec![HostValue::Int(3), s("run")],
        })
    );
}

#[test]
fn host_fuel_charges_are_counted() {
    let prog = forward(vec![], TypeRef::Int);
    let run_with = |extra: u64| {
        let mut host = FnHost(move |_: u32, _: &[HostValue], ctx: &mut HostCtx<'_>| {
            ctx.charge_fuel(extra)
                .map_err(|k| HostError::new(k.as_str()))?;
            Ok(HostValue::Int(1))
        });
        run_host(&prog, &mut host, &[]).unwrap().stats.fuel_used
    };
    assert_eq!(run_with(10) - run_with(0), 10);

    // Exhausting fuel inside the host traps with `OutOfFuel` even if the host returns Ok.
    let mut host = FnHost(|_: u32, _: &[HostValue], ctx: &mut HostCtx<'_>| {
        let _ = ctx.charge_fuel(u64::MAX);
        Ok(HostValue::Int(1))
    });
    let t = run_host(&prog, &mut host, &[]).unwrap_err();
    assert_eq!(t.kind, TrapKind::OutOfFuel);
    assert_eq!(t.stats.fuel_used, BIG.fuel);
}

#[test]
fn host_call_cost_is_exact() {
    // CallHost: base 1 + (1 + work_fuel(args)) before the call + (1 + work_fuel(result)) after,
    // plus alloc_fuel for the imported result.
    let ident = single(vec![TypeRef::String], TypeRef::String, 1, |_| {
        vec![(Op::Load, 0), op(Op::Ret)]
    });
    let prog = forward(vec![TypeRef::String], TypeRef::String);
    let arg = s(&"x".repeat(100)); // 116 logical bytes -> work_fuel 2
    let mut host = FnHost(|_: u32, args: &[HostValue], _: &mut HostCtx<'_>| Ok(args[0].clone()));
    let with_host = run_host(&prog, &mut host, std::slice::from_ref(&arg))
        .unwrap()
        .stats;
    let without = run(&ident, &[arg]).unwrap().stats;
    assert_eq!(
        with_host.fuel_used - without.fuel_used,
        1 + (1 + 2) + (1 + 2) + 2
    );
    // The local still holds the argument while the 116-byte result is imported.
    assert_eq!(with_host.mem_peak - without.mem_peak, 116);
}

#[test]
fn host_errors_and_mismatches_trap() {
    let prog = forward(vec![], TypeRef::Int);
    let mut failing =
        FnHost(|_: u32, _: &[HostValue], _: &mut HostCtx<'_>| Err(HostError::new("boom")));
    let t = run_host(&prog, &mut failing, &[]).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert_eq!(t.message, "boom");

    let mut wrong = FnHost(|_: u32, _: &[HostValue], _: &mut HostCtx<'_>| Ok(s("1")));
    assert_eq!(
        run_host(&prog, &mut wrong, &[]).unwrap_err().kind,
        TrapKind::HostTypeMismatch
    );

    let prog = forward(vec![], TypeRef::Float);
    let mut nan =
        FnHost(|_: u32, _: &[HostValue], _: &mut HostCtx<'_>| Ok(HostValue::Float(f64::NAN)));
    assert_eq!(
        run_host(&prog, &mut nan, &[]).unwrap_err().kind,
        TrapKind::FloatNotFinite
    );

    let t = run_host(&prog, &mut NoopHost, &[]).unwrap_err();
    assert_eq!(t.kind, TrapKind::HostError);
    assert!(t.message.contains("unbound extern"), "{}", t.message);
}

#[test]
fn host_programs_have_exact_limits() {
    let prog = forward(vec![list_of(TypeRef::String)], list_of(TypeRef::String));
    let mut host = FnHost(|_: u32, args: &[HostValue], ctx: &mut HostCtx<'_>| {
        ctx.charge_fuel(3).map_err(|k| HostError::new(k.as_str()))?;
        let HostValue::List(items) = &args[0] else {
            return Err(HostError::new("expected list"));
        };
        let mut out = items.clone();
        out.push(s("tail"));
        Ok(HostValue::List(out))
    });
    let out = sweep_limits(&prog, &mut host, &[strs(&["a", "bb"])]);
    assert_eq!(out.value, strs(&["a", "bb", "tail"]));
}

#[test]
fn vm_is_reusable_after_traps() {
    let mut vm = Vm::new();
    let bad = single(vec![], TypeRef::Int, 0, |p| {
        vec![p.int(1), p.int(0), op(Op::DivI), op(Op::Ret)]
    });
    let good = single(vec![], TypeRef::Int, 0, |p| vec![p.int(4), op(Op::Ret)]);
    for _ in 0..3 {
        let t = call(&mut vm, &bad, &mut NoopHost, &[], BIG).unwrap_err();
        assert_eq!(t.kind, TrapKind::DivisionByZero);
        let out = call(&mut vm, &good, &mut NoopHost, &[], BIG).unwrap();
        assert_eq!(out.value, HostValue::Int(4));
    }
}

#[test]
fn logical_bytes_charge_every_child_across_spill_depths() {
    use morrow_core::costs::{
        list_logical_bytes, map_logical_bytes, record_logical_bytes, string_logical_bytes,
    };
    use morrow_vm::host::host_value_logical_bytes;

    let mut value = HostValue::Map(vec![(MapKey::String("λ".into()), some(s("abc")))]);
    let mut expected = map_logical_bytes(1)
        + string_logical_bytes(2)
        + record_logical_bytes(1)
        + string_logical_bytes(3);
    for _ in 0..99 {
        value = HostValue::List(vec![value, none(), HostValue::Int(5), s("x")]);
        expected += list_logical_bytes(4) + string_logical_bytes(1);
        assert_eq!(host_value_logical_bytes(&value), expected);
    }
}
