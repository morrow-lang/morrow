//! Records, enums, `Option`/`Result`, lists, maps, equality, and copy-on-write semantics.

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
    P, err_v, ints, list_of, none, ok, ok_v, op, option_of, result_of, run, s, sig, single, smap,
    some, strs, trap_kind,
};
use morrow_bytecode::{Op, pack_variant};
use morrow_core::{
    FieldDef, HostValue, MapKey, MapKeyType, TrapKind, TypeDef, TypeRef, VariantDef,
};

fn point_type(p: &mut P) -> u16 {
    p.ty(TypeDef::Record {
        name: "Point".into(),
        fields: vec![
            FieldDef {
                name: "x".into(),
                ty: TypeRef::Int,
            },
            FieldDef {
                name: "y".into(),
                ty: TypeRef::Int,
            },
        ],
    })
    .0
}

fn point(x: i64, y: i64) -> HostValue {
    HostValue::Record {
        type_name: "Point".into(),
        fields: vec![HostValue::Int(x), HostValue::Int(y)],
    }
}

fn smap_ty() -> TypeRef {
    TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int))
}

#[test]
fn records_construct_get_set_take() {
    let mut p = P::new();
    let tid = point_type(&mut p);
    let pt = TypeRef::Record(morrow_core::TypeId(tid));
    let code = vec![
        p.int(1),
        p.int(2),
        (Op::MakeRecord, u32::from(tid)),
        (Op::Store, 0),
        // b = a (shared), then b.y = 20: `a` must stay unchanged.
        (Op::Load, 0),
        (Op::Store, 1),
        (Op::Take, 1),
        p.int(20),
        (Op::FieldSet, 1),
        (Op::Store, 1),
        // Take a.x out of a shared copy (COW); `a` keeps its x.
        (Op::Load, 0),
        (Op::FieldTake, 0),
        (Op::Store, 2),
        (Op::Store, 3),
        (Op::Load, 2),
        p.int(1),
        op(Op::Eq),
        (Op::JumpIfFalse, 23),
        (Op::Load, 0),
        (Op::Load, 1),
        (Op::MakeList, 2),
        op(Op::Ret),
        op(Op::Nop),
        (Op::Trap, TrapKind::BadBytecode.code()),
    ];
    p.main(sig(vec![], list_of(pt)), 4, &code);
    let prog = p.build();
    assert_eq!(
        ok(&prog, &[]),
        HostValue::List(vec![point(1, 2), point(1, 20)])
    );
}

#[test]
fn record_field_get() {
    let mut p = P::new();
    let tid = point_type(&mut p);
    let code = vec![
        p.int(3),
        p.int(4),
        (Op::MakeRecord, u32::from(tid)),
        op(Op::Dup),
        (Op::FieldGet, 0),
        (Op::Store, 0),
        (Op::FieldGet, 1),
        (Op::Load, 0),
        op(Op::SubI),
        op(Op::Ret),
    ];
    p.main(sig(vec![], TypeRef::Int), 1, &code);
    assert_eq!(ok(&p.build(), &[]), HostValue::Int(1));
}

#[test]
fn enums_and_builtin_sum_types() {
    let mut p = P::new();
    let tid = p
        .ty(TypeDef::Enum {
            name: "Shape".into(),
            variants: vec![
                VariantDef {
                    name: "Empty".into(),
                    payload: vec![],
                },
                VariantDef {
                    name: "Rect".into(),
                    payload: vec![TypeRef::Int, TypeRef::Int],
                },
            ],
        })
        .0;
    let shape = TypeRef::Enum(morrow_core::TypeId(tid));
    let code = vec![
        p.int(3),
        p.int(4),
        (Op::MakeVariant, pack_variant(tid, 1)),
        (Op::IsVariant, 1),
        (Op::JumpIfFalse, 13),
        (Op::IsVariant, 0),
        op(Op::Not),
        (Op::JumpIfFalse, 13),
        (Op::VariantGet, 1),
        (Op::Store, 0), // 4
        (Op::MakeVariant, pack_variant(tid, 0)),
        (Op::MakeList, 2),
        op(Op::Ret),
        (Op::Trap, TrapKind::BadBytecode.code()),
    ];
    p.main(sig(vec![], list_of(shape)), 1, &code);
    let prog = p.build();
    assert_eq!(
        ok(&prog, &[]),
        HostValue::List(vec![
            HostValue::Variant {
                type_name: "Shape".into(),
                variant_name: "Rect".into(),
                fields: vec![HostValue::Int(3), HostValue::Int(4)],
            },
            HostValue::Variant {
                type_name: "Shape".into(),
                variant_name: "Empty".into(),
                fields: vec![],
            },
        ])
    );

    let prog = single(vec![], list_of(option_of(TypeRef::Int)), 0, |p| {
        vec![
            p.int(5),
            (Op::MakeVariant, pack_variant(0, 1)),
            (Op::MakeVariant, pack_variant(0, 0)),
            (Op::MakeList, 2),
            op(Op::Ret),
        ]
    });
    assert_eq!(
        ok(&prog, &[]),
        HostValue::List(vec![some(HostValue::Int(5)), none()])
    );

    let prog = single(
        vec![],
        list_of(result_of(TypeRef::Int, TypeRef::String)),
        0,
        |p| {
            vec![
                p.int(1),
                (Op::MakeVariant, pack_variant(1, 0)),
                p.str("bad"),
                (Op::MakeVariant, pack_variant(1, 1)),
                (Op::MakeList, 2),
                op(Op::Ret),
            ]
        },
    );
    assert_eq!(
        ok(&prog, &[]),
        HostValue::List(vec![ok_v(HostValue::Int(1)), err_v(s("bad"))])
    );
}

#[test]
fn list_get_len_and_bounds() {
    let get = |idx: i64| {
        let prog = single(vec![list_of(TypeRef::Int)], TypeRef::Int, 1, |p| {
            vec![(Op::Load, 0), p.int(idx), op(Op::ListGet), op(Op::Ret)]
        });
        run(&prog, &[ints(&[10, 20, 30])])
            .map(|o| o.value)
            .map_err(|t| t.kind)
    };
    assert_eq!(get(0), Ok(HostValue::Int(10)));
    assert_eq!(get(2), Ok(HostValue::Int(30)));
    assert_eq!(get(3), Err(TrapKind::IndexOutOfBounds));
    assert_eq!(get(-1), Err(TrapKind::IndexOutOfBounds));

    let prog = single(vec![list_of(TypeRef::Int)], TypeRef::Int, 1, |_| {
        vec![(Op::Load, 0), op(Op::ListLen), op(Op::Ret)]
    });
    assert_eq!(ok(&prog, &[ints(&[1, 2, 3, 4])]), HostValue::Int(4));
}

/// `let mut b = a; <mutate b>; [a, b]`: the original must be unchanged.
fn cow_pair(
    mutation: impl FnOnce(&mut P) -> Vec<(Op, u32)>,
    elem: TypeRef,
    a: HostValue,
) -> HostValue {
    let prog = single(vec![elem.clone()], list_of(elem), 2, |p| {
        let mut code = vec![(Op::Load, 0), (Op::Store, 1), (Op::Take, 1)];
        code.extend(mutation(p));
        code.extend([
            (Op::Store, 1),
            (Op::Load, 0),
            (Op::Load, 1),
            (Op::MakeList, 2),
            op(Op::Ret),
        ]);
        code
    });
    ok(&prog, &[a])
}

#[test]
fn list_mutations_copy_on_write() {
    let int_list = list_of(TypeRef::Int);
    assert_eq!(
        cow_pair(
            |p| vec![p.int(4), op(Op::ListPush)],
            int_list.clone(),
            ints(&[1, 2, 3])
        ),
        HostValue::List(vec![ints(&[1, 2, 3]), ints(&[1, 2, 3, 4])])
    );
    assert_eq!(
        cow_pair(
            |p| vec![p.int(1), p.int(9), op(Op::ListSet)],
            int_list.clone(),
            ints(&[1, 2, 3])
        ),
        HostValue::List(vec![ints(&[1, 2, 3]), ints(&[1, 9, 3])])
    );
    assert_eq!(
        cow_pair(
            |_| vec![op(Op::ListPop), op(Op::Pop)],
            int_list.clone(),
            ints(&[1, 2, 3])
        ),
        HostValue::List(vec![ints(&[1, 2, 3]), ints(&[1, 2])])
    );
    // ListTake swaps the slot with Unit; put an Int back so the result stays well typed.
    assert_eq!(
        cow_pair(
            |p| vec![
                p.int(0),
                op(Op::ListTake),
                op(Op::Pop),
                p.int(0),
                p.int(7),
                op(Op::ListSet)
            ],
            int_list,
            ints(&[1, 2])
        ),
        HostValue::List(vec![ints(&[1, 2]), ints(&[7, 2])])
    );
}

#[test]
fn list_pop_returns_option() {
    let prog = single(
        vec![list_of(TypeRef::String)],
        list_of(option_of(TypeRef::String)),
        1,
        |_| {
            vec![
                (Op::Take, 0),
                op(Op::ListPop),
                (Op::Store, 0), // keep the popped option
                op(Op::ListPop),
                op(Op::Pop), // discard second option (None for the 1-element list)
                op(Op::ListPop),
                (Op::Load, 0),
                (Op::MakeList, 2),
                (Op::Store, 0),
                op(Op::Pop),
                (Op::Load, 0),
                op(Op::Ret),
            ]
        },
    );
    // ["a", "b"]: pop -> Some("b"); pop -> Some("a") (discarded); pop -> None.
    assert_eq!(
        ok(&prog, &[strs(&["a", "b"])]),
        HostValue::List(vec![none(), some(s("b"))])
    );
}

#[test]
fn unique_mutation_is_in_place() {
    // Pushing onto an unshared list must not copy it: peak memory differs from the shared case
    // by exactly one list copy.
    let push = |share: bool| {
        let prog = single(vec![list_of(TypeRef::Int)], TypeRef::Int, 2, |p| {
            let mut code = vec![];
            if share {
                code.extend([(Op::Load, 0), (Op::Store, 1)]);
            }
            code.extend([
                (Op::Take, 0),
                p.int(4),
                op(Op::ListPush),
                op(Op::ListLen),
                op(Op::Ret),
            ]);
            code
        });
        run(&prog, &[ints(&[1, 2, 3])]).unwrap().stats
    };
    let unique = push(false);
    let shared = push(true);
    // List of 3 ints = 16 + 48 bytes; the shared case copies it once before growing.
    assert_eq!(shared.mem_peak - unique.mem_peak, 64);
    assert_eq!(shared.fuel_used - unique.fuel_used, 2 + 1);
}

#[test]
fn maps_are_sorted_and_last_key_wins() {
    let prog = single(vec![], smap_ty(), 0, |p| {
        vec![
            p.str("b"),
            p.int(2),
            p.str("a"),
            p.int(1),
            p.str("b"),
            p.int(3),
            (Op::MakeMap, 3),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[]), smap(&[("a", 1), ("b", 3)]));

    let prog = single(
        vec![],
        TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Int)),
        0,
        |p| {
            vec![
                p.int(5),
                p.int(50),
                p.int(-1),
                p.int(10),
                (Op::MakeMap, 2),
                op(Op::Ret),
            ]
        },
    );
    assert_eq!(
        ok(&prog, &[]),
        HostValue::Map(vec![
            (MapKey::Int(-1), HostValue::Int(10)),
            (MapKey::Int(5), HostValue::Int(50)),
        ])
    );
}

#[test]
fn map_get_len_entry_at() {
    let get = |key: &str| {
        let prog = single(vec![smap_ty()], TypeRef::Int, 1, |p| {
            vec![(Op::Load, 0), p.str(key), op(Op::MapGet), op(Op::Ret)]
        });
        run(&prog, &[smap(&[("x", 1), ("y", 2)])])
            .map(|o| o.value)
            .map_err(|t| t.kind)
    };
    assert_eq!(get("y"), Ok(HostValue::Int(2)));
    assert_eq!(get("z"), Err(TrapKind::KeyNotFound));

    let prog = single(vec![smap_ty()], list_of(TypeRef::String), 1, |p| {
        vec![
            (Op::Load, 0),
            op(Op::MapLen),
            op(Op::Pop),
            (Op::Load, 0),
            p.int(1),
            op(Op::MapEntryAt),
            op(Op::ToDisplay),
            (Op::MakeList, 2),
            op(Op::Ret),
        ]
    });
    assert_eq!(ok(&prog, &[smap(&[("x", 1), ("y", 2)])]), strs(&["y", "2"]));

    let prog = single(vec![smap_ty()], TypeRef::Int, 1, |p| {
        vec![(Op::Load, 0), p.int(2), op(Op::MapEntryAt), op(Op::Ret)]
    });
    assert_eq!(
        trap_kind(&prog, &[smap(&[("x", 1), ("y", 2)])]),
        TrapKind::IndexOutOfBounds
    );
}

#[test]
fn map_mutations_copy_on_write() {
    let base = smap(&[("a", 1), ("c", 3)]);
    assert_eq!(
        cow_pair(
            |p| vec![p.str("b"), p.int(2), op(Op::MapInsert)],
            smap_ty(),
            base.clone()
        ),
        HostValue::List(vec![base.clone(), smap(&[("a", 1), ("b", 2), ("c", 3)])])
    );
    assert_eq!(
        cow_pair(
            |p| vec![p.str("a"), p.int(9), op(Op::MapInsert)],
            smap_ty(),
            base.clone()
        ),
        HostValue::List(vec![base.clone(), smap(&[("a", 9), ("c", 3)])])
    );
    assert_eq!(
        cow_pair(
            |p| vec![p.str("a"), op(Op::MapRemove), op(Op::Pop)],
            smap_ty(),
            base.clone()
        ),
        HostValue::List(vec![base.clone(), smap(&[("c", 3)])])
    );
    assert_eq!(
        cow_pair(
            |p| vec![p.str("zz"), op(Op::MapRemove), op(Op::Pop)],
            smap_ty(),
            base.clone()
        ),
        HostValue::List(vec![base.clone(), base.clone()])
    );
    assert_eq!(
        cow_pair(
            |p| vec![
                p.str("c"),
                op(Op::MapTake),
                op(Op::Pop),
                p.str("c"),
                p.int(0),
                op(Op::MapInsert)
            ],
            smap_ty(),
            base.clone()
        ),
        HostValue::List(vec![base.clone(), smap(&[("a", 1), ("c", 0)])])
    );
    let prog = single(vec![smap_ty()], smap_ty(), 1, |p| {
        vec![
            (Op::Take, 0),
            p.str("nope"),
            op(Op::MapTake),
            op(Op::Pop),
            op(Op::Ret),
        ]
    });
    assert_eq!(trap_kind(&prog, &[base]), TrapKind::KeyNotFound);
}

#[test]
fn map_remove_returns_option() {
    let prog = single(vec![smap_ty()], list_of(option_of(TypeRef::Int)), 1, |p| {
        vec![
            (Op::Take, 0),
            p.str("a"),
            op(Op::MapRemove),
            (Op::Store, 0),
            p.str("a"),
            op(Op::MapRemove),
            (Op::Load, 0),
            (Op::MakeList, 2),
            (Op::Store, 0),
            op(Op::Pop),
            (Op::Load, 0),
            op(Op::Ret),
        ]
    });
    assert_eq!(
        ok(&prog, &[smap(&[("a", 1)])]),
        HostValue::List(vec![none(), some(HostValue::Int(1))])
    );
}

fn eq_result(ty: TypeRef, a: HostValue, b: HostValue) -> bool {
    let prog = single(vec![ty.clone(), ty], TypeRef::Bool, 2, |_| {
        vec![(Op::Load, 0), (Op::Load, 1), op(Op::Eq), op(Op::Ret)]
    });
    match ok(&prog, &[a, b]) {
        HostValue::Bool(b) => b,
        other => panic!("expected Bool, got {other:?}"),
    }
}

#[test]
fn structural_equality() {
    let nested = list_of(list_of(TypeRef::String));
    let x = HostValue::List(vec![strs(&["a", "b"]), strs(&[])]);
    let y = HostValue::List(vec![strs(&["a", "c"]), strs(&[])]);
    assert!(eq_result(nested.clone(), x.clone(), x.clone()));
    assert!(!eq_result(nested.clone(), x.clone(), y));
    assert!(!eq_result(
        nested,
        x,
        HostValue::List(vec![strs(&["a", "b"])])
    ));
    assert!(eq_result(smap_ty(), smap(&[("a", 1)]), smap(&[("a", 1)])));
    assert!(!eq_result(smap_ty(), smap(&[("a", 1)]), smap(&[("a", 2)])));
    let opt = option_of(TypeRef::Int);
    assert!(eq_result(opt.clone(), none(), none()));
    assert!(!eq_result(opt.clone(), none(), some(HostValue::Int(1))));
    assert!(eq_result(
        opt,
        some(HostValue::Int(1)),
        some(HostValue::Int(1))
    ));

    // A constant-pool string equals a runtime heap string with the same bytes.
    let prog = single(vec![TypeRef::String], TypeRef::Bool, 1, |p| {
        vec![(Op::Load, 0), p.str("héllo"), op(Op::Eq), op(Op::Ret)]
    });
    assert_eq!(ok(&prog, &[s("héllo")]), HostValue::Bool(true));
}

#[test]
fn equality_fuel_never_short_circuits_on_identity() {
    // Root frame: 32 + 16 * (1 local + 32 stack) = 560 bytes -> 9 fuel.
    // Import [1, 2, 3]: 1 + work_fuel(64) = 2, plus alloc_fuel(64) = 1.
    // Instructions: Load, Load, Eq, Ret = 4. Eq visits the list pair plus 3 ints = 4.
    // Export Bool: 1.
    let prog = single(vec![list_of(TypeRef::Int)], TypeRef::Bool, 1, |_| {
        vec![(Op::Load, 0), (Op::Load, 0), op(Op::Eq), op(Op::Ret)]
    });
    let out = run(&prog, &[ints(&[1, 2, 3])]).unwrap();
    assert_eq!(out.value, HostValue::Bool(true));
    assert_eq!(out.stats.fuel_used, 9 + 3 + 4 + 4 + 1);
    assert_eq!(out.stats.mem_peak, 560 + 64);
}

#[test]
fn collection_programs_have_exact_limits() {
    let mut p = P::new();
    let tid = point_type(&mut p);
    let code = vec![
        // xs = ["a" + "b", "c"]; xs.push("d"); ys = xs; ys.pop(); m = ["k": 1]; m.insert("j", 2)
        p.str("a"),
        p.str("b"),
        (Op::Concat, 2),
        p.str("c"),
        (Op::MakeList, 2),
        (Op::Store, 0),
        (Op::Take, 0),
        p.str("d"),
        op(Op::ListPush),
        (Op::Store, 0),
        (Op::Load, 0),
        (Op::Store, 1),
        (Op::Take, 1),
        op(Op::ListPop),
        op(Op::Pop),
        (Op::Store, 1),
        p.str("k"),
        p.int(1),
        (Op::MakeMap, 1),
        p.str("j"),
        p.int(2),
        op(Op::MapInsert),
        p.str("k"),
        op(Op::MapRemove),
        op(Op::Pop),
        op(Op::MapLen),
        p.int(5),
        p.int(0),
        (Op::MakeRecord, u32::from(tid)),
        p.int(6),
        (Op::FieldSet, 0),
        (Op::FieldGet, 0),
        op(Op::AddI),
        (Op::Load, 0),
        (Op::Load, 1),
        op(Op::Eq),
        op(Op::Pop),
        op(Op::Ret),
    ];
    p.main(sig(vec![], TypeRef::Int), 2, &code);
    let prog = p.build();
    let out = common::sweep_limits(&prog, &mut morrow_vm::NoopHost, &[]);
    assert_eq!(out.value, HostValue::Int(7));
}
