//! v0.2 typechecker diagnostics and HIR shapes.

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
use morrow_compiler::hir::{HirExprKind, HirStmtKind};
use morrow_syntax::{BinOp, ConstLit, Expr, Item, TypeExpr};

fn t_int() -> TypeExpr {
    ty("Int")
}

fn gt(l: Expr, r: Expr) -> Expr {
    bin(BinOp::Gt, l, r)
}

/// `pub fn main(xs: List<Int>) -> ret { body }`
fn list_main(ret: TypeExpr, body: Expr) -> Item {
    pub_func("main", vec![("xs", t_list(t_int()))], Some(ret), tail(body))
}

fn unit_main(stmts: Vec<morrow_syntax::Stmt>) -> Item {
    pub_func(
        "main",
        vec![("xs", t_list(t_int()))],
        None,
        blk(stmts, None),
    )
}

fn point() -> Item {
    record(false, "Point", vec![("x", t_int()), ("y", t_int())])
}

fn ok_main(items: Vec<Item>) {
    let (hir, diags) = check_mods(&[("main", module(items))], "main");
    let errors = error_codes(&diags);
    assert!(errors.is_empty(), "unexpected errors: {diags:#?}");
    assert!(hir.is_some());
}

// ----- tests, mocks, assert ----------------------------------------------------------------

fn fetch_extern() -> Item {
    extern_(false, "fetch", vec![("x", t_int())], Some(t_int()))
}

#[test]
fn duplicate_or_empty_test_names_are_e0105() {
    expect_test_error(
        vec![
            test_item("same", vec![], blk(vec![], None)),
            test_item("same", vec![], blk(vec![], None)),
        ],
        "E0105",
    );
    expect_test_error(vec![test_item("", vec![], blk(vec![], None))], "E0105");
}

#[test]
fn test_bodies_must_be_unit() {
    expect_test_error(vec![test_item("t", vec![], tail(int(1)))], "E0200");
}

#[test]
fn tests_are_only_checked_when_included() {
    let items = vec![test_item("t", vec![], tail(int(1)))];
    let (hir, diags) = check_mods_opts(&[("main", module(items))], "main", false);
    assert_eq!(error_codes(&diags), Vec::<&str>::new());
    assert!(hir.unwrap().tests.is_empty());
}

#[test]
fn test_hir_lists_test_and_mock_functions() {
    let items = vec![
        fetch_extern(),
        test_item(
            "t",
            vec![mock(None, "fetch", vec![("x", None)], id("x"))],
            blk(vec![], None),
        ),
    ];
    let (hir, diags) = check_mods_opts(&[("main", module(items))], "main", true);
    assert!(error_codes(&diags).is_empty(), "{diags:#?}");
    let hir = hir.unwrap();
    assert_eq!(hir.tests.len(), 1);
    assert_eq!(hir.tests[0].func_idx, 0);
    assert_eq!(hir.tests[0].mocks, vec![(0, 1)]);
    assert_eq!(hir.funcs.len(), 2);
    assert!(hir.funcs.iter().all(|f| !f.is_export));
}

#[test]
fn mock_errors() {
    let with_mock = |m| {
        vec![
            fetch_extern(),
            func("helper", vec![], None, blk(vec![], None)),
            test_item("t", vec![m], blk(vec![], None)),
        ]
    };
    // Unknown target.
    expect_test_error(with_mock(mock(None, "nope", vec![], int(0))), "E0103");
    // Not an extern.
    expect_test_error(with_mock(mock(None, "helper", vec![], unit())), "E0207");
    // Wrong parameter count.
    expect_test_error(with_mock(mock(None, "fetch", vec![], int(0))), "E0202");
    // Annotation disagrees with the extern signature.
    expect_test_error(
        with_mock(mock(None, "fetch", vec![("x", Some(ty("String")))], int(0))),
        "E0200",
    );
    // Body has the wrong type.
    expect_test_error(
        with_mock(mock(None, "fetch", vec![("x", None)], st("no"))),
        "E0200",
    );
    // Duplicate mock of one extern.
    expect_test_error(
        vec![
            fetch_extern(),
            test_item(
                "t",
                vec![
                    mock(None, "fetch", vec![("x", None)], id("x")),
                    mock(None, "fetch", vec![("x", None)], int(1)),
                ],
                blk(vec![], None),
            ),
        ],
        "E0104",
    );
}

#[test]
fn qualified_mocks_resolve_through_imports() {
    let lib = module(vec![extern_(true, "now", vec![], Some(t_int()))]);
    let main = module(vec![
        import("clock"),
        test_item(
            "t",
            vec![mock(Some("clock"), "now", vec![], int(42))],
            tail(call(
                "assert_eq",
                vec![mcall("clock", "now", vec![]), int(42)],
            )),
        ),
    ]);
    let program = compile_opts(&[("main", main), ("clock", lib)], "main", true);
    assert_eq!(program.tests[0].mocks, vec![(0, 1)]);
    assert_eq!(run_test_pure(&program, "t"), Ok(V::Unit));
}

#[test]
fn assert_argument_errors() {
    expect_main_error(
        vec![unit_main(vec![es(call("assert", vec![int(1)]))])],
        "E0200",
    );
    expect_main_error(vec![unit_main(vec![es(call("assert", vec![]))])], "E0202");
    expect_main_error(
        vec![unit_main(vec![es(call("assert_eq", vec![int(1)]))])],
        "E0202",
    );
    expect_main_error(
        vec![unit_main(vec![es(call(
            "assert_eq",
            vec![int(1), st("1")],
        ))])],
        "E0200",
    );
}

#[test]
fn user_functions_shadow_the_assert_prelude() {
    ok_main(vec![
        func("assert", vec![("n", t_int())], Some(t_int()), tail(id("n"))),
        pub_func(
            "main",
            vec![],
            Some(t_int()),
            tail(call("assert", vec![int(3)])),
        ),
    ]);
}

#[test]
fn assert_lowers_to_assert_statement() {
    let (hir, _) = check_mods(
        &[(
            "main",
            module(vec![unit_main(vec![es(call("assert", vec![bl(true)]))])]),
        )],
        "main",
    );
    let hir = hir.unwrap();
    let HirStmtKind::Expr(expr) = &hir.funcs[0].body.stmts[0].kind else {
        panic!("expected expression statement");
    };
    let HirExprKind::Block(block) = &expr.kind else {
        panic!("expected block");
    };
    assert!(matches!(block.stmts[0].kind, HirStmtKind::Assert { .. }));
}

// ----- record defaults and update ----------------------------------------------------------

#[test]
fn field_default_must_match_the_field_type() {
    expect_main_error(
        vec![record_defaults(
            false,
            "R",
            vec![("n", t_int(), Some(ConstLit::String("x".into())))],
        )],
        "E0200",
    );
    expect_main_error(
        vec![record_defaults(
            false,
            "R",
            vec![("f", ty("Float"), Some(ConstLit::Float(f64::INFINITY)))],
        )],
        "E0204",
    );
}

#[test]
fn fields_without_defaults_are_still_required() {
    expect_main_error(
        vec![
            record_defaults(
                false,
                "R",
                vec![("a", t_int(), None), ("b", t_int(), Some(ConstLit::Int(1)))],
            ),
            pub_func(
                "main",
                vec![],
                Some(ty("R")),
                tail(rec("R", vec![("b", int(2))])),
            ),
        ],
        "E0206",
    );
}

#[test]
fn record_update_errors() {
    let update = |base: Expr, fields: Vec<(&str, Expr)>| {
        vec![
            point(),
            pub_func(
                "main",
                vec![("p", ty("Point"))],
                Some(ty("Point")),
                tail(rec_update("Point", base, fields)),
            ),
        ]
    };
    expect_main_error(update(id("p"), vec![]), "E0206");
    expect_main_error(update(id("p"), vec![("z", int(1))]), "E0206");
    expect_main_error(update(id("p"), vec![("x", int(1)), ("x", int(2))]), "E0206");
    expect_main_error(update(id("p"), vec![("x", st("1"))]), "E0200");
    expect_main_error(update(int(1), vec![("x", int(1))]), "E0200");
}

// ----- pipelines ---------------------------------------------------------------------------

#[test]
fn pipe_into_non_function_is_e0207() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![],
            Some(t_int()),
            tail(pipe(int(1), int(2))),
        )],
        "E0207",
    );
    expect_main_error(
        vec![list_main(
            t_int(),
            pipe(int(1), meth(id("xs"), "len", vec![])),
        )],
        "E0207",
    );
}

#[test]
fn pipe_argument_types_are_checked() {
    expect_main_error(
        vec![
            func("inc", vec![("x", t_int())], Some(t_int()), tail(id("x"))),
            pub_func(
                "main",
                vec![],
                Some(t_int()),
                tail(pipe(st("a"), id("inc"))),
            ),
        ],
        "E0200",
    );
}

// ----- lambdas ------------------------------------------------------------------------------

#[test]
fn standalone_lambda_is_e0310() {
    expect_main_error(
        vec![unit_main(vec![let_("f", lam(&["x"], id("x")))])],
        "E0310",
    );
    // A lambda passed to a method that is not a combinator.
    expect_main_error(
        vec![list_main(
            ty("Bool"),
            meth(id("xs"), "contains", vec![lam(&["x"], id("x"))]),
        )],
        "E0310",
    );
}

#[test]
fn combinator_without_lambda_is_e0311() {
    expect_main_error(
        vec![list_main(
            t_list(t_int()),
            meth(id("xs"), "map", vec![int(1)]),
        )],
        "E0311",
    );
}

#[test]
fn lambda_arity_and_annotations() {
    expect_main_error(
        vec![list_main(
            t_list(t_int()),
            meth(id("xs"), "map", vec![lam(&["a", "b"], id("a"))]),
        )],
        "E0202",
    );
    expect_main_error(
        vec![list_main(
            t_list(t_int()),
            meth(
                id("xs"),
                "map",
                vec![lam_ty(vec![("x", Some(ty("String")))], id("x"))],
            ),
        )],
        "E0200",
    );
    ok_main(vec![list_main(
        t_list(t_int()),
        meth(
            id("xs"),
            "map",
            vec![lam_ty(vec![("x", Some(t_int()))], id("x"))],
        ),
    )]);
    expect_main_error(
        vec![list_main(t_list(t_int()), meth(id("xs"), "map", vec![]))],
        "E0202",
    );
}

#[test]
fn lambdas_cannot_mutate_enclosing_locals() {
    // let mut n = 0; xs.map(|x| { n = n + 1; x })
    expect_main_error(
        vec![unit_main(vec![
            let_mut("n", int(0)),
            let_(
                "_",
                meth(
                    id("xs"),
                    "map",
                    vec![lam(
                        &["x"],
                        bexpr(vec![set("n", vec![], add(id("n"), int(1)))], Some(id("x"))),
                    )],
                ),
            ),
        ])],
        "E0312",
    );
    // let mut ys = []; xs.map(|x| { ys.push(x); x })
    expect_main_error(
        vec![unit_main(vec![
            let_mut_ty("ys", t_list(t_int()), list(vec![])),
            let_(
                "_",
                meth(
                    id("xs"),
                    "map",
                    vec![lam(
                        &["x"],
                        bexpr(
                            vec![es(meth(id("ys"), "push", vec![id("x")]))],
                            Some(id("x")),
                        ),
                    )],
                ),
            ),
        ])],
        "E0312",
    );
    // Locals declared inside the lambda body may be mutated.
    ok_main(vec![list_main(
        t_list(t_int()),
        meth(
            id("xs"),
            "map",
            vec![lam(
                &["x"],
                bexpr(
                    vec![
                        let_mut("n", id("x")),
                        set("n", vec![], add(id("n"), int(1))),
                    ],
                    Some(id("n")),
                ),
            )],
        ),
    )]);
}

#[test]
fn control_flow_cannot_escape_a_lambda() {
    let in_loop = |inner: morrow_syntax::Stmt| {
        vec![unit_main(vec![for_(
            "y",
            id("xs"),
            blk(
                vec![let_(
                    "_",
                    meth(
                        id("xs"),
                        "map",
                        vec![lam(&["x"], bexpr(vec![inner], Some(id("x"))))],
                    ),
                )],
                None,
            ),
        )])]
    };
    expect_main_error(in_loop(brk()), "E0313");
    expect_main_error(in_loop(cont()), "E0313");
    expect_main_error(in_loop(ret(None)), "E0313");
    // `?` inside a lambda in an Option-returning function.
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("xs", t_list(t_opt(t_int())))],
            Some(t_opt(t_list(t_int()))),
            tail(some(meth(
                id("xs"),
                "map",
                vec![lam(&["x"], try_(id("x")))],
            ))),
        )],
        "E0313",
    );
}

#[test]
fn combinator_body_type_rules() {
    let bad = |method: &str, body: Expr, ret: TypeExpr, code: &str| {
        expect_main_error(
            vec![list_main(
                ret,
                meth(id("xs"), method, vec![lam(&["x"], body)]),
            )],
            code,
        );
    };
    bad("filter", id("x"), t_list(t_int()), "E0200");
    bad("any", id("x"), ty("Bool"), "E0200");
    bad("all", int(1), ty("Bool"), "E0200");
    bad("find", st("x"), t_opt(t_int()), "E0200");
    bad("flat_map", id("x"), t_list(t_int()), "E0200");
    bad("sort_by_key", bl(true), t_list(t_int()), "E0204");
    bad(
        "group_by",
        flt(1.0),
        t_map(t_int(), t_list(t_int())),
        "E0205",
    );
    // map result must match the annotation.
    bad("map", st("s"), t_list(t_int()), "E0200");
    // fold accumulator type comes from `init`.
    expect_main_error(
        vec![list_main(
            t_int(),
            meth(id("xs"), "fold", vec![int(0), lam(&["acc", "x"], st("no"))]),
        )],
        "E0200",
    );
    // An untyped empty `init` needs context.
    expect_main_error(
        vec![unit_main(vec![let_(
            "_",
            meth(
                id("xs"),
                "fold",
                vec![list(vec![]), lam(&["acc", "x"], id("acc"))],
            ),
        )])],
        "E0201",
    );
}

#[test]
fn option_and_result_combinator_rules() {
    let opt = |ret: TypeExpr, method: &str, arg: Expr| {
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(ret),
            tail(meth(id("o"), method, vec![arg])),
        )]
    };
    expect_main_error(
        opt(t_opt(t_int()), "and_then", lam(&["x"], id("x"))),
        "E0200",
    );
    expect_main_error(opt(t_res(t_int(), ty("String")), "ok_or", int(1)), "E0200");
    ok_main(opt(t_res(t_int(), t_list(t_int())), "ok_or", list(vec![])));
    let res = |ret: TypeExpr, method: &str, arg: Expr| {
        vec![pub_func(
            "main",
            vec![("r", t_res(t_int(), ty("String")))],
            Some(ret),
            tail(meth(id("r"), method, vec![arg])),
        )]
    };
    // and_then must keep the error type.
    expect_main_error(
        res(
            t_res(t_int(), t_int()),
            "and_then",
            lam(&["x"], ok(id("x"))),
        ),
        "E0200",
    );
    ok_main(res(
        t_res(t_int(), ty("String")),
        "and_then",
        lam(&["x"], ok(id("x"))),
    ));
    // `map_err` lambda parameter is the error type.
    expect_main_error(
        res(
            t_res(t_int(), t_int()),
            "map_err",
            lam_ty(vec![("e", Some(t_int()))], id("e")),
        ),
        "E0200",
    );
}

// ----- builtins and JSON -------------------------------------------------------------------

#[test]
fn sort_requires_ordered_elements() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("xs", t_list(ty("Bool")))],
            Some(t_list(ty("Bool"))),
            tail(meth(id("xs"), "sort", vec![])),
        )],
        "E0203",
    );
}

#[test]
fn parse_json_needs_a_target_type() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("s", ty("String"))],
            None,
            blk(vec![let_("_", meth(id("s"), "parse_json", vec![]))], None),
        )],
        "E0201",
    );
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("s", ty("String"))],
            Some(t_res(t_int(), t_int())),
            tail(meth(id("s"), "parse_json", vec![])),
        )],
        "E0200",
    );
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("s", ty("String"))],
            Some(t_opt(t_int())),
            tail(meth(id("s"), "parse_json", vec![])),
        )],
        "E0200",
    );
    // `parse_json` is only defined on `String`.
    expect_main_error(
        vec![list_main(
            t_res(t_int(), ty("String")),
            meth(id("xs"), "parse_json", vec![]),
        )],
        "E0203",
    );
}

#[test]
fn json_rejects_ambiguous_or_keyless_types() {
    let encode = |param: TypeExpr| {
        vec![pub_func(
            "main",
            vec![("v", param)],
            Some(ty("String")),
            tail(meth(id("v"), "to_json", vec![])),
        )]
    };
    expect_main_error(encode(t_map(t_int(), ty("String"))), "E0320");
    expect_main_error(encode(t_opt(ty("Unit"))), "E0320");
    expect_main_error(encode(t_opt(t_opt(t_int()))), "E0320");
    expect_main_error(
        {
            let mut items = encode(ty("Holder"));
            items.push(record(
                false,
                "Holder",
                vec![("m", t_list(t_map(t_int(), t_int())))],
            ));
            items
        },
        "E0320",
    );
    ok_main(encode(t_map(ty("String"), t_list(t_opt(t_int())))));
    // Digest and decode apply the same rule.
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("v", t_opt(ty("Unit")))],
            Some(ty("String")),
            tail(meth(id("v"), "digest", vec![])),
        )],
        "E0320",
    );
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("s", ty("String"))],
            Some(t_res(t_map(t_int(), t_int()), ty("String"))),
            tail(meth(id("s"), "parse_json", vec![])),
        )],
        "E0320",
    );
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("v", t_int())],
            Some(ty("String")),
            tail(meth(id("v"), "to_json", vec![int(1)])),
        )],
        "E0202",
    );
}

// ----- patterns and loops ------------------------------------------------------------------

#[test]
fn let_else_must_diverge() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            blk(
                vec![let_else(p_some(p_bind("x")), id("o"), blk(vec![], None))],
                Some(id("x")),
            ),
        )],
        "E0225",
    );
}

#[test]
fn let_else_bindings_are_not_visible_in_the_else_block() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            blk(
                vec![let_else(
                    p_some(p_bind("x")),
                    id("o"),
                    blk(vec![ret(Some(id("x")))], None),
                )],
                Some(id("x")),
            ),
        )],
        "E0103",
    );
}

#[test]
fn if_let_without_else_must_be_unit() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            tail(if_let(p_some(p_bind("x")), id("o"), tail(id("x")), None)),
        )],
        "E0200",
    );
    // Pattern bindings stay inside the `then` block.
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            blk(
                vec![es(if_let(
                    p_some(p_bind("x")),
                    id("o"),
                    blk(vec![], None),
                    None,
                ))],
                Some(id("x")),
            ),
        )],
        "E0103",
    );
}

#[test]
fn guarded_arms_do_not_count_toward_exhaustiveness() {
    let m = |arms| {
        vec![pub_func(
            "main",
            vec![("b", ty("Bool"))],
            Some(t_int()),
            tail(match_g(id("b"), arms)),
        )]
    };
    expect_main_error(
        m(vec![
            (p_bool(true), Some(bl(true)), int(1)),
            (p_bool(false), None, int(0)),
        ]),
        "E0240",
    );
    ok_main(m(vec![
        (p_bool(true), Some(bl(true)), int(1)),
        (p_wild(), None, int(0)),
    ]));
    expect_main_error(
        m(vec![
            (p_wild(), Some(int(1)), int(1)),
            (p_wild(), None, int(0)),
        ]),
        "E0200",
    );
}

#[test]
fn or_patterns_contribute_to_coverage() {
    let colors = enum_(
        false,
        "C",
        vec![("R", vec![]), ("G", vec![]), ("B", vec![])],
    );
    let m = |arms| {
        vec![
            colors.clone(),
            pub_func(
                "main",
                vec![("c", ty("C"))],
                Some(t_int()),
                tail(match_(id("c"), arms)),
            ),
        ]
    };
    let v = |name: &str| p_var(None, "C", name, vec![]);
    ok_main(m(vec![
        (p_or(vec![v("R"), v("G")]), int(1)),
        (v("B"), int(2)),
    ]));
    let diags = expect_main_error(m(vec![(p_or(vec![v("R"), v("G")]), int(1))]), "E0240");
    assert!(
        diags.iter().any(|d| d.message.contains("C::B")),
        "{diags:#?}"
    );
    // Or-patterns nested under a constructor are expanded too.
    ok_main(vec![pub_func(
        "main",
        vec![("o", t_opt(ty("Bool")))],
        Some(t_int()),
        tail(match_(
            id("o"),
            vec![
                (p_some(p_or(vec![p_bool(true), p_bool(false)])), int(1)),
                (p_none(), int(0)),
            ],
        )),
    )]);
    // An arm fully covered by an earlier or-pattern is unreachable.
    let (_, diags) = check_mods(
        &[(
            "main",
            module(m(vec![
                (p_or(vec![v("R"), v("G"), v("B")]), int(1)),
                (v("G"), int(2)),
            ])),
        )],
        "main",
    );
    assert_eq!(warning_codes(&diags), vec!["W0001"]);
}

#[test]
fn or_pattern_alternatives_cannot_bind() {
    expect_main_error(
        vec![pub_func(
            "main",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            tail(match_(
                id("o"),
                vec![(p_or(vec![p_some(p_bind("x")), p_none()]), int(1))],
            )),
        )],
        "E0245",
    );
}

#[test]
fn record_pattern_rules() {
    let m = |pattern| {
        vec![
            point(),
            pub_func(
                "main",
                vec![("p", ty("Point"))],
                Some(t_int()),
                tail(match_(id("p"), vec![(pattern, int(1))])),
            ),
        ]
    };
    // Missing fields need `..`.
    expect_main_error(m(p_rec("Point", vec![("x", p_wild())], false)), "E0206");
    ok_main(m(p_rec("Point", vec![("x", p_wild())], true)));
    // Unknown and duplicate fields.
    expect_main_error(m(p_rec("Point", vec![("z", p_wild())], true)), "E0206");
    expect_main_error(
        m(p_rec("Point", vec![("x", p_wild()), ("x", p_wild())], true)),
        "E0206",
    );
    // Field sub-patterns are typed by the field.
    expect_main_error(m(p_rec("Point", vec![("x", p_str("a"))], true)), "E0241");
    // A record pattern against another type.
    expect_main_error(
        vec![
            point(),
            pub_func(
                "main",
                vec![("n", t_int())],
                Some(t_int()),
                tail(match_(
                    id("n"),
                    vec![(p_rec("Point", vec![], true), int(1))],
                )),
            ),
        ],
        "E0241",
    );
    // Refutable field patterns leave the match non-exhaustive.
    let diags = expect_main_error(m(p_rec("Point", vec![("x", p_int(0))], true)), "E0240");
    assert!(
        diags.iter().any(|d| d.message.contains("Point")),
        "{diags:#?}"
    );
}

#[test]
fn indexed_for_binds_int_index_and_element() {
    // for i, x in xs { let _: String = i } -> E0200
    expect_main_error(
        vec![unit_main(vec![for2(
            "i",
            "x",
            id("xs"),
            blk(vec![let_ty("_", ty("String"), id("i"))], None),
        )])],
        "E0200",
    );
    ok_main(vec![unit_main(vec![for2(
        "i",
        "x",
        id("xs"),
        blk(vec![let_ty("_", t_int(), add(id("i"), id("x")))], None),
    )])]);
}

#[test]
fn inclusive_range_outside_for_is_rejected() {
    expect_main_error(
        vec![unit_main(vec![let_("r", range_incl(int(1), int(2)))])],
        "E0204",
    );
    expect_main_error(
        vec![unit_main(vec![for_(
            "i",
            range_incl(int(1), st("x")),
            blk(vec![], None),
        )])],
        "E0200",
    );
}

#[test]
fn guard_checks_with_pattern_bindings_in_scope() {
    ok_main(vec![pub_func(
        "main",
        vec![("o", t_opt(t_int()))],
        Some(t_int()),
        tail(match_g(
            id("o"),
            vec![
                (p_some(p_bind("x")), Some(gt(id("x"), int(0))), id("x")),
                (p_wild(), None, int(0)),
            ],
        )),
    )]);
}
