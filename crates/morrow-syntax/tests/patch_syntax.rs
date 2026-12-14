#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::string_slice,
    clippy::as_conversions,
    clippy::assert_is_empty
)]

//! Typed `patch` declarations: parsing, AST lowering, spans, and the contextual keyword.

use morrow_core::{CompileLimits, Diagnostic, SourceId};
use morrow_syntax::{CapSpec, ExprKind, Item, Module, TypeExprKind, parse, parse_with_patches};

fn parse_with_diags(src: &str) -> (Module, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let module = parse(SourceId(0), src, &CompileLimits::default(), &mut diags);
    (module, diags)
}

fn parse_ok(src: &str) -> Module {
    let (module, diags) = parse_with_diags(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    module
}

fn text(src: &str, span: morrow_core::Span) -> &str {
    &src[span.start as usize..span.end as usize]
}

const SRC: &str = "\
record Tls { cert: String }
pub patch WebPatch for Web {
    tls: TlsPatch,
}
record Web { host: String, port: Option<Int> = None, tls: Tls }
patch TlsPatch for Tls
";

#[test]
fn lowers_to_a_record_and_impl_in_place() {
    let module = parse_ok(SRC);
    let names: Vec<String> = module
        .items
        .iter()
        .map(|item| match item {
            Item::Record(r) => format!("record {}", r.name),
            Item::Impl(i) => format!("impl {}", i.target.name),
            _ => String::from("other"),
        })
        .collect();
    assert_eq!(
        names,
        [
            "record Tls",
            "record WebPatch",
            "impl WebPatch",
            "record Web",
            "record TlsPatch",
            "impl TlsPatch"
        ]
    );
    let Item::Record(patch) = &module.items[1] else {
        panic!()
    };
    assert!(patch.is_pub);
    let fields: Vec<(&str, String)> = patch
        .fields
        .iter()
        .map(|f| {
            let ty = match &f.ty.kind {
                TypeExprKind::Option(inner) => match &inner.kind {
                    TypeExprKind::Named { name, .. } => format!("Option<{name}>"),
                    TypeExprKind::Option(_) => String::from("Option<Option<_>>"),
                    _ => String::from("?"),
                },
                TypeExprKind::Named { name, .. } => name.clone(),
                _ => String::from("?"),
            };
            (f.name.as_str(), ty)
        })
        .collect();
    assert_eq!(
        fields,
        [
            ("host", String::from("Option<String>")),
            ("port", String::from("Option<Option<_>>")),
            ("tls", String::from("TlsPatch")),
        ]
    );
    // Mirrored fields reuse the target field's span; the record spans the declaration.
    assert_eq!(text(SRC, patch.fields[0].span), "host: String");
    assert!(text(SRC, patch.span).starts_with("pub patch WebPatch for Web {"));
    assert!(matches!(
        &patch.fields[2].default.as_ref().unwrap().kind,
        ExprKind::RecordInit { name, fields, .. } if name == "TlsPatch" && fields.is_empty()
    ));
    let Item::Impl(imp) = &module.items[2] else {
        panic!()
    };
    let apply = &imp.methods[0];
    assert_eq!(apply.name, "apply");
    assert!(apply.is_pub && apply.self_param.is_some());
    assert!(matches!(apply.caps, Some(CapSpec::Pure(_))));
    assert_eq!(text(SRC, apply.params[0].ty.span), "Web");
    let Some(tail) = &apply.body.tail else {
        panic!()
    };
    let ExprKind::RecordInit { name, fields, .. } = &tail.kind else {
        panic!()
    };
    assert_eq!(name, "Web");
    let methods: Vec<&str> = fields
        .iter()
        .map(|(_, e, _)| match &e.kind {
            ExprKind::MethodCall { method, .. } => method.as_str(),
            _ => "?",
        })
        .collect();
    assert_eq!(methods, ["unwrap_or", "unwrap_or", "apply"]);
    let Item::Impl(tls) = &module.items[5] else {
        panic!()
    };
    assert!(
        !tls.methods[0].is_pub,
        "private patch keeps `apply` private"
    );
}

#[test]
fn raw_parse_keeps_patches_for_source_tools() {
    let mut diags = Vec::new();
    let parsed = parse_with_patches(SourceId(0), SRC, &CompileLimits::default(), &mut diags);
    assert!(diags.is_empty());
    assert_eq!(parsed.module.items.len(), 2);
    let positions: Vec<(usize, &str, &str)> = parsed
        .patches
        .iter()
        .map(|(at, p)| (*at, p.name.name.as_str(), p.target.name.as_str()))
        .collect();
    assert_eq!(positions, [(1, "WebPatch", "Web"), (2, "TlsPatch", "Tls")]);
    let web = &parsed.patches[0].1;
    assert!(web.is_pub && web.body.is_some());
    assert_eq!(web.overrides[0].field.name, "tls");
    assert_eq!(text(SRC, web.keyword), "patch");
    assert!(parsed.patches[1].1.body.is_none());
}

#[test]
fn patch_stays_a_valid_identifier() {
    let module = parse_ok(
        "fn patch(patch: Int) -> Int { let patch = patch + 1\n patch }\n\
         record R { patch: Int }\n\
         fn f(r: R) -> Int { r.patch + patch(1) }\n",
    );
    assert_eq!(module.items.len(), 3);
}

#[test]
fn malformed_patches_recover_to_the_next_item() {
    let (module, diags) = parse_with_diags(
        "patch P for\nrecord R { x: Int }\npatch Q for R { x: }\nfn ok() -> Int { 1 }\n",
    );
    assert!(diags.iter().all(|d| d.code == "E0030"), "{diags:#?}");
    assert!(!diags.is_empty());
    assert!(
        module
            .items
            .iter()
            .any(|i| matches!(i, Item::Fn(f) if f.name == "ok"))
    );
}

#[test]
fn generation_is_linear_in_target_fields() {
    let fields: Vec<String> = (0..500).map(|i| format!("f{i}: Int")).collect();
    let src = format!(
        "record Big {{ {} }}\npatch BigPatch for Big\n",
        fields.join(", ")
    );
    let module = parse_ok(&src);
    let Item::Record(patch) = &module.items[1] else {
        panic!()
    };
    assert_eq!(patch.fields.len(), 500);
}

#[test]
fn missing_targets_after_syntax_errors_stay_quiet() {
    let (_, diags) = parse_with_diags("record { }\npatch P for R\n");
    assert!(
        diags.iter().all(|d| d.code != "E0103"),
        "cascading target error: {diags:#?}"
    );
}

#[cfg(feature = "fmt")]
#[test]
fn formats_patches_canonically() {
    let limits = CompileLimits::default();
    let src = "record R { a: Int, t: T }\nrecord T { b: Int }\npub patch RP for R { t : TP, // keep\n}\npatch TP for T {\n}\n";
    let once = morrow_syntax::format::format_source(SourceId(0), src, &limits).unwrap();
    assert_eq!(
        once,
        "record R {\n    a: Int,\n    t: T,\n}\n\nrecord T {\n    b: Int,\n}\n\npub patch RP for R {\n    t: TP, // keep\n}\n\npatch TP for T\n"
    );
    let twice = morrow_syntax::format::format_source(SourceId(0), &once, &limits).unwrap();
    assert_eq!(once, twice);
}
