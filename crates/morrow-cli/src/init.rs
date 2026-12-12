//! `morrow init`: scaffold a host application that embeds Morrow plugins.
//!
//! Scaffolding is a pure file plan. [`plan`] builds every file in memory: the manifest, the
//! typed host interface, bindings rendered by the same code as `morrow bindgen`, the sample
//! plugin, the host application, the permission baseline, and transcripts recorded by running
//! the sample plugin in-process against a stub host. Only [`init`] touches the filesystem,
//! and only after checking that nothing would be overwritten without `--force`.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    CompileOptions, HostError, HostValue, Limits, Linker, Program, ReachSnapshot, SourceSet, Vm,
};
use morrow_core::json::JsonWriter;

use crate::args::{
    BindgenArgs, BindgenLang, BindgenMode, InitArgs, InitHost, InitTemplate, Lib, is_project_name,
};
use crate::bindgen;
use crate::report::{self, Failure};

/// Import name of the host interface module in every scaffold.
const INTERFACE_MODULE: &str = "host";
const INTERFACE_PATH: &str = "interfaces/host.mr";
/// Module name of the sample plugin: the file stem, as the CLI names it.
const PLUGIN_MODULE: &str = "sample";
const PLUGIN_PATH: &str = "plugins/sample.mr";
/// Project name when neither `--name` nor a directory gives one.
const DEFAULT_NAME: &str = "morrow-plugin";
/// Line replaced by the template's host code in a host application skeleton.
const HOST_MARKER: &str = "// @@HOST@@";
/// Line replaced by the template's extra tests in the Rust skeleton.
const HOST_TESTS_MARKER: &str = "    // @@HOST_TESTS@@\n";

/// One file of the plan, relative to the project directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub rel_path: String,
    pub content: String,
}

/// Everything `morrow init` would write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitPlan {
    pub host: InitHost,
    pub template: InitTemplate,
    pub name: String,
    pub files: Vec<PlannedFile>,
}

impl InitPlan {
    fn add(&mut self, rel_path: &str, content: impl Into<String>) {
        self.files.push(PlannedFile {
            rel_path: rel_path.to_owned(),
            content: content.into(),
        });
    }
}

pub fn init(args: &InitArgs) -> Result<(), Failure> {
    let (dir, name) = target(args);
    let plan = plan(args.host, args.template, &name)?;
    let existing: Vec<&str> = plan
        .files
        .iter()
        .filter(|file| dir.join(&file.rel_path).exists())
        .map(|file| file.rel_path.as_str())
        .collect();
    if !existing.is_empty() && !args.force {
        return Err(Failure::Error(format!(
            "`{}` already contains {}; pass --force to overwrite",
            dir.display(),
            existing
                .iter()
                .map(|path| format!("`{path}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    if !args.dry_run {
        write_plan(&dir, &plan)?;
    }
    let text = if args.json {
        plan_json(&plan, &dir, args.dry_run)
    } else {
        plan_text(&plan, &dir, args.dry_run)
    };
    report::stdout(&text)
}

/// The project directory and name from `[dir]` and `--name`.
fn target(args: &InitArgs) -> (PathBuf, String) {
    match (&args.dir, &args.name) {
        (Some(dir), Some(name)) => (dir.clone(), name.clone()),
        (Some(dir), None) => (dir.clone(), name_of_dir(dir)),
        (None, Some(name)) => (PathBuf::from(name), name.clone()),
        (None, None) => (PathBuf::from("."), String::from(DEFAULT_NAME)),
    }
}

/// A project name derived from a directory's last component, or the default.
fn name_of_dir(dir: &Path) -> String {
    let base = if dir.file_name().is_some() {
        Some(dir.to_path_buf())
    } else {
        std::env::current_dir().ok().map(|cwd| cwd.join(dir))
    };
    let raw = base
        .as_deref()
        .and_then(|path| {
            path.canonicalize()
                .ok()
                .or_else(|| Some(path.to_path_buf()))
        })
        .and_then(|path| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let mut name = String::new();
    for c in raw.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            name.push(c);
        } else if !name.is_empty() && !name.ends_with('-') {
            name.push('-');
        }
    }
    let name = name.trim_end_matches('-').to_owned();
    if is_project_name(&name) {
        name
    } else {
        String::from(DEFAULT_NAME)
    }
}

fn write_plan(dir: &Path, plan: &InitPlan) -> Result<(), Failure> {
    for file in &plan.files {
        let path = dir.join(&file.rel_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                Failure::Error(format!("cannot create `{}`: {err}", parent.display()))
            })?;
        }
        fs::write(&path, &file.content)
            .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    }
    Ok(())
}

fn plan_json(plan: &InitPlan, dir: &Path, dry_run: bool) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"ok\":true,\"host\":");
    w.push_str(plan.host.name());
    w.push_raw(",\"template\":");
    w.push_str(plan.template.name());
    w.push_raw(",\"name\":");
    w.push_str(&plan.name);
    w.push_raw(",\"dir\":");
    w.push_str(&dir.display().to_string());
    w.push_raw(",\"dry_run\":");
    w.push_bool(dry_run);
    w.push_raw(",\"files\":[");
    for (i, file) in plan.files.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"path\":");
        w.push_str(&file.rel_path);
        w.push_raw(",\"bytes\":");
        w.push_u64(u64::try_from(file.content.len()).unwrap_or(u64::MAX));
        w.push_char('}');
    }
    w.push_raw("]}");
    let mut text = w.into_string();
    text.push('\n');
    text
}

fn plan_text(plan: &InitPlan, dir: &Path, dry_run: bool) -> String {
    let mut out = String::new();
    let verb = if dry_run { "Would create" } else { "Created" };
    let _ = writeln!(
        out,
        "{verb} the {} {} project `{}` in {}:",
        plan.host.name(),
        plan.template.name(),
        plan.name,
        dir.display()
    );
    for file in &plan.files {
        let _ = writeln!(out, "  {}", file.rel_path);
    }
    if dry_run {
        out.push_str("\nNothing was written (--dry-run).\n");
        return out;
    }
    out.push_str("\nNext:\n");
    if dir != Path::new(".") {
        let _ = writeln!(out, "  cd {}", dir.display());
    }
    out.push_str("  morrow test plugins/sample.mr\n");
    out.push_str(
        "  morrow impact --against traces/ --baseline permissions.reach.json plugins/sample.mr\n",
    );
    let _ = writeln!(out, "  {}", run_command(plan.host));
    out.push_str("See README.md for the full tour.\n");
    out
}

// ----- the plan -------------------------------------------------------------------------

/// Every file of a `(host, template)` project named `name`, built in memory.
pub fn plan(host: InitHost, template: InitTemplate, name: &str) -> Result<InitPlan, Failure> {
    let files = TemplateFiles::of(template);
    let mut plan = InitPlan {
        host,
        template,
        name: name.to_owned(),
        files: Vec::new(),
    };
    plan.add("morrow.toml", manifest(name));
    plan.add(INTERFACE_PATH, files.interface);
    plan.add(PLUGIN_PATH, files.plugin);
    plan.add(bindings_path(host), bindings(host, files.interface)?);
    add_host_app(&mut plan, host, &files, name);

    let program = compile_sample(files.interface, files.plugin)?;
    let mut reach = ReachSnapshot::from_program(&program).to_json();
    reach.push('\n');
    plan.add("permissions.reach.json", reach);
    for (file, transcript) in record_traces(template, &program)? {
        plan.add(&format!("traces/{file}"), transcript);
    }
    plan.add("README.md", readme(host, template, name));
    plan.add(".gitignore", gitignore(host));
    Ok(plan)
}

/// The Morrow sources of one template.
struct TemplateFiles {
    interface: &'static str,
    plugin: &'static str,
    rust_host: &'static str,
    rust_tests: &'static str,
    go_host: &'static str,
    ts_host: &'static str,
    py_host: &'static str,
}

impl TemplateFiles {
    const fn of(template: InitTemplate) -> Self {
        match template {
            InitTemplate::Plugin => Self {
                interface: include_str!("init/templates/plugin/host.mr"),
                plugin: include_str!("init/templates/plugin/sample.mr"),
                rust_host: include_str!("init/templates/plugin/host.rs"),
                rust_tests: "",
                go_host: include_str!("init/templates/plugin/host.go"),
                ts_host: include_str!("init/templates/plugin/host.ts"),
                py_host: include_str!("init/templates/plugin/host.py"),
            },
            InitTemplate::Rules => Self {
                interface: include_str!("init/templates/rules/host.mr"),
                plugin: include_str!("init/templates/rules/sample.mr"),
                rust_host: include_str!("init/templates/rules/host.rs"),
                rust_tests: "",
                go_host: include_str!("init/templates/rules/host.go"),
                ts_host: include_str!("init/templates/rules/host.ts"),
                py_host: include_str!("init/templates/rules/host.py"),
            },
            InitTemplate::Agent => Self {
                interface: include_str!("init/templates/agent/host.mr"),
                plugin: include_str!("init/templates/agent/sample.mr"),
                rust_host: include_str!("init/templates/agent/host.rs"),
                rust_tests: include_str!("init/templates/agent/host_tests.rs"),
                go_host: include_str!("init/templates/agent/host.go"),
                ts_host: include_str!("init/templates/agent/host.ts"),
                py_host: include_str!("init/templates/agent/host.py"),
            },
        }
    }
}

fn manifest(name: &str) -> String {
    format!(
        "# Morrow project manifest: `morrow check`, `test`, `reach`, `replay`, and `impact` read it.\n\
         [package]\n\
         name = \"{name}\"\n\
         morrow = \"{}\"\n\
         \n\
         # `import host` in a plugin resolves to the typed host interface.\n\
         [libs]\n\
         host = \"{INTERFACE_PATH}\"\n\
         \n\
         # Default budget of every run; the host application uses the same values.\n\
         [limits]\n\
         fuel = 100000\n\
         memory = 1048576\n\
         depth = 64\n",
        morrow_version()
    )
}

/// `major.minor` of this CLI, the version scaffolds depend on.
fn morrow_version() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let mut parts = version.split('.');
    match (parts.next(), parts.next()) {
        (Some(major), Some(minor)) => format!("{major}.{minor}"),
        _ => version.to_owned(),
    }
}

/// Package name for Cargo, Go, npm, and Python: the project name in lowercase.
fn package_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

const fn bindings_path(host: InitHost) -> &'static str {
    match host {
        InitHost::Rust => "src/bindings.rs",
        InitHost::Go => "bindings/bindings.go",
        InitHost::TypeScript => "src/bindings.ts",
        InitHost::Python => "src/bindings.py",
    }
}

const fn bindgen_lang(host: InitHost) -> BindgenLang {
    match host {
        InitHost::Rust => BindgenLang::Rust,
        InitHost::Go => BindgenLang::Go,
        InitHost::TypeScript => BindgenLang::TypeScript,
        InitHost::Python => BindgenLang::Python,
    }
}

/// The `morrow bindgen` arguments that regenerate the scaffolded bindings.
fn bindgen_args(host: InitHost) -> BindgenArgs {
    BindgenArgs {
        lang: bindgen_lang(host),
        mode: BindgenMode::default(),
        serde: false,
        package: matches!(host, InitHost::Go).then(|| String::from("bindings")),
        namespace: None,
        interface: Lib {
            name: String::from(INTERFACE_MODULE),
            path: PathBuf::from(INTERFACE_PATH),
        },
        exports: None,
        libs: Vec::new(),
        out: Some(PathBuf::from(bindings_path(host))),
        check: None,
    }
}

/// The exact `morrow bindgen` command line for `bindgen_args(host)`.
fn bindgen_command(host: InitHost, flag: &str) -> String {
    let package = if matches!(host, InitHost::Go) {
        " --package bindings"
    } else {
        ""
    };
    format!(
        "morrow bindgen --lang {}{package} --interface {INTERFACE_MODULE}={INTERFACE_PATH} {flag} {}",
        bindgen_lang(host).name(),
        bindings_path(host)
    )
}

/// Bindings rendered in-process by `morrow bindgen`'s own renderer.
fn bindings(host: InitHost, interface: &str) -> Result<String, Failure> {
    bindgen::render_source(&bindgen_args(host), interface)
}

fn add_host_app(plan: &mut InitPlan, host: InitHost, files: &TemplateFiles, name: &str) {
    let package = package_name(name);
    let fill = |text: &str| {
        text.replace("{{name}}", name)
            .replace("{{package}}", &package)
            .replace("{{morrow_version}}", &morrow_version())
            .replace("{{morrow_release}}", env!("CARGO_PKG_VERSION"))
    };
    match host {
        InitHost::Rust => {
            plan.add(
                "Cargo.toml",
                fill(include_str!("init/templates/rust/Cargo.toml.in")),
            );
            let main = fill(include_str!("init/templates/rust/main.rs"))
                .replace(HOST_MARKER, files.rust_host.trim_end())
                .replace(HOST_TESTS_MARKER, files.rust_tests);
            plan.add("src/main.rs", main);
        }
        InitHost::Go => {
            plan.add("go.mod", fill(include_str!("init/templates/go/go.mod")));
            let main = fill(include_str!("init/templates/go/main.go"))
                .replace(HOST_MARKER, files.go_host.trim_end());
            plan.add("main.go", main);
        }
        InitHost::TypeScript => {
            plan.add(
                "package.json",
                fill(include_str!("init/templates/ts/package.json")),
            );
            plan.add(
                "tsconfig.json",
                include_str!("init/templates/ts/tsconfig.json"),
            );
            let main = fill(include_str!("init/templates/ts/index.ts"))
                .replace(HOST_MARKER, files.ts_host.trim_end());
            plan.add("src/index.ts", main);
        }
        InitHost::Python => {
            plan.add(
                "pyproject.toml",
                fill(include_str!("init/templates/python/pyproject.toml")),
            );
            let main = fill(include_str!("init/templates/python/main.py"))
                .replace("# @@HOST@@", files.py_host.trim_end());
            plan.add("main.py", main);
        }
    }
}

const fn run_command(host: InitHost) -> &'static str {
    match host {
        InitHost::Rust => "cargo run",
        InitHost::Go => "go run .",
        InitHost::TypeScript => "npm start",
        InitHost::Python => "python3 main.py",
    }
}

fn gitignore(host: InitHost) -> String {
    let extra = match host {
        InitHost::Rust => "/target/\n",
        InitHost::Go => "",
        InitHost::TypeScript => "node_modules/\n",
        InitHost::Python => "__pycache__/\n",
    };
    format!(
        "# The host rewrites it on every call. Copy a run worth keeping to another name in traces/.\n\
         traces/latest.json\n{extra}"
    )
}

// ----- in-process compilation and recording ---------------------------------------------

/// The sample plugin compiled exactly as `morrow check` compiles it inside the project.
fn compile_sample(interface: &str, plugin: &str) -> Result<Arc<Program>, Failure> {
    let mut sources = SourceSet::new();
    // The entry module first, then its libraries: the order `morrow check` loads them in,
    // which the program digest of the recorded transcripts depends on.
    sources
        .add(PLUGIN_MODULE, plugin)
        .and_then(|_| sources.add(INTERFACE_MODULE, interface))
        .map_err(|err| Failure::Error(format!("cannot load the template: {err}")))?;
    morrow::compile_with_options(&sources, PLUGIN_MODULE, &CompileOptions::default()).map_err(
        |err| {
            report::diagnostics(&err, &sources, false, "compile");
            Failure::Error(String::from("the built-in template does not compile"))
        },
    )
}

fn s(text: &str) -> HostValue {
    HostValue::String(text.to_owned())
}

fn variant(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: variant_name.to_owned(),
        fields,
    }
}

fn tag(type_name: &str, variant_name: &str) -> HostValue {
    variant(type_name, variant_name, Vec::new())
}

fn record(type_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Record {
        type_name: type_name.to_owned(),
        fields,
    }
}

fn some(value: HostValue) -> HostValue {
    variant("Option", "Some", vec![value])
}

fn none() -> HostValue {
    tag("Option", "None")
}

fn ok(value: HostValue) -> HostValue {
    variant("Result", "Ok", vec![value])
}

fn strings(items: &[&str]) -> HostValue {
    HostValue::List(items.iter().map(|item| s(item)).collect())
}

/// One recorded run: the trace file name, the export, its arguments, and the stub host's
/// fixed reply to every extern it may call. The replies match the scaffolded host app.
struct Trace {
    file: &'static str,
    export: &'static str,
    args: Vec<HostValue>,
    replies: Vec<(&'static str, HostValue)>,
}

fn traces(template: InitTemplate) -> Vec<Trace> {
    match template {
        InitTemplate::Plugin => vec![Trace {
            file: "sample.json",
            export: "complete",
            args: vec![record(
                "host.Context",
                vec![strings(&["git", "switch"]), s(""), s("/repo")],
            )],
            replies: vec![
                (
                    "host.git_branches",
                    strings(&["main", "feature/login", "fix-typo"]),
                ),
                ("host.env", none()),
            ],
        }],
        InitTemplate::Rules => {
            let order = |id: &str, tier: &str, sku: &str, quantity, cents, coupon| {
                let line = record(
                    "host.Line",
                    vec![s(sku), HostValue::Int(quantity), HostValue::Int(cents)],
                );
                record(
                    "host.Order",
                    vec![
                        s(id),
                        tag("host.Tier", tier),
                        s("DE"),
                        HostValue::List(vec![line]),
                        coupon,
                    ],
                )
            };
            let replies = || {
                vec![
                    ("host.coupon_percent", some(HostValue::Int(20))),
                    ("host.audit", HostValue::Unit),
                ]
            };
            vec![
                Trace {
                    file: "sample.json",
                    export: "price",
                    args: vec![order(
                        "O-1001",
                        "Gold",
                        "MUG-01",
                        2,
                        1250,
                        some(s("SPRING20")),
                    )],
                    replies: replies(),
                },
                Trace {
                    file: "order-1002.json",
                    export: "price",
                    args: vec![order("O-1002", "Standard", "TEE-02", 1, 1900, none())],
                    replies: replies(),
                },
            ]
        }
        InitTemplate::Agent => {
            let ticket = |id: &str, priority: &str| {
                ok(record(
                    "host.Ticket",
                    vec![
                        s(id),
                        s("Where is my order?"),
                        tag("host.Priority", priority),
                        tag("host.Status", "Open"),
                        s("C-7"),
                    ],
                ))
            };
            let replies = |id: &str, priority: &str| {
                vec![
                    ("host.read_ticket", ticket(id, priority)),
                    ("host.latest_order", ok(some(s("is on its way")))),
                    ("host.post_reply", ok(s("R-1"))),
                    ("host.post_note", ok(s("N-1"))),
                ]
            };
            vec![
                Trace {
                    file: "sample.json",
                    export: "triage",
                    args: vec![s("T-1001")],
                    replies: replies("T-1001", "Normal"),
                },
                Trace {
                    file: "urgent.json",
                    export: "triage",
                    args: vec![s("T-1002")],
                    replies: replies("T-1002", "Urgent"),
                },
            ]
        }
    }
}

/// Run every trace of `template` against `program` with a stub host and record it.
fn record_traces(
    template: InitTemplate,
    program: &Arc<Program>,
) -> Result<Vec<(&'static str, String)>, Failure> {
    let mut out = Vec::new();
    for trace in traces(template) {
        let mut linker = Linker::<()>::new();
        for ext in &program.externs {
            let name = ext.qualified_name.clone();
            let reply = trace
                .replies
                .iter()
                .find(|(extern_name, _)| *extern_name == name)
                .map(|(_, reply)| reply.clone());
            linker
                .bind(name.clone(), move |_, (), _| {
                    reply.clone().ok_or_else(|| {
                        HostError::new(format!("the stub host does not answer `{name}`"))
                    })
                })
                .map_err(|err| Failure::Error(format!("cannot link the template: {err}")))?;
        }
        let instance = linker
            .instantiate(program)
            .map_err(|err| Failure::Error(format!("cannot link the template: {err}")))?;
        let (result, transcript) = instance
            .record(
                &mut Vm::new(),
                &mut (),
                trace.export,
                &trace.args,
                Limits::default(),
            )
            .map_err(|err| Failure::Error(format!("cannot record `{}`: {err}", trace.file)))?;
        result.map_err(|trap| {
            Failure::Error(format!("recording `{}` trapped: {trap}", trace.file))
        })?;
        let mut json = transcript.to_json();
        json.push('\n');
        out.push((trace.file, json));
    }
    Ok(out)
}

// ----- README ---------------------------------------------------------------------------

struct HostDocs {
    title: &'static str,
    app: &'static str,
    setup: &'static str,
    run: &'static str,
    watch: &'static str,
    check: &'static str,
    /// How to check the `traces/latest.json` this host records.
    latest: &'static str,
}

const fn host_docs(host: InitHost) -> HostDocs {
    match host {
        InitHost::Rust => HostDocs {
            title: "Rust",
            app: "`Cargo.toml`, `src/main.rs`",
            setup: "",
            run: "cargo run",
            watch: "cargo run -- --watch",
            check: "cargo test",
            latest: "Each call is recorded to `traces/latest.json`; replay it exactly with \
                     `morrow replay plugins/sample.mr traces/latest.json`.",
        },
        InitHost::Go => HostDocs {
            title: "Go",
            app: "`go.mod`, `main.go`",
            setup: "Build the C library in a Morrow checkout with `cargo build --release -p morrow-ffi`. \
                    The downloaded Go module lacks the sibling C headers. Back in the generated \
                    project, point cgo at both the header directory and the library. Replace \
                    `/path/to/morrow` with the checkout path.\n\n\
                    ```sh\n\
                    export CGO_CFLAGS=-I/path/to/morrow/c/include\n\
                    export CGO_LDFLAGS=/path/to/morrow/target/release/libmorrow_ffi.a\n\
                    export GOFLAGS=-tags=morrow_external\n\
                    go mod tidy\n\
                    ```\n",
            run: "go run .",
            watch: "go run . --watch",
            check: "go vet ./...",
            latest: "Each call is recorded to `traces/latest.json`; replay it exactly with \
                     `morrow replay plugins/sample.mr traces/latest.json`.",
        },
        InitHost::TypeScript => HostDocs {
            title: "TypeScript",
            app: "`package.json`, `tsconfig.json`, `src/index.ts`",
            setup: "The host runs on Node.js 23.6 or newer, which runs TypeScript directly. \
                    `@morrow-lang/morrow` runs Morrow in WebAssembly; set `MORROW_WASM` if \
                    `morrow.wasm` is not in the package root.\n\n\
                    `@morrow-lang/morrow` is not on the npm registry yet, so a plain \
                    `npm install` fails. Build the package in a Morrow checkout and install it \
                    from there:\n\n\
                    ```sh\n\
                    cargo build --target wasm32-unknown-unknown --profile size -p morrow-wasm\n\
                    cp target/wasm32-unknown-unknown/size/morrow_wasm.wasm js/morrow.wasm\n\
                    # then, in this project:\n\
                    npm install /path/to/morrow/js\n\
                    ```\n",
            run: "npm start",
            watch: "npm start -- --watch",
            check: "npm run typecheck",
            latest: "Each call is recorded to `traces/latest.json`, and `morrow impact \
                     --against traces/` replays it. `morrow replay` refuses it: the \
                     WebAssembly runtime registers modules in a different order than the CLI, \
                     so the program digest differs even though every call, value, and counter \
                     matches.",
        },
        InitHost::Python => HostDocs {
            title: "Python",
            app: "`pyproject.toml`, `main.py`",
            setup: "The `morrow` package loads the Morrow C library. It is not on PyPI yet, \
                    so install it from a Morrow checkout. Build the library there with \
                    `cargo build --release -p morrow-ffi`, then:\n\n\
                    ```sh\n\
                    pip install /path/to/morrow/python\n\
                    export MORROW_LIB=/path/to/morrow/target/release/libmorrow_ffi.so\n\
                    ```\n",
            run: "python3 main.py",
            watch: "python3 main.py --watch",
            check: "python3 -m py_compile main.py src/bindings.py",
            latest: "Each call is recorded to `traces/latest.json`; replay it exactly with \
                     `morrow replay plugins/sample.mr traces/latest.json`.",
        },
    }
}

struct TemplateDocs {
    what: &'static str,
    export: &'static str,
    traces: &'static str,
    workflow: &'static str,
}

const fn template_docs(template: InitTemplate) -> TemplateDocs {
    match template {
        InitTemplate::Plugin => TemplateDocs {
            what: "typed completion plugins: the host asks a plugin for completion rows and \
                   the plugin may read Git branches and environment variables through the host",
            export: "complete",
            traces: "`traces/sample.json` completes `git switch `",
            workflow: "Edit `plugins/sample.mr`, for example to give flags a weight, then check \
                       the change before the host loads it:\n\n\
                       ```sh\n\
                       morrow test plugins/sample.mr\n\
                       morrow impact --against traces/ --baseline permissions.reach.json plugins/sample.mr\n\
                       ```\n\n\
                       `morrow impact` replays every recorded request against the edited plugin, \
                       groups the requests whose answers changed, and reports any host function \
                       the plugin can newly reach. A `weight` outside 0 to 1000 is a compile \
                       error: `Weight` is a refined type in the interface.\n",
        },
        InitTemplate::Rules => TemplateDocs {
            what: "deterministic pricing rules: the host prices every order with the rules \
                   plugin, which declares its guarantees as `requires` and `ensures` contracts",
            export: "price",
            traces: "`traces/sample.json` and `traces/order-1002.json` are historical orders",
            workflow: "Raise shipping from 495 to 595 cents in a copy of the rules.\n\n\
                       ```sh\n\
                       cp plugins/sample.mr plugins/next.mr\n\
                       # In plugins/next.mr, set SHIPPING_CENTS to 595.\n\
                       morrow compare --fn quote plugins/sample.mr plugins/next.mr\n\
                       morrow impact --against traces/ --baseline permissions.reach.json plugins/next.mr\n\
                       ```\n\n\
                       Both commands exit with 1 when they find this change. `morrow compare` \
                       finds an empty order that now costs 595 cents instead of 495. If the \
                       search finds no difference, it exits with 0. Other inputs may still \
                       produce different results.\n\n\
                       Both sample orders pay shipping, so `morrow impact` reports \
                       `2 changed behavior` on a fresh project. Running the host adds a \
                       recording. Look for changes to `host.audit`, `shipping` and `total`. \
                       After a call's arguments change, Morrow reuses the recorded reply \
                       and marks later differences as uncertain.\n\n\
                       Add `--inspect g1` to see an example or `--save-test g1` to print a \
                       test that checks the original behavior.\n\n\
                       For a change the sample orders miss, start over with a fresh copy. \
                       Change `host.Tier::Gold => 5` to `host.Tier::Gold => 8`. The Gold \
                       order already gets 20% off with a coupon, so neither recorded total \
                       changes. Add `--cases 4096` to the compare command above to find a \
                       Gold order without a coupon that pays less.\n",
        },
        InitTemplate::Agent => TemplateDocs {
            what: "an AI support agent: the agent script reads tickets and answers them through \
                   tools the host exposes, behind the explicit `InternalNote` host policy",
            export: "triage",
            traces: "`traces/sample.json` is a normal ticket and `traces/urgent.json` an urgent one",
            workflow: "Edit a copy so the debugger can replay the original program.\n\n\
                       ```sh\n\
                       cp plugins/sample.mr plugins/next.mr\n\
                       # In plugins/next.mr, change Hi! to Hello! in the reply, leaving the test alone.\n\
                       morrow test plugins/next.mr\n\
                       morrow impact --against traces/ --baseline permissions.reach.json plugins/next.mr\n\
                       morrow replay --debug plugins/sample.mr traces/urgent.json\n\
                       ```\n\n\
                       Changing the reply text fails `morrow test` because the sample test \
                       checks the exact greeting. `morrow impact` reports the changed \
                       `host.post_reply` body for the normal ticket and exits with 1. \
                       Update the test if you want to keep the new greeting.\n\n\
                       Try deleting `visibility: host.Visibility::Internal` from the urgent \
                       branch: `morrow check` rejects the script, because the `InternalNote` \
                       policy proves an escalation could become public. `morrow reach` shows the \
                       agent cannot call `host.delete_customer`, and the host refuses any \
                       version that could.\n",
        },
    }
}

fn readme(host: InitHost, template: InitTemplate, name: &str) -> String {
    let h = host_docs(host);
    let t = template_docs(template);
    let bindings = bindings_path(host);
    let export = t.export;
    let mut out = String::new();
    let _ = write!(
        out,
        "# {name}\n\n\
         A {title} application that embeds [Morrow](https://morrow-lang.org) for {what}. \
         `morrow init --host {host_name} --template {template_name}` generated it.\n\n\
         ## What is here\n\n\
         | Path | What it is |\n\
         | --- | --- |\n\
         | `morrow.toml` | The project manifest: `import host` resolves to the interface, and `[limits]` sets the default fuel, memory, and call depth. |\n\
         | `{INTERFACE_PATH}` | The typed host interface: records with defaults, refined types, the externs the host implements, and the `expect pub fn {export}` contract every plugin must meet. |\n\
         | `{bindings}` | Typed {title} bindings generated from the interface. Regenerate them instead of editing them. |\n\
         | `{PLUGIN_PATH}` | The sample plugin, with a `uses [...]` capability ceiling and `test` blocks that mock every host function. |\n\
         | {app} | The host application: typed calls through the bindings, a transactional live reloader, a permission check, and transcript recording. |\n\
         | `permissions.reach.json` | The permission baseline: every host function each export may call. |\n\
         | `traces/` | Recorded runs: {traces}. The host adds `traces/latest.json` on every call. |\n\n\
         ## Check the plugin\n\n\
         ```sh\n\
         morrow check {PLUGIN_PATH}\n\
         morrow test {PLUGIN_PATH}\n\
         morrow reach {PLUGIN_PATH}\n\
         morrow replay {PLUGIN_PATH} traces/sample.json\n\
         morrow replay --debug {PLUGIN_PATH} traces/sample.json\n\
         morrow impact --against traces/ --baseline permissions.reach.json {PLUGIN_PATH}\n\
         ```\n\n\
         `morrow replay` reruns a recorded call without the host and fails on the first \
         difference; `--debug` steps through it forwards and backwards. `morrow impact` replays \
         every trace against the current plugin and compares its permissions with the baseline.\n\n\
         ## Run the host\n\n\
         {setup}\n\
         ```sh\n\
         {run}\n\
         {watch}\n\
         {check}\n\
         ```\n\n\
         The host loads `{PLUGIN_PATH}` through a transactional reloader. A new version replaces \
         the running one only after every step passes: the source changed, it compiles, it \
         matches the interface contract, `{export}` reaches only host functions inside the \
         host's ceiling, and the plugin's own tests pass. If any step fails, the previous \
         version keeps serving. {latest}\n\n\
         With `--watch`, the host keeps running and reloads the plugin whenever the file changes.\n\n\
         ## Change the plugin safely\n\n\
         {workflow}\n\
         ## Change the interface\n\n\
         After editing `{INTERFACE_PATH}`, regenerate the bindings and review the new \
         permission baseline:\n\n\
         ```sh\n\
         {regenerate}\n\
         {check_bindings}\n\
         morrow reach --json {PLUGIN_PATH} > permissions.reach.json\n\
         ```\n",
        title = h.title,
        what = t.what,
        host_name = host.name(),
        template_name = template.name(),
        app = h.app,
        traces = t.traces,
        setup = h.setup,
        run = h.run,
        watch = h.watch,
        check = h.check,
        latest = h.latest,
        workflow = t.workflow,
        regenerate = bindgen_command(host, "--out"),
        check_bindings = bindgen_command(host, "--check"),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `text` still contains a `{{placeholder}}`.
    fn has_placeholder(text: &str) -> bool {
        text.split("{{").skip(1).any(|rest| {
            rest.split_once("}}").is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_lowercase() || c == '_')
            })
        })
    }

    #[test]
    fn derives_project_names_from_directories() {
        assert_eq!(name_of_dir(Path::new("demo")), "demo");
        assert_eq!(name_of_dir(Path::new("out/My Plugin!")), "My-Plugin");
        assert_eq!(name_of_dir(Path::new("9lives")), DEFAULT_NAME);
    }

    #[test]
    fn every_plan_is_complete_and_unique() {
        for host in InitHost::ALL {
            for template in InitTemplate::ALL {
                let plan = plan(host, template, "demo").unwrap();
                let mut paths: Vec<&str> = plan.files.iter().map(|f| f.rel_path.as_str()).collect();
                for required in [
                    "morrow.toml",
                    INTERFACE_PATH,
                    PLUGIN_PATH,
                    bindings_path(host),
                    "permissions.reach.json",
                    "traces/sample.json",
                    "README.md",
                ] {
                    assert!(
                        paths.contains(&required),
                        "{host:?} {template:?}: {required}"
                    );
                }
                let count = paths.len();
                paths.sort_unstable();
                paths.dedup();
                assert_eq!(paths.len(), count, "{host:?} {template:?}: duplicate paths");
                for file in &plan.files {
                    assert!(
                        !has_placeholder(&file.content) && !file.content.contains("@@HOST"),
                        "{host:?} {template:?}: unfilled placeholder in {}",
                        file.rel_path
                    );
                }
            }
        }
    }
}
