//! Field-level value diffs, canonical Morrow literals, and regression tests generated from
//! recorded transcripts.

#![cfg(feature = "compiler")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines
)]

use std::sync::Arc;

use morrow::{
    ChangeKind, CompileLimits, CompileOptions, DiffLimits, FieldDef, GeneratedTest, HostError,
    HostValue, Limits, Linker, MapKey, MapKeyType, PathSegment, Program, RecordedOutcome,
    SourceSet, TestGenError, TestGenOptions, TestReport, Transcript, TrapKind, TypeDef, TypeRef,
    TypeTable, VariantDef, append_test_to_module, compile_with_debug_sidecar, compile_with_options,
    diff_args, diff_values, format_path, mr_literal, mr_value_literal, run_tests,
    test_from_transcript, upgrade_record_with_defaults,
};

const AGENT_TRIAGE: &str = include_str!("../../../examples/agent_triage.mr");
const MCP_TOOLS: &str = include_str!("../../../examples/mcp_tools.mr");

// -------------------------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------------------------

fn s(text: &str) -> HostValue {
    HostValue::String(text.to_owned())
}

fn rec(type_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Record {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn var(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: variant_name.to_owned(),
        fields,
    }
}

fn ok(v: HostValue) -> HostValue {
    var("Result", "Ok", vec![v])
}

fn some(v: HostValue) -> HostValue {
    var("Option", "Some", vec![v])
}

fn none() -> HostValue {
    var("Option", "None", vec![])
}

fn field(name: &str, ty: TypeRef) -> FieldDef {
    FieldDef {
        name: name.to_owned(),
        ty,
    }
}

fn record_table(name: &str, fields: Vec<FieldDef>) -> TypeTable {
    let mut table = TypeTable::new();
    table.push(TypeDef::Record {
        name: name.to_owned(),
        fields,
    });
    table
}

fn agent_sources(root_source: &str) -> SourceSet {
    let mut sources = SourceSet::new();
    sources.add("mcp_tools", MCP_TOOLS).unwrap();
    sources.add("agent_triage", root_source).unwrap();
    sources
}

fn compile_agent(root_source: &str, include_tests: bool) -> Arc<Program> {
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_options(&agent_sources(root_source), "agent_triage", &options)
        .unwrap_or_else(|err| panic!("{err}"))
}

fn compile_app(source: &str, include_tests: bool) -> Arc<Program> {
    let mut sources = SourceSet::new();
    sources.add("app", source).unwrap();
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    compile_with_options(&sources, "app", &options).unwrap_or_else(|err| panic!("{err}\n{source}"))
}

fn type_id(program: &Program, name: &str) -> morrow::TypeId {
    program.types.find_by_name(name).unwrap().0
}

fn post_reply_input(visibility: &str, close: bool) -> HostValue {
    rec(
        "mcp_tools.PostReplyInput",
        vec![
            s("T-1042"),
            s("Urgent ticket, needs a human. Your latest order O-981 is on its way."),
            var("mcp_tools.PostReplyInputVisibility", visibility, vec![]),
            HostValue::Bool(close),
        ],
    )
}

fn result_named<'r>(report: &'r TestReport, name: &str) -> &'r morrow::TestCaseResult {
    report
        .results
        .iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("no test named {name:?} in {report:?}"))
}

// -------------------------------------------------------------------------------------------
// Value diffs
// -------------------------------------------------------------------------------------------

#[test]
fn post_reply_visibility_change_is_one_variant_change() {
    let program = compile_agent(AGENT_TRIAGE, false);
    let types = &program.types;
    let diff = diff_values(
        &post_reply_input("Internal", false),
        types,
        &post_reply_input("Public", false),
        types,
        DiffLimits::default(),
    );
    assert!(!diff.truncated);
    assert_eq!(diff.changes.len(), 1, "{diff:?}");
    let change = &diff.changes[0];
    assert_eq!(change.kind, ChangeKind::VariantChanged);
    assert_eq!(change.path_string(), "visibility");
    assert_eq!(
        change.path,
        vec![PathSegment::Field {
            index: 2,
            name: Some("visibility".to_owned()),
        }]
    );
    assert_eq!(change.before_display, "PostReplyInputVisibility::Internal");
    assert_eq!(change.after_display, "PostReplyInputVisibility::Public");
    assert_eq!(
        change.before,
        Some(var(
            "mcp_tools.PostReplyInputVisibility",
            "Internal",
            vec![]
        ))
    );

    let json = diff.to_json();
    assert!(
        json.starts_with(
            "{\"truncated\":false,\"changes\":[{\"path\":\"visibility\",\"segments\":[{\"kind\":\"field\",\"index\":2,\"name\":\"visibility\"}],\"kind\":\"variant_changed\""
        ),
        "{json}"
    );
    assert!(json.contains("\"before_display\":\"PostReplyInputVisibility::Internal\""));

    // Identical values: no changes.
    let same = diff_values(
        &post_reply_input("Internal", true),
        types,
        &post_reply_input("Internal", true),
        types,
        DiffLimits::default(),
    );
    assert!(same.is_empty());
}

#[test]
fn records_match_fields_by_name_across_reordering_and_schema_changes() {
    let old_types = record_table(
        "Item",
        vec![
            field("sku", TypeRef::String),
            field("price", TypeRef::Int),
            field("legacy", TypeRef::Bool),
        ],
    );
    let new_types = record_table(
        "Item",
        vec![
            field("price", TypeRef::Int),
            field("note", TypeRef::String),
            field("sku", TypeRef::String),
        ],
    );
    let old = rec(
        "Item",
        vec![s("MUG"), HostValue::Int(10), HostValue::Bool(true)],
    );
    let new = rec("Item", vec![HostValue::Int(12), s("new"), s("MUG")]);
    let diff = diff_values(&old, &old_types, &new, &new_types, DiffLimits::default());
    let summary: Vec<(String, ChangeKind, String, String)> = diff
        .changes
        .iter()
        .map(|c| {
            (
                c.path_string(),
                c.kind,
                c.before_display.clone(),
                c.after_display.clone(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "price".into(),
                ChangeKind::Replaced,
                "10".into(),
                "12".into()
            ),
            (
                "note".into(),
                ChangeKind::Added,
                String::new(),
                "\"new\"".into()
            ),
            (
                "legacy".into(),
                ChangeKind::Removed,
                "true".into(),
                String::new()
            ),
        ]
    );
    // Removed fields carry their old index; matched and added ones the new index.
    assert_eq!(
        diff.changes[2].path,
        vec![PathSegment::Field {
            index: 2,
            name: Some("legacy".into()),
        }]
    );

    // Pure reordering with equal values is not a change.
    let reordered = rec("Item", vec![HostValue::Int(10), s("x"), s("MUG")]);
    let old_two = record_table(
        "Item",
        vec![field("sku", TypeRef::String), field("price", TypeRef::Int)],
    );
    let diff = diff_values(
        &rec("Item", vec![s("MUG"), HostValue::Int(10)]),
        &old_two,
        &reordered,
        &new_types,
        DiffLimits::default(),
    );
    assert_eq!(diff.changes.len(), 1);
    assert_eq!(diff.changes[0].path_string(), "note");
    assert_eq!(diff.changes[0].kind, ChangeKind::Added);
}

#[test]
fn records_without_metadata_fall_back_to_positions() {
    let empty = TypeTable::new();
    let diff = diff_values(
        &rec("Mystery", vec![HostValue::Int(1), HostValue::Int(2)]),
        &empty,
        &rec(
            "Mystery",
            vec![HostValue::Int(1), HostValue::Int(3), HostValue::Unit],
        ),
        &empty,
        DiffLimits::default(),
    );
    let paths: Vec<(String, ChangeKind)> = diff
        .changes
        .iter()
        .map(|c| (c.path_string(), c.kind))
        .collect();
    assert_eq!(
        paths,
        vec![
            ("#1".into(), ChangeKind::Replaced),
            ("#2".into(), ChangeKind::Added),
        ]
    );
    // Different nominal types are one type change.
    let diff = diff_values(
        &rec("A", vec![]),
        &empty,
        &rec("B", vec![]),
        &empty,
        DiffLimits::default(),
    );
    assert_eq!(diff.changes.len(), 1);
    assert_eq!(diff.changes[0].kind, ChangeKind::TypeChanged);
    assert_eq!(diff.changes[0].path_string(), "(root)");
}

#[test]
fn nested_lists_maps_and_enums_report_precise_paths() {
    let mut types = TypeTable::new();
    types.push(TypeDef::Record {
        name: "Line".into(),
        fields: vec![
            field("sku", TypeRef::String),
            field("price", TypeRef::Float),
        ],
    });
    let line_id = types.find_by_name("Line").unwrap().0;
    types.push(TypeDef::Enum {
        name: "Status".into(),
        variants: vec![
            VariantDef {
                name: "Open".into(),
                payload: vec![],
            },
            VariantDef {
                name: "Held".into(),
                payload: vec![TypeRef::String, TypeRef::Int],
            },
        ],
    });
    let status_id = types.find_by_name("Status").unwrap().0;
    types.push(TypeDef::Record {
        name: "Cart".into(),
        fields: vec![
            field("items", TypeRef::List(Box::new(TypeRef::Record(line_id)))),
            field(
                "meta",
                TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int)),
            ),
            field("status", TypeRef::Enum(status_id)),
            field("coupon", TypeRef::Option(Box::new(TypeRef::String))),
            field(
                "result",
                TypeRef::Result(Box::new(TypeRef::Int), Box::new(TypeRef::String)),
            ),
        ],
    });
    let line = |sku: &str, price: f64| rec("Line", vec![s(sku), HostValue::Float(price)]);
    let old = rec(
        "Cart",
        vec![
            HostValue::List(vec![line("A", 1.5), line("B", 2.0), line("C", 3.0)]),
            HostValue::Map(vec![
                (MapKey::String("a".into()), HostValue::Int(1)),
                (MapKey::String("k".into()), HostValue::Int(2)),
                (MapKey::String("z".into()), HostValue::Int(9)),
            ]),
            var("Status", "Held", vec![s("fraud"), HostValue::Int(1)]),
            some(s("SAVE10")),
            ok(HostValue::Int(1)),
        ],
    );
    let new = rec(
        "Cart",
        vec![
            HostValue::List(vec![line("A", 1.75), line("B", 2.0)]),
            HostValue::Map(vec![
                (MapKey::String("b".into()), HostValue::Int(5)),
                (MapKey::String("k".into()), HostValue::Int(3)),
                (MapKey::String("z".into()), HostValue::Int(9)),
            ]),
            var("Status", "Held", vec![s("fraud"), HostValue::Int(2)]),
            none(),
            var("Result", "Err", vec![s("nope")]),
        ],
    );
    let diff = diff_values(&old, &types, &new, &types, DiffLimits::default());
    let summary: Vec<(String, ChangeKind)> = diff
        .changes
        .iter()
        .map(|c| (c.path_string(), c.kind))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("items[0].price".into(), ChangeKind::Replaced),
            ("items[2]".into(), ChangeKind::Removed),
            ("meta[\"a\"]".into(), ChangeKind::Removed),
            ("meta[\"b\"]".into(), ChangeKind::Added),
            ("meta[\"k\"]".into(), ChangeKind::Replaced),
            ("status.1".into(), ChangeKind::Replaced),
            ("coupon".into(), ChangeKind::VariantChanged),
            ("result".into(), ChangeKind::VariantChanged),
        ]
    );
    assert_eq!(diff.changes[0].before_display, "1.5");
    assert_eq!(diff.changes[0].after_display, "1.75");
    assert_eq!(
        diff.changes[2].path[1],
        PathSegment::MapKey(MapKey::String("a".into()))
    );
    assert_eq!(diff.changes[6].before_display, "Some(\"SAVE10\")");
    assert_eq!(diff.changes[6].after_display, "None");
    assert_eq!(
        diff.changes[1].before_display,
        "Line(sku: \"C\", price: 3.0)"
    );

    // Float equality is bitwise on canonical floats.
    let a = diff_values(
        &HostValue::Float(0.1 + 0.2),
        &types,
        &HostValue::Float(0.3),
        &types,
        DiffLimits::default(),
    );
    assert_eq!(a.changes.len(), 1);
    assert_eq!(a.changes[0].before_display, "0.30000000000000004");
    // Different scalar kinds are a type change.
    let b = diff_values(
        &HostValue::Int(1),
        &types,
        &s("1"),
        &types,
        DiffLimits::default(),
    );
    assert_eq!(b.changes[0].kind, ChangeKind::TypeChanged);
    // Different enum types are a type change, not a variant change.
    let c = diff_values(
        &var("Status", "Open", vec![]),
        &types,
        &var("Other", "Open", vec![]),
        &types,
        DiffLimits::default(),
    );
    assert_eq!(c.changes[0].kind, ChangeKind::TypeChanged);
}

#[test]
fn limits_truncate_large_diffs() {
    let types = TypeTable::new();
    let old = HostValue::List((0..100).map(HostValue::Int).collect());
    let new = HostValue::List((0..100).map(|n| HostValue::Int(n + 1)).collect());

    let capped = diff_values(
        &old,
        &types,
        &new,
        &types,
        DiffLimits {
            max_changes: 3,
            ..DiffLimits::default()
        },
    );
    assert!(capped.truncated);
    assert_eq!(capped.changes.len(), 3);
    assert_eq!(capped.changes[2].path_string(), "[2]");

    let few_nodes = diff_values(
        &old,
        &types,
        &new,
        &types,
        DiffLimits {
            max_nodes: 10,
            ..DiffLimits::default()
        },
    );
    assert!(few_nodes.truncated);
    assert_eq!(few_nodes.changes.len(), 9);

    // Past max_depth a changed subtree collapses into one replacement.
    let deep = |leaf: i64| {
        HostValue::List(vec![HostValue::List(vec![HostValue::List(vec![
            HostValue::Int(leaf),
        ])])])
    };
    let shallow = diff_values(
        &deep(1),
        &types,
        &deep(2),
        &types,
        DiffLimits {
            max_depth: 1,
            ..DiffLimits::default()
        },
    );
    assert!(shallow.truncated);
    assert_eq!(shallow.changes.len(), 1);
    assert_eq!(shallow.changes[0].path_string(), "[0]");
    assert_eq!(shallow.changes[0].kind, ChangeKind::Replaced);

    let full = diff_values(&deep(1), &types, &deep(2), &types, DiffLimits::default());
    assert!(!full.truncated);
    assert_eq!(full.changes[0].path_string(), "[0][0][0]");
}

#[test]
fn argument_lists_diff_under_argument_segments() {
    let program = compile_agent(AGENT_TRIAGE, false);
    let diff = diff_args(
        &[post_reply_input("Internal", false)],
        &program.types,
        &[post_reply_input("Public", true), HostValue::Unit],
        &program.types,
        DiffLimits::default(),
    );
    let paths: Vec<String> = diff
        .changes
        .iter()
        .map(morrow::ValueChange::path_string)
        .collect();
    assert_eq!(paths, vec!["arg0.visibility", "arg0.close_ticket", "arg1"]);
    assert_eq!(diff.changes[2].kind, ChangeKind::Added);
    assert_eq!(
        format_path(&[
            PathSegment::Field {
                index: 0,
                name: Some("meta".into()),
            },
            PathSegment::MapKey(MapKey::String("k\"".into())),
            PathSegment::MapKey(MapKey::Int(-3)),
        ]),
        "meta[\"k\\\"\"][-3]"
    );
}

#[test]
fn upgrade_fills_new_defaulted_fields() {
    let (program, _, sidecar) = compile_with_debug_sidecar(
        &agent_sources(AGENT_TRIAGE),
        "agent_triage",
        &CompileOptions::default(),
    )
    .unwrap();
    let new_ty = TypeRef::Record(type_id(&program, "mcp_tools.PostReplyInput"));

    // Recorded before `visibility` and `close_ticket` existed, with fields in another order.
    let old_types = record_table(
        "mcp_tools.PostReplyInput",
        vec![
            field("body", TypeRef::String),
            field("ticket_id", TypeRef::String),
        ],
    );
    let old = rec("mcp_tools.PostReplyInput", vec![s("hello"), s("T-1")]);
    let upgraded = upgrade_record_with_defaults(
        &old,
        Some(&old_types),
        &new_ty,
        &program.types,
        &sidecar.defaults,
    )
    .expect("upgrade");
    let HostValue::Record { type_name, fields } = &upgraded else {
        panic!("{upgraded:?}");
    };
    assert_eq!(type_name, "mcp_tools.PostReplyInput");
    assert_eq!(fields[0], s("T-1"));
    assert_eq!(fields[1], s("hello"));
    let HostValue::Variant { variant_name, .. } = &fields[2] else {
        panic!("{fields:?}");
    };
    assert_eq!(variant_name, "Public");
    assert_eq!(fields[3], HostValue::Bool(false));

    // The upgraded value compares cleanly against a current recording.
    let current = rec(
        "mcp_tools.PostReplyInput",
        vec![
            s("T-1"),
            s("hello"),
            var("mcp_tools.PostReplyInputVisibility", "Internal", vec![]),
            HostValue::Bool(false),
        ],
    );
    let diff = diff_values(
        &upgraded,
        &program.types,
        &current,
        &program.types,
        DiffLimits::default(),
    );
    assert_eq!(diff.changes.len(), 1);
    assert_eq!(diff.changes[0].path_string(), "visibility");

    // Without old metadata, old fields map onto the leading new fields.
    let positional = upgrade_record_with_defaults(
        &rec("mcp_tools.PostReplyInput", vec![s("T-1"), s("hello")]),
        None,
        &new_ty,
        &program.types,
        &sidecar.defaults,
    )
    .unwrap();
    assert_eq!(positional, upgraded);

    // A missing field without a default cannot be filled.
    assert_eq!(
        upgrade_record_with_defaults(
            &rec("mcp_tools.PostReplyInput", vec![s("T-1")]),
            None,
            &new_ty,
            &program.types,
            &sidecar.defaults,
        ),
        None
    );
    // Kind mismatches fail.
    assert_eq!(
        upgrade_record_with_defaults(
            &HostValue::Int(1),
            None,
            &new_ty,
            &program.types,
            &sidecar.defaults
        ),
        None
    );
}

// -------------------------------------------------------------------------------------------
// Literals
// -------------------------------------------------------------------------------------------

#[test]
fn scalar_literals_are_canonical_morrow() {
    let types = TypeTable::new();
    let lit = |v: &HostValue, t: &TypeRef| mr_literal(v, t, &types, None).unwrap();
    assert_eq!(
        lit(&HostValue::Int(i64::MIN), &TypeRef::Int),
        "(-9223372036854775807 - 1)"
    );
    assert_eq!(lit(&HostValue::Int(-5), &TypeRef::Int), "-5");
    assert_eq!(lit(&HostValue::Float(1.0), &TypeRef::Float), "1.0");
    assert_eq!(lit(&HostValue::Float(-0.25), &TypeRef::Float), "-0.25");
    assert_eq!(lit(&HostValue::Unit, &TypeRef::Unit), "()");
    let text = lit(&s("a\u{1f}b\"c\\d\ne\tf\r\0\u{7f}é"), &TypeRef::String);
    assert_eq!(text, "\"a\\u{1f}b\\\"c\\\\d\\ne\\tf\\r\\0\\u{7f}é\"");
    assert!(!text.contains("\\u001f"));
    let ints_ty = TypeRef::List(Box::new(TypeRef::Int));
    assert_eq!(lit(&HostValue::List(vec![]), &ints_ty), "[]");
    let map = TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::String));
    assert_eq!(lit(&HostValue::Map(vec![]), &map), "[:]");
    assert_eq!(
        lit(
            &HostValue::Map(vec![(MapKey::Int(i64::MIN), s("min"))]),
            &map
        ),
        "[(-9223372036854775807 - 1): \"min\"]"
    );

    // Strict printing rejects values that do not fit their type.
    assert!(matches!(
        mr_literal(&HostValue::Int(1), &TypeRef::String, &types, None),
        Err(TestGenError::UnsupportedType(_))
    ));
    assert!(matches!(
        mr_literal(
            &none(),
            &TypeRef::Result(Box::new(TypeRef::Int), Box::new(TypeRef::Int)),
            &types,
            None
        ),
        Err(TestGenError::UnsupportedType(_))
    ));
    assert!(matches!(
        mr_value_literal(&rec("Unknown", vec![HostValue::Int(1)]), &types),
        Err(TestGenError::UnsupportedType(_))
    ));
}

#[test]
fn qualified_records_and_variants_spell_every_field() {
    let program = compile_agent(AGENT_TRIAGE, false);
    let ty = TypeRef::Record(type_id(&program, "mcp_tools.PostReplyInput"));
    let text = mr_literal(
        &post_reply_input("Public", false),
        &ty,
        &program.types,
        None,
    )
    .unwrap();
    // The default-valued fields are still spelled out explicitly.
    assert_eq!(
        text,
        "mcp_tools.PostReplyInput(ticket_id: \"T-1042\", body: \"Urgent ticket, needs a human. Your latest order O-981 is on its way.\", visibility: mcp_tools.PostReplyInputVisibility::Public, close_ticket: false)"
    );
    assert_eq!(
        mr_value_literal(&post_reply_input("Public", false), &program.types).unwrap(),
        text
    );
}

/// Print a value as a literal, compile it as the body of an export, run it, and compare.
#[test]
fn literals_round_trip_through_the_compiler() {
    let decls = "\
pub record Inner {
    s: String,
    n: Int = 7,
}

pub enum Shape {
    Dot,
    Circle(Float),
    Pair(Inner, List<Int>),
}

pub record Outer {
    inner: Inner,
    shapes: List<Shape>,
    meta: Map<String, Int>,
    ids: Map<Int, String>,
    maybe: Option<Shape>,
    nothing: Option<Shape>,
    res: Result<Int, String>,
    bad: Result<Int, String>,
    empty: List<String>,
    nomap: Map<String, Bool>,
    unit: Unit,
    flag: Bool,
    floats: List<Float>,
    nested: List<List<Map<String, Inner>>>,
}
";
    let probe = compile_app(
        &format!("{decls}\npub fn id(x: Outer) -> Outer {{ x }}\n"),
        false,
    );
    let outer_ty = TypeRef::Record(type_id(&probe, "Outer"));
    let inner = |text: &str, n: i64| rec("Inner", vec![s(text), HostValue::Int(n)]);
    let value = rec(
        "Outer",
        vec![
            inner("q\"uote \\ back\nnew\u{1f}ctl\u{0}nul é ✓", i64::MIN),
            HostValue::List(vec![
                var("Shape", "Dot", vec![]),
                var("Shape", "Circle", vec![HostValue::Float(-2.5)]),
                var(
                    "Shape",
                    "Pair",
                    vec![
                        inner("", i64::MAX),
                        HostValue::List(vec![HostValue::Int(-1), HostValue::Int(0)]),
                    ],
                ),
            ]),
            HostValue::Map(vec![
                (MapKey::String(String::new()), HostValue::Int(1)),
                (MapKey::String("k\t".into()), HostValue::Int(-2)),
            ]),
            HostValue::Map(vec![
                (MapKey::Int(i64::MIN), s("min")),
                (MapKey::Int(3), s("three")),
            ]),
            some(var("Shape", "Dot", vec![])),
            none(),
            ok(HostValue::Int(0)),
            var("Result", "Err", vec![s("boom")]),
            HostValue::List(vec![]),
            HostValue::Map(vec![]),
            HostValue::Unit,
            HostValue::Bool(true),
            HostValue::List(vec![
                HostValue::Float(0.1),
                HostValue::Float(1.0),
                HostValue::Float(1e300),
                HostValue::Float(5e-324),
                HostValue::Float(-123_456.789),
            ]),
            HostValue::List(vec![
                HostValue::List(vec![]),
                HostValue::List(vec![HostValue::Map(vec![(
                    MapKey::String("x".into()),
                    inner("deep", 1),
                )])]),
            ]),
        ],
    );
    let text = mr_literal(&value, &outer_ty, &probe.types, None).unwrap();
    assert!(
        text.contains("Inner(s: \"\", n: 9223372036854775807)"),
        "{text}"
    );
    assert!(text.contains("\\u{1f}"), "{text}");

    let program = compile_app(
        &format!("{decls}\npub fn get() -> Outer {{ {text} }}\n"),
        false,
    );
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let outcome = instance
        .call(
            &mut morrow::Vm::new(),
            &mut (),
            "get",
            &[],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(outcome.value, value);
}

// -------------------------------------------------------------------------------------------
// Test generation
// -------------------------------------------------------------------------------------------

fn ticket_reply() -> HostValue {
    ok(rec(
        "mcp_tools.ReadTicketOutput",
        vec![
            s("T-1042"),
            s("Where is my order?"),
            s("I ordered a week ago."),
            var("mcp_tools.TicketStatus", "Open", vec![]),
            var("mcp_tools.ReadTicketOutputPriority", "Urgent", vec![]),
            s("C-7"),
            none(),
            HostValue::List(vec![s("vip")]),
        ],
    ))
}

fn orders_reply() -> HostValue {
    ok(rec(
        "mcp_tools.ListOrdersOutput",
        vec![
            HostValue::List(vec![rec(
                "mcp_tools.Order",
                vec![
                    s("O-981"),
                    var("mcp_tools.OrderStatus", "Shipped", vec![]),
                    HostValue::Float(24.5),
                    s("EUR"),
                    HostValue::List(vec![rec(
                        "mcp_tools.LineItem",
                        vec![s("MUG-01"), HostValue::Int(2)],
                    )]),
                ],
            )]),
            none(),
        ],
    ))
}

fn posted_reply() -> HostValue {
    ok(rec(
        "mcp_tools.PostReplyOutput",
        vec![
            s("R-1"),
            var("mcp_tools.PostReplyOutputTicketStatus", "Pending", vec![]),
        ],
    ))
}

/// Record `triage("T-1042")` of the real agent against a fake help desk with an urgent ticket.
fn record_urgent_triage(program: &Arc<Program>) -> Transcript {
    let mut linker = Linker::<()>::new();
    linker
        .bind("mcp_tools.read_ticket", |_, (), _| Ok(ticket_reply()))
        .unwrap()
        .bind("mcp_tools.list_orders", |_, (), _| Ok(orders_reply()))
        .unwrap()
        .bind("mcp_tools.post_reply", |_, (), _| Ok(posted_reply()))
        .unwrap()
        .bind("mcp_tools.delete_database", |_, (), _| {
            Err(HostError::new("never"))
        })
        .unwrap();
    let instance = linker.instantiate(program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "triage",
            &[s("T-1042")],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, ok(s("T-1042: posted R-1")));
    transcript
}

fn generate_triage_test() -> (Transcript, GeneratedTest) {
    let program = compile_agent(AGENT_TRIAGE, false);
    let transcript = record_urgent_triage(&program);
    let options = TestGenOptions {
        test_name: "regression: urgent ticket T-1042".into(),
        ..TestGenOptions::default()
    };
    let generated = test_from_transcript(&program, &transcript, &options).unwrap();
    (transcript, generated)
}

#[test]
fn generated_test_passes_on_the_recorded_program_and_catches_the_regression() {
    let (transcript, generated) = generate_triage_test();
    assert_eq!(transcript.calls.len(), 3);
    assert!(!generated.uses_call_ordinals);
    assert!(generated.warnings.is_empty(), "{:?}", generated.warnings);
    let src = &generated.source;
    assert!(
        src.starts_with("test \"regression: urgent ticket T-1042\" {\n"),
        "{src}"
    );
    assert!(
        src.contains(
            "    mock mcp_tools.read_ticket = |a0| {\n        assert_eq(a0, \"T-1042\")\n"
        ),
        "{src}"
    );
    assert!(
        src.contains(
            "visibility: mcp_tools.PostReplyInputVisibility::Internal, close_ticket: false"
        ),
        "{src}"
    );
    assert!(
        src.contains("    assert_eq(triage(\"T-1042\"), Ok(\"T-1042: posted R-1\"))\n}\n"),
        "{src}"
    );
    assert!(!src.contains("__call_idx"));

    // Appended to the original module, it compiles and passes with the existing tests.
    let with_test = append_test_to_module(AGENT_TRIAGE, &generated);
    assert!(with_test.ends_with("}\n"));
    let program = compile_agent(&with_test, true);
    let report = run_tests(&program, Limits::default());
    assert!(report.all_passed(), "{report:?}");
    assert!(result_named(&report, &generated.test_name).passed);

    // Dropping `visibility: Internal` (line 59) makes the urgent note public; the test fails.
    let lines: Vec<&str> = AGENT_TRIAGE.lines().collect();
    assert_eq!(
        lines[58].trim(),
        "visibility: mcp_tools.PostReplyInputVisibility::Internal,"
    );
    let kept: Vec<&str> = lines
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 58)
        .map(|(_, l)| *l)
        .collect();
    let regressed = append_test_to_module(&kept.join("\n"), &generated);
    let program = compile_agent(&regressed, true);
    let report = run_tests(&program, Limits::default());
    let result = result_named(&report, &generated.test_name);
    assert!(!result.passed, "{report:?}");
    let trap = result.trap.as_ref().unwrap();
    assert_eq!(trap.kind, TrapKind::AssertionFailed, "{trap:?}");
}

#[test]
fn generation_rejects_runs_it_cannot_reproduce_faithfully() {
    let program = compile_agent(AGENT_TRIAGE, false);
    let transcript = record_urgent_triage(&program);
    let options = TestGenOptions::default();

    let mut trapped = transcript.clone();
    trapped.outcome = RecordedOutcome::Trap {
        kind: TrapKind::OutOfFuel,
        message: "fuel exhausted".into(),
    };
    assert!(matches!(
        test_from_transcript(&program, &trapped, &options),
        Err(TestGenError::TrapOutcome { .. })
    ));

    let mut host_error = transcript.clone();
    host_error.calls[1].reply = Err("connection reset".into());
    let err = test_from_transcript(&program, &host_error, &options).unwrap_err();
    assert_eq!(
        err,
        TestGenError::UnsupportedHostErrorTrap {
            call_index: 1,
            extern_name: "mcp_tools.list_orders".into(),
            message: "connection reset".into(),
        }
    );
    assert!(err.to_string().contains("connection reset"));

    let capped = TestGenOptions {
        max_calls: 2,
        ..TestGenOptions::default()
    };
    assert_eq!(
        test_from_transcript(&program, &transcript, &capped).unwrap_err(),
        TestGenError::TooManyCalls { count: 3, max: 2 }
    );

    let mut renamed = transcript;
    renamed.export = "missing".into();
    assert_eq!(
        test_from_transcript(&program, &renamed, &options).unwrap_err(),
        TestGenError::ExportNotFound("missing".into())
    );
}

const SHOP: &str = "\
extern fn price(sku: String) -> Int
extern fn audit(msg: String)

pub fn total(a: String, b: String) -> Int {
    audit(\"start\")
    let x = price(a)
    let y = price(b)
    audit(\"start\")
    x + y
}
";

fn record_shop(program: &Arc<Program>) -> Transcript {
    let mut linker = Linker::<()>::new();
    linker
        .bind("price", |_, (), args| match &args[0] {
            HostValue::String(sku) if sku == "apple" => Ok(HostValue::Int(3)),
            _ => Ok(HostValue::Int(4)),
        })
        .unwrap()
        .bind("audit", |_, (), _| Ok(HostValue::Unit))
        .unwrap();
    let instance = linker.instantiate(program).unwrap();
    let (result, transcript) = instance
        .record(
            &mut morrow::Vm::new(),
            &mut (),
            "total",
            &[s("apple"), s("pear")],
            Limits::default(),
        )
        .unwrap();
    assert_eq!(result.unwrap().value, HostValue::Int(7));
    transcript
}

#[test]
fn repeated_differing_calls_use_call_ordinals() {
    let program = compile_app(SHOP, false);
    let transcript = record_shop(&program);
    let generated =
        test_from_transcript(&program, &transcript, &TestGenOptions::default()).unwrap();
    assert!(generated.uses_call_ordinals);
    assert_eq!(generated.test_name, "total replays a recorded run");
    let expected = "\
test \"total replays a recorded run\" {
    mock audit = |a0| {
        assert_eq(a0, \"start\")
        ()
    }
    mock price = |a0, __call_idx: Int| match __call_idx {
        0 => {
            assert_eq(a0, \"apple\")
            3
        }
        1 => {
            assert_eq(a0, \"pear\")
            4
        }
        _ => {
            assert(__call_idx < 2)
            4
        }
    }
    assert_eq(total(\"apple\", \"pear\"), 7)
}
";
    assert_eq!(generated.source, expected);
    assert!(
        generated.warnings.iter().any(|w| w.contains("__call_idx")),
        "{:?}",
        generated.warnings
    );

    // End to end with the runner's per-extern call ordinals: passes as recorded, and fails
    // once the second lookup asks for a different product.
    let program = compile_app(&append_test_to_module(SHOP, &generated), true);
    let report = run_tests(&program, Limits::default());
    assert!(report.all_passed(), "{report:?}");
    let changed = SHOP.replace("let y = price(b)", "let y = price(a)");
    let program = compile_app(&append_test_to_module(&changed, &generated), true);
    let report = run_tests(&program, Limits::default());
    let result = result_named(&report, &generated.test_name);
    assert!(!result.passed, "{report:?}");
    assert_eq!(
        result.trap.as_ref().unwrap().kind,
        TrapKind::AssertionFailed
    );

    // Without argument assertions the mocks only replay replies.
    let bare = test_from_transcript(
        &program,
        &transcript,
        &TestGenOptions {
            include_call_assertions: false,
            ..TestGenOptions::default()
        },
    )
    .unwrap();
    assert!(
        bare.source.contains("    mock audit = |a0| ()\n"),
        "{}",
        bare.source
    );
    assert!(!bare.source.contains("assert_eq(a0"));
}

#[test]
fn appended_tests_are_separated_by_one_blank_line() {
    let generated = GeneratedTest {
        test_name: "t".into(),
        source: "test \"t\" {\n}\n".into(),
        uses_call_ordinals: false,
        warnings: vec![],
    };
    assert_eq!(
        append_test_to_module("pub fn f() {}\n\n\n", &generated),
        "pub fn f() {}\n\ntest \"t\" {\n}\n"
    );
    assert_eq!(append_test_to_module("", &generated), "test \"t\" {\n}\n");
}
