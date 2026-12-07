//! Subcommand implementations. All I/O happens here; the compiler and VM stay sans-I/O.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CompileLimits, ExternSig, Host, HostCtx, HostError, HostValue, Program, SourceSet, Vm,
};
use morrow_core::json::JsonWriter;

use crate::args::{
    CheckArgs, CompileArgs, DisasmArgs, FmtArgs, FmtMode, Lib, RunArgs, is_identifier,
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
) -> Result<Arc<Program>, Failure> {
    let (sources, root) = load_sources(input, root_text, libs)?;
    morrow::compile(&sources, &root, &CompileLimits::default()).map_err(|diags| {
        report::diagnostics(&diags, &sources, json, "compile");
        Failure::Reported
    })
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

/// Compile a `.mr` source or decode a `.mrb` image.
fn load_program(input: &Path, libs: &[Lib], json: bool) -> Result<Arc<Program>, Failure> {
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
    compile_sources(input, text, libs, json)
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
    let program = compile_sources(&args.input, text, &args.libs, args.json)?;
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
        let exports: Vec<&str> = program
            .funcs
            .iter()
            .filter(|f| f.is_export)
            .map(|f| f.name.as_str())
            .collect();
        let available = if exports.is_empty() {
            String::from("the program has no `pub fn` exports")
        } else {
            format!("available exports: {}", exports.join(", "))
        };
        return Err(Failure::Error(format!(
            "export `{}` not found; {available}",
            args.export
        )));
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
    match vm.call(&program, &mut host, export_idx, &[], args.limits) {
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
