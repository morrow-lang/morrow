//! Debug sidecars: named local slots with lexical scopes, record construction and default
//! provenance, and branch sites, all outside the `MRBC` image.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]

use morrow_bytecode::{DebugSidecar, LocalSymbol, Op, Program, decode_inst, encode};
use morrow_compiler::{
    BranchKind, CompileOptions, compile_sources_with_options, compile_with_debug_sidecar,
};
use morrow_core::sha256::sha256_hex;
use morrow_core::{HostValue, SourceSet, TypeDef};

const SOURCE: &str = "\
fn helper(n: Int) -> Int {
    let doubled = n * 2
    doubled + 1
}

fn unused(z: Int) -> Int {
    z
}

pub fn main(a: Int) -> Int {
    let b = a + 1
    if b > 3 {
        let inner = b * 10
        inner
    } else {
        let total = [1, 2, 3].fold(0, |acc, x| acc + x)
        helper(b) + total
    }
}
";

fn sources() -> SourceSet {
    let mut set = SourceSet::new();
    set.add("main", SOURCE).unwrap();
    set
}

fn offset(needle: &str) -> u32 {
    u32::try_from(SOURCE.find(needle).unwrap()).unwrap()
}

fn local<'a>(
    sidecar: &'a DebugSidecar,
    func: &str,
    name: &str,
    program_funcs: &[String],
) -> &'a LocalSymbol {
    let idx = program_funcs.iter().position(|f| f == func).unwrap();
    sidecar.funcs[idx]
        .iter()
        .find(|l| l.name == name)
        .unwrap_or_else(|| panic!("no local `{name}` in `{func}`: {:?}", sidecar.funcs[idx]))
}

#[test]
fn sidecar_leaves_the_program_and_its_digest_unchanged() {
    let set = sources();
    let options = CompileOptions::default();
    let plain = compile_sources_with_options(&set, "main", &options).unwrap();
    let (program, sidecar) = compile_with_debug_sidecar(&set, "main", &options).unwrap();
    let plain_bytes = encode(&plain);
    assert_eq!(
        plain_bytes,
        encode(&program),
        "MRBC image must be identical"
    );
    assert_eq!(sidecar.program_sha256, sha256_hex(&plain_bytes));
    assert_eq!(sidecar.funcs.len(), program.funcs.len());
}

#[test]
fn sidecar_names_params_and_lets_with_lexical_scopes() {
    let (program, sidecar) =
        compile_with_debug_sidecar(&sources(), "main", &CompileOptions::default()).unwrap();
    let names: Vec<String> = program.funcs.iter().map(|f| f.name.clone()).collect();
    assert!(
        !names.iter().any(|n| n == "unused"),
        "pruned functions get no table"
    );

    let a = local(&sidecar, "main", "a", &names);
    let b = local(&sidecar, "main", "b", &names);
    let inner = local(&sidecar, "main", "inner", &names);
    let total = local(&sidecar, "main", "total", &names);
    let acc = local(&sidecar, "main", "acc", &names);
    assert_eq!(a.slot, 0, "parameters take the first slots");
    assert!(a.in_scope(offset("let b")) && a.in_scope(offset("helper(b) +")));
    assert!(
        !b.in_scope(offset("a + 1")),
        "a let is out of scope in its own initializer"
    );
    assert!(b.in_scope(offset("if b > 3")));
    assert!(inner.in_scope(offset("inner\n")));
    assert!(
        !inner.in_scope(offset("else")),
        "block-scoped binding ends with its block"
    );
    assert!(!inner.in_scope(offset("let total")));
    assert!(total.in_scope(offset("helper(b) +")));
    assert!(
        acc.in_scope(offset("acc + x")),
        "lambda parameters are named too"
    );
    let slots: Vec<u16> = [a, b, inner, total].iter().map(|l| l.slot).collect();
    let mut unique = slots.clone();
    unique.dedup();
    assert_eq!(slots, unique, "every binding has its own slot");

    let helper_idx = u32::try_from(names.iter().position(|n| n == "helper").unwrap()).unwrap();
    assert_eq!(sidecar.name_at(helper_idx, 0, None), Some("n"));
    assert_eq!(
        sidecar.name_at(helper_idx, 1, Some(offset("doubled + 1"))),
        Some("doubled")
    );
    assert_eq!(sidecar.name_at(helper_idx, 1, Some(offset("n * 2"))), None);
}

const PROVENANCE: &str = r#"
pub enum Visibility {
    Public,
    Private,
}

pub record PostReplyInput {
    body: String,
    visibility: Visibility = Visibility::Public,
    tags: List<String> = [],
    priority: Int = -2,
    note: Option<String> = Some("n"),
}

fn label(v: Visibility) -> String {
    match v {
        Visibility::Public => "public",
        Visibility::Private => "private",
    }
}

pub fn reply(body: String, loud: Bool, quiet: Bool) -> String {
    let input = PostReplyInput(body: body)
    let explicit = PostReplyInput(visibility: Visibility::Private, body: "x", tags: ["t"])
    let mut n = 0
    while n < 3 {
        n += 1
    }
    let shout = if loud && !quiet { "!" } else { "" }
    let calm = quiet || n > 5
    f"{input.body}{label(input.visibility)}{label(explicit.visibility)}{shout}{calm}"
}
"#;

fn provenance_sources() -> SourceSet {
    let mut set = SourceSet::new();
    set.add("main", PROVENANCE).unwrap();
    set
}

fn op_at(program: &Program, func_idx: u32, pc: u32) -> Op {
    let func = &program.funcs[usize::try_from(func_idx).unwrap()];
    assert!(pc < func.code_len, "pc {pc} outside f{func_idx}");
    let word = program.code[usize::try_from(func.code_start + pc).unwrap()];
    decode_inst(word).unwrap().0
}

fn type_id_of(program: &Program, name: &str) -> morrow_core::TypeId {
    program.types.find_by_name(name).unwrap().0
}

fn field_idx(program: &Program, record: &str, field: &str) -> u32 {
    let Some(TypeDef::Record { fields, .. }) = program.types.get(type_id_of(program, record))
    else {
        panic!("no record `{record}`");
    };
    u32::try_from(fields.iter().position(|f| f.name == field).unwrap()).unwrap()
}

fn provenance_offset(needle: &str) -> u32 {
    u32::try_from(PROVENANCE.find(needle).unwrap()).unwrap()
}

#[test]
fn provenance_sidecar_leaves_the_program_bit_for_bit_unchanged() {
    for (set, root, include_tests) in [
        (sources(), "main", false),
        (provenance_sources(), "main", false),
        (provenance_sources(), "main", true),
    ] {
        let options = CompileOptions {
            include_tests,
            ..CompileOptions::default()
        };
        let plain = compile_sources_with_options(&set, root, &options).unwrap();
        let (program, sidecar) = compile_with_debug_sidecar(&set, root, &options).unwrap();
        let plain_bytes = encode(&plain);
        assert_eq!(
            encode(&program),
            plain_bytes,
            "MRBC image must be identical"
        );
        assert_eq!(sidecar.program_sha256, sha256_hex(&plain_bytes));
        assert_ne!(sidecar.branches.len(), 0);
    }
}

#[test]
fn omitted_fields_are_recorded_at_their_construction_site() {
    let (program, sidecar) =
        compile_with_debug_sidecar(&provenance_sources(), "main", &CompileOptions::default())
            .unwrap();
    let record = type_id_of(&program, "PostReplyInput");
    let visibility = field_idx(&program, "PostReplyInput", "visibility");
    let tags = field_idx(&program, "PostReplyInput", "tags");
    let priority = field_idx(&program, "PostReplyInput", "priority");
    let note = field_idx(&program, "PostReplyInput", "note");

    let mut sites: Vec<_> = sidecar
        .constructions
        .iter()
        .filter(|c| c.type_id == record)
        .collect();
    sites.sort_by_key(|c| c.span.0);
    assert_eq!(sites.len(), 2, "{:?}", sidecar.constructions);
    for site in &sites {
        assert_eq!(op_at(&program, site.func_idx, site.pc), Op::MakeRecord);
        assert_eq!(sidecar.construction_at(site.func_idx, site.pc), Some(*site));
        assert_eq!(site.source_idx, 0);
        assert_eq!(program.debug_sources[usize::from(site.source_idx)], "main");
    }
    let implicit = sites[0];
    assert_eq!(
        implicit.span.0,
        provenance_offset("PostReplyInput(body: body)")
    );
    assert_eq!(
        implicit.defaulted_fields,
        vec![visibility, tags, priority, note]
    );
    let explicit = sites[1];
    assert_eq!(
        explicit.span.0,
        provenance_offset("PostReplyInput(visibility:")
    );
    assert_eq!(explicit.defaulted_fields, vec![priority, note]);

    let vis = sidecar.field_default(record, visibility).unwrap();
    assert_eq!(
        vis.default_value,
        Some(HostValue::Variant {
            type_name: "Visibility".into(),
            variant_name: "Public".into(),
            fields: vec![],
        })
    );
    assert_eq!(vis.source_idx, 0);
    let default_text = "Visibility::Public,";
    assert_eq!(vis.span.0, provenance_offset(default_text));
    assert_eq!(
        vis.span.1 - vis.span.0,
        u32::try_from(default_text.len() - 1).unwrap()
    );
    assert_eq!(
        sidecar.field_default(record, tags).unwrap().default_value,
        Some(HostValue::List(vec![]))
    );
    assert_eq!(
        sidecar
            .field_default(record, priority)
            .unwrap()
            .default_value,
        Some(HostValue::Int(-2))
    );
    assert_eq!(
        sidecar.field_default(record, note).unwrap().default_value,
        Some(HostValue::Variant {
            type_name: "Option".into(),
            variant_name: "Some".into(),
            fields: vec![HostValue::String("n".into())],
        })
    );
    let body = field_idx(&program, "PostReplyInput", "body");
    assert!(sidecar.field_default(record, body).is_none());
}

#[test]
fn nested_record_defaults_have_constant_values() {
    let source = r#"
pub record Inner {
    on: Bool = true,
    weights: Map<String, Float> = ["b": 2.5, "a": 1.0],
}

pub record Outer {
    inner: Inner = Inner(),
    label: String,
}

pub fn make(label: String) -> Outer {
    Outer(label: label)
}
"#;
    let mut set = SourceSet::new();
    set.add("main", source).unwrap();
    let (program, sidecar) =
        compile_with_debug_sidecar(&set, "main", &CompileOptions::default()).unwrap();
    let outer = type_id_of(&program, "Outer");
    let inner = sidecar.field_default(outer, 0).unwrap();
    let weights = HostValue::Map(vec![
        (
            morrow_core::MapKey::String("a".into()),
            HostValue::Float(1.0),
        ),
        (
            morrow_core::MapKey::String("b".into()),
            HostValue::Float(2.5),
        ),
    ]);
    assert_eq!(
        inner.default_value,
        Some(HostValue::Record {
            type_name: "Inner".into(),
            fields: vec![HostValue::Bool(true), weights],
        })
    );
    // The outer construction omits `inner`; the nested `Inner()` default omits both fields.
    let outer_site = sidecar
        .constructions
        .iter()
        .find(|c| c.type_id == outer)
        .unwrap();
    assert_eq!(outer_site.defaulted_fields, vec![0]);
    let inner_site = sidecar
        .constructions
        .iter()
        .find(|c| c.type_id == type_id_of(&program, "Inner"))
        .unwrap();
    assert_eq!(inner_site.defaulted_fields, vec![0, 1]);
    assert_eq!(inner_site.func_idx, outer_site.func_idx);
    assert!(inner_site.pc < outer_site.pc);
}

#[test]
fn branch_sites_point_at_conditional_jumps() {
    let (program, sidecar) =
        compile_with_debug_sidecar(&provenance_sources(), "main", &CompileOptions::default())
            .unwrap();
    for site in &sidecar.branches {
        assert!(
            matches!(
                op_at(&program, site.func_idx, site.pc),
                Op::JumpIfFalse | Op::JumpIfTrue
            ),
            "{site:?}"
        );
        assert_eq!(sidecar.branch_at(site.func_idx, site.pc), Some(site));
    }
    // Every conditional jump in the program is described exactly once.
    let mut jumps = 0usize;
    for (f, func) in program.funcs.iter().enumerate() {
        for pc in 0..func.code_len {
            let f = u32::try_from(f).unwrap();
            if matches!(op_at(&program, f, pc), Op::JumpIfFalse | Op::JumpIfTrue) {
                jumps += 1;
                assert!(sidecar.branch_at(f, pc).is_some(), "f{f} pc {pc}");
            }
        }
    }
    assert_eq!(jumps, sidecar.branches.len());

    let names: Vec<&str> = program.funcs.iter().map(|f| f.name.as_str()).collect();
    let reply = u32::try_from(names.iter().position(|n| *n == "reply").unwrap()).unwrap();
    let label = u32::try_from(names.iter().position(|n| *n == "label").unwrap()).unwrap();
    let kinds = |func: u32, kind: BranchKind| -> Vec<(u32, u32)> {
        sidecar
            .branches
            .iter()
            .filter(|b| b.func_idx == func && b.kind == kind)
            .map(|b| b.span)
            .collect()
    };
    let span_of = |text: &str| {
        let start = provenance_offset(text);
        (start, start + u32::try_from(text.len()).unwrap())
    };
    assert_eq!(kinds(reply, BranchKind::While), vec![span_of("n < 3")]);
    assert_eq!(
        kinds(reply, BranchKind::If),
        vec![span_of("loud && !quiet")]
    );
    assert_eq!(
        kinds(reply, BranchKind::ShortCircuitAnd),
        vec![span_of("loud && !quiet")]
    );
    assert_eq!(
        kinds(reply, BranchKind::ShortCircuitOr),
        vec![span_of("quiet || n > 5")]
    );
    let arms = kinds(label, BranchKind::MatchArm);
    let arm_starts = [
        provenance_offset("Visibility::Public =>"),
        provenance_offset("Visibility::Private =>"),
    ];
    assert_ne!(arms.len(), 0);
    assert!(
        arms.iter().all(|span| arm_starts.contains(&span.0)),
        "{arms:?}"
    );
    assert!(
        sidecar
            .branches
            .iter()
            .all(|b| b.kind.is_source_branch() || b.kind == BranchKind::Synthetic)
    );
}

#[test]
fn compiler_internal_checks_are_synthetic_branches() {
    let source = "\
pub fn total(xs: List<Int>) -> Int {
    let mut sum = 0
    for x in xs {
        sum += x
    }
    sum
}
";
    let mut set = SourceSet::new();
    set.add("main", source).unwrap();
    let (program, sidecar) =
        compile_with_debug_sidecar(&set, "main", &CompileOptions::default()).unwrap();
    assert_ne!(sidecar.branches.len(), 0);
    for site in &sidecar.branches {
        assert_eq!(site.kind, BranchKind::Synthetic, "{site:?}");
        assert!(!site.kind.is_source_branch());
        assert!(matches!(
            op_at(&program, site.func_idx, site.pc),
            Op::JumpIfFalse | Op::JumpIfTrue
        ));
    }
}
