//! Image-only and source-retaining compilation must be interchangeable.
#![cfg(feature = "compiler")]

use morrow::{CompileOptions, SourceSet, compile_with_options, compile_with_sources, encode};

#[allow(clippy::panic)]
fn check(sources: &SourceSet, root: &str, success: bool) {
    let checked = morrow::check(sources, root, &morrow::CompileLimits::default());
    assert_eq!(checked.is_ok(), success);
    for include_tests in [false, true] {
        let options = CompileOptions {
            include_tests,
            ..CompileOptions::default()
        };
        let image = compile_with_options(sources, root, &options);
        let retained = compile_with_sources(sources, root, &options);
        assert_eq!(image.is_ok(), success, "{root}: {image:?}");
        match (image, retained) {
            (Ok(a), Ok((b, files))) => {
                assert_eq!(encode(&a), encode(&b));
                assert_eq!(a.debug_sources.len(), files.files().len());
                for (file, name) in files.files().iter().zip(&a.debug_sources) {
                    assert_eq!(&file.name, name);
                }
            }
            (Err(a), Err(b)) => {
                if !include_tests && let Err(err) = &checked {
                    assert_eq!(err.diagnostics(), a.diagnostics());
                    assert_eq!(err.sources().files(), a.sources().files());
                }
                assert_eq!(a.sources().files(), b.sources().files());
                assert_eq!(a.diagnostics(), b.diagnostics());
            }
            _ => panic!("image and retained compilation disagree"),
        }
    }
}

#[test]
fn user_sources_and_diagnostics() {
    let mut sources = SourceSet::new();
    sources
        .add_with_origin(
            "app",
            "import lib\npub fn main() -> Int { lib.f() }\ntest \"works\" { assert(main() == 5) }",
            "main.mr",
        )
        .unwrap();
    sources.add("lib", "// λ\npub fn f() -> Int { 5 }").unwrap();
    sources
        .add("bad", "import libb\npub fn main() -> Int { libb.f() }")
        .unwrap();
    check(&sources, "app", true);
    check(&sources, "bad", false);
    check(&sources, "absent", false);
}

#[cfg(any(feature = "stdlib", feature = "std-core"))]
#[test]
fn bundled_modules_and_host_precedence() {
    let mut sources = SourceSet::new();
    sources
        .add(
            "app",
            "import std.math\npub fn main() -> Int { math.sign(-9) }",
        )
        .unwrap();
    check(&sources, "app", true);
    check(&sources, "std.math", true);
    sources
        .add_builtin("std.math", "pub fn sign(n: Int) -> Int { n }")
        .unwrap();
    check(&sources, "app", true);
    sources
        .add("bad", "import std.meth\npub fn main() -> Int { 42 }")
        .unwrap();
    check(&sources, "bad", false);
}
