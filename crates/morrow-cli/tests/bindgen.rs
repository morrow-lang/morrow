//! End-to-end tests for `morrow bindgen --lang rust`.
//!
//! The real `morrow` binary generates bindings for the zdeck and lithra examples. They are then
//! compiled with `rustc` against the `morrow` crate this workspace just built: once as library
//! crates under strict Clippy, and once as a harness binary that drives the real plugins
//! through the typed API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cmp::Reverse;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::SystemTime;

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
}

/// A fresh, empty directory for one test's scratch files.
fn scratch(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("morrow-bindgen")
        .join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn morrow(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_morrow"))
        .args(args)
        .output()
        .expect("spawn morrow binary")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[track_caller]
fn assert_exit(out: &Output, code: i32) {
    assert_eq!(
        out.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        text(&out.stdout),
        text(&out.stderr)
    );
}

fn path(p: &Path) -> &str {
    p.to_str().expect("UTF-8 path")
}

/// Run `morrow bindgen` with `args`, writing the bindings to `out`.
fn bindgen(args: &[&str], out: &Path) {
    let mut full = vec!["bindgen", "--lang", "rust", "--out", path(out)];
    full.extend_from_slice(args);
    assert_exit(&morrow(&full), 0);
}

/// An interface whose names fight Rust: keywords, camelCase, a record named like a generated
/// item, `Unit` and `Float` everywhere, `Int` map keys, and a private extern.
const EDGY_INTERFACE: &str = "\
/// Shapes with `Float` payloads.
pub enum Shape {
    Circle(Float),
    Empty,
    Pair(Int, Unit),
}

pub record Item {
    unsafe: Int,
    ref: String,
    move: Float,
    tags: Map<Int, String>,
    flag: Unit,
    nested: Option<Result<List<Shape>, String>>,
}

pub record Externs {
    ctx: Int,
}

/// Takes a `Unit` parameter.
pub extern fn dyn(ctx: Int, where: String, nothing: Unit) -> Unit

pub extern fn fetchAll() -> List<Item>

extern fn hidden(x: Int) -> Int

pub fn use_hidden() -> Int { hidden(1) }
";

/// Exports named like generated functions and Rust keywords, with `Unit` parameters.
const EDGY_PLUGIN: &str = "\
import edgy

pub fn crate(instance: Int, vm: Unit, item: edgy.Item) -> Map<Int, Float> {
    [instance: item.move]
}

pub fn linker() -> edgy.Externs { edgy.Externs(ctx: edgy.use_hidden()) }

pub fn noArgs() -> Unit {}
";

/// An interface without externs.
const BARE_INTERFACE: &str = "pub record Point {\n    x: Float,\n    y: Float,\n}\n";

/// A metadata-only contract, including Rust keywords and generated function names.
const METADATA_INTERFACE: &str = "\
expect pub const VERSION: Int
expect pub const ENABLED: Bool
expect pub const RATE: Float
expect pub const NAME: String
expect pub const ALIASES: List<String>
expect pub const TYPE?: Unit
expect pub const VERIFY?: String
";

/// Generate every binding file the tests compile.
fn generate(dir: &Path) {
    let edgy = dir.join("edgy.mr");
    let edgy_plugin = dir.join("edgy_plugin.mr");
    let bare = dir.join("bare.mr");
    let metadata = dir.join("metadata.mr");
    fs::write(&edgy, EDGY_INTERFACE).unwrap();
    fs::write(&edgy_plugin, EDGY_PLUGIN).unwrap();
    fs::write(&bare, BARE_INTERFACE).unwrap();
    fs::write(&metadata, METADATA_INTERFACE).unwrap();
    bindgen(
        &["--interface", path(&edgy), "--exports", path(&edgy_plugin)],
        &dir.join("edgy_bindings.rs"),
    );
    bindgen(&["--interface", path(&bare)], &dir.join("bare_bindings.rs"));

    let zdeck = example("zdeck.mr");
    let completer = example("zdeck_completer.mr");
    let lithra = example("lithra.mr");
    let package = example("lithra_package.mr");
    bindgen(
        &["--interface", path(&zdeck), "--exports", path(&completer)],
        &dir.join("zdeck_bindings.rs"),
    );
    bindgen(
        &["--interface", path(&lithra), "--exports", path(&package)],
        &dir.join("lithra_bindings.rs"),
    );
    bindgen(
        &["--interface", path(&zdeck)],
        &dir.join("zdeck_interface.rs"),
    );
    for mode in ["both", "stepped", "blocking"] {
        bindgen(
            &["--interface", path(&metadata), "--mode", mode],
            &dir.join(format!("metadata_{mode}.rs")),
        );
    }
    for mode in ["stepped", "blocking"] {
        bindgen(
            &["--interface", path(&zdeck), "--mode", mode],
            &dir.join(format!("zdeck_{mode}.rs")),
        );
        bindgen(
            &[
                "--interface",
                path(&edgy),
                "--exports",
                path(&edgy_plugin),
                "--mode",
                mode,
            ],
            &dir.join(format!("edgy_{mode}.rs")),
        );
        bindgen(
            &["--interface", path(&bare), "--mode", mode],
            &dir.join(format!("bare_{mode}.rs")),
        );
    }
}

/// Every generated file, by stem.
const GENERATED: &[&str] = &[
    "zdeck_bindings",
    "lithra_bindings",
    "zdeck_interface",
    "edgy_bindings",
    "bare_bindings",
    "zdeck_stepped",
    "zdeck_blocking",
    "edgy_stepped",
    "edgy_blocking",
    "bare_stepped",
    "bare_blocking",
    "metadata_both",
    "metadata_stepped",
    "metadata_blocking",
];

/// Where Cargo put the `morrow` rlib and every crate it depends on.
struct Deps {
    /// Candidate `libmorrow-*.rlib` files, newest first (one per feature set built).
    morrow: Vec<PathBuf>,
    /// Directories holding dependency rlibs (`deps/`, or `build/<pkg>/<hash>/out/`).
    dirs: Vec<PathBuf>,
}

fn deps() -> Deps {
    // `target/<profile>/morrow` -> `target/<profile>`.
    let profile = Path::new(env!("CARGO_BIN_EXE_morrow"))
        .parent()
        .expect("binary directory")
        .to_path_buf();
    let mut dirs = Vec::new();
    let legacy = profile.join("deps");
    if legacy.is_dir() {
        dirs.push(legacy);
    }
    if let Ok(packages) = fs::read_dir(profile.join("build")) {
        for package in packages.flatten() {
            let Ok(units) = fs::read_dir(package.path()) else {
                continue;
            };
            for unit in units.flatten() {
                let out = unit.path().join("out");
                if out.is_dir() {
                    dirs.push(out);
                }
            }
        }
    }
    let mut morrow: Vec<(SystemTime, PathBuf)> = Vec::new();
    for dir in &dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("libmorrow-")
                && Path::new(&name)
                    .extension()
                    .is_some_and(|ext| ext == "rlib")
            {
                let modified = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                morrow.push((modified, entry.path()));
            }
        }
    }
    morrow.sort_by_key(|(modified, _)| Reverse(*modified));
    assert!(
        !morrow.is_empty(),
        "no libmorrow-*.rlib found under {}",
        profile.display()
    );
    Deps {
        morrow: morrow.into_iter().map(|(_, p)| p).collect(),
        dirs,
    }
}

fn rustc() -> OsString {
    std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"))
}

/// Compile `src` with `driver` (rustc or clippy-driver), trying each `morrow` rlib in turn.
fn compile(driver: &OsString, src: &Path, crate_type: &str, out: &Path, flags: &[&str]) {
    let deps = deps();
    let mut failures = String::new();
    for rlib in &deps.morrow {
        let mut cmd = Command::new(driver);
        cmd.args(["--edition", "2024", "--crate-type", crate_type])
            .arg(src)
            .arg("-o")
            .arg(out)
            .arg("--extern")
            .arg(format!("morrow={}", rlib.display()));
        for dir in &deps.dirs {
            cmd.arg("-L").arg(format!("dependency={}", dir.display()));
        }
        cmd.args(flags);
        let result = cmd.output().expect("spawn the Rust compiler");
        if result.status.success() && result.stderr.is_empty() {
            return;
        }
        let _ = write!(
            failures,
            "--- with {} ---\n{}\n",
            rlib.display(),
            text(&result.stderr)
        );
    }
    panic!(
        "{} failed to compile {}:\n{failures}",
        driver.to_string_lossy(),
        src.display()
    );
}

#[test]
fn bindgen_rejects_bad_usage() {
    let zdeck = example("zdeck.mr");
    let out = morrow(&["bindgen", "--lang", "go", "--interface", path(&zdeck)]);
    assert_exit(&out, 2);
    assert!(text(&out.stderr).contains("unsupported `--lang go`"));

    let out = morrow(&["bindgen", "--lang", "rust"]);
    assert_exit(&out, 2);
    assert!(text(&out.stderr).contains("missing `--interface"));

    let out = morrow(&["bindgen", "--interface", "does/not/exist.mr"]);
    assert_exit(&out, 1);
    assert!(text(&out.stderr).contains("cannot read"));

    // The contract imports `zdeck`, so naming the interface differently cannot compile.
    let out = morrow(&[
        "bindgen",
        "--interface",
        &format!("deck={}", path(&zdeck)),
        "--exports",
        path(&example("zdeck_completer.mr")),
    ]);
    assert_exit(&out, 1);

    let out = morrow(&["--help"]);
    assert!(text(&out.stdout).contains("bindgen"));
    let out = morrow(&["bindgen", "--help"]);
    assert_exit(&out, 0);
    assert!(text(&out.stdout).contains("--interface [<name>=]<path>"));
}

#[test]
fn bindgen_contract_json_drives_the_shared_verifier() {
    let zdeck = example("zdeck.mr");
    let completer = example("zdeck_completer.mr");
    let out = morrow(&["bindgen", "--lang", "contract", "--interface", path(&zdeck)]);
    assert_exit(&out, 0);
    let json = text(&out.stdout);
    assert!(
        json.starts_with(
            "{\"schema_version\":1,\"interface\":\"zdeck\",\"exports\":[{\"name\":\"complete\","
        ),
        "{json}"
    );
    assert!(json.contains("\"contract_sha256\":\""), "{json}");
    let contract = morrow::ContractManifest::from_json(&json).unwrap();
    assert!(contract.externs.iter().any(|e| e.name == "zdeck.env"));

    let mut sources = morrow::SourceSet::new();
    sources
        .add("zdeck_completer", fs::read_to_string(&completer).unwrap())
        .unwrap();
    sources
        .add("zdeck", fs::read_to_string(&zdeck).unwrap())
        .unwrap();
    let plugin = morrow::compile(
        &sources,
        "zdeck_completer",
        &morrow::CompileLimits::default(),
    )
    .unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(morrow::verify_contract(&plugin, &json), Ok(()));

    // A plugin built against a drifted interface is rejected with the shared message.
    let drifted = fs::read_to_string(&zdeck).unwrap().replace(
        "pub extern fn env(name: String) -> Option<String>",
        "pub extern fn env(name: String) -> String",
    );
    assert_ne!(
        drifted,
        fs::read_to_string(&zdeck).unwrap(),
        "fixture changed"
    );
    let mut sources = morrow::SourceSet::new();
    sources
        .add(
            "plugin",
            "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }\n",
        )
        .unwrap();
    sources.add("zdeck", drifted).unwrap();
    let plugin = morrow::compile(&sources, "plugin", &morrow::CompileLimits::default())
        .unwrap_or_else(|err| panic!("{err}"));
    let errors = morrow::verify_contract(&plugin, &json).unwrap_err();
    assert!(
        errors.contains(&"extern `zdeck.env` has signature `(String) -> String`, but the contract expects `(String) -> Option<String>`".to_owned()),
        "{errors:?}"
    );
}

#[test]
fn bindgen_output_is_deterministic_and_complete() {
    let dir = scratch("deterministic");
    let nested = dir.join("a/b/zdeck_bindings.rs");
    let zdeck = example("zdeck.mr");
    let completer = example("zdeck_completer.mr");
    bindgen(
        &["--interface", path(&zdeck), "--exports", path(&completer)],
        &nested,
    );
    let written = fs::read_to_string(&nested).unwrap();
    let printed = morrow(&[
        "bindgen",
        "--interface",
        path(&zdeck),
        "--exports",
        path(&completer),
    ]);
    assert_exit(&printed, 0);
    assert_eq!(text(&printed.stdout), written);

    assert!(written.starts_with("// @generated by morrow bindgen --lang rust; do not edit.\n"));
    for needle in [
        "pub enum Kind {",
        "pub struct Candidate {",
        "pub struct Context {",
        "pub trait Externs {",
        "fn git_branches(",
        "pub fn linker<H: Externs + 'static>()",
        "pub fn deferred_linker<S>()",
        "pub enum ExternCall {",
        "pub fn decode_pending_call<S>(",
        "pub fn verify(program: &::morrow::Program)",
        "pub fn instantiate<H: Externs + 'static>(",
        "pub fn complete<H>(",
        "pub fn start_complete<H>(",
        "pub fn decode_complete_return(",
        "\"zdeck.Candidate\"",
        "(\"zdeck.Kind\", \"enum { Subcommand, Flag, Branch, File }\")",
    ] {
        assert!(written.contains(needle), "missing `{needle}`:\n{written}");
    }

    let interface_only = morrow(&["bindgen", "--interface", path(&zdeck)]);
    assert_exit(&interface_only, 0);
    let interface_only = text(&interface_only.stdout);
    assert!(interface_only.contains("pub trait Externs {"));
    assert!(interface_only.contains("pub fn verify("));
    assert!(interface_only.contains("pub fn complete<H>("));
    assert!(interface_only.contains("pub fn start_complete"));
    assert!(interface_only.contains("pub fn commands("));
    assert!(interface_only.contains("/// Command names the host can use to route requests"));
    let body_start = "\n/// Exact source of the Morrow interface module";
    assert_eq!(
        written.split_once(body_start).unwrap().1,
        interface_only.split_once(body_start).unwrap().1,
        "matching --exports should add only the contract name to the header"
    );

    for needle in [
        "pub const INTERFACE_SOURCE: &str = ",
        "/// Host interface for zdeck",
        "pub enum Capability {",
        "    GitBranches,",
        "    pub const ALL: &'static [Self] = &[",
        "            Self::GitBranches => \"zdeck.git_branches\",",
        "            \"zdeck.env\" => ::std::option::Option::Some(Self::Env),",
        "pub fn reachable_capabilities(",
        "pub fn instantiate_deferred<S>(",
    ] {
        assert!(written.contains(needle), "missing `{needle}`:\n{written}");
    }
}

#[test]
fn bindgen_merges_matching_exports_and_rejects_conflicts() {
    let dir = scratch("merge-exports");
    let zdeck = example("zdeck.mr");
    let contract = dir.join("plugin.mr");
    let generate = || {
        morrow(&[
            "bindgen",
            "--interface",
            path(&zdeck),
            "--exports",
            path(&contract),
        ])
    };
    fs::write(
        &contract,
        "import zdeck\n\
         pub fn complete(line: zdeck.Context) -> List<zdeck.Candidate> { [] }\n\
         pub fn extra() -> Int { 1 }\n",
    )
    .unwrap();
    let out = generate();
    assert_exit(&out, 0);
    let bindings = text(&out.stdout);
    assert_eq!(bindings.matches("pub fn start_complete<H>(").count(), 1);
    assert!(bindings.contains("/// Completion candidates for the current command line."));
    assert!(bindings.contains("pub fn start_extra<H>("));
    assert!(bindings.contains("ctx: Context"));

    fs::write(
        &contract,
        "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<String> { [] }\n",
    )
    .unwrap();
    let out = generate();
    assert!(!out.status.success());
    let error = text(&out.stderr);
    assert!(
        error.contains("export `complete` in --exports conflicts"),
        "{error}"
    );
    assert!(error.contains("List<zdeck.Candidate>"), "{error}");
    assert!(error.contains("List<String>"), "{error}");
}

/// Top-level items each `--mode` must and must not emit.
#[test]
fn bindgen_modes_select_the_api() {
    let zdeck = example("zdeck.mr");
    let completer = example("zdeck_completer.mr");
    let generate = |extra: &[&str]| {
        let mut args = vec![
            "bindgen",
            "--interface",
            path(&zdeck),
            "--exports",
            path(&completer),
        ];
        args.extend_from_slice(extra);
        let out = morrow(&args);
        assert_exit(&out, 0);
        text(&out.stdout)
    };
    let both = generate(&[]);
    assert_eq!(generate(&["--mode", "both"]), both);
    let stepped = generate(&["--mode", "stepped"]);
    let blocking = generate(&["--mode", "blocking"]);

    let blocking_items = [
        "pub trait Externs {",
        "pub fn linker<",
        "pub fn instantiate<",
        "pub fn complete<H>(",
        "fn bindgen_host_error(",
    ];
    let stepped_items = [
        "pub fn deferred_linker<",
        "pub fn instantiate_deferred<",
        "pub enum ExternCall {",
        "pub fn decode_pending_call<",
        "pub fn start_complete<H>(",
        "pub fn decode_complete_return(",
    ];
    let shared = [
        "pub const INTERFACE_SOURCE",
        "pub enum Capability {",
        "pub fn reachable_capabilities(",
        "pub fn verify(",
        "pub enum InvokeError {",
        "fn bindgen_arity(",
    ];
    for item in blocking_items.iter().chain(&stepped_items).chain(&shared) {
        assert!(both.contains(item), "both: missing `{item}`");
    }
    for item in blocking_items.iter().chain(&shared) {
        assert!(blocking.contains(item), "blocking: missing `{item}`");
    }
    for item in stepped_items.iter().chain(&shared) {
        assert!(stepped.contains(item), "stepped: missing `{item}`");
    }
    for item in &stepped_items {
        assert!(!blocking.contains(item), "blocking: unexpected `{item}`");
    }
    for item in &blocking_items {
        assert!(!stepped.contains(item), "stepped: unexpected `{item}`");
    }
    assert!(blocking.contains("for blocking hosts (`--mode blocking`)"));
    assert!(stepped.contains("for stepped hosts (`--mode stepped`)"));

    // --serde adds the derives to every generated data type, and to nothing else.
    let serde = generate(&["--serde"]);
    assert!(!both.contains("serde"));
    let derives = serde
        .lines()
        .filter(|line| line.contains("::serde::Serialize, ::serde::Deserialize"))
        .count();
    // Kind, Candidate, Context, Capability, ExternCall.
    assert_eq!(derives, 5, "{serde}");
    assert!(serde.contains(
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, ::serde::Serialize, \
         ::serde::Deserialize)]\npub enum Capability {"
    ));

    let out = morrow(&["bindgen", "--interface", path(&zdeck), "--mode", "async"]);
    assert_exit(&out, 2);
    assert!(text(&out.stderr).contains("unsupported `--mode async`"));
}

/// `INTERFACE_SOURCE` holds the interface file byte for byte, whatever quotes or `#` it has.
#[test]
fn interface_source_is_exact() {
    let dir = scratch("interface_source");
    let iface = dir.join("quoty.mr");
    let source = "/// Says \"hi\" and \"#ok\"# and \"##.\n\
                  pub extern fn say(text: String) -> Unit\n";
    fs::write(&iface, source).unwrap();
    let out = dir.join("quoty_bindings.rs");
    bindgen(&["--interface", path(&iface)], &out);
    let main = dir.join("main.rs");
    fs::write(
        &main,
        format!(
            "#[allow(dead_code)]\nmod quoty {{\n    include!(\"quoty_bindings.rs\");\n}}\n\
             fn main() {{\n    assert_eq!(quoty::INTERFACE_SOURCE, {source:?});\n    \
             assert_eq!(quoty::Capability::ALL, [quoty::Capability::Say]);\n    \
             assert_eq!(quoty::Capability::Say.name(), \"quoty.say\");\n    \
             assert_eq!(quoty::Capability::from_name(\"quoty.say\"), Some(quoty::Capability::Say));\n    \
             assert_eq!(quoty::Capability::from_name(\"other.say\"), None);\n}}\n"
        ),
    )
    .unwrap();
    let generated = fs::read_to_string(&out).unwrap();
    assert!(
        generated.contains("pub const INTERFACE_SOURCE: &str = r###\""),
        "{generated}"
    );
    let binary = dir.join("quoty");
    compile(&rustc(), &main, "bin", &binary, &["-D", "warnings"]);
    let run = Command::new(&binary).output().expect("run the check");
    assert_exit(&run, 0);
}

/// Each mode's output compiles as a library crate under `-D warnings` (so with `dead_code`
/// and `unused` denied) and `missing_docs`: no mode emits a private helper it does not use.
#[test]
fn every_mode_compiles_without_dead_code() {
    let dir = scratch("modes");
    generate(&dir);
    for name in GENERATED {
        let lib = dir.join(format!("lib_{name}.rs"));
        fs::write(
            &lib,
            format!(
                "//! Dead-code check for generated bindings.\n\
                 /// The generated module.\npub mod bindings {{\n    include!(\"{name}.rs\");\n}}\n"
            ),
        )
        .unwrap();
        compile(
            &rustc(),
            &lib,
            "lib",
            &dir.join(format!("lib{name}.rmeta")),
            &[
                "--emit=metadata",
                "-D",
                "warnings",
                "-D",
                "dead_code",
                "-D",
                "unused",
                "-D",
                "missing_docs",
            ],
        );
    }
}

/// The generated files compile as library crates without a single warning under the
/// workspace's strict Clippy configuration plus `missing_docs`.
#[test]
fn generated_bindings_pass_strict_clippy() {
    let driver = OsString::from("clippy-driver");
    let available = Command::new(&driver)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    if !available {
        eprintln!("skipping: clippy-driver is not installed");
        return;
    }
    let dir = scratch("clippy");
    generate(&dir);
    for name in GENERATED {
        let lib = dir.join(format!("lint_{name}.rs"));
        fs::write(
            &lib,
            format!("//! Lint check for generated bindings.\ninclude!(\"{name}.rs\");\n"),
        )
        .unwrap();
        compile(
            &driver,
            &lib,
            "lib",
            &dir.join(format!("lib{name}.rmeta")),
            &[
                "--emit=metadata",
                "-D",
                "warnings",
                "-D",
                "missing_docs",
                "-D",
                "clippy::pedantic",
                "-D",
                "clippy::nursery",
                "-D",
                "clippy::unwrap_used",
                "-D",
                "clippy::expect_used",
                "-D",
                "clippy::indexing_slicing",
                "-D",
                "clippy::arithmetic_side_effects",
                "-D",
                "clippy::as_conversions",
                "-D",
                "clippy::panic",
                "-D",
                "clippy::string_slice",
                "-D",
                "clippy::unreachable",
                "-D",
                "clippy::unimplemented",
                "-D",
                "clippy::unchecked_time_subtraction",
                "-D",
                "clippy::todo",
                "-D",
                "clippy::panic_in_result_fn",
                "-D",
                "clippy::exit",
                "-F",
                "unsafe_code",
            ],
        );
    }
}

/// Drives the real example plugins through the generated typed API.
const HARNESS: &str = r##"//! Harness for the `morrow bindgen` end-to-end test.

use std::sync::Arc;

use morrow::{HostCtx, HostError, IntoValue, Limits, Step, Vm};

// Hosts include the bindings once; this harness ignores some of the generated API.
#[allow(dead_code)]
mod zdeck {
    include!("zdeck_bindings.rs");
}

#[allow(dead_code)]
mod zdeck_interface {
    include!("zdeck_interface.rs");
}

#[allow(dead_code)]
mod metadata {
    include!("metadata_both.rs");
}

#[allow(dead_code)]
mod lithra {
    include!("lithra_bindings.rs");
}

#[allow(dead_code)]
mod edgy {
    include!("edgy_bindings.rs");
}

#[allow(dead_code)]
mod bare {
    include!("bare_bindings.rs");
}

#[allow(dead_code)]
mod zdeck_stepped {
    include!("zdeck_stepped.rs");
}

#[allow(dead_code)]
mod zdeck_blocking {
    include!("zdeck_blocking.rs");
}

fn compile(modules: &[(&str, &str)]) -> Arc<morrow::Program> {
    let mut sources = morrow::SourceSet::new();
    for (name, text) in modules {
        sources.add(*name, *text).unwrap();
    }
    let root = modules[0].0;
    morrow::compile(&sources, root, &morrow::CompileLimits::default())
        .unwrap_or_else(|err| panic!("{err}"))
}

fn s(text: &str) -> String {
    text.to_owned()
}

struct Git {
    calls: Vec<String>,
}

impl zdeck::Externs for Git {
    fn git_branches(&mut self, _ctx: &mut HostCtx<'_>, cwd: String) -> Result<Vec<String>, HostError> {
        self.calls.push(format!("git_branches {cwd}"));
        Ok(vec![s("feature/login"), s("trunk"), s("fix-typo")])
    }

    fn git_remotes(&mut self, _ctx: &mut HostCtx<'_>, cwd: String) -> Result<Vec<String>, HostError> {
        self.calls.push(format!("git_remotes {cwd}"));
        Ok(vec![s("origin"), s("upstream")])
    }

    fn env(&mut self, _ctx: &mut HostCtx<'_>, name: String) -> Result<Option<String>, HostError> {
        self.calls.push(format!("env {name}"));
        Ok((name == "GIT_DEFAULT_BRANCH").then(|| s("trunk")))
    }
}

struct Builder {
    logs: Vec<String>,
}

impl lithra::Externs for Builder {
    fn resolve_dep(
        &mut self,
        _ctx: &mut HostCtx<'_>,
        name: String,
        req: String,
    ) -> Result<Result<String, String>, HostError> {
        assert_eq!((name.as_str(), req.as_str()), ("pcre2", ">=10.42"));
        Ok(Ok(s("10.44")))
    }

    fn read_config(&mut self, _ctx: &mut HostCtx<'_>, name: String) -> Result<Result<String, String>, HostError> {
        assert_eq!(name, "ripgrep");
        Ok(Ok(s(r#"{"features": [], "jobs": 16}"#)))
    }

    fn log(&mut self, _ctx: &mut HostCtx<'_>, message: String) -> Result<(), HostError> {
        self.logs.push(message);
        Ok(())
    }
}

fn context(words: &[&str], current: &str) -> zdeck::Context {
    zdeck::Context {
        words: words.iter().map(|w| s(w)).collect(),
        current: s(current),
        cwd: s("/repo"),
    }
}

fn values(rows: &[zdeck::Candidate]) -> Vec<&str> {
    rows.iter().map(|row| row.value.as_str()).collect()
}

const EMPTY_COMPLETER: &str = "import zdeck\n\
    pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> { [] }\n";

fn zdeck_blocking(zdeck_src: &str, completer: &str) {
    let program = compile(&[("zdeck_completer", completer), ("zdeck", zdeck_src)]);
    zdeck::verify(&program).unwrap();
    zdeck_interface::verify(&program).unwrap();

    let instance = zdeck::instantiate::<Git>(&program).unwrap();
    let mut vm = Vm::new();
    let mut git = Git { calls: Vec::new() };
    let (rows, stats): (Vec<zdeck::Candidate>, morrow::RunStats) = zdeck::complete(
        &instance,
        &mut vm,
        &mut git,
        context(&["git", "switch"], ""),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(values(&rows), ["trunk", "fix-typo", "feature/login"]);
    assert_eq!(
        rows[0],
        zdeck::Candidate {
            value: s("trunk"),
            description: Some(s("default branch")),
            kind: zdeck::Kind::Branch,
            weight: 1000,
        }
    );
    assert!(stats.fuel_used > 0);
    assert_eq!(git.calls, ["env GIT_DEFAULT_BRANCH", "git_branches /repo"]);

    let (rows, _) = zdeck::complete(
        &instance,
        &mut vm,
        &mut git,
        context(&["git"], "s"),
        Limits::default(),
    )
    .unwrap();
    assert_eq!(values(&rows), ["status", "switch"]);
    assert!(rows.iter().all(|row| row.kind == zdeck::Kind::Subcommand));
    assert_eq!(rows[1].description.as_deref(), Some("switch branches"));
}

fn zdeck_stepped(zdeck_src: &str, completer: &str) {
    let program = compile(&[("zdeck_completer", completer), ("zdeck", zdeck_src)]);
    zdeck::verify(&program).unwrap();
    let instance = zdeck::deferred_linker::<()>()
        .unwrap()
        .instantiate(&program)
        .unwrap();
    let mut vm = Vm::new();
    zdeck::start_complete(&instance, &mut vm, context(&["git", "checkout"], ""), Limits::default())
        .unwrap();
    let mut seen = Vec::new();
    let rows = loop {
        match instance.resume(&mut vm, &mut (), 500).unwrap() {
            Step::Yielded => {}
            Step::HostCall(call) => {
                let call = zdeck::decode_pending_call(&instance, &call).unwrap();
                seen.push(call.name());
                let reply = match call {
                    zdeck::ExternCall::Env { name } => {
                        assert_eq!(name, "GIT_DEFAULT_BRANCH");
                        None::<String>.into_value()
                    }
                    zdeck::ExternCall::GitBranches { cwd } => {
                        assert_eq!(cwd, "/repo");
                        vec![s("spike"), s("main")].into_value()
                    }
                    zdeck::ExternCall::GitRemotes { .. } => panic!("unexpected git_remotes"),
                };
                instance.provide(&mut vm, Ok(reply.unwrap()), 0).unwrap();
            }
            Step::Done(outcome) => break zdeck::decode_complete_return(&outcome.value).unwrap(),
        }
    };
    assert_eq!(seen, ["zdeck.env", "zdeck.git_branches"]);
    assert_eq!(values(&rows), ["main", "spike"]);
    assert_eq!(rows[0].description.as_deref(), Some("default branch"));
}

/// The stepped-only bindings drive the plugin through `instantiate_deferred`.
fn zdeck_stepped_only(zdeck_src: &str, completer: &str) {
    let program = compile(&[("zdeck_completer", completer), ("zdeck", zdeck_src)]);
    let instance = zdeck_stepped::instantiate_deferred::<()>(&program).unwrap();
    let mut vm = Vm::new();
    let ctx = zdeck_stepped::Context {
        words: vec![s("git"), s("switch")],
        current: s(""),
        cwd: s("/r"),
    };
    zdeck_stepped::start_complete(&instance, &mut vm, ctx, Limits::default()).unwrap();
    let rows = loop {
        match instance.resume(&mut vm, &mut (), u64::MAX).unwrap() {
            Step::Yielded => {}
            Step::HostCall(call) => {
                let reply = match zdeck_stepped::decode_pending_call(&instance, &call).unwrap() {
                    zdeck_stepped::ExternCall::Env { .. } => None::<String>.into_value(),
                    zdeck_stepped::ExternCall::GitBranches { .. } => vec![s("dev")].into_value(),
                    zdeck_stepped::ExternCall::GitRemotes { .. } => panic!("unexpected git_remotes"),
                };
                instance.provide(&mut vm, Ok(reply.unwrap()), 0).unwrap();
            }
            Step::Done(outcome) => {
                break zdeck_stepped::decode_complete_return(&outcome.value).unwrap();
            }
        }
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].value, "dev");

    // The blocking-only bindings decode the result without the stepped helpers.
    let instance = zdeck_blocking::instantiate::<GitOnly>(&program).unwrap();
    let ctx = zdeck_blocking::Context {
        words: vec![s("git"), s("switch")],
        current: s(""),
        cwd: s("/r"),
    };
    let (rows, _) =
        zdeck_blocking::complete(&instance, &mut vm, &mut GitOnly, ctx, Limits::default()).unwrap();
    assert_eq!(rows.iter().map(|r| r.value.as_str()).collect::<Vec<_>>(), ["main"]);
}

struct GitOnly;

impl zdeck_blocking::Externs for GitOnly {
    fn git_branches(&mut self, _ctx: &mut HostCtx<'_>, _cwd: String) -> Result<Vec<String>, HostError> {
        Ok(vec![s("main")])
    }

    fn git_remotes(&mut self, _ctx: &mut HostCtx<'_>, _cwd: String) -> Result<Vec<String>, HostError> {
        Ok(Vec::new())
    }

    fn env(&mut self, _ctx: &mut HostCtx<'_>, _name: String) -> Result<Option<String>, HostError> {
        Ok(None)
    }
}

/// `INTERFACE_SOURCE` and `reachable_capabilities` describe the plugin without running it.
fn zdeck_capabilities(zdeck_src: &str, completer: &str) {
    assert_eq!(zdeck::INTERFACE_SOURCE, zdeck_src);
    assert_eq!(zdeck_stepped::INTERFACE_SOURCE, zdeck_src);
    // A host can compile plugins against the embedded interface.
    let program = compile(&[("zdeck_completer", completer), ("zdeck", zdeck::INTERFACE_SOURCE)]);
    zdeck::verify(&program).unwrap();
    assert_eq!(
        zdeck::reachable_capabilities(&program, "complete"),
        Some(vec![
            zdeck::Capability::GitBranches,
            zdeck::Capability::GitRemotes,
            zdeck::Capability::Env,
        ])
    );
    assert_eq!(zdeck::reachable_capabilities(&program, "missing"), None);
    assert_eq!(
        zdeck::Capability::ALL,
        [zdeck::Capability::GitBranches, zdeck::Capability::GitRemotes, zdeck::Capability::Env]
    );
    for cap in zdeck::Capability::ALL {
        assert_eq!(zdeck::Capability::from_name(cap.name()), Some(*cap));
        assert_eq!(zdeck::Capability::from_short_name(cap.short_name()), Some(*cap));
        assert_eq!(cap.to_string(), cap.name());
    }
    assert_eq!(zdeck::Capability::GitBranches.short_name(), "git_branches");
    assert_eq!(zdeck::Capability::GitBranches.to_string(), "zdeck.git_branches");
    assert_eq!(zdeck::Capability::from_short_name("zdeck.git_branches"), None);
    assert_eq!(zdeck::Capability::Env.name(), "zdeck.env");
    assert_eq!(zdeck::Capability::from_name("zdeck.secret"), None);

    let pure = compile(&[("plain", "import zdeck\npub fn main() -> Int { 1 }\n"), ("zdeck", zdeck_src)]);
    assert_eq!(zdeck::reachable_capabilities(&pure, "main"), Some(Vec::new()));
}

fn zdeck_metadata(zdeck_src: &str) {
    let plugin = |source| compile(&[("plugin", source), ("zdeck", zdeck_src)]);
    let program = plugin(EMPTY_COMPLETER);
    zdeck_stepped::verify(&program).unwrap();
    assert_eq!(zdeck_stepped::commands(&program), None);

    let source = format!("{EMPTY_COMPLETER}\npub const COMMANDS: List<String> = [\"git\", \"gh\"]\n");
    let program = plugin(&source);
    zdeck_stepped::verify(&program).unwrap();
    assert_eq!(zdeck_stepped::commands(&program), Some(vec![s("git"), s("gh")]));

    let source = format!("{EMPTY_COMPLETER}\npub const COMMANDS: Int = 1\n");
    let program = plugin(&source);
    assert_eq!(zdeck_stepped::commands(&program), None);
    assert_eq!(
        zdeck_stepped::verify(&program),
        Err(zdeck_stepped::ContractError::ConstTypeMismatch {
            name: "COMMANDS",
            expected: "List<String>",
            actual: s("Int"),
        })
    );
}

fn required_metadata() {
    let program = compile(&[("plugin", "const VERSION: Int = 99\n")]);
    let missing = metadata::ContractError::MissingConst { name: "VERSION", expected: "Int" };
    assert_eq!(metadata::verify(&program), Err(missing.clone()));
    assert_eq!(metadata::version(&program), Err(missing));

    let program = compile(&[("plugin", "pub const VERSION: String = \"v7\"\n")]);
    let mismatch = metadata::ContractError::ConstTypeMismatch {
        name: "VERSION",
        expected: "Int",
        actual: s("String"),
    };
    assert_eq!(metadata::verify(&program), Err(mismatch.clone()));
    assert_eq!(metadata::version(&program), Err(mismatch));

    let program = compile(&[("plugin", r#"
pub const VERSION: Int = 7
pub const ENABLED: Bool = true
pub const RATE: Float = 1.5
pub const NAME: String = "example"
pub const ALIASES: List<String> = ["one", "two"]
pub const TYPE: Unit = ()
pub const VERIFY: String = "verify"
"#)]);
    metadata::verify(&program).unwrap();
    assert_eq!(metadata::version(&program), Ok(7));
    assert_eq!(metadata::enabled(&program), Ok(true));
    assert_eq!(metadata::rate(&program), Ok(1.5));
    assert_eq!(metadata::name(&program), Ok(s("example")));
    assert_eq!(metadata::aliases(&program), Ok(vec![s("one"), s("two")]));
    assert_eq!(metadata::r#type(&program), Some(()));
    assert_eq!(metadata::verify_2(&program), Some(s("verify")));
}

fn zdeck_mismatches(zdeck_src: &str) {
    // The export returns the wrong type.
    let program = compile(&[
        ("bad", "import zdeck\npub fn complete(ctx: zdeck.Context) -> List<String> { [] }\n"),
        ("zdeck", zdeck_src),
    ]);
    let err = zdeck::verify(&program).unwrap_err();
    assert_eq!(
        err.to_string(),
        "export `complete` has signature `(zdeck.Context) -> List<String>`, \
         but the contract expects `(zdeck.Context) -> List<zdeck.Candidate>`"
    );
    assert!(matches!(
        zdeck::instantiate::<Git>(&program),
        Err(zdeck::BindError::Verify(_))
    ));
    assert!(matches!(
        zdeck_interface::verify(&program),
        Err(zdeck_interface::ContractError::Signature(_))
    ));

    // The export is missing.
    let program = compile(&[
        ("bad", "import zdeck\npub fn other() -> Int { 1 }\n"),
        ("zdeck", zdeck_src),
    ]);
    let err = zdeck::verify(&program).unwrap_err();
    assert!(err.to_string().contains("does not export `complete`"), "{err}");

    // The plugin was built against a drifted interface: same names, different field type.
    let drifted = zdeck_src.replace("weight: Int = 0", "weight: Float = 0.0");
    assert_ne!(drifted, zdeck_src);
    let program = compile(&[("plugin", EMPTY_COMPLETER), ("zdeck", &drifted)]);
    let err = zdeck::verify(&program).unwrap_err();
    assert_eq!(
        err.to_string(),
        "type `zdeck.Candidate` of export `complete` is \
         `record { value: String, description: Option<String>, kind: zdeck.Kind, weight: Float }`, \
         but the contract expects \
         `record { value: String, description: Option<String>, kind: zdeck.Kind, weight: Int }`"
    );
    let err = zdeck::instantiate::<Git>(&program).err().unwrap();
    assert!(err.to_string().starts_with("plugin does not match the contract: "), "{err}");

    // An extern changed its signature.
    let drifted = zdeck_src.replace(
        "pub extern fn env(name: String) -> Option<String>",
        "pub extern fn env(name: String) -> String",
    );
    assert_ne!(drifted, zdeck_src);
    let program = compile(&[("plugin", EMPTY_COMPLETER), ("zdeck", &drifted)]);
    let err = zdeck::verify(&program).unwrap_err();
    assert_eq!(
        err.to_string(),
        "extern `zdeck.env` has signature `(String) -> String`, \
         but the contract expects `(String) -> Option<String>`"
    );
    assert!(zdeck_interface::verify(&program).is_err());

    // The plugin imports an extern this interface does not have.
    let extended = format!("{zdeck_src}\npub extern fn secret() -> String\n");
    let program = compile(&[("plugin", EMPTY_COMPLETER), ("zdeck", &extended)]);
    let err = zdeck::verify(&program).unwrap_err();
    assert!(err.to_string().contains("extern `zdeck.secret`"), "{err}");
}

fn lithra_package(lithra_src: &str, package: &str) {
    let program = compile(&[("lithra_package", package), ("lithra", lithra_src)]);
    let instance = lithra::instantiate::<Builder>(&program).unwrap();
    let mut vm = Vm::new();
    let mut builder = Builder { logs: Vec::new() };
    let target = lithra::Target {
        arch: lithra::Arch::X86_64,
        os: lithra::Os::Linux,
        musl: true,
    };
    let (built, _): (Result<lithra::Package, String>, morrow::RunStats) =
        lithra::package(&instance, &mut vm, &mut builder, target, Limits::default()).unwrap();
    let pkg = built.unwrap();
    assert_eq!(pkg.name, "ripgrep");
    assert_eq!(pkg.version, "14.1.1");
    assert_eq!(pkg.deps, ["pcre2@10.44"]);
    assert_eq!(
        pkg.env.get("RUSTFLAGS").map(String::as_str),
        Some("-C target-feature=+crt-static")
    );
    assert_eq!(
        pkg.steps,
        [
            lithra::Step::Cargo(vec![
                s("--release"),
                s("--locked"),
                s("--target=x86_64-unknown-linux-musl"),
                s("--jobs=16"),
            ]),
            lithra::Step::Install(s("target/x86_64-unknown-linux-musl/release/rg"), s("bin/rg")),
            lithra::Step::Install(s("doc/rg.1"), s("share/man/man1/rg.1")),
        ]
    );
    assert!(pkg.source.url.ends_with("/14.1.1.tar.gz"));
    assert_eq!(builder.logs.len(), 4);
    assert!(builder.logs[0].starts_with("step 1/3: cargo build --release"));

    let mac = lithra::Target {
        arch: lithra::Arch::Aarch64,
        os: lithra::Os::MacOs,
        musl: true,
    };
    let (built, _) = lithra::package(&instance, &mut vm, &mut builder, mac, Limits::default()).unwrap();
    assert_eq!(built, Err(s("musl targets are Linux-only")));
}

struct Edgy;

impl edgy::Externs for Edgy {
    fn r#dyn(&mut self, _ctx: &mut HostCtx<'_>, _c: i64, _w: String, _n: ()) -> Result<(), HostError> {
        Ok(())
    }

    fn fetch_all(&mut self, _ctx: &mut HostCtx<'_>) -> Result<Vec<edgy::Item>, HostError> {
        Ok(Vec::new())
    }

    fn hidden(&mut self, _ctx: &mut HostCtx<'_>, x: i64) -> Result<i64, HostError> {
        Ok(x + 41)
    }
}

fn edgy_names(interface: &str, plugin: &str) {
    use morrow::FromValue;

    let item = edgy::Item {
        r#unsafe: 1,
        r#ref: s("r"),
        r#move: 2.5,
        tags: [(3, s("three"))].into_iter().collect(),
        flag: (),
        nested: Some(Ok(vec![edgy::Shape::Circle(0.5), edgy::Shape::Empty, edgy::Shape::Pair(4, ())])),
    };
    let value = item.clone().into_value().unwrap();
    assert_eq!(edgy::Item::from_value(&value).unwrap(), item);
    assert!(edgy::Shape::from_value(&value).is_err());

    let program = compile(&[("edgy_plugin", plugin), ("edgy", interface)]);
    edgy::verify(&program).unwrap();
    let instance = edgy::instantiate::<Edgy>(&program).unwrap();
    let mut vm = Vm::new();
    let (map, _) = edgy::crate_(&instance, &mut vm, &mut Edgy, 7, (), item, Limits::default()).unwrap();
    assert_eq!(map.into_iter().collect::<Vec<_>>(), [(7, 2.5)]);
    let (externs, _) = edgy::linker_export(&instance, &mut vm, &mut Edgy, Limits::default()).unwrap();
    assert_eq!(externs, edgy::EdgyExterns { ctx: 42 });
    edgy::no_args(&instance, &mut vm, &mut Edgy, Limits::default()).unwrap();

    let program = compile(&[("plain", "pub fn main() -> Int { 1 }\n")]);
    bare::verify(&program).unwrap();
    let point = bare::Point { x: 1.0, y: -2.0 };
    assert_eq!(bare::Point::from_value(&point.clone().into_value().unwrap()).unwrap(), point);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let read = |path: &String| std::fs::read_to_string(path).unwrap();
    let zdeck_src = read(&args[0]);
    let completer = read(&args[1]);
    let lithra_src = read(&args[2]);
    let package = read(&args[3]);

    zdeck_blocking(&zdeck_src, &completer);
    zdeck_stepped(&zdeck_src, &completer);
    zdeck_mismatches(&zdeck_src);
    zdeck_stepped_only(&zdeck_src, &completer);
    zdeck_capabilities(&zdeck_src, &completer);
    zdeck_metadata(&zdeck_src);
    required_metadata();
    lithra_package(&lithra_src, &package);
    edgy_names(&read(&args[4]), &read(&args[5]));
    println!("harness ok");
}
"##;

#[test]
fn generated_bindings_drive_real_plugins() {
    let dir = scratch("harness");
    generate(&dir);
    let main = dir.join("main.rs");
    fs::write(&main, HARNESS).unwrap();
    let binary = dir.join("harness");
    compile(&rustc(), &main, "bin", &binary, &["-D", "warnings"]);
    let out = Command::new(&binary)
        .args([
            example("zdeck.mr"),
            example("zdeck_completer.mr"),
            example("lithra.mr"),
            example("lithra_package.mr"),
            dir.join("edgy.mr"),
            dir.join("edgy_plugin.mr"),
        ])
        .output()
        .expect("run the harness");
    assert_exit(&out, 0);
    assert_eq!(text(&out.stdout), "harness ok\n");
}
