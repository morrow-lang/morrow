//! `pub const` metadata, `List<String>` constants, and the `std.*`-only regex intrinsics.

// Test-only code: assertions, panics, and direct indexing are intended.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;

use common::{V, run, verify};
use morrow_bytecode::{
    BUILTIN_TABLE_V3, BuiltinId, FORMAT_VERSION_V2, FORMAT_VERSION_V3, Op, Program, PublicConst,
    PublicConstValue, decode, decode_inst, encode, required_versions,
};
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{Diagnostic, SourceSet};

fn try_compile(mods: &[(&str, &str)]) -> Result<Program, Vec<Diagnostic>> {
    let mut set = SourceSet::new();
    for (name, text) in mods {
        if name.starts_with("std") {
            set.add_builtin(*name, *text).unwrap();
        } else {
            set.add(*name, *text).unwrap();
        }
    }
    compile_sources_with_options(&set, "main", &CompileOptions::default())
}

#[track_caller]
fn compile(mods: &[(&str, &str)]) -> Program {
    match try_compile(mods) {
        Ok(program) => {
            verify(&program);
            // Every compiled program survives the MRBC round trip unchanged.
            let bytes = encode(&program);
            assert_eq!(encode(&decode(&bytes).unwrap()), bytes);
            program
        }
        Err(diags) => panic!("unexpected diagnostics: {diags:#?}"),
    }
}

#[track_caller]
fn error_codes(mods: &[(&str, &str)]) -> Vec<String> {
    match try_compile(mods) {
        Ok(_) => panic!("expected diagnostics"),
        Err(diags) => diags.iter().map(|d| d.code.to_string()).collect(),
    }
}

fn builtins(program: &Program) -> Vec<u32> {
    program
        .code
        .iter()
        .filter_map(|w| decode_inst(*w))
        .filter(|(op, _)| *op == Op::Builtin)
        .map(|(_, operand)| operand)
        .collect()
}

const PLUGIN: &str = r#"
pub const UNIT = ()
pub const TITLE = "demo"
pub const COMMANDS: List<String> = ["git", "gh",]
pub const ENABLED = true
pub const MAX_ROWS: Int = -12
pub const RATIO = 1.5
pub const ZERO = -0.0
pub const NONE: List<String> = []
const PRIVATE = 7
const HIDDEN: List<String> = ["x"]

pub fn main() -> Int { PRIVATE }
"#;

#[test]
fn root_pub_consts_become_sorted_metadata() {
    let program = compile(&[("main", PLUGIN)]);
    let names: Vec<&str> = program.pub_consts.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "COMMANDS", "ENABLED", "MAX_ROWS", "NONE", "RATIO", "TITLE", "UNIT", "ZERO"
        ]
    );
    assert_eq!(
        program.pub_const_strings("COMMANDS"),
        Some(vec!["git", "gh"])
    );
    assert_eq!(program.pub_const_strings("NONE"), Some(vec![]));
    let value = |name: &str| program.find_pub_const(name).map(|c| c.value.clone());
    assert_eq!(value("ENABLED"), Some(PublicConstValue::Bool(true)));
    assert_eq!(value("MAX_ROWS"), Some(PublicConstValue::Int(-12)));
    assert_eq!(value("RATIO"), Some(PublicConstValue::Float(1.5)));
    assert_eq!(value("UNIT"), Some(PublicConstValue::Unit));
    let Some(PublicConstValue::Float(zero)) = value("ZERO") else {
        panic!()
    };
    assert_eq!(
        zero.to_bits(),
        0.0f64.to_bits(),
        "negative zero is canonicalized"
    );
    let Some(PublicConstValue::String(idx)) = value("TITLE") else {
        panic!()
    };
    assert_eq!(program.string(idx), Some("demo"));
    assert!(program.find_pub_const("PRIVATE").is_none());
    assert!(program.find_pub_const("HIDDEN").is_none());

    // Unused public constants are kept, and the image is MRBC v3.
    assert_eq!(required_versions(&program).0, FORMAT_VERSION_V3);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(7)));
    let decoded = decode(&encode(&program)).unwrap();
    assert_eq!(decoded.pub_consts, program.pub_consts);
}

#[test]
fn only_the_root_module_contributes_pub_consts() {
    let lib = "pub const LIMIT = 3\npub const NAMES: List<String> = [\"a\"]";
    let main = "import lib\npub fn main() -> Int { lib.LIMIT + lib.NAMES.len() }";
    let program = compile(&[("main", main), ("lib", lib)]);
    assert_eq!(program.pub_consts, Vec::<PublicConst>::new());
    assert_eq!(required_versions(&program).0, FORMAT_VERSION_V2);
    assert_eq!(run(&program, "main", vec![]), Ok(V::Int(4)));
}

#[test]
fn list_constants_are_fresh_lists_at_every_use() {
    let src = r#"
const COMMANDS: List<String> = ["git", "gh"]

pub fn main() -> String {
    let mut xs = COMMANDS
    xs.push("jj")
    let sep = ","
    f"{xs.len()}:{COMMANDS.len()}:{COMMANDS.join(sep)}:{xs.join(sep)}"
}
"#;
    let program = compile(&[("main", src)]);
    assert_eq!(program.pub_consts, Vec::<PublicConst>::new());
    assert_eq!(
        run(&program, "main", vec![]),
        Ok(V::Str("3:2:git,gh:git,gh,jj".into()))
    );
}

#[test]
fn list_constants_need_a_list_of_string_annotation() {
    assert_eq!(
        error_codes(&[("main", "const A = [\"x\"]\npub fn main() -> Int { 1 }")]),
        ["E0034"]
    );
    assert_eq!(
        error_codes(&[(
            "main",
            "const A: List<Int> = [\"x\"]\npub fn main() -> Int { 1 }"
        )]),
        ["E0200"]
    );
    // A type alias that resolves to `List<String>` is fine.
    let program = compile(&[(
        "main",
        "type Names = List<String>\npub const A: Names = [\"x\"]\npub fn main() -> Int { A.len() }",
    )]);
    assert_eq!(program.pub_const_strings("A"), Some(vec!["x"]));
}

const STD_REGEX: &str = "\
pub fn is_match(text: String, pattern: String) -> Result<Bool, String> {
    text.__regex_is_match(pattern)
}

pub fn find(text: String, pattern: String, from: Int) -> Result<List<Int>, String> {
    text.__regex_find(pattern, from)
}
";

#[test]
fn std_modules_lower_regex_intrinsics_to_builtins() {
    let main = "import std.regex\n\
                pub fn main(s: String) -> Bool {\n\
                    let a = regex.is_match(s, \"a+\").unwrap_or(false)\n\
                    let b = regex.find(s, \"b\", 0).is_ok()\n\
                    a && b\n\
                }";
    let program = compile(&[("main", main), ("std.regex", STD_REGEX)]);
    let ids = builtins(&program);
    assert!(ids.contains(&BuiltinId::RegexIsMatch.id()), "{ids:?}");
    assert!(ids.contains(&BuiltinId::RegexFind.id()), "{ids:?}");
    assert_eq!(BuiltinId::RegexIsMatch.id(), 59);
    assert_eq!(BuiltinId::RegexFind.id(), 60);
    assert_eq!(
        required_versions(&program),
        (FORMAT_VERSION_V3, BUILTIN_TABLE_V3)
    );
}

#[test]
fn regex_intrinsics_are_unknown_outside_std() {
    for src in [
        "pub fn main(s: String) -> Bool { s.__regex_is_match(\"a\").is_ok() }",
        "pub fn main(s: String) -> Bool { s.__regex_find(\"a\", 0).is_ok() }",
    ] {
        assert_eq!(error_codes(&[("main", src)]), ["E0203"]);
    }
    // Neither a non-std library nor a module merely named `std` may call them.
    for lib in ["mystd.regex", "std"] {
        let main = format!(
            "import {lib}\npub fn main(s: String) -> Bool {{ {}.is_match(s, \"a\").is_ok() }}",
            lib.rsplit('.').next().unwrap()
        );
        let codes = error_codes(&[("main", &main), (lib, STD_REGEX)]);
        assert!(codes.iter().all(|c| c == "E0203"), "{codes:?}");
        assert_ne!(codes, Vec::<String>::new());
    }
}
