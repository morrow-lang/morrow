//! Resolver and typechecker diagnostics, driven through `check_parsed_modules`.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]

mod common;

use common::*;
use morrow_core::{CompileLimits, SourceSet, TypeDef, TypeId, TypeRef, USER_TYPE_START};
use morrow_syntax::{AssignOp, BinOp, ConstLit};

fn main_fn(
    ret: Option<morrow_syntax::TypeExpr>,
    body: morrow_syntax::Block,
) -> morrow_syntax::Item {
    pub_func("main", vec![], ret, body)
}

// ----- modules and visibility ----------------------------------------------------------------

#[test]
fn missing_root_module_is_e0100() {
    expect_error(&[("lib", module(vec![]))], "main", "E0100");
}

#[test]
fn missing_import_is_e0100() {
    expect_main_error(vec![import("nowhere")], "E0100");
}

#[test]
fn import_cycle_is_e0101() {
    let mods = [
        ("main", module(vec![import("a")])),
        ("a", module(vec![import("b")])),
        ("b", module(vec![import("a")])),
    ];
    expect_error(&mods, "main", "E0101");
}

#[test]
fn self_import_is_e0101() {
    expect_main_error(vec![import("main")], "E0101");
}

#[test]
fn private_items_are_e0102_across_modules() {
    let lib = module(vec![
        func("secret", vec![], Some(ty("Int")), tail(int(1))),
        record(false, "Hidden", vec![("x", ty("Int"))]),
        const_(false, "LIMIT", None, ConstLit::Int(3)),
    ]);
    for body in [
        tail(mcall("lib", "secret", vec![])),
        tail(fld(id("lib"), "LIMIT")),
    ] {
        let mods = [
            (
                "main",
                module(vec![import("lib"), main_fn(Some(ty("Int")), body)]),
            ),
            ("lib", lib.clone()),
        ];
        expect_error(&mods, "main", "E0102");
    }
    let mods = [
        (
            "main",
            module(vec![
                import("lib"),
                func(
                    "f",
                    vec![("h", ty_in("lib", "Hidden"))],
                    None,
                    blk(vec![], None),
                ),
            ]),
        ),
        ("lib", lib),
    ];
    expect_error(&mods, "main", "E0102");
}

#[test]
fn unknown_names_types_and_modules_are_e0103() {
    expect_main_error(vec![main_fn(Some(ty("Int")), tail(id("nope")))], "E0103");
    expect_main_error(
        vec![func(
            "f",
            vec![("x", ty("Missing"))],
            None,
            blk(vec![], None),
        )],
        "E0103",
    );
    expect_main_error(
        vec![main_fn(Some(ty("Int")), tail(mcall("lib", "f", vec![])))],
        "E0103",
    );
    expect_main_error(vec![main_fn(None, tail(call("ghost", vec![])))], "E0103");
}

#[test]
fn duplicate_and_reserved_definitions_are_e0104() {
    expect_main_error(
        vec![
            func("f", vec![], None, blk(vec![], None)),
            func("f", vec![], None, blk(vec![], None)),
        ],
        "E0104",
    );
    expect_main_error(
        vec![record(false, "P", vec![("x", ty("Int")), ("x", ty("Int"))])],
        "E0104",
    );
    expect_main_error(
        vec![enum_(false, "E", vec![("A", vec![]), ("A", vec![])])],
        "E0104",
    );
    expect_main_error(vec![record(false, "Option", vec![])], "E0104");
    expect_main_error(vec![func("Some", vec![], None, blk(vec![], None))], "E0104");
    expect_main_error(
        vec![func(
            "f",
            vec![("a", ty("Int")), ("a", ty("Int"))],
            None,
            blk(vec![], None),
        )],
        "E0104",
    );
}

// ----- type graph ----------------------------------------------------------------------------

#[test]
fn productive_recursive_types_are_accepted() {
    for items in [
        vec![record(false, "Node", vec![("next", t_opt(ty("Node")))])],
        vec![
            enum_(
                false,
                "Tree",
                vec![("Leaf", vec![]), ("Branch", vec![t_list(ty("Wrap"))])],
            ),
            record(false, "Wrap", vec![("tree", ty("Tree"))]),
        ],
        vec![record(
            false,
            "M",
            vec![("m", t_map(ty("String"), ty("M")))],
        )],
        vec![record(
            false,
            "R",
            vec![("r", t_res(ty("R"), ty("String")))],
        )],
    ] {
        let (hir, diags) = check_mods(&[("main", module(items))], "main");
        assert!(hir.is_some(), "{diags:#?}");
    }
}

#[test]
fn unproductive_recursive_types_are_e0110() {
    expect_main_error(
        vec![record(false, "Loop", vec![("next", ty("Loop"))])],
        "E0110",
    );
    expect_main_error(
        vec![
            record(false, "A", vec![("b", ty("B"))]),
            record(false, "B", vec![("a", ty("A"))]),
        ],
        "E0110",
    );
    expect_main_error(
        vec![enum_(false, "Inf", vec![("Next", vec![ty("Inf")])])],
        "E0110",
    );
    expect_main_error(
        vec![record(false, "R", vec![("r", t_res(ty("R"), ty("R")))])],
        "E0110",
    );
    expect_main_error(
        vec![
            enum_(false, "Never", vec![]),
            enum_(
                false,
                "Dead",
                vec![("Loop", vec![ty("Dead")]), ("Stop", vec![ty("Never")])],
            ),
        ],
        "E0110",
    );
}

#[test]
fn type_depth_over_limit_is_e0111() {
    let mut t = ty("Int");
    for _ in 0..32 {
        t = t_list(t);
    }
    // depth 33
    expect_main_error(
        vec![func("f", vec![("x", t)], None, blk(vec![], None))],
        "E0111",
    );
    // depth through nominal types: a record wrapping 31 lists of Int is 33 deep.
    let mut inner = ty("Int");
    for _ in 0..31 {
        inner = t_list(inner);
    }
    expect_main_error(vec![record(false, "Deep", vec![("x", inner)])], "E0111");
    // exactly 32 is fine
    let mut ok_ty = ty("Int");
    for _ in 0..31 {
        ok_ty = t_list(ok_ty);
    }
    let (hir, diags) = check_mods(
        &[(
            "main",
            module(vec![func("f", vec![("x", ok_ty)], None, blk(vec![], None))]),
        )],
        "main",
    );
    assert!(hir.is_some(), "{diags:#?}");
}

#[test]
fn map_keys_must_be_int_or_string_e0205() {
    expect_main_error(
        vec![func(
            "f",
            vec![("m", t_map(ty("Bool"), ty("Int")))],
            None,
            blk(vec![], None),
        )],
        "E0205",
    );
    expect_main_error(
        vec![main_fn(
            None,
            blk(vec![let_("m", map(vec![(bl(true), int(1))]))], None),
        )],
        "E0205",
    );
}

#[test]
fn user_types_start_at_type_id_two_and_are_qualified() {
    let mods = [
        (
            "main",
            module(vec![
                import("lib"),
                record(false, "Point", vec![("x", ty("Int")), ("y", ty("Int"))]),
            ]),
        ),
        (
            "lib",
            module(vec![enum_(
                true,
                "Kind",
                vec![("A", vec![]), ("B", vec![ty("Int")])],
            )]),
        ),
    ];
    let (hir, diags) = check_mods(&mods, "main");
    let hir = hir.unwrap_or_else(|| panic!("{diags:#?}"));
    // dependencies first: lib.Kind gets TypeId(2), Point gets TypeId(3)
    match hir.types.get(TypeId(USER_TYPE_START)) {
        Some(TypeDef::Enum { name, variants }) => {
            assert_eq!(name, "lib.Kind");
            assert_eq!(variants.len(), 2);
            assert_eq!(variants[1].payload, vec![TypeRef::Int]);
        }
        other => panic!("{other:?}"),
    }
    match hir.types.get(TypeId(USER_TYPE_START + 1)) {
        Some(TypeDef::Record { name, fields }) => {
            assert_eq!(name, "Point");
            assert_eq!(fields.len(), 2);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn extern_names_are_qualified_outside_the_root_and_exports_are_root_pub_fns() {
    let mods = [
        (
            "main",
            module(vec![
                import("zdeck"),
                extern_(false, "echo", vec![("x", ty("Int"))], Some(ty("Int"))),
                pub_func(
                    "run",
                    vec![],
                    Some(t_list(ty("String"))),
                    tail(mcall("zdeck", "git_branches", vec![])),
                ),
                func("helper", vec![], None, blk(vec![], None)),
            ]),
        ),
        (
            "zdeck",
            module(vec![
                extern_(true, "git_branches", vec![], Some(t_list(ty("String")))),
                pub_func("lib_fn", vec![], None, blk(vec![], None)),
            ]),
        ),
    ];
    let (hir, diags) = check_mods(&mods, "main");
    let hir = hir.unwrap_or_else(|| panic!("{diags:#?}"));
    let names: Vec<&str> = hir
        .externs
        .iter()
        .map(|e| e.qualified_name.as_str())
        .collect();
    assert_eq!(names, vec!["zdeck.git_branches", "echo"]);
    let funcs: Vec<(&str, bool)> = hir
        .funcs
        .iter()
        .map(|f| (f.name.as_str(), f.is_export))
        .collect();
    assert_eq!(
        funcs,
        vec![("zdeck.lib_fn", false), ("run", true), ("helper", false)]
    );
}

#[test]
fn check_reports_parse_errors_from_source_set() {
    // `check` parses through morrow-syntax; any parse error stops checking.
    let mut sources = SourceSet::new();
    sources.add("main", "pub fn main() -> Int { 1 }").unwrap();
    let mut diags = Vec::new();
    let hir =
        morrow_compiler::check::check(&sources, "main", &CompileLimits::default(), &mut diags);
    if hir.is_none() {
        assert_ne!(error_codes(&diags), Vec::<&str>::new());
    }
    let mut diags = Vec::new();
    let hir =
        morrow_compiler::check::check(&sources, "other", &CompileLimits::default(), &mut diags);
    assert!(hir.is_none());
    assert_eq!(error_codes(&diags), vec!["E0100"]);
}

// ----- expressions and inference -------------------------------------------------------------

#[test]
fn uninferrable_literals_are_e0201() {
    for value in [list(vec![]), map(vec![]), none(), ok(int(1)), err(st("e"))] {
        expect_main_error(
            vec![main_fn(None, blk(vec![let_("x", value)], None))],
            "E0201",
        );
    }
}

#[test]
fn expected_types_flow_into_literals() {
    let items = vec![
        record(
            false,
            "Box",
            vec![("v", t_opt(ty("Int"))), ("xs", t_list(ty("Int")))],
        ),
        func(
            "take",
            vec![("xs", t_list(ty("Int")))],
            Some(ty("Int")),
            tail(meth(id("xs"), "len", vec![])),
        ),
        func(
            "res",
            vec![("b", ty("Bool"))],
            Some(t_res(ty("Int"), ty("String"))),
            blk(
                vec![es(if_(
                    id("b"),
                    blk(vec![ret(Some(err(st("no"))))], None),
                    None,
                ))],
                Some(ok(int(1))),
            ),
        ),
        func("opt", vec![], Some(t_opt(ty("Int"))), tail(none())),
        main_fn(
            Some(ty("Int")),
            blk(
                vec![
                    let_ty("xs", t_list(ty("Int")), list(vec![])),
                    let_ty("m", t_map(ty("String"), t_list(ty("Int"))), map(vec![])),
                    let_("b", rec("Box", vec![("v", none()), ("xs", list(vec![]))])),
                    let_ty(
                        "pick",
                        t_list(ty("Int")),
                        if_(bl(true), tail(list(vec![])), Some(list(vec![int(1)]))),
                    ),
                    let_ty(
                        "chosen",
                        t_opt(ty("Int")),
                        match_(
                            bl(true),
                            vec![(p_bool(true), none()), (p_bool(false), some(int(1)))],
                        ),
                    ),
                    let_("n", call("take", vec![list(vec![])])),
                    let_("eq", bin(BinOp::Eq, list(vec![]), id("xs"))),
                ],
                Some(id("n")),
            ),
        ),
    ];
    compile_main(items);
}

#[test]
fn type_mismatches_are_e0200() {
    expect_main_error(
        vec![main_fn(
            None,
            blk(vec![let_ty("x", ty("Int"), st("s"))], None),
        )],
        "E0200",
    );
    expect_main_error(vec![main_fn(Some(ty("Int")), tail(st("s")))], "E0200");
    expect_main_error(vec![main_fn(Some(ty("Int")), blk(vec![], None))], "E0200");
    expect_main_error(
        vec![main_fn(Some(ty("Int")), tail(add(int(1), flt(2.0))))],
        "E0200",
    );
    expect_main_error(
        vec![main_fn(
            Some(ty("Int")),
            tail(if_(bl(true), tail(int(1)), Some(st("x")))),
        )],
        "E0200",
    );
    expect_main_error(
        vec![const_(false, "X", Some(ty("Int")), ConstLit::Bool(true))],
        "E0200",
    );
}

#[test]
fn argument_count_mismatch_is_e0202() {
    expect_main_error(
        vec![
            func("f", vec![("a", ty("Int"))], Some(ty("Int")), tail(id("a"))),
            main_fn(Some(ty("Int")), tail(call("f", vec![]))),
        ],
        "E0202",
    );
    expect_main_error(
        vec![
            enum_(false, "E", vec![("A", vec![ty("Int")])]),
            main_fn(None, blk(vec![let_("e", vpath(None, "E", "A"))], None)),
        ],
        "E0202",
    );
}

#[test]
fn unknown_fields_and_methods_are_e0203() {
    expect_main_error(
        vec![
            record(false, "P", vec![("x", ty("Int"))]),
            func(
                "f",
                vec![("p", ty("P"))],
                Some(ty("Int")),
                tail(fld(id("p"), "y")),
            ),
        ],
        "E0203",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("s", ty("String"))],
            Some(ty("Int")),
            tail(meth(id("s"), "len", vec![])),
        )],
        "E0203",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("xs", t_list(ty("Int")))],
            Some(ty("String")),
            tail(meth(id("xs"), "join", vec![st(",")])),
        )],
        "E0203",
    );
}

#[test]
fn invalid_operators_are_e0204() {
    expect_main_error(
        vec![main_fn(Some(ty("Bool")), tail(add(bl(true), bl(false))))],
        "E0204",
    );
    expect_main_error(
        vec![main_fn(
            Some(ty("Float")),
            tail(bin(BinOp::Rem, flt(1.0), flt(2.0))),
        )],
        "E0204",
    );
    expect_main_error(
        vec![main_fn(
            None,
            blk(vec![let_("r", range(int(0), int(2)))], None),
        )],
        "E0204",
    );
    expect_main_error(
        vec![
            record(false, "P", vec![]),
            func(
                "f",
                vec![("p", ty("P"))],
                Some(ty("String")),
                tail(fstr(vec![expr_part(id("p"))])),
            ),
        ],
        "E0204",
    );
}

#[test]
fn record_literal_errors_are_e0206() {
    let p = record(false, "P", vec![("x", ty("Int")), ("y", ty("Int"))]);
    for value in [
        rec("P", vec![("x", int(1))]),
        rec("P", vec![("x", int(1)), ("y", int(2)), ("x", int(3))]),
        rec("P", vec![("x", int(1)), ("y", int(2)), ("z", int(3))]),
        call("P", vec![int(1), int(2)]),
    ] {
        expect_main_error(
            vec![p.clone(), main_fn(None, blk(vec![let_("p", value)], None))],
            "E0206",
        );
    }
}

#[test]
fn non_callable_values_are_e0207() {
    expect_main_error(
        vec![func(
            "f",
            vec![("x", ty("Int"))],
            Some(ty("Int")),
            tail(call("x", vec![])),
        )],
        "E0207",
    );
    expect_main_error(
        vec![
            func("g", vec![], None, blk(vec![], None)),
            main_fn(None, blk(vec![let_("h", id("g"))], None)),
        ],
        "E0207",
    );
}

// ----- mutability ----------------------------------------------------------------------------

#[test]
fn mutating_immutable_bindings_is_e0210() {
    expect_main_error(
        vec![main_fn(
            None,
            blk(vec![let_("x", int(1)), set("x", vec![], int(2))], None),
        )],
        "E0210",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("x", ty("Int"))],
            None,
            blk(vec![set_op("x", vec![], AssignOp::AddAssign, int(1))], None),
        )],
        "E0210",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("xs", t_list(ty("Int")))],
            None,
            blk(vec![es(meth(id("xs"), "push", vec![int(1)]))], None),
        )],
        "E0210",
    );
    expect_main_error(
        vec![
            func(
                "mk",
                vec![],
                Some(t_list(ty("Int"))),
                tail(list(vec![int(1)])),
            ),
            main_fn(
                None,
                blk(
                    vec![es(meth(call("mk", vec![]), "push", vec![int(2)]))],
                    None,
                ),
            ),
        ],
        "E0210",
    );
    expect_main_error(
        vec![
            record(false, "P", vec![("xs", t_list(ty("Int")))]),
            func(
                "f",
                vec![("p", ty("P"))],
                None,
                blk(vec![set("p", vec![sf("xs"), si(int(0))], int(1))], None),
            ),
        ],
        "E0210",
    );
}

#[test]
fn mutable_places_typecheck() {
    let items = vec![
        record(
            false,
            "Inner",
            vec![
                ("vals", t_list(ty("Int"))),
                ("tags", t_map(ty("String"), ty("Int"))),
            ],
        ),
        record(
            false,
            "Outer",
            vec![("inner", ty("Inner")), ("name", ty("String"))],
        ),
        main_fn(
            Some(t_opt(ty("Int"))),
            blk(
                vec![
                    let_mut(
                        "o",
                        rec(
                            "Outer",
                            vec![
                                ("name", st("a")),
                                (
                                    "inner",
                                    rec(
                                        "Inner",
                                        vec![("vals", list(vec![int(1)])), ("tags", map(vec![]))],
                                    ),
                                ),
                            ],
                        ),
                    ),
                    set("o", vec![sf("inner"), sf("vals"), si(int(0))], int(5)),
                    set_op("o", vec![sf("name")], AssignOp::AddAssign, st("b")),
                    es(meth(
                        fld(fld(id("o"), "inner"), "tags"),
                        "insert",
                        vec![st("k"), int(1)],
                    )),
                    set_op(
                        "o",
                        vec![sf("inner"), sf("tags"), si(st("k"))],
                        AssignOp::MulAssign,
                        int(3),
                    ),
                ],
                Some(meth(fld(fld(id("o"), "inner"), "vals"), "pop", vec![])),
            ),
        ),
    ];
    compile_main(items);
}

// ----- control flow --------------------------------------------------------------------------

#[test]
fn question_mark_errors_are_e0220() {
    expect_main_error(
        vec![func(
            "f",
            vec![("o", t_opt(ty("Int")))],
            Some(ty("Int")),
            tail(try_(id("o"))),
        )],
        "E0220",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("r", t_res(ty("Int"), ty("String")))],
            Some(t_res(ty("Int"), ty("Int"))),
            tail(ok(try_(id("r")))),
        )],
        "E0220",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("r", t_res(ty("Int"), ty("String")))],
            Some(t_opt(ty("Int"))),
            tail(some(try_(id("r")))),
        )],
        "E0220",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("x", ty("Int"))],
            Some(t_opt(ty("Int"))),
            tail(some(try_(id("x")))),
        )],
        "E0220",
    );
}

#[test]
fn break_and_continue_outside_loops_are_e0221() {
    expect_main_error(vec![main_fn(None, blk(vec![brk()], None))], "E0221");
    expect_main_error(vec![main_fn(None, blk(vec![cont()], None))], "E0221");
}

#[test]
fn unused_values_are_e0230() {
    expect_main_error(
        vec![main_fn(None, blk(vec![es(add(int(1), int(2)))], None))],
        "E0230",
    );
    expect_main_error(
        vec![main_fn(
            None,
            blk(
                vec![
                    let_mut("xs", list(vec![int(1)])),
                    es(meth(id("xs"), "pop", vec![])),
                ],
                None,
            ),
        )],
        "E0230",
    );
    // discarding through `let _` is fine
    compile_main(vec![main_fn(
        None,
        blk(
            vec![
                let_mut("xs", list(vec![int(1)])),
                let_("_", meth(id("xs"), "pop", vec![])),
            ],
            None,
        ),
    )]);
}

#[test]
fn non_exhaustive_matches_are_e0240() {
    let opt_fn = |arms| {
        vec![func(
            "f",
            vec![("o", t_opt(ty("Bool")))],
            Some(ty("Int")),
            tail(match_(id("o"), arms)),
        )]
    };
    expect_main_error(opt_fn(vec![(p_some(p_wild()), int(1))]), "E0240");
    expect_main_error(
        opt_fn(vec![(p_some(p_bool(true)), int(1)), (p_none(), int(0))]),
        "E0240",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("b", ty("Bool"))],
            Some(ty("Int")),
            tail(match_(id("b"), vec![(p_bool(true), int(1))])),
        )],
        "E0240",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("n", ty("Int"))],
            Some(ty("Int")),
            tail(match_(
                id("n"),
                vec![(p_int(1), int(1)), (p_int(2), int(2))],
            )),
        )],
        "E0240",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("s", ty("String"))],
            Some(ty("Int")),
            tail(match_(id("s"), vec![(p_str("a"), int(1))])),
        )],
        "E0240",
    );
    let diags = expect_main_error(
        vec![
            enum_(
                false,
                "Step",
                vec![
                    ("Cargo", vec![ty("Int")]),
                    ("Shell", vec![]),
                    ("Done", vec![]),
                ],
            ),
            func(
                "f",
                vec![("s", ty("Step"))],
                Some(ty("Int")),
                tail(match_(
                    id("s"),
                    vec![(p_var(None, "Step", "Shell", vec![]), int(1))],
                )),
            ),
        ],
        "E0240",
    );
    let msg = &diags.iter().find(|d| d.code == "E0240").unwrap().message;
    assert!(
        msg.contains("Step::Cargo(_)") && msg.contains("Step::Done"),
        "{msg}"
    );
}

#[test]
fn exhaustive_nested_matches_pass() {
    let items = vec![
        enum_(
            false,
            "E",
            vec![("A", vec![ty("Bool"), ty("Int")]), ("B", vec![])],
        ),
        func(
            "f",
            vec![("r", t_res(t_opt(ty("Int")), ty("E")))],
            Some(ty("Int")),
            tail(match_(
                id("r"),
                vec![
                    (p_ok(p_some(p_bind("x"))), id("x")),
                    (p_ok(p_none()), int(0)),
                    (
                        p_err(p_var(None, "E", "A", vec![p_bool(true), p_wild()])),
                        int(1),
                    ),
                    (
                        p_err(p_var(None, "E", "A", vec![p_bool(false), p_bind("n")])),
                        id("n"),
                    ),
                    (p_err(p_var(None, "E", "B", vec![])), int(2)),
                ],
            )),
        ),
        func(
            "g",
            vec![("n", ty("Int"))],
            Some(ty("String")),
            tail(match_(
                id("n"),
                vec![
                    (p_int(-1), st("neg")),
                    (p_bind("other"), meth(id("other"), "to_string", vec![])),
                ],
            )),
        ),
    ];
    compile_main(items);
}

#[test]
fn unreachable_arms_warn_w0001() {
    let (hir, diags) = check_mods(
        &[(
            "main",
            module(vec![func(
                "f",
                vec![("o", t_opt(ty("Int")))],
                Some(ty("Int")),
                tail(match_(
                    id("o"),
                    vec![(p_wild(), int(0)), (p_some(p_bind("x")), id("x"))],
                )),
            )]),
        )],
        "main",
    );
    assert!(hir.is_some(), "{diags:#?}");
    assert_eq!(warning_codes(&diags), vec!["W0001"]);
}

#[test]
fn pattern_type_mismatch_is_e0241() {
    expect_main_error(
        vec![func(
            "f",
            vec![("n", ty("Int"))],
            Some(ty("Int")),
            tail(match_(
                id("n"),
                vec![(p_str("a"), int(1)), (p_wild(), int(0))],
            )),
        )],
        "E0241",
    );
    expect_main_error(
        vec![func(
            "f",
            vec![("o", t_opt(ty("Int")))],
            Some(ty("Int")),
            tail(match_(
                id("o"),
                vec![(p_ok(p_wild()), int(1)), (p_wild(), int(0))],
            )),
        )],
        "E0241",
    );
}

#[test]
fn diverging_branches_unify_with_any_type() {
    compile_main(vec![
        func(
            "pick",
            vec![("o", t_opt(ty("Int")))],
            Some(ty("Int")),
            blk(
                vec![let_(
                    "v",
                    match_(
                        id("o"),
                        vec![
                            (p_some(p_bind("v")), id("v")),
                            (p_none(), bexpr(vec![ret(Some(int(-1)))], None)),
                        ],
                    ),
                )],
                Some(id("v")),
            ),
        ),
        func(
            "both",
            vec![("b", ty("Bool"))],
            Some(ty("Int")),
            tail(if_(
                id("b"),
                blk(vec![ret(Some(int(1)))], None),
                Some(bexpr(vec![ret(Some(int(2)))], None)),
            )),
        ),
        func(
            "looped",
            vec![],
            Some(ty("Int")),
            blk(
                vec![while_(
                    bl(true),
                    blk(
                        vec![let_(
                            "x",
                            if_(bl(false), blk(vec![brk()], None), Some(int(3))),
                        )],
                        None,
                    ),
                )],
                Some(int(0)),
            ),
        ),
    ]);
}

#[test]
fn shadowing_and_scopes() {
    compile_main(vec![main_fn(
        Some(ty("Int")),
        blk(
            vec![
                let_("x", int(1)),
                es(bexpr(vec![let_("x", st("inner"))], None)),
                let_("x", add(id("x"), int(1))),
            ],
            Some(id("x")),
        ),
    )]);
    // bindings do not leak out of blocks
    expect_main_error(
        vec![main_fn(
            Some(ty("Int")),
            blk(
                vec![es(bexpr(vec![let_("y", int(1))], None))],
                Some(id("y")),
            ),
        )],
        "E0103",
    );
}

#[test]
fn all_builtin_methods_typecheck() {
    let calls = vec![
        meth(int(1), "to_string", vec![]),
        meth(meth(int(1), "to_float", vec![]), "to_string", vec![]),
        meth(meth(int(1), "abs", vec![]), "to_string", vec![]),
        meth(meth(int(1), "min", vec![int(2)]), "to_string", vec![]),
        meth(meth(int(1), "max", vec![int(2)]), "to_string", vec![]),
        meth(flt(1.5), "to_string", vec![]),
        meth(meth(flt(1.5), "to_int", vec![]), "to_string", vec![]),
        meth(
            meth(meth(flt(1.5), "abs", vec![]), "floor", vec![]),
            "to_string",
            vec![],
        ),
        meth(
            meth(meth(flt(1.5), "ceil", vec![]), "round", vec![]),
            "to_string",
            vec![],
        ),
        meth(
            meth(meth(flt(1.5), "trunc", vec![]), "sqrt", vec![]),
            "to_string",
            vec![],
        ),
        meth(bl(true), "to_string", vec![]),
        meth(meth(st("a"), "byte_len", vec![]), "to_string", vec![]),
        meth(meth(st("a"), "char_len", vec![]), "to_string", vec![]),
        meth(meth(st("a"), "is_empty", vec![]), "to_string", vec![]),
        meth(
            meth(st("a"), "starts_with", vec![st("a")]),
            "to_string",
            vec![],
        ),
        meth(
            meth(st("a"), "ends_with", vec![st("a")]),
            "to_string",
            vec![],
        ),
        meth(
            meth(st("a"), "contains", vec![st("a")]),
            "to_string",
            vec![],
        ),
        meth(
            meth(st("a"), "slice", vec![int(0), int(1)]),
            "unwrap_or",
            vec![st("")],
        ),
        meth(
            meth(st("a,b"), "split", vec![st(",")]),
            "join",
            vec![st(";")],
        ),
        meth(
            meth(meth(st(" a "), "trim", vec![]), "to_ascii_lower", vec![]),
            "to_ascii_upper",
            vec![],
        ),
        meth(st("a"), "replace", vec![st("a"), st("b")]),
        meth(
            meth(meth(st("1"), "parse_int", vec![]), "is_some", vec![]),
            "to_string",
            vec![],
        ),
        meth(
            meth(meth(st("1.5"), "parse_float", vec![]), "is_none", vec![]),
            "to_string",
            vec![],
        ),
        meth(meth(id("xs"), "len", vec![]), "to_string", vec![]),
        meth(meth(id("xs"), "is_empty", vec![]), "to_string", vec![]),
        meth(
            meth(
                meth(id("xs"), "get", vec![int(0)]),
                "unwrap_or",
                vec![int(0)],
            ),
            "to_string",
            vec![],
        ),
        meth(
            meth(
                meth(
                    meth(id("xs"), "slice", vec![int(0), int(1)]),
                    "concat",
                    vec![id("xs")],
                ),
                "reverse",
                vec![],
            ),
            "is_empty",
            vec![],
        ),
        meth(
            meth(id("xs"), "contains", vec![int(1)]),
            "to_string",
            vec![],
        ),
        meth(meth(id("m"), "len", vec![]), "to_string", vec![]),
        meth(meth(id("m"), "is_empty", vec![]), "to_string", vec![]),
        meth(
            meth(
                meth(id("m"), "get", vec![st("k")]),
                "unwrap_or",
                vec![int(0)],
            ),
            "to_string",
            vec![],
        ),
        meth(
            meth(id("m"), "contains_key", vec![st("k")]),
            "to_string",
            vec![],
        ),
        meth(meth(id("m"), "keys", vec![]), "join", vec![st(",")]),
        meth(
            meth(meth(id("m"), "values", vec![]), "len", vec![]),
            "to_string",
            vec![],
        ),
        meth(meth(id("r"), "is_ok", vec![]), "to_string", vec![]),
        meth(meth(id("r"), "is_err", vec![]), "to_string", vec![]),
        meth(
            meth(id("r"), "unwrap_or", vec![int(1)]),
            "to_string",
            vec![],
        ),
    ];
    let stmts: Vec<_> = calls
        .into_iter()
        .enumerate()
        .map(|(i, c)| let_(&format!("v{i}"), c))
        .collect();
    // `f` is exported so dead-function pruning keeps it.
    let program = compile_main(vec![pub_func(
        "f",
        vec![
            ("xs", t_list(ty("Int"))),
            ("m", t_map(ty("String"), ty("Int"))),
            ("r", t_res(ty("Int"), ty("String"))),
        ],
        None,
        blk(stmts, None),
    )]);
    let builtin_ids: std::collections::BTreeSet<u32> = ops_of(&program, "f")
        .iter()
        .filter(|(op, _)| *op == morrow_bytecode::Op::Builtin)
        .map(|(_, id)| *id)
        .collect();
    assert_eq!(builtin_ids, (0..46).collect());
}
