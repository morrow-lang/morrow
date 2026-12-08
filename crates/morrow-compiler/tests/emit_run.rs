//! Emitted bytecode: canonical instruction streams, verifier invariants, and execution
//! through the reference interpreter in `common`.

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
use morrow_bytecode::Op;
use morrow_compiler::check::check_parsed_modules;
use morrow_compiler::emit::emit;
use morrow_core::{CompileLimits, SourceId, SourceSet, Span};
use morrow_syntax::{AssignOp, BinOp, ConstLit, Expr, ExprKind, Module};

fn int_main(body: morrow_syntax::Block) -> morrow_syntax::Item {
    pub_func("main", vec![], Some(ty("Int")), body)
}

fn run_main(items: Vec<morrow_syntax::Item>) -> Result<V, String> {
    let program = compile_main(items);
    run(&program, "main", vec![])
}

// ----- canonical lowering --------------------------------------------------------------------

#[test]
fn push_lowers_to_take_push_store() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![],
        None,
        blk(
            vec![
                let_mut_ty("xs", t_list(ty("Int")), list(vec![])),
                es(meth(id("xs"), "push", vec![int(7)])),
            ],
            None,
        ),
    )]);
    assert_eq!(
        ops_of(&program, "main"),
        vec![
            (Op::MakeList, 0),
            (Op::Store, 0),
            (Op::Take, 0),
            (Op::Const, 0),
            (Op::ListPush, 0),
            (Op::Store, 0),
            (Op::Unit, 0),
            (Op::Ret, 0),
        ]
    );
}

#[test]
fn nested_place_assignment_matches_spec_lowering() {
    // a.b[i] = v  =>  Take a; FieldTake b; <i>; <v>; ListSet; FieldSet b; Store a
    let program = compile_main(vec![
        record(false, "A", vec![("b", t_list(ty("Int")))]),
        pub_func(
            "main",
            vec![("i", ty("Int"))],
            None,
            blk(
                vec![
                    let_mut("a", rec("A", vec![("b", list(vec![int(1)]))])),
                    set("a", vec![sf("b"), si(id("i"))], int(9)),
                ],
                None,
            ),
        ),
    ]);
    let ops = ops_of(&program, "main");
    let tail: Vec<_> = ops[4..].to_vec();
    assert_eq!(
        tail,
        vec![
            (Op::Take, 1),
            (Op::FieldTake, 0),
            (Op::Load, 0),
            (Op::Const, 1),
            (Op::ListSet, 0),
            (Op::FieldSet, 0),
            (Op::Store, 1),
            (Op::Unit, 0),
            (Op::Ret, 0),
        ]
    );
}

#[test]
fn comparisons_use_le_lt_eq_with_not() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("a", ty("Int")), ("b", ty("Int"))],
        Some(ty("Bool")),
        tail(bin(
            BinOp::And,
            bin(BinOp::Gt, id("a"), id("b")),
            bin(
                BinOp::And,
                bin(BinOp::GtEq, id("a"), id("b")),
                bin(BinOp::NotEq, id("a"), id("b")),
            ),
        )),
    )]);
    let ops: Vec<Op> = ops_of(&program, "main")
        .into_iter()
        .map(|(op, _)| op)
        .collect();
    assert_eq!(
        ops,
        vec![
            Op::Load,
            Op::Load,
            Op::LeI,
            Op::Not,
            Op::Dup,
            Op::JumpIfFalse,
            Op::Pop,
            Op::Load,
            Op::Load,
            Op::LtI,
            Op::Not,
            Op::Dup,
            Op::JumpIfFalse,
            Op::Pop,
            Op::Load,
            Op::Load,
            Op::Eq,
            Op::Not,
            Op::Ret,
        ]
    );
}

#[test]
fn constants_and_strings_are_deduplicated() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("String")),
        blk(
            vec![
                let_("a", add(int(5), int(5))),
                let_("b", add(flt(0.5), flt(0.5))),
                let_("z", neg(flt(0.0))),
            ],
            Some(add(st("x"), st("x"))),
        ),
    )]);
    assert_eq!(program.consts.len(), 4);
    assert_eq!(program.strings, vec!["x".to_owned()]);
    assert_eq!(run(&program, "main", vec![]), Ok(V::s("xx")));
}

#[test]
fn debug_entries_map_to_line_and_column() {
    let text = "pub fn main() -> Int {\n    1 / 0\n}\n";
    let at = |start: u32, end: u32| Span::new(SourceId(0), start, end);
    let div = Expr {
        kind: ExprKind::Binary {
            op: BinOp::Div,
            left: Box::new(Expr {
                kind: ExprKind::Int(1),
                span: at(27, 28),
            }),
            right: Box::new(Expr {
                kind: ExprKind::Int(0),
                span: at(31, 32),
            }),
        },
        span: at(27, 32),
    };
    let module = Module {
        items: vec![int_main(blk(vec![], Some(div)))],
        span: at(0, 36),
    };
    let mut diags = Vec::new();
    let hir = check_parsed_modules(
        &[(SourceId(0), "main", &module)],
        "main",
        &CompileLimits::default(),
        &mut diags,
    )
    .unwrap();
    let mut sources = SourceSet::new();
    sources.add("main", text).unwrap();
    let program = emit(&hir, &sources);
    verify(&program);
    assert_eq!(program.debug_sources, vec!["main".to_owned()]);
    let div_pc = ops_of(&program, "main")
        .iter()
        .position(|(op, _)| *op == Op::DivI)
        .unwrap();
    let (src, line, col) = program
        .lookup_debug(0, u32::try_from(div_pc).unwrap())
        .unwrap();
    assert_eq!((src, line, col), (Some("main"), 2, 5));
    assert_eq!(
        run(&program, "main", vec![]),
        Err("DivisionByZero".to_owned())
    );
}

// ----- execution -----------------------------------------------------------------------------

#[test]
fn arithmetic_locals_and_compound_assignment() {
    let result = run_main(vec![int_main(blk(
        vec![
            let_("x", int(2)),
            let_mut("y", bin(BinOp::Mul, id("x"), int(3))),
            set_op("y", vec![], AssignOp::AddAssign, int(10)),
            set_op("y", vec![], AssignOp::RemAssign, int(7)),
            set_op("y", vec![], AssignOp::SubAssign, neg(int(4))),
        ],
        Some(id("y")),
    ))]);
    assert_eq!(result, Ok(V::Int(6)));
}

#[test]
fn integer_overflow_traps_and_min_literal_is_valid() {
    assert_eq!(
        run_main(vec![int_main(tail(add(int(i64::MAX), int(1))))]),
        Err("IntegerOverflow".to_owned())
    );
    assert_eq!(
        run_main(vec![int_main(tail(int(i64::MIN)))]),
        Ok(V::Int(i64::MIN))
    );
    assert_eq!(
        run_main(vec![int_main(tail(neg(int(i64::MIN))))]),
        Err("IntegerOverflow".to_owned())
    );
}

#[test]
fn short_circuit_skips_the_right_operand() {
    let boom = bin(BinOp::Eq, bin(BinOp::Div, int(1), int(0)), int(0));
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("Bool")),
        tail(bin(
            BinOp::Or,
            bin(BinOp::And, bl(false), boom.clone()),
            bin(BinOp::Or, bl(true), boom),
        )),
    )]);
    assert_eq!(result, Ok(V::Bool(true)));
}

#[test]
fn if_else_chains_and_string_comparison() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("s", ty("String"))],
        Some(ty("Int")),
        tail(if_(
            bin(BinOp::Lt, id("s"), st("m")),
            tail(int(1)),
            Some(if_(
                bin(BinOp::Eq, id("s"), st("m")),
                tail(int(2)),
                Some(int(3)),
            )),
        )),
    )]);
    assert_eq!(run(&program, "main", vec![V::s("apple")]), Ok(V::Int(1)));
    assert_eq!(run(&program, "main", vec![V::s("m")]), Ok(V::Int(2)));
    assert_eq!(run(&program, "main", vec![V::s("zebra")]), Ok(V::Int(3)));
}

#[test]
fn while_with_break_and_continue() {
    // sum of odd i in 0..10, stopping at 7: 1 + 3 + 5 = 9
    let result = run_main(vec![int_main(blk(
        vec![
            let_mut("i", int(0)),
            let_mut("sum", int(0)),
            while_(
                bl(true),
                blk(
                    vec![
                        set_op("i", vec![], AssignOp::AddAssign, int(1)),
                        es(if_(
                            bin(BinOp::GtEq, id("i"), int(7)),
                            blk(vec![brk()], None),
                            None,
                        )),
                        es(if_(
                            bin(BinOp::Eq, bin(BinOp::Rem, id("i"), int(2)), int(0)),
                            blk(vec![cont()], None),
                            None,
                        )),
                        set_op("sum", vec![], AssignOp::AddAssign, id("i")),
                    ],
                    None,
                ),
            ),
        ],
        Some(id("sum")),
    ))]);
    assert_eq!(result, Ok(V::Int(9)));
}

#[test]
fn for_range_list_and_map() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![
            ("xs", t_list(ty("Int"))),
            ("m", t_map(ty("String"), ty("Int"))),
        ],
        Some(ty("String")),
        blk(
            vec![
                let_mut("total", int(0)),
                for_(
                    "i",
                    range(int(0), int(5)),
                    blk(
                        vec![set_op("total", vec![], AssignOp::AddAssign, id("i"))],
                        None,
                    ),
                ),
                for_(
                    "x",
                    id("xs"),
                    blk(
                        vec![set_op("total", vec![], AssignOp::AddAssign, id("x"))],
                        None,
                    ),
                ),
                let_mut("out", st("")),
                for2(
                    "k",
                    "v",
                    id("m"),
                    blk(
                        vec![set_op(
                            "out",
                            vec![],
                            AssignOp::AddAssign,
                            fstr(vec![
                                expr_part(id("k")),
                                lit_part("="),
                                expr_part(id("v")),
                                lit_part(";"),
                            ]),
                        )],
                        None,
                    ),
                ),
            ],
            Some(fstr(vec![
                expr_part(id("out")),
                lit_part(" total="),
                expr_part(id("total")),
            ])),
        ),
    )]);
    let m = vmap(vec![(V::s("b"), V::Int(2)), (V::s("a"), V::Int(1))]);
    let result = run(
        &program,
        "main",
        vec![V::List(vec![V::Int(100), V::Int(200)]), m],
    );
    assert_eq!(result, Ok(V::s("a=1;b=2; total=310")));
}

#[test]
fn loop_snapshot_is_independent_of_mutation() {
    // pushing inside `for x in xs` must not extend the iteration
    let result = run_main(vec![int_main(blk(
        vec![
            let_mut("xs", list(vec![int(1), int(2), int(3)])),
            let_mut("n", int(0)),
            for_(
                "x",
                id("xs"),
                blk(
                    vec![
                        es(meth(id("xs"), "push", vec![id("x")])),
                        set_op("n", vec![], AssignOp::AddAssign, int(1)),
                    ],
                    None,
                ),
            ),
        ],
        Some(bin(BinOp::Add, id("n"), meth(id("xs"), "len", vec![]))),
    ))]);
    assert_eq!(result, Ok(V::Int(9)));
}

#[test]
fn break_inside_expression_operands_cleans_the_stack() {
    // let y = 1 + { if i == 3 { break }; i }
    let result = run_main(vec![int_main(blk(
        vec![
            let_mut("acc", int(0)),
            for_(
                "i",
                range(int(0), int(10)),
                blk(
                    vec![
                        let_(
                            "y",
                            add(
                                int(1),
                                bexpr(
                                    vec![es(if_(
                                        bin(BinOp::Eq, id("i"), int(3)),
                                        blk(vec![brk()], None),
                                        None,
                                    ))],
                                    Some(id("i")),
                                ),
                            ),
                        ),
                        set_op("acc", vec![], AssignOp::AddAssign, id("y")),
                    ],
                    None,
                ),
            ),
        ],
        Some(id("acc")),
    ))]);
    assert_eq!(result, Ok(V::Int(1 + 2 + 3)));
}

#[test]
fn records_fields_and_nested_assignment() {
    let result = run_main(vec![
        record(
            false,
            "Inner",
            vec![("x", ty("Int")), ("tags", t_list(ty("String")))],
        ),
        record(
            false,
            "Outer",
            vec![("inner", ty("Inner")), ("n", ty("Int"))],
        ),
        record(false, "Empty", vec![]),
        pub_func(
            "main",
            vec![],
            Some(ty("String")),
            blk(
                vec![
                    let_mut(
                        "o",
                        rec(
                            "Outer",
                            vec![
                                ("n", int(1)),
                                (
                                    "inner",
                                    rec(
                                        "Inner",
                                        vec![("tags", list(vec![st("a")])), ("x", int(2))],
                                    ),
                                ),
                            ],
                        ),
                    ),
                    set("o", vec![sf("inner"), sf("x")], int(40)),
                    set_op("o", vec![sf("inner"), sf("x")], AssignOp::AddAssign, int(2)),
                    set_op("o", vec![sf("n")], AssignOp::MulAssign, int(5)),
                    es(meth(
                        fld(fld(id("o"), "inner"), "tags"),
                        "push",
                        vec![st("b")],
                    )),
                    set_op(
                        "o",
                        vec![sf("inner"), sf("tags"), si(int(0))],
                        AssignOp::AddAssign,
                        st("!"),
                    ),
                    let_("e", call("Empty", vec![])),
                    let_("same", bin(BinOp::Eq, id("e"), call("Empty", vec![]))),
                ],
                Some(fstr(vec![
                    expr_part(fld(fld(id("o"), "inner"), "x")),
                    lit_part(" "),
                    expr_part(fld(id("o"), "n")),
                    lit_part(" "),
                    expr_part(meth(
                        fld(fld(id("o"), "inner"), "tags"),
                        "join",
                        vec![st(",")],
                    )),
                    lit_part(" "),
                    expr_part(id("same")),
                ])),
            ),
        ),
    ]);
    assert_eq!(result, Ok(V::s("42 5 a!,b true")));
}

#[test]
fn record_fields_evaluate_in_source_order() {
    let mods = [(
        "main",
        module(vec![
            extern_(false, "log", vec![("x", ty("Int"))], Some(ty("Int"))),
            record(
                false,
                "P",
                vec![("a", ty("Int")), ("b", ty("Int")), ("c", ty("Int"))],
            ),
            pub_func(
                "main",
                vec![],
                Some(ty("Int")),
                blk(
                    vec![let_(
                        "p",
                        rec(
                            "P",
                            vec![
                                ("c", call("log", vec![int(3)])),
                                ("a", int(10)),
                                ("b", call("log", vec![int(2)])),
                            ],
                        ),
                    )],
                    Some(add(
                        fld(id("p"), "a"),
                        add(fld(id("p"), "b"), fld(id("p"), "c")),
                    )),
                ),
            ),
        ]),
    )];
    let program = compile(&mods, "main");
    let order = RefCell::new(Vec::new());
    let mut host = |name: &str, args: Vec<V>| -> Result<V, String> {
        assert_eq!(name, "log");
        order.borrow_mut().push(args[0].clone());
        Ok(args[0].clone())
    };
    let result = run_with(&program, "main", vec![], &mut host);
    assert_eq!(result, Ok(V::Int(15)));
    assert_eq!(*order.borrow(), vec![V::Int(3), V::Int(2)]);
}

#[test]
fn enums_and_nested_match() {
    let program = compile_main(vec![
        enum_(
            false,
            "Shape",
            vec![
                ("Circle", vec![ty("Int")]),
                ("Rect", vec![ty("Int"), ty("Int")]),
                ("Empty", vec![]),
            ],
        ),
        func(
            "area",
            vec![("s", ty("Shape"))],
            Some(ty("Int")),
            tail(match_(
                id("s"),
                vec![
                    (
                        p_var(None, "Shape", "Circle", vec![p_bind("r")]),
                        bin(BinOp::Mul, id("r"), id("r")),
                    ),
                    (
                        p_var(None, "Shape", "Rect", vec![p_int(0), p_wild()]),
                        int(-1),
                    ),
                    (
                        p_var(None, "Shape", "Rect", vec![p_bind("w"), p_bind("h")]),
                        bin(BinOp::Mul, id("w"), id("h")),
                    ),
                    (p_var(None, "Shape", "Empty", vec![]), int(0)),
                ],
            )),
        ),
        func(
            "classify",
            vec![("r", t_res(t_opt(ty("Int")), ty("String")))],
            Some(ty("String")),
            tail(match_(
                id("r"),
                vec![
                    (p_ok(p_some(p_int(0))), st("zero")),
                    (
                        p_ok(p_some(p_bind("n"))),
                        meth(id("n"), "to_string", vec![]),
                    ),
                    (p_ok(p_none()), st("none")),
                    (p_err(p_str("boom")), st("exploded")),
                    (p_err(p_bind("e")), add(st("err:"), id("e"))),
                ],
            )),
        ),
        pub_func(
            "main",
            vec![],
            Some(ty("String")),
            tail(fstr(vec![
                expr_part(call(
                    "area",
                    vec![vcall(None, "Shape", "Circle", vec![int(3)])],
                )),
                lit_part(","),
                expr_part(call(
                    "area",
                    vec![vcall(None, "Shape", "Rect", vec![int(2), int(5)])],
                )),
                lit_part(","),
                expr_part(call(
                    "area",
                    vec![vcall(None, "Shape", "Rect", vec![int(0), int(5)])],
                )),
                lit_part(","),
                expr_part(call("area", vec![vpath(None, "Shape", "Empty")])),
                lit_part(","),
                expr_part(call("classify", vec![ok(some(int(0)))])),
                lit_part(","),
                expr_part(call("classify", vec![ok(some(int(7)))])),
                lit_part(","),
                expr_part(call("classify", vec![ok(none())])),
                lit_part(","),
                expr_part(call("classify", vec![err(st("boom"))])),
                lit_part(","),
                expr_part(call("classify", vec![err(st("x"))])),
            ])),
        ),
    ]);
    assert_eq!(
        run(&program, "main", vec![]),
        Ok(V::s("9,10,-1,0,zero,7,none,exploded,err:x"))
    );
}

#[test]
fn match_on_bool_and_computed_scrutinee() {
    let result = run_main(vec![int_main(tail(add(
        match_(
            bin(BinOp::Lt, int(1), int(2)),
            vec![(p_bool(false), int(0)), (p_bool(true), int(10))],
        ),
        match_(
            add(st("a"), st("b")),
            vec![(p_str("ab"), int(1)), (p_wild(), int(2))],
        ),
    )))]);
    assert_eq!(result, Ok(V::Int(11)));
}

#[test]
fn question_mark_propagates_option_and_result() {
    let program = compile_main(vec![
        func(
            "first_plus",
            vec![("xs", t_list(ty("Int")))],
            Some(t_opt(ty("Int"))),
            tail(some(add(
                int(100),
                try_(meth(id("xs"), "get", vec![int(0)])),
            ))),
        ),
        func(
            "parse",
            vec![("s", ty("String"))],
            Some(t_res(ty("Int"), ty("String"))),
            tail(match_(
                meth(id("s"), "parse_int", vec![]),
                vec![
                    (p_some(p_bind("n")), ok(id("n"))),
                    (p_none(), err(add(st("bad:"), id("s")))),
                ],
            )),
        ),
        func(
            "sum2",
            vec![("a", ty("String")), ("b", ty("String"))],
            Some(t_res(ty("Int"), ty("String"))),
            tail(ok(add(
                try_(call("parse", vec![id("a")])),
                try_(call("parse", vec![id("b")])),
            ))),
        ),
        pub_func(
            "opt",
            vec![("xs", t_list(ty("Int")))],
            Some(t_opt(ty("Int"))),
            tail(call("first_plus", vec![id("xs")])),
        ),
        pub_func(
            "res",
            vec![("a", ty("String")), ("b", ty("String"))],
            Some(t_res(ty("Int"), ty("String"))),
            tail(call("sum2", vec![id("a"), id("b")])),
        ),
    ]);
    assert_eq!(
        run(&program, "opt", vec![V::List(vec![V::Int(5)])]),
        Ok(V::some(V::Int(105)))
    );
    assert_eq!(run(&program, "opt", vec![V::List(vec![])]), Ok(V::none()));
    assert_eq!(
        run(&program, "res", vec![V::s("2"), V::s("40")]),
        Ok(V::ok(V::Int(42)))
    );
    assert_eq!(
        run(&program, "res", vec![V::s("2"), V::s("x")]),
        Ok(V::err(V::s("bad:x")))
    );
    assert_eq!(
        run(&program, "res", vec![V::s("y"), V::s("x")]),
        Ok(V::err(V::s("bad:y")))
    );
}

#[test]
fn early_return_from_nested_expression() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("o", t_opt(ty("Int")))],
        Some(ty("Int")),
        blk(
            vec![let_(
                "z",
                add(
                    int(1),
                    match_(
                        id("o"),
                        vec![
                            (p_some(p_bind("v")), id("v")),
                            (p_none(), bexpr(vec![ret(Some(int(-1)))], None)),
                        ],
                    ),
                ),
            )],
            Some(id("z")),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![V::some(V::Int(4))]),
        Ok(V::Int(5))
    );
    assert_eq!(run(&program, "main", vec![V::none()]), Ok(V::Int(-1)));
}

#[test]
fn collection_mutation_methods() {
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("String")),
        blk(
            vec![
                let_mut("xs", list(vec![int(1), int(2), int(3)])),
                let_("popped", meth(id("xs"), "pop", vec![])),
                es(meth(id("xs"), "set", vec![int(0), int(10)])),
                es(meth(id("xs"), "push", vec![int(4)])),
                set("xs", vec![si(int(1))], int(20)),
                let_mut_ty("m", t_map(ty("String"), ty("Int")), map(vec![])),
                es(meth(id("m"), "insert", vec![st("b"), int(2)])),
                es(meth(id("m"), "insert", vec![st("a"), int(1)])),
                set_op("m", vec![si(st("a"))], AssignOp::AddAssign, int(5)),
                set("m", vec![si(st("c"))], int(3)),
                let_("removed", meth(id("m"), "remove", vec![st("b")])),
                let_("missing", meth(id("m"), "remove", vec![st("zz")])),
            ],
            Some(fstr(vec![
                expr_part(meth(id("popped"), "unwrap_or", vec![int(0)])),
                lit_part(" "),
                expr_part(idx(id("xs"), int(0))),
                lit_part(","),
                expr_part(idx(id("xs"), int(1))),
                lit_part(","),
                expr_part(idx(id("xs"), int(2))),
                lit_part(" "),
                expr_part(meth(meth(id("m"), "keys", vec![]), "join", vec![st("")])),
                lit_part(" "),
                expr_part(idx(id("m"), st("a"))),
                lit_part(" "),
                expr_part(meth(id("removed"), "unwrap_or", vec![int(-1)])),
                lit_part(" "),
                expr_part(meth(id("missing"), "is_none", vec![])),
            ])),
        ),
    )]);
    assert_eq!(result, Ok(V::s("3 10,20,4 ac 6 2 true")));
}

#[test]
fn nested_index_paths_rebuild_every_level() {
    // grid[1][0] += 5; grid[0].push(9); people["bob"].age = 31
    let result = run_main(vec![
        record(false, "Person", vec![("age", ty("Int"))]),
        pub_func(
            "main",
            vec![],
            Some(ty("String")),
            blk(
                vec![
                    let_mut(
                        "grid",
                        list(vec![list(vec![int(1), int(2)]), list(vec![int(3), int(4)])]),
                    ),
                    set_op(
                        "grid",
                        vec![si(int(1)), si(int(0))],
                        AssignOp::AddAssign,
                        int(5),
                    ),
                    es(meth(idx(id("grid"), int(0)), "push", vec![int(9)])),
                    let_mut(
                        "people",
                        map(vec![(st("bob"), rec("Person", vec![("age", int(30))]))]),
                    ),
                    set("people", vec![si(st("bob")), sf("age")], int(31)),
                    let_("popped", meth(idx(id("grid"), int(1)), "pop", vec![])),
                ],
                Some(fstr(vec![
                    expr_part(idx(idx(id("grid"), int(1)), int(0))),
                    lit_part(" "),
                    expr_part(meth(idx(id("grid"), int(0)), "len", vec![])),
                    lit_part(" "),
                    expr_part(meth(idx(id("grid"), int(1)), "len", vec![])),
                    lit_part(" "),
                    expr_part(meth(id("popped"), "unwrap_or", vec![int(0)])),
                    lit_part(" "),
                    expr_part(fld(idx(id("people"), st("bob")), "age")),
                ])),
            ),
        ),
    ]);
    assert_eq!(result, Ok(V::s("8 3 1 4 31")));
}

#[test]
fn place_operands_that_read_the_root_are_evaluated_first() {
    // xs[xs.len() - 1] = xs[0] + 100 ; xs.push(xs.len())
    let program = compile_main(vec![pub_func(
        "main",
        vec![],
        Some(t_list(ty("Int"))),
        blk(
            vec![
                let_mut("xs", list(vec![int(1), int(2), int(3)])),
                set(
                    "xs",
                    vec![si(bin(BinOp::Sub, meth(id("xs"), "len", vec![]), int(1)))],
                    add(idx(id("xs"), int(0)), int(100)),
                ),
                es(meth(id("xs"), "push", vec![meth(id("xs"), "len", vec![])])),
            ],
            Some(id("xs")),
        ),
    )]);
    assert_eq!(
        run(&program, "main", vec![]),
        Ok(V::List(vec![V::Int(1), V::Int(2), V::Int(101), V::Int(3)]))
    );
}

#[test]
fn place_operand_with_break_keeps_the_root_intact() {
    // for i in 0..3 { xs[0] = if i == 1 { break } else { i + 10 } }
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(t_list(ty("Int"))),
        blk(
            vec![
                let_mut("xs", list(vec![int(0), int(0)])),
                for_(
                    "i",
                    range(int(0), int(3)),
                    blk(
                        vec![set(
                            "xs",
                            vec![si(int(0))],
                            if_(
                                bin(BinOp::Eq, id("i"), int(1)),
                                blk(vec![brk()], None),
                                Some(add(id("i"), int(10))),
                            ),
                        )],
                        None,
                    ),
                ),
            ],
            Some(id("xs")),
        ),
    )]);
    assert_eq!(result, Ok(V::List(vec![V::Int(10), V::Int(0)])));
}

#[test]
fn fstrings_and_string_concat() {
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("String")),
        blk(
            vec![let_("name", add(st("Mor"), st("row")))],
            Some(fstr(vec![
                lit_part("hi "),
                expr_part(id("name")),
                lit_part(", n="),
                expr_part(add(int(41), int(1))),
                lit_part(" f="),
                expr_part(flt(1.0)),
                lit_part(" b="),
                expr_part(bl(false)),
            ])),
        ),
    )]);
    assert_eq!(result, Ok(V::s("hi Morrow, n=42 f=1.0 b=false")));
    assert_eq!(
        run_main(vec![pub_func(
            "main",
            vec![],
            Some(ty("String")),
            tail(fstr(vec![]))
        )]),
        Ok(V::s(""))
    );
}

#[test]
fn index_traps() {
    assert_eq!(
        run_main(vec![int_main(tail(idx(list(vec![int(1)]), int(3))))]),
        Err("IndexOutOfBounds".to_owned())
    );
    assert_eq!(
        run_main(vec![int_main(tail(idx(
            map(vec![(st("a"), int(1))]),
            st("b")
        )))]),
        Err("KeyNotFound".to_owned())
    );
}

#[test]
fn builtins_execute() {
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("String")),
        blk(
            vec![
                let_("xs", list(vec![int(3), int(1), int(2)])),
                let_("m", map(vec![(st("k"), int(5))])),
            ],
            Some(fstr(vec![
                expr_part(meth(st("abc"), "starts_with", vec![st("ab")])),
                lit_part(" "),
                expr_part(meth(id("xs"), "contains", vec![int(2)])),
                lit_part(" "),
                expr_part(meth(
                    meth(id("m"), "get", vec![st("k")]),
                    "unwrap_or",
                    vec![int(0)],
                )),
                lit_part(" "),
                expr_part(meth(
                    meth(id("m"), "get", vec![st("z")]),
                    "unwrap_or",
                    vec![int(0)],
                )),
                lit_part(" "),
                expr_part(meth(int(-4), "abs", vec![])),
                lit_part(" "),
                expr_part(meth(meth(id("xs"), "get", vec![int(9)]), "is_some", vec![])),
                lit_part(" "),
                expr_part(meth(id("m"), "len", vec![])),
            ])),
        ),
    )]);
    assert_eq!(result, Ok(V::s("true true 5 0 4 false 1")));
}

#[test]
fn constants_inline_and_cross_module_items() {
    let mods = [
        (
            "main",
            module(vec![
                import("geo"),
                const_(false, "BASE", None, ConstLit::Int(1000)),
                extern_(false, "echo", vec![("x", ty("Int"))], Some(ty("Int"))),
                pub_func(
                    "main",
                    vec![],
                    Some(ty("Int")),
                    blk(
                        vec![
                            let_(
                                "p",
                                rec_in(Some("geo"), "Point", vec![("x", int(3)), ("y", int(4))]),
                            ),
                            let_ty(
                                "k",
                                ty_in("geo", "Kind"),
                                vcall(Some("geo"), "Kind", "Scaled", vec![int(2)]),
                            ),
                            let_(
                                "factor",
                                match_(
                                    id("k"),
                                    vec![
                                        (p_var(Some("geo"), "Kind", "Unit", vec![]), int(1)),
                                        (
                                            p_var(Some("geo"), "Kind", "Scaled", vec![p_bind("f")]),
                                            id("f"),
                                        ),
                                    ],
                                ),
                            ),
                        ],
                        Some(add(
                            id("BASE"),
                            add(
                                fld(id("geo"), "ORIGIN"),
                                call(
                                    "echo",
                                    vec![bin(
                                        BinOp::Mul,
                                        id("factor"),
                                        mcall("geo", "norm1", vec![id("p")]),
                                    )],
                                ),
                            ),
                        )),
                    ),
                ),
            ]),
        ),
        (
            "geo",
            module(vec![
                record(true, "Point", vec![("x", ty("Int")), ("y", ty("Int"))]),
                enum_(
                    true,
                    "Kind",
                    vec![("Unit", vec![]), ("Scaled", vec![ty("Int")])],
                ),
                const_(true, "ORIGIN", Some(ty("Int")), ConstLit::Int(-1)),
                pub_func(
                    "norm1",
                    vec![("p", ty("Point"))],
                    Some(ty("Int")),
                    tail(add(fld(id("p"), "x"), fld(id("p"), "y"))),
                ),
            ]),
        ),
    ];
    let program = compile(&mods, "main");
    let mut host = |name: &str, args: Vec<V>| -> Result<V, String> {
        assert_eq!(name, "echo");
        Ok(args[0].clone())
    };
    assert_eq!(
        run_with(&program, "main", vec![], &mut host),
        Ok(V::Int(1013))
    );
    assert!(program.find_export("norm1").is_none());
    assert!(program.find_export("geo.norm1").is_none());
}

#[test]
fn recursion_and_calls() {
    let program = compile_main(vec![pub_func(
        "fib",
        vec![("n", ty("Int"))],
        Some(ty("Int")),
        tail(if_(
            bin(BinOp::Lt, id("n"), int(2)),
            tail(id("n")),
            Some(add(
                call("fib", vec![bin(BinOp::Sub, id("n"), int(1))]),
                call("fib", vec![bin(BinOp::Sub, id("n"), int(2))]),
            )),
        )),
    )]);
    assert_eq!(run(&program, "fib", vec![V::Int(15)]), Ok(V::Int(610)));
}

#[test]
fn float_arithmetic_and_negation() {
    let result = run_main(vec![pub_func(
        "main",
        vec![],
        Some(ty("Float")),
        blk(
            vec![
                let_mut("x", flt(1.5)),
                set_op("x", vec![], AssignOp::MulAssign, flt(4.0)),
                set_op("x", vec![], AssignOp::SubAssign, neg(id("x"))),
            ],
            Some(bin(BinOp::Div, id("x"), flt(2.0))),
        ),
    )]);
    assert_eq!(result, Ok(V::Float(6.0)));
}

#[test]
fn hidden_slots_follow_declared_locals() {
    let program = compile_main(vec![pub_func(
        "main",
        vec![("xs", t_list(ty("Int")))],
        Some(ty("Int")),
        blk(
            vec![
                let_mut("s", int(0)),
                for_(
                    "x",
                    id("xs"),
                    blk(
                        vec![set_op("s", vec![], AssignOp::AddAssign, id("x"))],
                        None,
                    ),
                ),
            ],
            Some(id("s")),
        ),
    )]);
    let func = &program.funcs[0];
    // params/locals: xs, s, x = 3 slots; hidden: snapshot + hoisted len + index = 3
    assert_eq!(func.local_count, 6);
    assert_eq!(
        run(&program, "main", vec![V::List(vec![V::Int(4), V::Int(5)])]),
        Ok(V::Int(9))
    );
}
