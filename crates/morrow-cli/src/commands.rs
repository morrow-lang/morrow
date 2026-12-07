//! Subcommand implementations. All I/O happens here; the compiler and VM stay sans-I/O.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CompileLimits, CompileOptions, ExternSig, Host, HostCtx, HostError, HostValue, Outcome,
    Program, SourceSet, Transcript, Trap, TypeDef, Vm,
};
use morrow_core::json::JsonWriter;

use crate::args::{
    CheckArgs, CompileArgs, DisasmArgs, FmtArgs, FmtMode, Lib, ReachArgs, ReplayArgs, RunArgs,
    SchemaArgs, TestArgs, is_identifier,
};
use crate::report::{self, Failure, json_str};

const KEYWORDS: [&str; 31] = [
    "import", "pub", "const", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
    "match", "for", "in", "while", "break", "continue", "return", "true", "false", "async",
    "await", "trait", "impl", "type", "comptime", "defer", "loop", "struct", "self", "Self",
];

/// Module name for a root file: its stem when that is a usable identifier, else `main`.
pub fn module_name_for(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| is_identifier(stem) && !KEYWORDS.contains(stem))
        .map_or_else(|| String::from("main"), str::to_owned)
}

fn read_bytes(path: &Path) -> Result<Vec<u8>, Failure> {
    fs::read(path).map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))
}

fn read_text(path: &Path) -> Result<String, Failure> {
    String::from_utf8(read_bytes(path)?)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", path.display())))
}

fn add_source(
    sources: &mut SourceSet,
    name: &str,
    text: String,
    path: &Path,
) -> Result<(), Failure> {
    sources
        .add(name, text)
        .map(|_| ())
        .map_err(|err| Failure::Error(format!("cannot load `{}`: {err}", path.display())))
}

/// Build a `SourceSet` with the root module first, followed by `--lib` modules.
fn load_sources(
    input: &Path,
    root_text: String,
    libs: &[Lib],
) -> Result<(SourceSet, String), Failure> {
    let root = module_name_for(input);
    let mut sources = SourceSet::new();
    add_source(&mut sources, &root, root_text, input)?;
    for lib in libs {
        let text = read_text(&lib.path)?;
        add_source(&mut sources, &lib.name, text, &lib.path)?;
    }
    Ok((sources, root))
}

fn compile_sources(
    input: &Path,
    root_text: String,
    libs: &[Lib],
    json: bool,
    include_tests: bool,
) -> Result<Arc<Program>, Failure> {
    let (sources, root) = load_sources(input, root_text, libs)?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    morrow::compile_with_options(&sources, &root, &options).map_err(|diags| {
        report::diagnostics(&diags, &sources, json, "compile");
        Failure::Reported
    })
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

/// Compile a `.mr` source (production build) or decode a `.mrb` image.
fn load_program(input: &Path, libs: &[Lib], json: bool) -> Result<Arc<Program>, Failure> {
    load_program_with(input, libs, json, false)
}

/// Compile a `.mr` source, optionally with its `test` blocks, or decode a `.mrb` image.
fn load_program_with(
    input: &Path,
    libs: &[Lib],
    json: bool,
    include_tests: bool,
) -> Result<Arc<Program>, Failure> {
    let bytes = read_bytes(input)?;
    if is_bytecode(input, &bytes) {
        if !libs.is_empty() {
            return Err(Failure::Error(String::from(
                "`--lib` applies only to .mr sources; bytecode already contains every module",
            )));
        }
        return morrow::load_program(&bytes).map_err(|err| {
            Failure::Error(format!("invalid bytecode `{}`: {err}", input.display()))
        });
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", input.display())))?;
    compile_sources(input, text, libs, json, include_tests)
}

pub fn check(args: &CheckArgs) -> Result<(), Failure> {
    let text = read_text(&args.input)?;
    let (sources, root) = load_sources(&args.input, text, &args.libs)?;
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
        if sources
            .add(module_name_for(&args.input), text.clone())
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
    let program = compile_sources(&args.input, text, &args.libs, args.json, false)?;
    let bytes = morrow::encode(&program);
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
    let program = load_program(&args.input, &args.libs, false)?;
    let mut text = morrow::disassemble(&program);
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
    let program = load_program(&args.input, &args.libs, args.json)?;
    let Some((export_idx, func)) = program.find_export(&args.export) else {
        return Err(missing_export(&program, &args.export));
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
        None => vm.call(&program, &mut host, export_idx, &[], args.limits),
        Some(path) => record(&mut vm, &program, &mut host, args, path)?,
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
                report::stderr(&report::render_trap(&trap));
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
    path: &Path,
) -> Result<Result<Outcome, Trap>, Failure> {
    let (result, transcript) =
        morrow::record_run_on(vm, program, host, &args.export, &[], args.limits)
            .map_err(|err| Failure::Error(err.to_string()))?;
    let mut text = transcript.to_json();
    text.push('\n');
    fs::write(path, text)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    Ok(result)
}

pub fn test(args: &TestArgs) -> Result<(), Failure> {
    let program = load_program_with(&args.input, &args.libs, args.json, true)?;
    let report = morrow::run_tests(&program, args.limits);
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
                text.push_str(&report::render_trap(trap));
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

pub fn schema(args: &SchemaArgs) -> Result<(), Failure> {
    let program = load_program(&args.input, &args.libs, args.json)?;
    if args.json {
        let mut text = morrow::program_schema_json(&program);
        text.push('\n');
        return report::stdout(&text);
    }
    let mut out = format!(
        "program sha256: {}\n\nexports:\n",
        morrow::program_sha256(&program)
    );
    for func in program.funcs.iter().filter(|f| f.is_export) {
        let reaches = morrow::export_reaches(&program, &func.name).unwrap_or_default();
        let _ = writeln!(
            out,
            "  {}({}) -> {}\n    may call: {}",
            func.name,
            type_list(&program, &func.sig.params),
            func.sig.ret.display_with(&program.types),
            may_call_text(&reaches)
        );
    }
    if !program.funcs.iter().any(|f| f.is_export) {
        out.push_str("  (none)\n");
    }
    out.push_str("\nexterns:\n");
    if program.externs.is_empty() {
        out.push_str("  (none)\n");
    }
    for ext in &program.externs {
        let _ = writeln!(
            out,
            "  {}({}) -> {}",
            ext.qualified_name,
            type_list(&program, &ext.sig.params),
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
                            format!("{}({})", v.name, type_list(&program, &v.payload))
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
    let program = load_program(&args.input, &args.libs, args.json)?;
    if let Some(export) = &args.export {
        let names = morrow::export_reaches(&program, export)
            .ok_or_else(|| missing_export(&program, export))?;
        if args.json {
            let mut text = morrow::export_reaches_json(&program, export).unwrap_or_default();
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
    let exports = export_names(&program);
    if args.json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"exports\":[");
        for (i, export) in exports.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw(&morrow::export_reaches_json(&program, export).unwrap_or_default());
        }
        w.push_raw("]}\n");
        return report::stdout(w.as_str());
    }
    let mut out = String::new();
    for export in &exports {
        let names = morrow::export_reaches(&program, export).unwrap_or_default();
        let _ = writeln!(out, "{export}: {}", may_call_text(&names));
    }
    report::stdout(&out)
}

pub fn replay(args: &ReplayArgs) -> Result<(), Failure> {
    let program = load_program(&args.input, &args.libs, args.json)?;
    let text = read_text(&args.transcript)?;
    let transcript = Transcript::from_json(&text).map_err(|err| {
        Failure::Error(format!(
            "invalid transcript `{}`: {err}",
            args.transcript.display()
        ))
    })?;
    match morrow::replay_transcript(&program, &transcript) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_names_follow_file_stems() {
        assert_eq!(
            module_name_for(Path::new("examples/zdeck_completer.mr")),
            "zdeck_completer"
        );
        assert_eq!(module_name_for(Path::new("my-script.mr")), "main");
        assert_eq!(module_name_for(Path::new("dir/match.mr")), "main");
        assert_eq!(module_name_for(Path::new("-")), "main");
    }
}
