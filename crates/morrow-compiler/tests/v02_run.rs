//! v0.2 lowering: every program here is checked, emitted, verified by the independent stack
//! verifier plus `morrow_bytecode::validate`, and (where the reference interpreter models the
//! opcodes) executed.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    clippy::float_cmp
)]

mod common;

use std::cell::RefCell;

use common::*;
use morrow_bytecode::{BuiltinId, Op};
use morrow_core::{TrapKind, TypeRef, USER_TYPE_START};
use morrow_syntax::{BinOp, ConstLit, Item};

fn t_int() -> morrow_syntax::TypeExpr {
    ty("Int")
}

fn gt(l: morrow_syntax::Expr, r: morrow_syntax::Expr) -> morrow_syntax::Expr {
    bin(BinOp::Gt, l, r)
}

fn mul(l: morrow_syntax::Expr, r: morrow_syntax::Expr) -> morrow_syntax::Expr {
    bin(BinOp::Mul, l, r)
}

fn eq(l: morrow_syntax::Expr, r: morrow_syntax::Expr) -> morrow_syntax::Expr {
    bin(BinOp::Eq, l, r)
}

fn ints(xs: &[i64]) -> V {
    V::List(xs.iter().map(|x| V::Int(*x)).collect())
}

fn int_list(xs: &[i64]) -> morrow_syntax::Expr {
    list(xs.iter().map(|x| int(*x)).collect())
}

/// `pub fn main(xs: List<Int>) -> <ret> { <body> }`
fn list_main(ret: morrow_syntax::TypeExpr, body: morrow_syntax::Expr) -> Item {
    pub_func("main", vec![("xs", t_list(t_int()))], Some(ret), tail(body))
}

fn run1(items: Vec<Item>, arg: V) -> Result<V, String> {
    let program = compile_main(items);
    run(&program, "main", vec![arg])
}

fn has_op(program: &morrow_bytecode::Program, name: &str, op: Op, operand: u32) -> bool {
    ops_of(program, name).contains(&(op, operand))
}

// ----- sandboxed tests, mocks, assert ------------------------------------------------------

fn fetch_items() -> Vec<Item> {
    vec![
        extern_(false, "fetch", vec![("x", t_int())], Some(t_int())),
        pub_func(
            "double_fetch",
            vec![("x", t_int())],
            Some(t_int()),
            tail(mul(call("fetch", vec![id("x")]), int(2))),
        ),
    ]
}

#[test]
fn tests_and_mocks_compile_to_private_functions_and_a_test_table() {
    let mut items = fetch_items();
    items.push(test_item(
        "doubles the fetched value",
        vec![mock(None, "fetch", vec![("x", None)], add(id("x"), int(1)))],
        blk(
            vec![
                es(call(
                    "assert_eq",
                    vec![call("double_fetch", vec![int(3)]), int(8)],
                )),
                es(call("assert", vec![gt(int(2), int(1))])),
            ],
            None,
        ),
    ));
    items.push(test_item(
        "fails",
        vec![mock(None, "fetch", vec![("x", Some(t_int()))], id("x"))],
        tail(call(
            "assert_eq",
            vec![call("double_fetch", vec![int(3)]), int(7)],
        )),
    ));
    let program = compile_tests(items);
    assert_eq!(program.tests.len(), 2);
    let first = &program.tests[0];
    assert_eq!(first.name, "doubles the fetched value");
    assert_eq!(first.mocks.len(), 1);
    assert_eq!(first.mocks[0].0, 0, "mocks extern #0");
    // Two user functions? No: one user function, then test, mock, test, mock.
    assert_eq!(program.funcs.len(), 5);
    assert_eq!(first.func_idx, 1);
    assert_eq!(first.mocks[0].1, 2);
    for func in &program.funcs[1..] {
        assert!(!func.is_export, "{} must be private", func.name);
    }
    assert_eq!(
        run_test_pure(&program, "doubles the fetched value"),
        Ok(V::Unit)
    );
    assert_eq!(
        run_test_pure(&program, "fails"),
        Err("AssertionFailed".to_owned())
    );
    // The production entry point still calls the real host function.
    let mut host = |name: &str, args: Vec<V>| -> Result<V, String> {
        assert_eq!(name, "fetch");
        assert_eq!(args, vec![V::Int(4)]);
        Ok(V::Int(10))
    };
    assert_eq!(
        run_with(&program, "double_fetch", vec![V::Int(4)], &mut host),
        Ok(V::Int(20))
    );
}

#[test]
fn production_builds_carry_no_test_code() {
    let mut with_test = fetch_items();
    // Even an ill-typed test is skipped entirely without `include_tests`.
    with_test.push(test_item("broken", vec![], tail(int(1))));
    let prod = compile_main(with_test);
    let plain = compile_main(fetch_items());
    assert_eq!(prod.tests, vec![]);
    assert_eq!(prod.funcs.len(), plain.funcs.len());
    assert_eq!(prod.code, plain.code);
}

#[test]
fn mocks_are_bound_per_test_and_can_use_their_parameters() {
    let items = vec![
        extern_(
            false,
            "env",
            vec![("key", ty("String"))],
            Some(t_opt(ty("String"))),
        ),
        pub_func(
            "home",
            vec![],
            Some(ty("String")),
            tail(meth(
                call("env", vec![st("HOME")]),
                "unwrap_or",
                vec![st("/")],
            )),
        ),
        test_item(
            "home from env",
            vec![mock(
                None,
                "env",
                vec![("key", Some(ty("String")))],
                if_(
                    eq(id("key"), st("HOME")),
                    tail(some(st("/home/me"))),
                    Some(none()),
                ),
            )],
            tail(call(
                "assert_eq",
                vec![call("home", vec![]), st("/home/me")],
            )),
        ),
        test_item(
            "home fallback",
            vec![mock(None, "env", vec![("_", None)], none())],
            tail(call("assert_eq", vec![call("home", vec![]), st("/")])),
        ),
    ];
    let program = compile_tests(items);
    assert_eq!(run_test_pure(&program, "home from env"), Ok(V::Unit));
    assert_eq!(run_test_pure(&program, "home fallback"), Ok(V::Unit));
}

#[test]
fn assert_lowers_to_jump_and_assertion_trap() {
    let program = compile_main(vec![pub_func(
        "check",
        vec![("x", t_int())],
        Some(t_int()),
        blk(
            vec![es(call("assert", vec![gt(id("x"), int(0))]))],
            Some(id("x")),
        ),
    )]);
    let ops = ops_of(&program, "check");
    assert!(ops.contains(&(Op::JumpIfTrue, 6)), "{ops:?}");
    assert!(ops.contains(&(Op::Trap, TrapKind::AssertionFailed.code())));
    assert_eq!(run(&program, "check", vec![V::Int(3)]), Ok(V::Int(3)));
    assert_eq!(
        run(&program, "check", vec![V::Int(0)]),
        Err("AssertionFailed".to_owned())
    );
}

#[test]
fn assert_eq_lowers_to_assert_eq_op_and_infers_context() {
    let program = compile_main(vec![pub_func(
        "check",
        vec![("xs", t_list(t_int()))],
        None,
        blk(
            vec![
                es(call("assert_eq", vec![id("xs"), list(vec![])])),
                es(call(
                    "assert_eq",
                    vec![none(), meth(id("xs"), "first", vec![])],
                )),
            ],
            None,
        ),
    )]);
    assert!(has_op(&program, "check", Op::AssertEq, 0));
    assert_eq!(run(&program, "check", vec![ints(&[])]), Ok(V::Unit));
    assert_eq!(
        run(&program, "check", vec![ints(&[1])]),
        Err("AssertionFailed".to_owned())
    );
}

// ----- record defaults and update ----------------------------------------------------------

fn config_record() -> Item {
    record_defaults(
        false,
        "Config",
        vec![
            ("name", ty("String"), None),
            ("retries", t_int(), Some(ConstLit::Int(3))),
            ("verbose", ty("Bool"), Some(ConstLit::Bool(false))),
        ],
    )
}

#[test]
fn record_defaults_fill_omitted_fields() {
    let cfg_ty = USER_TYPE_START;
    let program = compile_main(vec![
        config_record(),
        pub_func(
            "defaults",
            vec![],
            Some(ty("Config")),
            tail(rec("Config", vec![("name", st("a"))])),
        ),
        pub_func(
            "overridden",
            vec![],
            Some(ty("Config")),
            tail(rec(
                "Config",
                vec![("verbose", bl(true)), ("name", st("b"))],
            )),
        ),
    ]);
    assert_eq!(
        run(&program, "defaults", vec![]),
        Ok(V::Rec(cfg_ty, vec![V::s("a"), V::Int(3), V::Bool(false)]))
    );
    assert_eq!(
        run(&program, "overridden", vec![]),
        Ok(V::Rec(cfg_ty, vec![V::s("b"), V::Int(3), V::Bool(true)]))
    );
}

#[test]
fn record_update_copies_base_and_sets_fields() {
    let cfg_ty = USER_TYPE_START;
    let program = compile_main(vec![
        config_record(),
        pub_func(
            "main",
            vec![("base", ty("Config"))],
            Some(t_list(ty("Config"))),
            blk(
                vec![let_(
                    "next",
                    rec_update(
                        "Config",
                        id("base"),
                        vec![("verbose", bl(true)), ("retries", int(9))],
                    ),
                )],
                Some(list(vec![id("base"), id("next")])),
            ),
        ),
    ]);
    let ops = ops_of(&program, "main");
    assert!(ops.contains(&(Op::FieldSet, 2)) && ops.contains(&(Op::FieldSet, 1)));
    let base = V::Rec(cfg_ty, vec![V::s("x"), V::Int(1), V::Bool(false)]);
    assert_eq!(
        run(&program, "main", vec![base.clone()]),
        Ok(V::List(vec![
            base,
            V::Rec(cfg_ty, vec![V::s("x"), V::Int(9), V::Bool(true)])
        ]))
    );
}

// ----- pipelines ---------------------------------------------------------------------------

#[test]
fn pipelines_desugar_to_calls_with_the_left_value_first() {
    let lib = module(vec![pub_func(
        "shout",
        vec![("s", ty("String"))],
        Some(ty("String")),
        tail(fstr(vec![expr_part(id("s")), lit_part("!")])),
    )]);
    let main = module(vec![
        import("text"),
        func(
            "join2",
            vec![("a", ty("String")), ("b", ty("String"))],
            Some(ty("String")),
            tail(fstr(vec![expr_part(id("a")), expr_part(id("b"))])),
        ),
        pub_func(
            "main",
            vec![],
            Some(ty("String")),
            tail(pipe(
                pipe(
                    pipe(st("a"), call("join2", vec![st("b")])),
                    fld(id("text"), "shout"),
                ),
                meth(id("text"), "shout", vec![]),
            )),
        ),
    ]);
    let program = compile(&[("main", main), ("text", lib)], "main");
    assert_eq!(run(&program, "main", vec![]), Ok(V::s("ab!!")));
}

#[test]
fn pipe_into_prelude_constructor_and_plain_function() {
    let program = compile_main(vec![
        func(
            "inc",
            vec![("x", t_int())],
            Some(t_int()),
            tail(add(id("x"), int(1))),
        ),
        pub_func(
            "main",
            vec![],
            Some(t_opt(t_int())),
            tail(pipe(pipe(int(1), id("inc")), id("Some"))),
        ),
    ]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::some(V::Int(2))));
}

// ----- list combinators --------------------------------------------------------------------

#[test]
fn list_map_filter_fold() {
    let k_items = |body| {
        vec![pub_func(
            "main",
            vec![("xs", t_list(t_int()))],
            Some(t_list(t_int())),
            blk(vec![let_("k", int(10))], Some(body)),
        )]
    };
    // map reads an enclosing local.
    let mapped = k_items(meth(
        id("xs"),
        "map",
        vec![lam(&["x"], add(id("x"), id("k")))],
    ));
    assert_eq!(run1(mapped, ints(&[1, 2])), Ok(ints(&[11, 12])));

    let filtered = k_items(meth(
        id("xs"),
        "filter",
        vec![lam(&["x"], gt(id("x"), int(1)))],
    ));
    assert_eq!(run1(filtered, ints(&[3, 1, 2])), Ok(ints(&[3, 2])));

    let folded = list_main(
        t_int(),
        meth(
            id("xs"),
            "fold",
            vec![int(100), lam(&["acc", "x"], add(id("acc"), id("x")))],
        ),
    );
    assert_eq!(run1(vec![folded], ints(&[1, 2, 3])), Ok(V::Int(106)));
}

#[test]
fn map_body_takes_the_expected_element_type() {
    // `None` in the body is typed by the annotation `List<Option<Int>>`.
    let program = compile_main(vec![pub_func(
        "main",
        vec![("xs", t_list(t_int()))],
        Some(t_list(t_opt(t_int()))),
        tail(meth(id("xs"), "map", vec![lam(&["_"], none())])),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[1, 2])]),
        Ok(V::List(vec![V::none(), V::none()]))
    );
}

#[test]
fn fold_with_context_typed_init() {
    let program = compile_main(vec![list_main(
        t_list(t_int()),
        meth(
            id("xs"),
            "fold",
            vec![
                list(vec![]),
                lam(
                    &["acc", "x"],
                    meth(list(vec![id("x")]), "concat", vec![id("acc")]),
                ),
            ],
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[1, 2, 3])]),
        Ok(ints(&[3, 2, 1]))
    );
}

#[test]
fn any_all_find() {
    let any = list_main(
        ty("Bool"),
        meth(id("xs"), "any", vec![lam(&["x"], gt(id("x"), int(2)))]),
    );
    assert_eq!(run1(vec![any.clone()], ints(&[1, 3])), Ok(V::Bool(true)));
    assert_eq!(run1(vec![any.clone()], ints(&[1, 2])), Ok(V::Bool(false)));
    assert_eq!(run1(vec![any], ints(&[])), Ok(V::Bool(false)));

    let all = list_main(
        ty("Bool"),
        meth(id("xs"), "all", vec![lam(&["x"], gt(id("x"), int(0)))]),
    );
    assert_eq!(run1(vec![all.clone()], ints(&[1, 3])), Ok(V::Bool(true)));
    assert_eq!(
        run1(vec![all.clone()], ints(&[1, 0, 3])),
        Ok(V::Bool(false))
    );
    assert_eq!(run1(vec![all], ints(&[])), Ok(V::Bool(true)));

    let find = list_main(
        t_opt(t_int()),
        meth(id("xs"), "find", vec![lam(&["x"], gt(id("x"), int(1)))]),
    );
    assert_eq!(
        run1(vec![find.clone()], ints(&[1, 5, 7])),
        Ok(V::some(V::Int(5)))
    );
    assert_eq!(run1(vec![find], ints(&[1])), Ok(V::none()));
}

#[test]
fn any_stops_at_the_first_match() {
    // `1 / x` traps on 0, which only follows the first match.
    let program = compile_main(vec![list_main(
        ty("Bool"),
        meth(
            id("xs"),
            "any",
            vec![lam(&["x"], gt(bin(BinOp::Div, int(10), id("x")), int(4)))],
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[1, 0])]),
        Ok(V::Bool(true))
    );
    assert_eq!(
        run(&program, "main", vec![ints(&[5, 0])]),
        Err("DivisionByZero".to_owned())
    );
}

#[test]
fn flat_map_sort_by_key_group_by() {
    let flat = list_main(
        t_list(t_int()),
        meth(
            id("xs"),
            "flat_map",
            vec![lam(&["x"], list(vec![id("x"), mul(id("x"), int(10))]))],
        ),
    );
    assert_eq!(run1(vec![flat], ints(&[1, 2])), Ok(ints(&[1, 10, 2, 20])));

    let sorted = list_main(
        t_list(t_int()),
        meth(id("xs"), "sort_by_key", vec![lam(&["x"], neg(id("x")))]),
    );
    let program = compile_main(vec![sorted]);
    assert!(has_op(
        &program,
        "main",
        Op::Builtin,
        BuiltinId::ListSortByKeys.id()
    ));
    assert_eq!(
        run(&program, "main", vec![ints(&[2, 3, 1])]),
        Ok(ints(&[3, 2, 1]))
    );

    let grouped = list_main(
        t_map(t_int(), t_list(t_int())),
        meth(
            id("xs"),
            "group_by",
            vec![lam(&["x"], bin(BinOp::Rem, id("x"), int(2)))],
        ),
    );
    assert_eq!(
        run1(vec![grouped], ints(&[1, 2, 3, 4, 5])),
        Ok(vmap(vec![
            (V::Int(0), ints(&[2, 4])),
            (V::Int(1), ints(&[1, 3, 5])),
        ]))
    );
}

#[test]
fn nested_combinators_and_combinators_inside_loops() {
    // for x in xs { if xs.any(|y| y > x) { continue }; total.push(x) }
    // then xs.map(|x| xs.filter(|y| y > x).len())
    let program = compile_main(vec![pub_func(
        "main",
        vec![("xs", t_list(t_int()))],
        Some(t_list(t_int())),
        blk(
            vec![
                let_mut_ty("total", t_list(t_int()), list(vec![])),
                for_(
                    "x",
                    id("xs"),
                    blk(
                        vec![
                            es(if_(
                                meth(id("xs"), "any", vec![lam(&["y"], gt(id("y"), id("x")))]),
                                blk(vec![cont()], None),
                                None,
                            )),
                            es(meth(id("total"), "push", vec![id("x")])),
                        ],
                        None,
                    ),
                ),
            ],
            Some(meth(
                id("xs"),
                "map",
                vec![lam(
                    &["x"],
                    meth(
                        meth(id("xs"), "filter", vec![lam(&["y"], gt(id("y"), id("x")))]),
                        "len",
                        vec![],
                    ),
                )],
            )),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[1, 3, 2])]),
        Ok(ints(&[2, 0, 1]))
    );
}

#[test]
fn loops_inside_lambda_bodies_may_break() {
    // xs.map(|x| { let mut n = 0; while true { n = n + 1; if n == x { break } }; n })
    let program = compile_main(vec![list_main(
        t_list(t_int()),
        meth(
            id("xs"),
            "map",
            vec![lam(
                &["x"],
                bexpr(
                    vec![
                        let_mut("n", int(0)),
                        while_(
                            bl(true),
                            blk(
                                vec![
                                    set("n", vec![], add(id("n"), int(1))),
                                    es(if_(eq(id("n"), id("x")), blk(vec![brk()], None), None)),
                                ],
                                None,
                            ),
                        ),
                    ],
                    Some(id("n")),
                ),
            )],
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[2, 4])]),
        Ok(ints(&[2, 4]))
    );
}

#[test]
fn combinator_operand_of_a_place_mutation() {
    // ys.push(xs.map(|x| x + 1).len())
    let program = compile_main(vec![pub_func(
        "main",
        vec![("xs", t_list(t_int()))],
        Some(t_list(t_int())),
        blk(
            vec![
                let_mut("ys", int_list(&[7])),
                es(meth(
                    id("ys"),
                    "push",
                    vec![meth(
                        meth(id("xs"), "map", vec![lam(&["x"], add(id("x"), int(1)))]),
                        "len",
                        vec![],
                    )],
                )),
            ],
            Some(id("ys")),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[1, 2])]),
        Ok(ints(&[7, 2]))
    );
}

// ----- Option / Result combinators ---------------------------------------------------------

#[test]
fn option_combinators() {
    let opt_main = |ret, body| pub_func("main", vec![("o", t_opt(t_int()))], Some(ret), tail(body));
    let mapped = opt_main(
        t_opt(ty("String")),
        meth(
            id("o"),
            "map",
            vec![lam(&["x"], meth(id("x"), "to_string", vec![]))],
        ),
    );
    let program = compile_main(vec![mapped]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(4))]),
        Ok(V::some(V::s("4")))
    );
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::none()));

    let chained = opt_main(
        t_opt(t_int()),
        meth(
            id("o"),
            "and_then",
            vec![lam(
                &["x"],
                if_(gt(id("x"), int(0)), tail(some(id("x"))), Some(none())),
            )],
        ),
    );
    let program = compile_main(vec![chained]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(4))]),
        Ok(V::some(V::Int(4)))
    );
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(-4))]),
        Ok(V::none())
    );
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::none()));

    let ok_or = opt_main(
        t_res(t_int(), ty("String")),
        meth(id("o"), "ok_or", vec![st("missing")]),
    );
    let program = compile_main(vec![ok_or]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(1))]),
        Ok(V::ok(V::Int(1)))
    );
    assert_eq!(
        run(&program, "main", vec![V::none()]),
        Ok(V::err(V::s("missing")))
    );
}

#[test]
fn result_combinators() {
    let res_main = |ret, body| {
        pub_func(
            "main",
            vec![("r", t_res(t_int(), ty("String")))],
            Some(ret),
            tail(body),
        )
    };
    let mapped = res_main(
        t_res(ty("Bool"), ty("String")),
        meth(id("r"), "map", vec![lam(&["x"], gt(id("x"), int(0)))]),
    );
    let program = compile_main(vec![mapped]);
    assert_eq!(
        run(&program, "main", vec![V::ok(V::Int(3))]),
        Ok(V::ok(V::Bool(true)))
    );
    assert_eq!(
        run(&program, "main", vec![V::err(V::s("e"))]),
        Ok(V::err(V::s("e")))
    );

    let map_err = res_main(
        t_res(t_int(), t_int()),
        meth(
            id("r"),
            "map_err",
            vec![lam(&["e"], meth(id("e"), "byte_len", vec![]))],
        ),
    );
    let program = compile_main(vec![map_err]);
    assert_eq!(
        run(&program, "main", vec![V::err(V::s("abc"))]),
        Ok(V::err(V::Int(3)))
    );
    assert_eq!(
        run(&program, "main", vec![V::ok(V::Int(1))]),
        Ok(V::ok(V::Int(1)))
    );

    let chained = res_main(
        t_res(t_int(), ty("String")),
        meth(
            id("r"),
            "and_then",
            vec![lam(
                &["x"],
                if_(
                    gt(id("x"), int(0)),
                    tail(ok(mul(id("x"), int(2)))),
                    Some(err(st("neg"))),
                ),
            )],
        ),
    );
    let program = compile_main(vec![chained]);
    assert_eq!(
        run(&program, "main", vec![V::ok(V::Int(2))]),
        Ok(V::ok(V::Int(4)))
    );
    assert_eq!(
        run(&program, "main", vec![V::ok(V::Int(-2))]),
        Ok(V::err(V::s("neg")))
    );
    assert_eq!(
        run(&program, "main", vec![V::err(V::s("e"))]),
        Ok(V::err(V::s("e")))
    );
}

// ----- v0.2 builtins -----------------------------------------------------------------------

#[test]
fn v02_list_and_string_builtins() {
    let program = compile_main(vec![
        pub_func(
            "lists",
            vec![("xs", t_list(t_int()))],
            Some(t_list(t_opt(t_int()))),
            tail(list(vec![
                meth(meth(id("xs"), "sort", vec![]), "first", vec![]),
                meth(id("xs"), "last", vec![]),
            ])),
        ),
        pub_func(
            "strings",
            vec![("s", ty("String"))],
            Some(t_list(t_opt(ty("String")))),
            tail(list(vec![
                meth(id("s"), "strip_prefix", vec![st("ab")]),
                meth(id("s"), "strip_suffix", vec![st("yz")]),
            ])),
        ),
        pub_func(
            "misc",
            vec![("s", ty("String"))],
            Some(t_list(ty("String"))),
            blk(
                vec![
                    let_("found", meth(id("s"), "find", vec![st("c")])),
                    let_("glob", meth(id("s"), "matches_glob", vec![st("a*z")])),
                ],
                Some(meth(
                    list(vec![
                        meth(
                            meth(id("found"), "unwrap_or", vec![int(-1)]),
                            "to_string",
                            vec![],
                        ),
                        meth(id("glob"), "to_string", vec![]),
                        meth(st(""), "sha256", vec![]),
                    ]),
                    "concat",
                    vec![meth(st("l1\nl2"), "lines", vec![])],
                )),
            ),
        ),
    ]);
    assert_eq!(
        run(&program, "lists", vec![ints(&[3, 1, 2])]),
        Ok(V::List(vec![V::some(V::Int(1)), V::some(V::Int(2))]))
    );
    assert_eq!(
        run(&program, "lists", vec![ints(&[])]),
        Ok(V::List(vec![V::none(), V::none()]))
    );
    assert_eq!(
        run(&program, "strings", vec![V::s("abcxyz")]),
        Ok(V::List(vec![V::some(V::s("cxyz")), V::some(V::s("abcx"))]))
    );
    assert_eq!(
        run(&program, "misc", vec![V::s("abcz")]),
        Ok(V::List(vec![
            V::s("2"),
            V::s("true"),
            V::s("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
            V::s("l1"),
            V::s("l2"),
        ]))
    );
}

// ----- typed JSON --------------------------------------------------------------------------

fn point() -> Item {
    record(false, "Point", vec![("x", t_int()), ("y", t_int())])
}

#[test]
fn parse_json_interns_the_target_type() {
    let program = compile_main(vec![
        point(),
        pub_func(
            "decode",
            vec![("raw", ty("String"))],
            Some(t_res(ty("Point"), ty("String"))),
            tail(meth(id("raw"), "parse_json", vec![])),
        ),
    ]);
    assert_eq!(
        program.type_refs,
        vec![TypeRef::Record(morrow_core::TypeId(USER_TYPE_START))]
    );
    assert!(has_op(&program, "decode", Op::JsonDecode, 0));
}

#[test]
fn parse_json_target_flows_through_question_mark() {
    // fn x_of(raw: String) -> Result<Int, String> { let p: Point = raw.parse_json()?; Ok(p.x) }
    let program = compile_main(vec![
        point(),
        pub_func(
            "x_of",
            vec![("raw", ty("String"))],
            Some(t_res(t_int(), ty("String"))),
            blk(
                vec![let_ty(
                    "p",
                    ty("Point"),
                    try_(meth(id("raw"), "parse_json", vec![])),
                )],
                Some(ok(fld(id("p"), "x"))),
            ),
        ),
    ]);
    assert!(has_op(&program, "x_of", Op::JsonDecode, 0));
}

#[test]
fn to_json_and_digest_share_interned_types() {
    let program = compile_main(vec![
        point(),
        pub_func(
            "main",
            vec![("p", ty("Point")), ("xs", t_list(t_int()))],
            Some(t_list(ty("String"))),
            tail(list(vec![
                meth(id("p"), "to_json", vec![]),
                meth(id("p"), "digest", vec![]),
                meth(id("xs"), "to_json", vec![]),
            ])),
        ),
    ]);
    let point_ty = TypeRef::Record(morrow_core::TypeId(USER_TYPE_START));
    assert_eq!(
        program.type_refs,
        vec![point_ty, TypeRef::List(Box::new(TypeRef::Int))]
    );
    let ops = ops_of(&program, "main");
    let digest_at = ops.windows(2).position(|w| {
        w == [
            (Op::JsonEncode, 0),
            (Op::Builtin, BuiltinId::StringSha256.id()),
        ]
    });
    assert!(digest_at.is_some(), "{ops:?}");
    assert!(ops.contains(&(Op::JsonEncode, 1)));
}

// ----- let-else, if-let, guards, or/record patterns ----------------------------------------

#[test]
fn let_else_binds_or_diverges() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("o", t_opt(t_int()))],
        Some(t_int()),
        blk(
            vec![let_else(
                p_some(p_bind("x")),
                id("o"),
                blk(vec![ret(Some(int(-1)))], None),
            )],
            Some(add(id("x"), int(1))),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(4))]),
        Ok(V::Int(5))
    );
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::Int(-1)));
}

#[test]
fn let_else_with_continue_inside_a_loop() {
    // for o in os { let Some(x) = o else { continue }; total += x }
    let program = compile_main(vec![pub_func(
        "main",
        vec![("os", t_list(t_opt(t_int())))],
        Some(t_int()),
        blk(
            vec![
                let_mut("total", int(0)),
                for_(
                    "o",
                    id("os"),
                    blk(
                        vec![
                            let_else(p_some(p_bind("x")), id("o"), blk(vec![cont()], None)),
                            set("total", vec![], add(id("total"), id("x"))),
                        ],
                        None,
                    ),
                ),
            ],
            Some(id("total")),
        ),
    )]);
    assert_eq!(
        run(
            &program,
            "main",
            vec![V::List(vec![
                V::some(V::Int(2)),
                V::none(),
                V::some(V::Int(5))
            ])]
        ),
        Ok(V::Int(7))
    );
}

#[test]
fn if_let_with_and_without_else() {
    let program = compile_main(vec![
        pub_func(
            "value",
            vec![("r", t_res(t_int(), ty("String")))],
            Some(t_int()),
            tail(if_let(
                p_ok(p_bind("v")),
                id("r"),
                tail(id("v")),
                Some(int(0)),
            )),
        ),
        pub_func(
            "count",
            vec![("o", t_opt(t_int()))],
            Some(t_int()),
            blk(
                vec![
                    let_mut("n", int(0)),
                    es(if_let(
                        p_some(p_wild()),
                        id("o"),
                        blk(vec![set("n", vec![], int(1))], None),
                        None,
                    )),
                ],
                Some(id("n")),
            ),
        ),
    ]);
    assert_eq!(
        run(&program, "value", vec![V::ok(V::Int(3))]),
        Ok(V::Int(3))
    );
    assert_eq!(
        run(&program, "value", vec![V::err(V::s("e"))]),
        Ok(V::Int(0))
    );
    assert_eq!(
        run(&program, "count", vec![V::some(V::Int(9))]),
        Ok(V::Int(1))
    );
    assert_eq!(run(&program, "count", vec![V::none()]), Ok(V::Int(0)));
}

#[test]
fn match_guards_fall_through_and_reset_bindings() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("o", t_opt(t_int()))],
        Some(t_int()),
        tail(match_g(
            id("o"),
            vec![
                (p_some(p_bind("x")), Some(gt(id("x"), int(5))), id("x")),
                (p_some(p_bind("y")), None, neg(id("y"))),
                (p_none(), None, int(0)),
            ],
        )),
    )]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(9))]),
        Ok(V::Int(9))
    );
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(2))]),
        Ok(V::Int(-2))
    );
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::Int(0)));
    // The failed guard resets `x` (slot 1) to Unit before the next arm.
    let ops = ops_of(&program, "main");
    assert!(
        ops.windows(2).any(|w| w == [(Op::Unit, 0), (Op::Store, 1)]),
        "{ops:?}"
    );
}

#[test]
fn or_patterns_match_any_alternative() {
    let program = compile_main(vec![
        enum_(
            false,
            "Color",
            vec![("R", vec![]), ("G", vec![]), ("B", vec![])],
        ),
        pub_func(
            "small",
            vec![("o", t_opt(t_int()))],
            Some(ty("Bool")),
            tail(match_(
                id("o"),
                vec![
                    (p_some(p_or(vec![p_int(1), p_int(2), p_int(3)])), bl(true)),
                    (p_wild(), bl(false)),
                ],
            )),
        ),
        pub_func(
            "warm",
            vec![("c", ty("Color"))],
            Some(ty("Bool")),
            tail(match_(
                id("c"),
                vec![
                    (
                        p_or(vec![
                            p_var(None, "Color", "R", vec![]),
                            p_var(None, "Color", "G", vec![]),
                        ]),
                        bl(true),
                    ),
                    (p_var(None, "Color", "B", vec![]), bl(false)),
                ],
            )),
        ),
    ]);
    for (n, want) in [(1, true), (3, true), (4, false)] {
        assert_eq!(
            run(&program, "small", vec![V::some(V::Int(n))]),
            Ok(V::Bool(want))
        );
    }
    assert_eq!(run(&program, "small", vec![V::none()]), Ok(V::Bool(false)));
    let color = USER_TYPE_START;
    for (tag, want) in [(0u8, true), (1, true), (2, false)] {
        assert_eq!(
            run(&program, "warm", vec![V::Var(color, tag, vec![])]),
            Ok(V::Bool(want))
        );
    }
}

#[test]
fn record_patterns_destructure_fields() {
    let pt = USER_TYPE_START;
    let program = compile_main(vec![
        point(),
        pub_func(
            "main",
            vec![("o", t_opt(ty("Point")))],
            Some(t_int()),
            tail(match_(
                id("o"),
                vec![
                    (
                        p_some(p_rec(
                            "Point",
                            vec![("x", p_int(0)), ("y", p_bind("y"))],
                            false,
                        )),
                        id("y"),
                    ),
                    (
                        p_some(p_rec("Point", vec![("x", p_bind("x"))], true)),
                        id("x"),
                    ),
                    (p_none(), int(-1)),
                ],
            )),
        ),
    ]);
    let p = |x, y| V::some(V::Rec(pt, vec![V::Int(x), V::Int(y)]));
    assert_eq!(run(&program, "main", vec![p(0, 7)]), Ok(V::Int(7)));
    assert_eq!(run(&program, "main", vec![p(3, 7)]), Ok(V::Int(3)));
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::Int(-1)));
}

// ----- loops -------------------------------------------------------------------------------

#[test]
fn inclusive_range_counts_both_ends_without_overflow() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("lo", t_int()), ("hi", t_int())],
        Some(t_int()),
        blk(
            vec![
                let_mut("n", int(0)),
                for_(
                    "i",
                    range_incl(id("lo"), id("hi")),
                    blk(vec![set("n", vec![], add(id("n"), int(1)))], None),
                ),
            ],
            Some(id("n")),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![V::Int(1), V::Int(5)]),
        Ok(V::Int(5))
    );
    assert_eq!(
        run(&program, "main", vec![V::Int(5), V::Int(5)]),
        Ok(V::Int(1))
    );
    assert_eq!(
        run(&program, "main", vec![V::Int(6), V::Int(5)]),
        Ok(V::Int(0))
    );
    assert_eq!(
        run(
            &program,
            "main",
            vec![V::Int(i64::MAX - 2), V::Int(i64::MAX)]
        ),
        Ok(V::Int(3))
    );
}

#[test]
fn inclusive_range_supports_break_and_continue() {
    // for i in 1..=10 { if i == 2 { continue }; if i == 4 { break }; s += i }  -> 1 + 3
    let program = compile_main(vec![pub_func(
        "main",
        vec![],
        Some(t_int()),
        blk(
            vec![
                let_mut("s", int(0)),
                for_(
                    "i",
                    range_incl(int(1), int(10)),
                    blk(
                        vec![
                            es(if_(eq(id("i"), int(2)), blk(vec![cont()], None), None)),
                            es(if_(eq(id("i"), int(4)), blk(vec![brk()], None), None)),
                            set("s", vec![], add(id("s"), id("i"))),
                        ],
                        None,
                    ),
                ),
            ],
            Some(id("s")),
        ),
    )]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(4)));
}

#[test]
fn indexed_list_iteration() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("xs", t_list(t_int()))],
        Some(t_int()),
        blk(
            vec![
                let_mut("s", int(0)),
                for2(
                    "i",
                    "x",
                    id("xs"),
                    blk(
                        vec![set("s", vec![], add(id("s"), mul(id("i"), id("x"))))],
                        None,
                    ),
                ),
            ],
            Some(id("s")),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![ints(&[5, 6, 7])]),
        Ok(V::Int(6 + 14))
    );
}

#[test]
fn host_calls_inside_lambdas_run_in_order() {
    let seen = RefCell::new(Vec::new());
    let program = compile_main(vec![
        extern_(false, "log", vec![("x", t_int())], Some(t_int())),
        list_main(
            t_list(t_int()),
            meth(
                id("xs"),
                "map",
                vec![lam(&["x"], call("log", vec![id("x")]))],
            ),
        ),
    ]);
    let mut host = |_: &str, args: Vec<V>| -> Result<V, String> {
        seen.borrow_mut().push(args[0].clone());
        Ok(args[0].clone())
    };
    assert_eq!(
        run_with(&program, "main", vec![ints(&[3, 1, 2])], &mut host),
        Ok(ints(&[3, 1, 2]))
    );
    assert_eq!(*seen.borrow(), vec![V::Int(3), V::Int(1), V::Int(2)]);
    assert_eq!(program.reachable_externs(0), vec![0]);
}
