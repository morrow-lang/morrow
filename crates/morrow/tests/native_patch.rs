//! Native typed `patch` declarations: lowering, nested patches, refinements, diagnostics,
//! formatting, and host boundaries.
#![cfg(feature = "compiler")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use morrow::{
    CompileLimits, HostValue as V, Limits, NoopHost, RenderOptions, Session, SourceSet, compile,
    compile_single,
};

const WEB: &str = r#"
type Port = Int where 0 < self && self < 65536 else "port must be 1..65535"

pub record Tls {
    cert: String = "default.pem",
    strict: Bool = true,
}

pub record Web {
    host: String,
    port: Port = 8080,
    admin_port: Option<Port> = None,
    title: Option<String> = Some("Ready"),
    tags: List<String> = [],
    tls: Tls = Tls(),
}

/// Sparse changes to a `Web` value.
pub patch TlsPatch for Tls
pub patch WebPatch for Web {
    tls: TlsPatch,
}

fn base() -> Web { Web(host: "example.org", admin_port: Some(9000)) }

pub pure fn untouched() -> Web { WebPatch().apply(base()) }
pub pure fn set_port(p: Port) -> Web { WebPatch(port: Some(p)).apply(base()) }
pub pure fn clear_title() -> Web { WebPatch(title: Some(None)).apply(base()) }
pub pure fn clear_admin() -> Web { WebPatch(admin_port: Some(None)).apply(base()) }
pub pure fn set_admin(p: Port) -> Web { WebPatch(admin_port: Some(Some(p))).apply(base()) }
pub pure fn nested() -> Web {
    WebPatch(tls: TlsPatch(cert: Some("prod.pem")), tags: Some(["a"])).apply(base())
}
pub pure fn chained() -> Web {
    let first = WebPatch(port: Some(1))
    let second = WebPatch(..first, host: Some("other"))
    second.apply(first.apply(base()))
}
pub pure fn host_patch(p: WebPatch, w: Web) -> Web { p.apply(w) }
"#;

fn web_session() -> Session {
    Session::new(
        compile_single("main", WEB)
            .unwrap_or_else(|e| panic!("{}", e.render(RenderOptions::default()))),
    )
}

fn call(session: &mut Session, name: &str, args: &[V]) -> V {
    session
        .call(&mut NoopHost, name, args, Limits::default())
        .unwrap_or_else(|e| panic!("{name}: {e:?}"))
        .value
}

fn tls(cert: &str, strict: bool) -> V {
    V::Record {
        type_name: "Tls".into(),
        fields: vec![V::String(cert.into()), V::Bool(strict)],
    }
}

fn some(v: V) -> V {
    V::Variant {
        type_name: "Option".into(),
        variant_name: "Some".into(),
        fields: vec![v],
    }
}

/// `Web` field values in declaration order.
fn web(host: &str, port: i64, admin: Option<i64>, title: Option<&str>, tags: &[&str], t: V) -> V {
    let none = || V::Variant {
        type_name: "Option".into(),
        variant_name: "None".into(),
        fields: vec![],
    };
    V::Record {
        type_name: "Web".into(),
        fields: vec![
            V::String(host.into()),
            V::Int(port),
            admin.map_or_else(none, |p| some(V::Int(p))),
            title.map_or_else(none, |t| some(V::String(t.into()))),
            V::List(tags.iter().map(|s| V::String((*s).into())).collect()),
            t,
        ],
    }
}

#[test]
fn apply_preserves_untouched_fields_and_sets_written_ones() {
    let mut s = web_session();
    let default_tls = tls("default.pem", true);
    let base = web(
        "example.org",
        8080,
        Some(9000),
        Some("Ready"),
        &[],
        default_tls.clone(),
    );
    assert_eq!(call(&mut s, "untouched", &[]), base);
    assert_eq!(
        call(&mut s, "set_port", &[V::Int(443)]),
        web(
            "example.org",
            443,
            Some(9000),
            Some("Ready"),
            &[],
            default_tls.clone()
        )
    );
    assert_eq!(
        call(&mut s, "set_admin", &[V::Int(9443)]),
        web(
            "example.org",
            8080,
            Some(9443),
            Some("Ready"),
            &[],
            default_tls.clone()
        )
    );
    assert_eq!(
        call(&mut s, "chained", &[]),
        web("other", 1, Some(9000), Some("Ready"), &[], default_tls)
    );
}

#[test]
fn some_none_clears_optional_fields() {
    let mut s = web_session();
    let t = tls("default.pem", true);
    assert_eq!(
        call(&mut s, "clear_title", &[]),
        web("example.org", 8080, Some(9000), None, &[], t.clone())
    );
    assert_eq!(
        call(&mut s, "clear_admin", &[]),
        web("example.org", 8080, None, Some("Ready"), &[], t)
    );
}

#[test]
fn nested_patches_change_only_written_leaves() {
    let mut s = web_session();
    assert_eq!(
        call(&mut s, "nested", &[]),
        web(
            "example.org",
            8080,
            Some(9000),
            Some("Ready"),
            &["a"],
            tls("prod.pem", true)
        )
    );
}

#[test]
fn refined_fields_stay_checked() {
    let mut s = web_session();
    let err = s
        .call(
            &mut NoopHost,
            "set_port",
            &[V::Int(70000)],
            Limits::default(),
        )
        .expect_err("out-of-range port must be rejected");
    assert!(format!("{err:?}").contains("AssertionFailed"), "{err:?}");
    let err = s
        .call(&mut NoopHost, "set_admin", &[V::Int(0)], Limits::default())
        .expect_err("out-of-range admin port must be rejected");
    assert!(format!("{err:?}").contains("AssertionFailed"), "{err:?}");
    // A host-built patch is checked like any other record argument.
    let bad = V::Record {
        type_name: "WebPatch".into(),
        fields: vec![
            V::Variant {
                type_name: "Option".into(),
                variant_name: "None".into(),
                fields: vec![],
            },
            some(V::Int(0)),
            V::Variant {
                type_name: "Option".into(),
                variant_name: "None".into(),
                fields: vec![],
            },
            V::Variant {
                type_name: "Option".into(),
                variant_name: "None".into(),
                fields: vec![],
            },
            V::Variant {
                type_name: "Option".into(),
                variant_name: "None".into(),
                fields: vec![],
            },
            V::Record {
                type_name: "TlsPatch".into(),
                fields: vec![
                    V::Variant {
                        type_name: "Option".into(),
                        variant_name: "None".into(),
                        fields: vec![],
                    },
                    V::Variant {
                        type_name: "Option".into(),
                        variant_name: "None".into(),
                        fields: vec![],
                    },
                ],
            },
        ],
    };
    let base = web("a", 1, None, None, &[], tls("x.pem", true));
    let err = s
        .call(&mut NoopHost, "host_patch", &[bad, base], Limits::default())
        .expect_err("host patch with port 0 must be rejected");
    assert!(format!("{err:?}").contains("AssertionFailed"), "{err:?}");
}

#[test]
fn patches_cross_the_host_boundary_as_records() {
    let mut s = web_session();
    let none = V::Variant {
        type_name: "Option".into(),
        variant_name: "None".into(),
        fields: vec![],
    };
    let empty_tls_patch = V::Record {
        type_name: "TlsPatch".into(),
        fields: vec![none.clone(), some(V::Bool(false))],
    };
    let patch = V::Record {
        type_name: "WebPatch".into(),
        fields: vec![
            some(V::String("host.example".into())),
            none.clone(),
            none.clone(),
            none.clone(),
            none,
            empty_tls_patch,
        ],
    };
    let base = web("a", 1, None, None, &[], tls("x.pem", true));
    assert_eq!(
        call(&mut s, "host_patch", &[patch, base]),
        web("host.example", 1, None, None, &[], tls("x.pem", false))
    );
}

#[test]
fn imported_nested_patches_and_contextual_names() {
    let mut sources = SourceSet::new();
    sources
        .add(
            "main",
            r#"
import net
record Svc { name: String, tls: net.Tls }
patch SvcPatch for Svc { tls: net.TlsPatch }
fn patch(n: Int) -> Int { let patch = n + 1
    patch }
pub pure fn run() -> String {
    let s = SvcPatch(tls: net.TlsPatch(cert: Some("b"))).apply(Svc(name: "s", tls: net.Tls(cert: "a")))
    f"{s.name}:{s.tls.cert}:{patch(1)}"
}
"#,
        )
        .unwrap();
    sources
        .add(
            "net",
            "pub record Tls { cert: String }\npub patch TlsPatch for Tls\n",
        )
        .unwrap();
    let program = compile(&sources, "main", &CompileLimits::default())
        .unwrap_or_else(|e| panic!("{}", e.render(RenderOptions::default())));
    let mut s = Session::new(program);
    assert_eq!(call(&mut s, "run", &[]), V::String("s:b:2".into()));
}

fn errors(source: &str) -> String {
    let err = compile_single("main", source).expect_err("expected a compile error");
    err.diagnostics()
        .iter()
        .map(|d| format!("{} {}", d.code, d.message))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn invalid_patches_are_rejected_with_specific_diagnostics() {
    let cases: &[(&str, &str)] = &[
        ("patch P for Missing", "E0103 unknown record `Missing`"),
        ("enum E { A }\npatch P for E", "E0103 `E` is an enum"),
        (
            "record R {}\npatch P for R",
            "E0103 record `R` has no fields",
        ),
        (
            "record R { x: Int }\npatch R for R",
            "E0104 patch `R` cannot share the name",
        ),
        (
            "record R { apply: Int }\npatch P for R",
            "E0104 patch `P` would mirror field `apply`",
        ),
        (
            "record R { x: Int }\npatch P for R\nimpl P { fn apply(self) -> Int { 1 } }",
            "E0104 method `apply` on `P` collides",
        ),
        (
            "record R { x: Int }\npatch P for R { y: Q }",
            "E0203 record `R` has no field `y`",
        ),
        (
            "record T { a: Int }\nrecord R { t: T }\npatch P for R { t: T }",
            "E0103 `T` is a plain record, not a patch",
        ),
        (
            "record T { a: Int }\nrecord U { a: Int }\npatch UP for U\nrecord R { t: T }\npatch P for R { t: UP }",
            "E0103 patch `UP` patches `U`, but field `t` has type `T`",
        ),
        (
            "record R { t: List<Int> }\npatch P for R { t: Q }",
            "E0030 field `t` of `R` is not a record",
        ),
        (
            "record R { t: Int }\npatch P for R { t: Option<Int> }",
            "E0030 nested patch field `t` must name a patch type",
        ),
        (
            "record R { x: Int }\npatch P for R { x: Q, x: Q }",
            "E0104 field `x` appears more than once",
        ),
        (
            "record R { x: Int }\npatch P for m.R",
            "E0030 a `patch` target must be a record",
        ),
        (
            "record T { a: Int }\nrecord R { t: T }\npatch P for R { t: TP = TP() }\npatch TP for T",
            "E0030 a `patch` field cannot have a default value",
        ),
        (
            "record A { b: B }\nrecord B { a: A }\npatch AP for A { b: BP }\npatch BP for B { a: AP }",
            "E0103 patch `AP` nests itself: AP -> BP -> AP",
        ),
    ];
    for (source, expected) in cases {
        let got = errors(source);
        assert!(
            got.contains(expected),
            "source:\n{source}\nexpected `{expected}` in:\n{got}"
        );
    }
}

#[test]
fn diagnostics_point_at_the_patch_source() {
    let source = "record R { x: Int }\npatch P for R { y: Q }\n";
    let err = compile_single("main", source).expect_err("unknown field");
    let d = &err.diagnostics()[0];
    let start = usize::try_from(d.span.start).unwrap();
    let end = usize::try_from(d.span.end).unwrap();
    assert_eq!(source.get(start..end), Some("y"));
}

#[test]
#[cfg(feature = "fmt")]
fn formatter_keeps_patch_declarations() {
    let messy = "record T { a: Int }\nrecord W { t: T, n: Int }\n/// doc\npub   patch   WP for W {\n  // nested\n  t : TP }\npatch TP for T {}\n";
    let formatted = morrow::format_source(messy).unwrap();
    assert_eq!(
        formatted,
        "record T {\n    a: Int,\n}\n\nrecord W {\n    t: T,\n    n: Int,\n}\n\n/// doc\npub patch WP for W {\n    // nested\n    t: TP,\n}\n\npatch TP for T\n"
    );
    assert_eq!(morrow::format_source(&formatted).unwrap(), formatted);
    compile_single("main", &formatted).unwrap();
}

#[test]
fn generated_patch_expansion_is_bounded_even_for_shared_subtrees() {
    use std::fmt::Write;
    let mut src = String::from("record R0 { n: Int }\npatch P0 for R0\n");
    for i in 1..=20 {
        let child = i - 1;
        writeln!(src, "record R{i} {{ a: R{child}, b: R{child} }}\npatch P{i} for R{i} {{ a: P{child}, b: P{child} }}").unwrap();
    }
    let errors = compile_single("main", &src).unwrap_err();
    assert!(errors.iter().any(|e| e.code == "E0112"), "{errors:#?}");
}

#[test]
fn imported_method_cannot_masquerade_as_an_empty_edit() {
    let mut sources = SourceSet::new();
    sources
        .add(
            "main",
            "import net\nrecord Server { web: net.Web }\npatch Edit for Server { web: net.Fake }",
        )
        .unwrap();
    sources.add("net", "pub record Web { port: Int }\npub record Fake { n: Int = 0 }\nimpl Fake { pub pure fn apply(self, base: Web) -> Web { Web(port: self.n) } }").unwrap();
    let err = compile(&sources, "main", &CompileLimits::default()).unwrap_err();
    assert!(
        err.diagnostics().iter().any(|e| e.code == "E0030"),
        "{err:?}"
    );
}
