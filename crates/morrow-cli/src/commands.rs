//! Subcommand implementations. All I/O happens here; the compiler and VM stay sans-I/O.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CompileLimits, CompileOptions, ExternSig, Host, HostCtx, HostError, HostValue, Limits, Outcome,
    Program, PublicConstValue, SourceSet, Transcript, Trap, TypeDef, Vm,
};
use morrow_core::json::JsonWriter;
use morrow_project::Manifest;

use crate::args::{
    CheckArgs, CompileArgs, DisasmArgs, FmtArgs, FmtMode, Lib, ReachArgs, ReplayArgs, RunArgs,
    SchemaArgs, TestArgs,
};
use crate::report::{self, Failure, Stream, json_str};

fn read_bytes(path: &Path) -> Result<Vec<u8>, Failure> {
    fs::read(path).map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))
}

pub fn read_text(path: &Path) -> Result<String, Failure> {
    String::from_utf8(read_bytes(path)?)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", path.display())))
}

/// Build the `SourceSet` for `input`: the entry module first, then the nearest
/// `morrow.toml`'s `[libs]` and `[modules].roots`, with `--lib` modules taking precedence.
pub fn discover(
    input: &Path,
    root_text: &str,
    libs: &[Lib],
) -> Result<(SourceSet, String, Option<Manifest>), Failure> {
    let cli_libs: Vec<(String, std::path::PathBuf)> = libs
        .iter()
        .map(|lib| (lib.name.clone(), lib.path.clone()))
        .collect();
    morrow_project::discover_sources(input, root_text, &BTreeMap::new(), &cli_libs)
        .map_err(|err| Failure::Error(err.message))
}

/// The manifest `[limits]` for `input` (defaults when there is no `morrow.toml`).
fn manifest_limits(input: &Path) -> Result<Limits, Failure> {
    morrow_project::find_manifest(input).map_or_else(
        || Ok(Limits::default()),
        |path| {
            morrow_project::load_manifest(&path)
                .map(|m| m.limits)
                .map_err(|err| Failure::Error(err.message))
        },
    )
}

/// A program ready to run, with what is needed to report on it.
struct Loaded {
    program: Arc<Program>,
    /// The compiled sources, for trap excerpts (`None` for bytecode input).
    sources: Option<SourceSet>,
    /// The project's `[limits]`, the defaults for `--fuel`, `--memory`, and `--depth`.
    limits: Limits,
}

fn compile_sources(
    input: &Path,
    root_text: &str,
    libs: &[Lib],
    json: bool,
    include_tests: bool,
) -> Result<Loaded, Failure> {
    let (sources, root, manifest) = discover(input, root_text, libs)?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    let program = morrow::compile_with_options(&sources, &root, &options).map_err(|diags| {
        report::diagnostics(&diags, &sources, json, "compile");
        Failure::Reported
    })?;
    Ok(Loaded {
        program,
        sources: Some(sources),
        limits: manifest.map_or_else(Limits::default, |m| m.limits),
    })
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

/// Compile a `.mr` source (production build) or decode a `.mrb` image.
fn load_program(input: &Path, libs: &[Lib], json: bool) -> Result<Loaded, Failure> {
    load_program_with(input, libs, json, false)
}

/// Compile a `.mr` source, optionally with its `test` blocks, or decode a `.mrb` image.
fn load_program_with(
    input: &Path,
    libs: &[Lib],
    json: bool,
    include_tests: bool,
) -> Result<Loaded, Failure> {
    let bytes = read_bytes(input)?;
    if is_bytecode(input, &bytes) {
        if !libs.is_empty() {
            return Err(Failure::Error(String::from(
                "`--lib` applies only to .mr sources; bytecode already contains every module",
            )));
        }
        let program = morrow::load_program(&bytes).map_err(|err| {
            Failure::Error(format!("invalid bytecode `{}`: {err}", input.display()))
        })?;
        return Ok(Loaded {
            program,
            sources: None,
            limits: manifest_limits(input)?,
        });
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", input.display())))?;
    compile_sources(input, &text, libs, json, include_tests)
}

pub fn check(args: &CheckArgs) -> Result<(), Failure> {
    let text = read_text(&args.input)?;
    let (sources, root, _) = discover(&args.input, &text, &args.libs)?;
    match morrow::check(&sources, &root, &CompileLimits::default()) {
        Ok(()) if args.json => {
            let mut text = morrow::diagnostics_to_json(&[], Some(&sources));
            text.push('\n');
            report::stdout(&text)
        }
        Ok(()) => report::stdout(&format!(
            "ok: {root} ({})\n",
            report::plural(sources.files().len(), "module")
        )),
        Err(diags) => {
            report::diagnostics(&diags, &sources, args.json, "check");
            Err(Failure::Reported)
        }
    }
}

pub fn fmt(args: &FmtArgs) -> Result<(), Failure> {
    let text = read_text(&args.input)?;
    let formatted = morrow::format_source(&text).map_err(|diags| {
        let mut sources = SourceSet::new();
        let name = morrow_project::file_module_name(&args.input);
        if sources
            .add_with_origin(name, text.clone(), args.input.display().to_string())
            .is_ok()
        {
            report::diagnostics(&diags, &sources, false, "format");
            Failure::Reported
        } else {
            Failure::Error(format!("cannot format `{}`", args.input.display()))
        }
    })?;
    match args.mode {
        FmtMode::Print => report::stdout(&formatted),
        FmtMode::Check | FmtMode::Write if formatted == text => Ok(()),
        FmtMode::Check => {
            report::stderr(&format!(
                "{}: not canonically formatted (run `morrow fmt --write {}`)\n",
                args.input.display(),
                args.input.display()
            ));
            Err(Failure::Reported)
        }
        FmtMode::Write => fs::write(&args.input, formatted).map_err(|err| {
            Failure::Error(format!("cannot write `{}`: {err}", args.input.display()))
        }),
    }
}

pub fn compile(args: &CompileArgs) -> Result<(), Failure> {
    let text = read_text(&args.input)?;
    let loaded = compile_sources(&args.input, &text, &args.libs, args.json, false)?;
    let bytes = morrow::encode(&loaded.program);
    fs::write(&args.output, &bytes).map_err(|err| {
        Failure::Error(format!("cannot write `{}`: {err}", args.output.display()))
    })?;
    if args.json {
        let output = args.output.display().to_string();
        report::stdout(&format!(
            "{{\"ok\":true,\"output\":{},\"bytes\":{}}}\n",
            json_str(&output),
            bytes.len()
        ))
    } else {
        Ok(())
    }
}

pub fn disasm(args: &DisasmArgs) -> Result<(), Failure> {
    let loaded = load_program(&args.input, &args.libs, false)?;
    let mut text = morrow::disassemble(&loaded.program);
    if !text.ends_with('\n') {
        text.push('\n');
    }
    report::stdout(&text)
}

/// Host for `morrow run`: binds no functions and names the missing one in the trap.
struct UnboundHost<'a> {
    externs: &'a [ExternSig],
}

impl Host for UnboundHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let name = usize::try_from(extern_idx)
            .ok()
            .and_then(|idx| self.externs.get(idx))
            .map_or("<unknown>", |ext| ext.qualified_name.as_str());
        Err(HostError::new(format!(
            "extern fn `{name}` is not bound: `morrow run` provides no host functions"
        )))
    }
}

pub fn run(args: &RunArgs) -> Result<(), Failure> {
    let loaded = load_program(&args.input, &args.libs, args.json)?;
    let program = &loaded.program;
    let limits = args.limits.resolve(loaded.limits);
    let Some((export_idx, func)) = program.find_export(&args.export) else {
        return Err(missing_export(program, &args.export));
    };
    if !func.sig.params.is_empty() {
        return Err(Failure::Error(format!(
            "export `{}` takes {} parameter(s); `morrow run` calls only zero-parameter exports",
            args.export,
            func.sig.params.len()
        )));
    }
    let mut host = UnboundHost {
        externs: &program.externs,
    };
    let mut vm = Vm::new();
    let result = match &args.record {
        None => vm.call(program, &mut host, export_idx, &[], limits),
        Some(path) => record(&mut vm, program, &mut host, args, limits, path)?,
    };
    match result {
        Ok(outcome) => {
            let canonical = outcome.value.format_canonical();
            if args.json {
                let mut w = JsonWriter::new();
                w.push_raw("{\"ok\":true,\"value\":");
                outcome.value.write_json(&mut w);
                w.push_raw(",\"canonical\":");
                w.push_str(&canonical);
                w.push_raw(",\"fuel_used\":");
                w.push_u64(outcome.stats.fuel_used);
                w.push_raw(",\"mem_peak\":");
                w.push_u64(outcome.stats.mem_peak);
                w.push_raw("}\n");
                report::stdout(w.as_str())
            } else {
                report::stdout(&format!("{canonical}\n"))
            }
        }
        Err(trap) => {
            if args.json {
                report::stdout(&report::trap_json(&trap))?;
            } else {
                report::stderr(&report::render_trap(
                    &trap,
                    loaded.sources.as_ref(),
                    Stream::Stderr,
                ));
            }
            Err(Failure::Reported)
        }
    }
}

/// Run with a flight recorder and write the transcript to `path`.
fn record(
    vm: &mut Vm,
    program: &Program,
    host: &mut dyn Host,
    args: &RunArgs,
    limits: Limits,
    path: &Path,
) -> Result<Result<Outcome, Trap>, Failure> {
    let (result, transcript) = morrow::record_run_on(vm, program, host, &args.export, &[], limits)
        .map_err(|err| Failure::Error(err.to_string()))?;
    let mut text = transcript.to_json();
    text.push('\n');
    fs::write(path, text)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    Ok(result)
}

pub fn test(args: &TestArgs) -> Result<(), Failure> {
    let loaded = load_program_with(&args.input, &args.libs, args.json, true)?;
    let report = morrow::run_tests(&loaded.program, args.limits.resolve(loaded.limits));
    if args.json {
        let mut text = report.to_json();
        text.push('\n');
        report::stdout(&text)?;
    } else {
        let mut text = String::new();
        for case in &report.results {
            let status = if case.passed { "ok" } else { "FAILED" };
            let _ = writeln!(text, "test {} ... {status}", case.name);
        }
        for case in &report.results {
            if let Some(trap) = &case.trap {
                let _ = writeln!(text, "\n---- {} ----", case.name);
                text.push_str(&report::render_trap(
                    trap,
                    loaded.sources.as_ref(),
                    Stream::Stdout,
                ));
            }
        }
        let verdict = if report.all_passed() { "ok" } else { "FAILED" };
        let _ = writeln!(
            text,
            "\ntest result: {verdict}. {} passed; {} failed",
            report.passed, report.failed
        );
        report::stdout(&text)?;
    }
    if report.all_passed() {
        Ok(())
    } else {
        Err(Failure::Reported)
    }
}

fn type_list(program: &Program, types: &[morrow::TypeRef]) -> String {
    let names: Vec<String> = types
        .iter()
        .map(|ty| ty.display_with(&program.types))
        .collect();
    names.join(", ")
}

fn may_call_text(names: &[String]) -> String {
    if names.is_empty() {
        String::from("(no host functions)")
    } else {
        names.join(", ")
    }
}

fn format_pub_const(program: &Program, value: &PublicConstValue) -> String {
    match value {
        PublicConstValue::Unit => String::from("()"),
        PublicConstValue::Bool(b) => b.to_string(),
        PublicConstValue::Int(n) => n.to_string(),
        PublicConstValue::Float(f) => f.to_string(),
        PublicConstValue::String(idx) => json_str(program.string(*idx).unwrap_or_default()),
        PublicConstValue::StringList(indices) => {
            let items: Vec<String> = indices
                .iter()
                .map(|idx| json_str(program.string(*idx).unwrap_or_default()))
                .collect();
            format!("[{}]", items.join(", "))
        }
    }
}

fn push_consts_text(out: &mut String, program: &Program) {
    if program.pub_consts.is_empty() {
        return;
    }
    out.push_str("\nconsts:\n");
    for item in &program.pub_consts {
        let _ = writeln!(
            out,
            "  pub const {}: {} = {}",
            item.name,
            item.value.type_name(),
            format_pub_const(program, &item.value)
        );
    }
}

pub fn schema(args: &SchemaArgs) -> Result<(), Failure> {
    let loaded = load_program(&args.input, &args.libs, args.json)?;
    let program = &*loaded.program;
    if args.json {
        let mut text = morrow::program_schema_json(program);
        text.push('\n');
        return report::stdout(&text);
    }
    let mut out = format!(
        "program sha256: {}\n\nexports:\n",
        morrow::program_sha256(program)
    );
    for func in program.funcs.iter().filter(|f| f.is_export) {
        let reaches = morrow::export_reaches(program, &func.name).unwrap_or_default();
        let _ = writeln!(
            out,
            "  {}({}) -> {}\n    may call: {}",
            func.name,
            type_list(program, &func.sig.params),
            func.sig.ret.display_with(&program.types),
            may_call_text(&reaches)
        );
    }
    if !program.funcs.iter().any(|f| f.is_export) {
        out.push_str("  (none)\n");
    }
    push_consts_text(&mut out, program);
    out.push_str("\nexterns:\n");
    if program.externs.is_empty() {
        out.push_str("  (none)\n");
    }
    for ext in &program.externs {
        let _ = writeln!(
            out,
            "  {}({}) -> {}",
            ext.qualified_name,
            type_list(program, &ext.sig.params),
            ext.sig.ret.display_with(&program.types)
        );
    }
    out.push_str("\ntypes:\n");
    if program.types.defs().is_empty() {
        out.push_str("  (none)\n");
    }
    for def in program.types.defs() {
        match def {
            TypeDef::Record { name, fields } => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, f.ty.display_with(&program.types)))
                    .collect();
                let _ = writeln!(out, "  record {name} {{ {} }}", fields.join(", "));
            }
            TypeDef::Enum { name, variants } => {
                let variants: Vec<String> = variants
                    .iter()
                    .map(|v| {
                        if v.payload.is_empty() {
                            v.name.clone()
                        } else {
                            format!("{}({})", v.name, type_list(program, &v.payload))
                        }
                    })
                    .collect();
                let _ = writeln!(out, "  enum {name} {{ {} }}", variants.join(", "));
            }
        }
    }
    report::stdout(&out)
}

fn export_names(program: &Program) -> Vec<String> {
    program
        .funcs
        .iter()
        .filter(|f| f.is_export)
        .map(|f| f.name.clone())
        .collect()
}

fn missing_export(program: &Program, export: &str) -> Failure {
    let exports = export_names(program);
    let available = if exports.is_empty() {
        String::from("the program has no `pub fn` exports")
    } else {
        format!("available exports: {}", exports.join(", "))
    };
    Failure::Error(format!("export `{export}` not found; {available}"))
}

pub fn reach(args: &ReachArgs) -> Result<(), Failure> {
    let loaded = load_program(&args.input, &args.libs, args.json)?;
    let program = &*loaded.program;
    if let Some(export) = &args.export {
        let names = morrow::export_reaches(program, export)
            .ok_or_else(|| missing_export(program, export))?;
        if args.json {
            let mut text = morrow::export_reaches_json(program, export).unwrap_or_default();
            text.push('\n');
            return report::stdout(&text);
        }
        let mut out = String::new();
        for name in &names {
            out.push_str(name);
            out.push('\n');
        }
        return report::stdout(&out);
    }
    let exports = export_names(program);
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"exports\":[");
        for (i, export) in exports.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw(&morrow::export_reaches_json(program, export).unwrap_or_default());
        }
        w.push_raw("]}\n");
        return report::stdout(w.as_str());
    }
    let mut out = String::new();
    for export in &exports {
        let names = morrow::export_reaches(program, export).unwrap_or_default();
        let _ = writeln!(out, "{export}: {}", may_call_text(&names));
    }
    report::stdout(&out)
}

pub fn replay(args: &ReplayArgs) -> Result<(), Failure> {
    let loaded = load_program(&args.input, &args.libs, args.json)?;
    let program = &*loaded.program;
    let text = read_text(&args.transcript)?;
    let transcript = Transcript::from_json(&text).map_err(|err| {
        Failure::Error(format!(
            "invalid transcript `{}`: {err}",
            args.transcript.display()
        ))
    })?;
    match morrow::replay_transcript(program, &transcript) {
        Ok(replayed) => {
            if args.json {
                let mut w = JsonWriter::new();
                w.push_raw("{\"ok\":true,\"export\":");
                w.push_str(&transcript.export);
                w.push_raw(",\"calls\":");
                w.push_u64(u64::try_from(replayed.calls_replayed).unwrap_or(u64::MAX));
                w.push_raw(",\"outcome\":");
                match &replayed.outcome {
                    Ok(outcome) => {
                        w.push_raw("{\"value\":");
                        outcome.value.write_json(&mut w);
                        w.push_char('}');
                    }
                    Err(trap) => w.push_raw(&trap.to_json()),
                }
                w.push_raw(",\"fuel_used\":");
                w.push_u64(replayed.stats.fuel_used);
                w.push_raw(",\"mem_peak\":");
                w.push_u64(replayed.stats.mem_peak);
                w.push_raw("}\n");
                report::stdout(w.as_str())
            } else {
                let ending = match &replayed.outcome {
                    Ok(outcome) => outcome.value.format_canonical(),
                    Err(trap) => trap.to_string(),
                };
                report::stdout(&format!(
                    "replay ok: `{}` reproduced {} with {} host call(s), fuel_used={} mem_peak={}\n",
                    transcript.export,
                    ending,
                    replayed.calls_replayed,
                    replayed.stats.fuel_used,
                    replayed.stats.mem_peak
                ))
            }
        }
        Err(err) => {
            if args.json {
                let mut w = JsonWriter::new();
                w.push_raw("{\"ok\":false,\"divergence\":");
                w.push_str(&err.to_string());
                w.push_raw("}\n");
                report::stdout(w.as_str())?;
            } else {
                report::stderr(&format!("replay diverged: {err}\n"));
            }
            Err(Failure::Reported)
        }
    }
}

/// `morrow lsp`: serve the language server protocol over stdio until the client exits.
pub fn lsp() -> Result<(), Failure> {
    morrow_lsp::run_stdio().map_err(|err| Failure::Error(format!("language server: {err}")))
}
