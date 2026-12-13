//! End-to-end checks for the bundled `std.*` modules, driven through the public `morrow` facade.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::panic,
    clippy::as_conversions
)]

use std::fmt::Write as _;
use std::sync::Arc;

use morrow::{
    CompileOptions, FromValue, HostValue, IntoValue, Limits, Linker, Program, SourceError,
    SourceSet, Vm, compile, compile_with_options, format_source, run_tests,
};

/// Every bundled module enabled by the active Cargo features, in `MODULES` order.
fn std_names() -> Vec<&'static str> {
    let mut names = Vec::new();
    if cfg!(feature = "std-core") {
        names.extend([
            "std.math",
            "std.text",
            "std.path",
            "std.encoding",
            "std.unicode",
        ]);
    }
    if cfg!(feature = "std-semver") {
        names.push("std.semver");
    }
    if cfg!(feature = "std-ini") {
        names.push("std.ini");
    }
    if cfg!(feature = "std-toml") {
        names.push("std.toml");
    }
    if cfg!(feature = "regex") {
        names.push("std.regex");
    }
    if cfg!(feature = "std-data") {
        names.push("std.data");
    }
    if cfg!(feature = "std-json") {
        names.push("std.json");
    }
    if cfg!(feature = "std-yaml") {
        names.push("std.yaml");
    }
    if cfg!(feature = "std-kdl") {
        names.push("std.kdl");
    }
    if cfg!(feature = "std-units") {
        names.extend(["std.duration", "std.size"]);
    }
    if cfg!(feature = "std-net") {
        names.push("std.net");
    }
    if cfg!(feature = "std-url") {
        names.push("std.url");
    }
    if cfg!(feature = "std-time") {
        names.push("std.time");
    }
    if cfg!(feature = "std-cron") {
        names.push("std.cron");
    }
    if cfg!(feature = "std-csv") {
        names.push("std.csv");
    }
    if cfg!(feature = "std-rand") {
        names.push("std.rand");
    }
    if cfg!(feature = "std-crypto") {
        names.push("std.crypto");
    }
    if cfg!(feature = "std-bits") {
        names.push("std.bits");
    }
    if cfg!(feature = "std-args") {
        names.push("std.args");
    }
    if cfg!(feature = "std-template") {
        names.push("std.template");
    }
    if cfg!(feature = "std-glob") {
        names.push("std.glob");
    }
    if cfg!(feature = "std-diff") {
        names.push("std.diff");
    }
    names
}

fn options(include_tests: bool) -> CompileOptions {
    CompileOptions {
        include_tests,
        ..CompileOptions::default()
    }
}

/// Compile a bundled module as the root of an otherwise empty `SourceSet`.
fn compile_std(name: &str, include_tests: bool) -> Arc<Program> {
    compile_with_options(&SourceSet::new(), name, &options(include_tests))
        .unwrap_or_else(|diags| panic!("{name} failed to compile: {diags:?}"))
}

/// Compile a user script named `main` that may import `std.*` modules.
fn compile_script(src: &str) -> Arc<Program> {
    let mut sources = SourceSet::new();
    sources.add("main", src).unwrap();
    compile(&sources, "main", &morrow::CompileLimits::default())
        .unwrap_or_else(|diags| panic!("script failed to compile: {diags:?}"))
}

fn call(program: &Arc<Program>, export: &str, args: &[HostValue]) -> HostValue {
    call_with(program, export, args, Limits::default()).value
}

fn call_with(
    program: &Arc<Program>,
    export: &str,
    args: &[HostValue],
    limits: Limits,
) -> morrow::Outcome {
    let instance = Linker::<()>::new().instantiate(program).unwrap();
    let mut vm = Vm::new();
    instance
        .call(&mut vm, &mut (), export, args, limits)
        .unwrap_or_else(|err| panic!("{export}({args:?}) failed: {err:?}"))
}

fn call_as<T: FromValue>(program: &Arc<Program>, export: &str, args: &[HostValue]) -> T {
    T::from_value(&call(program, export, args)).unwrap()
}

fn int(n: i64) -> HostValue {
    n.into_value().unwrap()
}

fn text(s: &str) -> HostValue {
    s.into_value().unwrap()
}

#[test]
fn modules_are_listed_with_canonical_names() {
    let names: Vec<&str> = morrow_std::MODULES.iter().map(|&(name, _)| name).collect();
    assert_eq!(names, std_names());
    assert_eq!(
        morrow_std::get("std.regex").is_some(),
        cfg!(feature = "regex")
    );
    for name in std_names() {
        let source = morrow_std::get(name).unwrap();
        assert!(!source.is_empty(), "{name} is empty");
    }
    assert_eq!(morrow_std::get("std.missing"), None);
    assert_eq!(morrow_std::get("math"), None);
}

#[test]
fn every_embedded_test_block_passes() {
    for name in std_names() {
        let program = compile_std(name, true);
        assert!(!program.tests.is_empty(), "{name} has no test blocks");
        let report = run_tests(&program, Limits::default());
        let failures: Vec<String> = report
            .results
            .iter()
            .filter(|case| !case.passed)
            .map(|case| format!("{name}: {} -> {:?}", case.name, case.trap))
            .collect();
        assert!(
            failures.is_empty(),
            "failing std tests:\n{}",
            failures.join("\n")
        );
        assert_eq!(report.passed, program.tests.len(), "{name}");
    }
}

#[test]
fn modules_are_canonically_formatted() {
    for &(name, source) in morrow_std::MODULES {
        assert_eq!(
            format_source(source).as_deref(),
            Ok(source),
            "{name} is not canonically formatted"
        );
    }
}

#[test]
fn modules_declare_no_externs() {
    for &(name, source) in morrow_std::MODULES {
        assert!(
            !source.contains("extern fn"),
            "{name} declares an extern fn"
        );
        for include_tests in [false, true] {
            let program = compile_std(name, include_tests);
            assert!(program.externs.is_empty(), "{name} links externs");
        }
    }
}

#[test]
fn every_public_item_has_a_doc_comment() {
    for &(name, source) in morrow_std::MODULES {
        let mut previous = "";
        for line in source.lines() {
            if line.starts_with("pub ") {
                assert!(
                    previous.starts_with("///"),
                    "{name}: `{line}` has no doc comment"
                );
            }
            previous = line;
        }
    }
}

#[test]
fn user_modules_cannot_claim_std_names() {
    let mut sources = SourceSet::new();
    assert_eq!(
        sources.add("std.math", "pub fn sign(n: Int) -> Int { n }"),
        Err(SourceError::ReservedModule("std.math".to_owned()))
    );
    assert!(matches!(
        sources.add("std", ""),
        Err(SourceError::ReservedModule(_))
    ));
    assert!(matches!(
        sources.add("std.mine", ""),
        Err(SourceError::ReservedModule(_))
    ));
    assert!(sources.add("stdlib", "").is_ok());
}

#[test]
fn scripts_import_every_std_module() {
    let program = compile_script(
        r#"import std.math
import std.path as p
import std.text
import std.encoding
import std.semver

pub fn summary() -> List<String> {
    let v = semver.parse("1.4.0-rc.1").unwrap_or(semver.Version(major: 0, minor: 0, patch: 0, pre: None))
    let parts = text.split_once("k=v", "=").map(|s| s.before + "|" + s.after).unwrap_or("")
    [
        math.pow(3, 4).unwrap_or(-1).to_string(),
        math.checked_add(math.INT_MAX, 1).is_none().to_string(),
        p.join("/srv/app", "../logs/./today.txt"),
        p.extension("/srv/logs/today.txt").unwrap_or(""),
        parts,
        text.pad_left("7", 3, "0"),
        encoding.base64_encode_str("Morrow"),
        encoding.hex_decode_str("6869").unwrap_or(""),
        semver.to_string(semver.bump_minor(v)),
        semver.satisfies(v, ">=1.4.0-rc.0, <2").unwrap_or(false).to_string(),
    ]
}

pub fn decode_error_offset(input: String) -> Int {
    match encoding.base64_decode(input) {
        Ok(_) => -1,
        Err(e) => e.offset,
    }
}
"#,
    );
    assert!(
        program.externs.is_empty(),
        "std imports must not link externs"
    );
    let summary: Vec<String> = call_as(&program, "summary", &[]);
    assert_eq!(
        summary,
        [
            "81",
            "true",
            "/srv/logs/today.txt",
            "txt",
            "k|v",
            "007",
            "TW9ycm93",
            "hi",
            "1.4.0",
            "true",
        ]
    );
    let offset: i64 = call_as(&program, "decode_error_offset", &[text("QUJ#")]);
    assert_eq!(offset, 3);
    let valid: i64 = call_as(&program, "decode_error_offset", &[text("QUJD")]);
    assert_eq!(valid, -1);
}

#[test]
fn std_types_cross_into_the_host() {
    let program = compile_script(
        r#"import std.semver
import std.text

pub fn version(input: String) -> Result<semver.Version, String> {
    semver.parse(input)
}

pub fn split(input: String) -> Option<text.Split> {
    text.rsplit_once(input, "/")
}
"#,
    );
    let ok = call(&program, "version", &[text("2.3.4-beta.1")]);
    let HostValue::Variant {
        variant_name,
        fields,
        ..
    } = ok
    else {
        panic!("expected a Result variant, got {ok:?}");
    };
    assert_eq!(variant_name, "Ok");
    let HostValue::Record { type_name, fields } = &fields[0] else {
        panic!("expected a Version record");
    };
    assert!(type_name.ends_with("Version"), "{type_name}");
    assert_eq!(fields[..3], [int(2), int(3), int(4)]);

    let err = call(&program, "version", &[text("1.2")]);
    assert_eq!(
        err,
        HostValue::Variant {
            type_name: "Result".to_owned(),
            variant_name: "Err".to_owned(),
            fields: vec![text("version `1.2` needs MAJOR.MINOR.PATCH")],
        }
    );

    let split = call(&program, "split", &[text("a/b/c")]);
    let HostValue::Variant { fields, .. } = split else {
        panic!("expected an Option variant");
    };
    let HostValue::Record { fields, .. } = &fields[0] else {
        panic!("expected a Split record");
    };
    assert_eq!(fields.as_slice(), [text("a/b"), text("c")]);
}

const CARGO_TOML: &str = r#"[package]
name = "demo"
version = "0.3.1"
keywords = [
    "scripting", # trailing comments are fine
    "sandbox",
]

[dependencies]
serde = "1.0"
morrow = "0.3"

[[bin]]
name = "demo"
"#;

const GIT_CONFIG: &str = "[core]\n\tbare = false\n\tlogAllRefUpdates\n[remote \"origin\"]\n\turl = git@example.com:demo.git ; comment\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n";

#[test]
fn toml_to_json_feeds_typed_parse_json() {
    let program = compile_script(
        r#"import std.toml

record Package {
    name: String,
    version: String,
    keywords: List<String>,
    homepage: Option<String>,
}

record Bin {
    name: String,
}

record Manifest {
    package: Package,
    dependencies: Map<String, String>,
    bin: List<Bin>,
}

fn describe(e: toml.ParseError) -> String {
    "line " + e.line.to_string() + ": " + e.message
}

pub fn manifest(src: String) -> Result<Manifest, String> {
    let json = toml.to_json(src).map_err(|e| describe(e))?
    json.parse_json()
}

pub fn summary(src: String) -> List<String> {
    let Ok(m) = manifest(src) else {
        return []
    }
    let doc = toml.parse(src).unwrap_or(toml.Document(entries: [:], arrays: [:]))
    [
        m.package.name,
        m.package.version,
        m.package.keywords.join("+"),
        m.package.homepage.unwrap_or("-"),
        m.dependencies.keys().join("+"),
        m.bin.map(|b| b.name).join("+"),
        toml.children(doc, "dependencies").join("+"),
        toml.get_string(doc, "dependencies.serde").unwrap_or("?"),
    ]
}

pub fn json(src: String) -> Result<String, String> {
    toml.to_json(src).map_err(|e| describe(e))
}

"#,
    );
    assert!(
        program.externs.is_empty(),
        "std imports must not link externs"
    );
    let summary: Vec<String> = call_as(&program, "summary", &[text(CARGO_TOML)]);
    assert_eq!(
        summary,
        [
            "demo",
            "0.3.1",
            "scripting+sandbox",
            "-",
            "morrow+serde",
            "demo",
            "morrow+serde",
            "1.0",
        ]
    );

    let json: Result<String, String> = call_as(&program, "json", &[text(CARGO_TOML)]);
    let json = json.unwrap();
    assert_eq!(
        json,
        r#"{"bin":[{"name":"demo"}],"dependencies":{"morrow":"0.3","serde":"1.0"},"package":{"keywords":["scripting","sandbox"],"name":"demo","version":"0.3.1"}}"#
    );

    let duplicate: Result<String, String> =
        call_as(&program, "json", &[text("[a]\nx = 1\nx = 2\n")]);
    assert_eq!(duplicate, Err("line 3: duplicate key `a.x`".to_owned()));
    let typed: Result<Any, String> = call_as(&program, "manifest", &[text("[package]\n")]);
    assert!(typed.unwrap_err().contains("missing field"));
}

#[test]
fn git_config_parses_from_scripts() {
    let program = compile_script(
        r#"import std.ini

pub fn origin(src: String) -> List<String> {
    let entries = ini.parse_git(src).unwrap_or([])
    [
        ini.get_last_sub(entries, "remote", Some("origin"), "url").unwrap_or("?"),
        ini.get_last(entries, "core", "logallrefupdates").unwrap_or("?"),
        ini.sections(entries).join("+"),
    ]
}

pub fn ini_error(src: String) -> Result<List<ini.Entry>, ini.ParseError> {
    ini.parse_git(src)
}
"#,
    );
    assert!(
        program.externs.is_empty(),
        "std imports must not link externs"
    );
    let origin: Vec<String> = call_as(&program, "origin", &[text(GIT_CONFIG)]);
    assert_eq!(origin, ["git@example.com:demo.git", "true", "core+remote"]);

    let err = call(&program, "ini_error", &[text("[core]\n\tbad key = 1\n")]);
    let HostValue::Variant {
        variant_name,
        fields,
        ..
    } = err
    else {
        panic!("expected a Result variant");
    };
    assert_eq!(variant_name, "Err");
    let HostValue::Record { type_name, fields } = &fields[0] else {
        panic!("expected a ParseError record");
    };
    assert!(type_name.ends_with("ParseError"), "{type_name}");
    assert_eq!(
        fields.as_slice(),
        [int(2), text("invalid key in `bad key = 1`")]
    );
}

#[test]
fn config_parsers_fit_the_default_fuel_budget() {
    let program = compile_script(
        "import std.toml\nimport std.ini\n\npub fn toml_size(src: String) -> Int {\n    toml.to_json(src).map(|j| j.byte_len()).unwrap_or(-1)\n}\n\npub fn ini_size(src: String) -> Int {\n    ini.parse_git(src).map(|es| es.len()).unwrap_or(-1)\n}\n",
    );
    // A 75-line manifest (with `to_json`) and a 200-setting Git config each fit in
    // `Limits::default()`.
    let mut manifest = String::from(CARGO_TOML);
    for i in 0..30 {
        writeln!(manifest, "[dependencies.dep-{i}]\nversion = \"1.{i}\"").unwrap();
    }
    let out = call_with(&program, "toml_size", &[text(&manifest)], Limits::default());
    assert!(i64::from_value(&out.value).unwrap() > 0);
    let mut config = String::from("[core]\n");
    for i in 0..200 {
        writeln!(config, "\tkey{i} = value number {i}").unwrap();
    }
    let out = call_with(&program, "ini_size", &[text(&config)], Limits::default());
    assert_eq!(i64::from_value(&out.value).unwrap(), 200);
}

#[cfg(feature = "regex")]
#[test]
fn regex_wraps_linear_time_intrinsics() {
    let program = compile_script(
        r"import std.regex

pub fn check(pattern: String, input: String) -> Result<Bool, String> {
    regex.is_match(pattern, input)
}

pub fn spans(pattern: String, input: String) -> Result<List<Int>, String> {
    let found = regex.find_all(pattern, input)?
    Ok(found.flat_map(|m| [m.start, m.end]))
}
",
    );
    assert!(
        program.externs.is_empty(),
        "std imports must not link externs"
    );
    let spans: Result<Vec<i64>, String> =
        call_as(&program, "spans", &[text(r"\d+"), text("a1b22c333")]);
    assert_eq!(spans, Ok(vec![1, 2, 3, 5, 6, 9]));
    let empty: Result<Vec<i64>, String> = call_as(&program, "spans", &[text("a*"), text("bb")]);
    assert_eq!(empty, Ok(vec![0, 0, 1, 1, 2, 2]));
    let invalid: Result<bool, String> = call_as(&program, "check", &[text("(a"), text("a")]);
    assert!(invalid.unwrap_err().starts_with("invalid regex"));

    // Catastrophic-backtracking patterns cost fuel linear in the input, within the default
    // budget, and finish quickly.
    let started = std::time::Instant::now();
    let mut fuel = Vec::new();
    for n in [1_000, 4_000, 16_000] {
        let input = "a".repeat(n) + "!";
        for pattern in ["^(a+)+$", "^(a|a)*$", "(x+x+)+y"] {
            let out = call_with(
                &program,
                "check",
                &[text(pattern), text(&input)],
                Limits::default(),
            );
            let matched = <Result<bool, String>>::from_value(&out.value).unwrap();
            assert_eq!(matched, Ok(false), "{pattern} on {n} bytes");
            if pattern == "^(a+)+$" {
                fuel.push(out.stats.fuel_used);
            }
        }
    }
    assert!(fuel[2] < fuel[0] * 20, "fuel is not linear: {fuel:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

/// Accepts any value, for results whose error side a test does not inspect.
#[derive(Debug, PartialEq)]
struct Any(HostValue);

impl FromValue for Any {
    fn from_value(value: &HostValue) -> Result<Self, morrow::ValueConversionError> {
        Ok(Self(value.clone()))
    }
}

#[test]
fn unused_std_functions_are_pruned() {
    let full = compile_std("std.math", false);
    let one = compile_script("import std.math\n\npub fn main() -> Int {\n    math.sign(-9)\n}\n");
    let answer: i64 = call_as(&one, "main", &[]);
    assert_eq!(answer, -1);
    assert_eq!(
        one.funcs.len(),
        2,
        "only `main` and `math.sign` should remain"
    );
    assert!(one.funcs.len() < full.funcs.len());
    assert!(
        one.code.len() * 10 < full.code.len(),
        "pruned code is not small"
    );

    let semver_full = compile_std("std.semver", false);
    let parse_only = compile_script(
        "import std.semver\n\npub fn main() -> Bool {\n    semver.parse(\"1.0.0\").is_ok()\n}\n",
    );
    assert!(call_as::<bool>(&parse_only, "main", &[]));
    assert!(parse_only.funcs.len() < semver_full.funcs.len() / 2);

    let nothing = compile_script("import std.text\n\npub fn main() -> Int {\n    1\n}\n");
    assert_eq!(
        nothing.funcs.len(),
        1,
        "an unused import should add no functions"
    );
}

/// Edge values for exhaustive pairwise checks of the overflow-safe integer helpers.
const EDGES: [i64; 17] = [
    i64::MIN,
    i64::MIN + 1,
    -4_611_686_018_427_387_904,
    -3_037_000_500,
    -65_536,
    -7,
    -2,
    -1,
    0,
    1,
    2,
    3,
    7,
    65_536,
    3_037_000_499,
    4_611_686_018_427_387_904,
    i64::MAX,
];

fn std_option(program: &Arc<Program>, export: &str, a: i64, b: i64) -> Option<i64> {
    call_as(program, export, &[int(a), int(b)])
}

#[test]
fn checked_arithmetic_matches_rust() {
    let math = compile_std("std.math", false);
    for a in EDGES {
        for b in EDGES {
            let case = format!("({a}, {b})");
            assert_eq!(
                std_option(&math, "checked_add", a, b),
                a.checked_add(b),
                "add{case}"
            );
            assert_eq!(
                std_option(&math, "checked_sub", a, b),
                a.checked_sub(b),
                "sub{case}"
            );
            assert_eq!(
                std_option(&math, "checked_mul", a, b),
                a.checked_mul(b),
                "mul{case}"
            );
            assert_eq!(
                std_option(&math, "checked_div", a, b),
                a.checked_div(b),
                "div{case}"
            );
            let floor_div = a.checked_div_euclid(b).map(|_| floor_div_reference(a, b));
            assert_eq!(
                std_option(&math, "div_floor", a, b),
                floor_div,
                "div_floor{case}"
            );
            let floor_mod = (b != 0).then(|| floor_mod_reference(a, b));
            assert_eq!(
                std_option(&math, "mod_floor", a, b),
                floor_mod,
                "mod_floor{case}"
            );
            let gcd: i64 = call_as(&math, "gcd", &[int(a), int(b)]);
            assert_eq!(gcd, gcd_reference(a, b), "gcd{case}");
            let lcm = lcm_reference(a, b);
            assert_eq!(std_option(&math, "lcm", a, b), lcm, "lcm{case}");
        }
    }
}

/// Floored quotient in `i128`: `floor(a / b)` is `euclid(a, b)` for `b > 0` and `euclid(-a, -b)` otherwise.
fn floor_div_wide(a: i64, b: i64) -> i128 {
    let (a, b) = (i128::from(a), i128::from(b));
    if b > 0 {
        a.div_euclid(b)
    } else {
        (-a).div_euclid(-b)
    }
}

fn floor_div_reference(a: i64, b: i64) -> i64 {
    i64::try_from(floor_div_wide(a, b)).unwrap()
}

fn floor_mod_reference(a: i64, b: i64) -> i64 {
    let r = i128::from(a) - i128::from(b) * floor_div_wide(a, b);
    i64::try_from(r).unwrap()
}

fn gcd_reference(a: i64, b: i64) -> i64 {
    let (mut x, mut y) = (a.unsigned_abs(), b.unsigned_abs());
    while y != 0 {
        (x, y) = (y, x % y);
    }
    // 2^63 is the one unrepresentable result; std.math documents it as INT_MIN.
    i64::try_from(x).unwrap_or(i64::MIN)
}

fn lcm_reference(a: i64, b: i64) -> Option<i64> {
    if a == 0 || b == 0 {
        return Some(0);
    }
    let g = u128::from(gcd_reference(a, b).unsigned_abs());
    let product = u128::from(a.unsigned_abs()) / g * u128::from(b.unsigned_abs());
    i64::try_from(product).ok()
}

#[test]
fn pow_and_isqrt_match_rust() {
    let math = compile_std("std.math", false);
    for base in [-10, -3, -2, -1, 0, 1, 2, 3, 7, 10, 3_037_000_499] {
        for exp in [-1_i64, 0, 1, 2, 3, 19, 20, 31, 62, 63, 64] {
            let expected = u32::try_from(exp)
                .ok()
                .and_then(|e| i64::checked_pow(base, e));
            assert_eq!(
                std_option(&math, "pow", base, exp),
                expected,
                "pow({base}, {exp})"
            );
        }
    }
    for n in [
        -5,
        -1,
        0,
        1,
        2,
        3,
        4,
        8,
        9,
        10,
        99,
        100,
        101,
        i64::MAX - 1,
        i64::MAX,
    ] {
        let got: Option<i64> = call_as(&math, "isqrt", &[int(n)]);
        let expected = (n >= 0).then(|| n.isqrt());
        assert_eq!(got, expected, "isqrt({n})");
    }
    for root in [1_i64, 2, 1_000, 65_535, 1 << 31, 3_037_000_499] {
        let square = root * root;
        for (n, expected) in [(square - 1, root - 1), (square, root), (square + 1, root)] {
            let got: Option<i64> = call_as(&math, "isqrt", &[int(n)]);
            assert_eq!(got, Some(expected), "isqrt({n})");
        }
    }
}

fn hex_reference(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        write!(out, "{b:02x}").unwrap();
        out
    })
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64_reference(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let group = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for k in 0..4 {
            if k <= chunk.len() {
                let index = (group >> (18 - 6 * k)) & 63;
                out.push(char::from(B64[usize::try_from(index).unwrap()]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[test]
fn codecs_round_trip_every_byte_and_length() {
    let encoding = compile_std("std.encoding", false);
    let all: Vec<u8> = (0..=255).collect();
    for len in (0..=20).chain([255, 256]) {
        let bytes: Vec<u8> = all
            .iter()
            .cycle()
            .skip(len * 7)
            .take(len)
            .copied()
            .collect();
        let ints: Vec<i64> = bytes.iter().map(|&b| i64::from(b)).collect();
        let list = ints.clone().into_value().unwrap();

        let hex: Result<String, Any> =
            call_as(&encoding, "hex_encode", std::slice::from_ref(&list));
        let expected_hex = hex_reference(&bytes);
        assert_eq!(hex.as_ref().ok(), Some(&expected_hex));
        let back: Result<Vec<i64>, Any> = call_as(
            &encoding,
            "hex_decode",
            &[text(&expected_hex.to_uppercase())],
        );
        assert_eq!(back.ok(), Some(ints.clone()));

        let b64: Result<String, Any> = call_as(&encoding, "base64_encode", &[list]);
        let expected_b64 = base64_reference(&bytes);
        assert_eq!(b64.as_ref().ok(), Some(&expected_b64), "len {len}");
        let back: Result<Vec<i64>, Any> =
            call_as(&encoding, "base64_decode", &[text(&expected_b64)]);
        assert_eq!(back.ok(), Some(ints), "len {len}");
    }
}

#[test]
fn decode_str_reports_where_invalid_utf8_starts() {
    let encoding = compile_std("std.encoding", false);
    // Truncated, overlong, surrogate, and out-of-range sequences after a valid prefix "ab".
    for bad in [
        &[0xC3][..],
        &[0xC0, 0x80],
        &[0xE0, 0x80, 0x80],
        &[0xED, 0xA0, 0x80],
        &[0xF4, 0x90, 0x80, 0x80],
        &[0x80],
    ] {
        let mut bytes = b"ab".to_vec();
        bytes.extend_from_slice(bad);
        assert!(std::str::from_utf8(&bytes).is_err());
        let hex = hex_reference(&bytes);
        let err = call(&encoding, "hex_decode_str", &[text(&hex)]);
        let HostValue::Variant {
            variant_name,
            fields,
            ..
        } = err
        else {
            panic!("expected Result");
        };
        assert_eq!(variant_name, "Err", "{bad:?}");
        let HostValue::Record { fields, .. } = &fields[0] else {
            panic!("expected DecodeError");
        };
        assert_eq!(fields[1], int(4), "hex offset for {bad:?}");
    }
}
