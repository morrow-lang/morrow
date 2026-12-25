//! Subcommand implementations. All I/O happens here; the compiler and VM stay sans-I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CompileLimits, CompileOptions, FuzzOptions, Host, HostValue, Limits, Outcome, Program,
    PublicConstValue, ReachSnapshot, RestoredState, SealMeta, SourceSet, Step, TestCaseResult,
    TestReport, Transcript, Trap, TrapKind, TypeDef, TypeRef, Vm, inspect_sealed_checkpoint,
    is_sealed_checkpoint, open_sealed_checkpoint, seal_checkpoint,
};
use morrow_core::json::JsonWriter;
use morrow_project::{LimitKeys, Manifest};

use crate::args::{
    CheckArgs, CompileArgs, DisasmArgs, FailOn, FmtArgs, FmtMode, Lib, PauseArgs, Permissions,
    ReachArgs, ReachDiffArgs, ReplayArgs, ResumeArgs, RunArgs, RunSource, SchemaArgs, SealArgs,
    SealKeySource, SeedArg, TestArgs,
};
use crate::report::{self, Failure, Stream, json_str};
use crate::sys::{self, Capability, Plan, SysHost};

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
fn manifest_limits(input: &Path) -> Result<(Limits, LimitKeys), Failure> {
    morrow_project::find_manifest(input).map_or_else(
        || Ok((Limits::default(), LimitKeys::default())),
        |path| {
            morrow_project::load_manifest(&path)
                .map(|m| (m.limits, m.limits_set))
                .map_err(|err| Failure::Error(err.message))
        },
    )
}

/// A program ready to run, with what is needed to report on it.
pub struct Loaded {
    pub program: Arc<Program>,
    /// The compiled sources, for trap excerpts (`None` for bytecode input).
    pub(crate) sources: Option<SourceSet>,
    /// The project's `[limits]`, the defaults for `--fuel`, `--memory`, and `--depth`.
    pub limits: Limits,
    /// Which `[limits]` keys the project set explicitly.
    limits_set: LimitKeys,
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
    let (limits, limits_set) = manifest.map_or_else(
        || (Limits::default(), LimitKeys::default()),
        |m| (m.limits, m.limits_set),
    );
    Ok(Loaded {
        program,
        sources: Some(sources),
        limits,
        limits_set,
    })
}

fn is_bytecode(path: &Path, bytes: &[u8]) -> bool {
    bytes.starts_with(b"MRBC") || path.extension().is_some_and(|ext| ext == "mrb")
}

/// Compile a `.mr` source (production build) or decode a `.mrb` image.
pub fn load_program(input: &Path, libs: &[Lib], json: bool) -> Result<Loaded, Failure> {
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
        let (limits, limits_set) = manifest_limits(input)?;
        return Ok(Loaded {
            program,
            sources: None,
            limits,
            limits_set,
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

/// Source name of the synthetic module `morrow run -e` compiles.
const EVAL_ORIGIN: &str = "<eval>";

/// Split `code` into leading `import ...` items and the expression after them.
fn split_eval(code: &str) -> (Vec<String>, &str) {
    let mut imports = Vec::new();
    let mut rest = code.trim_start();
    while let Some(after) = rest.strip_prefix("import")
        && after.starts_with(char::is_whitespace)
    {
        let (item, tail) = after.split_once([';', '\n']).unwrap_or((after, ""));
        imports.push(format!("import {}", item.trim()));
        rest = tail.trim_start_matches([';', '\n', ' ', '\t', '\r']);
    }
    (imports, rest.trim())
}

/// The module `morrow run -e` compiles: the imports, then `main` returning the JSON text of
/// the expression.
fn eval_module(code: &str) -> Result<String, Failure> {
    let (imports, expr) = split_eval(code);
    if expr.is_empty() {
        return Err(Failure::Error(String::from(
            "`-e` needs an expression after its imports",
        )));
    }
    let mut text = String::new();
    for import in imports {
        text.push_str(&import);
        text.push('\n');
    }
    let _ = write!(
        text,
        "\npub fn main() -> String {{\n    ({expr}).to_json()\n}}\n"
    );
    Ok(text)
}

fn load_run_program(args: &RunArgs) -> Result<Loaded, Failure> {
    match &args.source {
        RunSource::File(path) => load_program(path, &args.libs, args.json),
        RunSource::Eval(code) => {
            let text = eval_module(code)?;
            compile_sources(Path::new(EVAL_ORIGIN), &text, &args.libs, args.json, false)
        }
    }
}

/// The arguments `main` is called with: none, or the script arguments as `List<String>`.
fn call_args(
    program: &Program,
    export: &str,
    script_args: &[String],
) -> Result<Vec<HostValue>, Failure> {
    let Some((_, func)) = program.find_export(export) else {
        return Err(missing_export(program, export));
    };
    match func.sig.params.as_slice() {
        [] => Ok(Vec::new()),
        [TypeRef::List(item)] if **item == TypeRef::String => Ok(vec![HostValue::List(
            script_args.iter().cloned().map(HostValue::String).collect(),
        )]),
        params => Err(Failure::Error(format!(
            "export `{export}` takes {} parameter(s) ({}); `morrow run` calls exports that \
             take no parameters or one `List<String>` of script arguments",
            params.len(),
            type_list(program, params)
        ))),
    }
}

/// Effective limits: flags, then `[limits]`, then defaults (larger for `sys` scripts).
const fn run_limits(args: &RunArgs, loaded: &Loaded, uses_sys: bool) -> Limits {
    let mut base = loaded.limits;
    if uses_sys {
        if !loaded.limits_set.fuel {
            base.fuel = sys::SYS_DEFAULT_FUEL;
        }
        if !loaded.limits_set.memory {
            base.memory_bytes = sys::SYS_DEFAULT_MEMORY;
        }
    }
    args.limits.resolve(base)
}

pub fn run(args: &RunArgs) -> Result<(), Failure> {
    let loaded = load_run_program(args)?;
    let program = &loaded.program;
    let call_args = call_args(program, &args.export, &args.script_args)?;
    let plan = sys::plan(
        program,
        &args.export,
        &args.permissions,
        args.json && !args.plan,
    )?;
    let limits = run_limits(args, &loaded, plan.uses_sys());
    if args.plan {
        return print_plan(program, args, &plan, limits);
    }
    if !plan.missing.is_empty() {
        return Err(Failure::Error(plan.refusal(&args.export)));
    }
    let mut host = SysHost::new(
        program,
        &args.permissions,
        args.json,
        args.script_args.clone(),
        limits.memory_bytes,
    )?;
    let mut vm = Vm::new();
    let result = match (&args.record, &args.pause) {
        (Some(path), _) => record(&mut vm, program, &mut host, args, &call_args, limits, path)?,
        (None, pause) => {
            let Some((export_idx, _)) = program.find_export(&args.export) else {
                return Err(missing_export(program, &args.export));
            };
            match pause {
                None => vm.call(program, &mut host, export_idx, &call_args, limits),
                Some(pause) => {
                    let seal = args.seal.as_ref().map(resolve_seal_for_save).transpose()?;
                    match vm.start(program, export_idx, &call_args, limits) {
                        Ok(()) => match run_stepped(
                            &mut vm,
                            program,
                            &mut host,
                            Some(pause),
                            seal.as_ref(),
                            args.json,
                        )? {
                            Stepped::Finished(result) => result,
                            Stepped::Paused => return Ok(()),
                        },
                        Err(trap) => Err(trap),
                    }
                }
            }
        }
    };
    report_result(args, &loaded, &host, result)
}

/// Print a finished run's value, or its trap or `sys.exit` code.
fn report_result(
    args: &RunArgs,
    loaded: &Loaded,
    host: &SysHost,
    result: Result<Outcome, Trap>,
) -> Result<(), Failure> {
    match result {
        Ok(outcome) => {
            if args.json {
                report::stdout(&value_json(
                    &outcome,
                    matches!(args.source, RunSource::Eval(_)),
                ))
            } else if matches!(args.source, RunSource::Eval(_)) {
                match &outcome.value {
                    HostValue::String(json) => report::stdout(&format!("{json}\n")),
                    other => report::stdout(&format!("{}\n", other.format_canonical())),
                }
            } else {
                print_main_value(&outcome.value)
            }
        }
        Err(trap) => {
            if let Some(code) = host.exit_code.filter(|_| trap.kind == TrapKind::HostError) {
                if args.json {
                    let mut w = JsonWriter::new();
                    w.push_raw("{\"ok\":true,\"exit\":");
                    w.push_i64(code);
                    w.push_raw(",\"fuel_used\":");
                    w.push_u64(trap.stats.fuel_used);
                    w.push_raw(",\"mem_peak\":");
                    w.push_u64(trap.stats.mem_peak);
                    w.push_raw("}\n");
                    report::stdout(w.as_str())?;
                }
                return Err(Failure::Exit(sys::exit_status(code)));
            }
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

/// Resolved `MRSE` v1 signing key and metadata for saving a sealed checkpoint.
struct ResolvedSeal {
    key: Vec<u8>,
    key_id: String,
    workflow_id: String,
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => b.checked_sub(b'0'),
        b'a'..=b'f' => b.checked_sub(b'a').and_then(|v| v.checked_add(10)),
        b'A'..=b'F' => b.checked_sub(b'A').and_then(|v| v.checked_add(10)),
        _ => None,
    }
}

fn decode_hex_key(hex: &str) -> Result<Vec<u8>, Failure> {
    if hex.is_empty() {
        return Err(Failure::Error(String::from("seal key must not be empty")));
    }
    let (pairs, rem) = hex.as_bytes().as_chunks::<2>();
    if !rem.is_empty() {
        return Err(Failure::Error(String::from(
            "hex seal key must have an even number of hex digits",
        )));
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        let Some(h) = hex_nibble(hi) else {
            return Err(Failure::Error(String::from(
                "invalid hex character in seal key",
            )));
        };
        let Some(l) = hex_nibble(lo) else {
            return Err(Failure::Error(String::from(
                "invalid hex character in seal key",
            )));
        };
        out.push((h << 4) | l);
    }
    Ok(out)
}

fn decode_seal_key(raw: &str) -> Result<Vec<u8>, Failure> {
    if let Some(hex) = raw
        .strip_prefix("hex:")
        .or_else(|| raw.strip_prefix("0x"))
        .or_else(|| raw.strip_prefix("0X"))
    {
        return decode_hex_key(hex);
    }
    if let Some(utf8) = raw.strip_prefix("utf8:") {
        if utf8.is_empty() {
            return Err(Failure::Error(String::from("seal key must not be empty")));
        }
        return Ok(utf8.as_bytes().to_vec());
    }
    if raw.is_empty() {
        return Err(Failure::Error(String::from("seal key must not be empty")));
    }
    if raw.len() >= 32 && raw.len().is_multiple_of(2) && raw.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return decode_hex_key(raw);
    }
    Ok(raw.as_bytes().to_vec())
}

fn resolve_seal_key(source: &SealKeySource) -> Result<Vec<u8>, Failure> {
    match source {
        SealKeySource::Literal(raw) => decode_seal_key(raw),
        SealKeySource::Env(var) => {
            let raw = std::env::var(var).map_err(|_| {
                Failure::Error(format!(
                    "environment variable `{var}` is not set for `--seal-key-env`"
                ))
            })?;
            decode_seal_key(&raw)
        }
    }
}

fn resolve_seal_for_save(args: &SealArgs) -> Result<ResolvedSeal, Failure> {
    Ok(ResolvedSeal {
        key: resolve_seal_key(&args.key)?,
        key_id: args.key_id.clone().unwrap_or_default(),
        workflow_id: args.workflow_id.clone().unwrap_or_default(),
    })
}

fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// How a stepped run ended: finished, or paused into a checkpoint that was saved.
enum Stepped {
    Finished(Result<Outcome, Trap>),
    Paused,
}

/// Drive a started or restored run. With `pause`, stop once at least `pause.after` fuel
/// is used in total, write the checkpoint, and report where it went.
fn run_stepped(
    vm: &mut Vm,
    program: &Program,
    host: &mut SysHost,
    pause: Option<&PauseArgs>,
    seal: Option<&ResolvedSeal>,
    json: bool,
) -> Result<Stepped, Failure> {
    loop {
        let used = vm.stats().fuel_used;
        let slice = match pause {
            Some(pause) if used >= pause.after => {
                return save_checkpoint(vm, program, pause, seal, json).map(|()| Stepped::Paused);
            }
            Some(pause) => pause.after.saturating_sub(used),
            None => u64::MAX,
        };
        let finished = match vm.resume(program, host, slice) {
            Ok(Step::Yielded) => continue,
            Ok(Step::Done(outcome)) => Ok(outcome),
            Err(trap) => Err(trap),
            Ok(Step::HostCall(call)) => {
                vm.cancel();
                return Err(Failure::Error(format!(
                    "host function #{} deferred its reply, which `morrow run` does not support",
                    call.extern_idx
                )));
            }
        };
        if let Some(pause) = pause {
            let stats = finished
                .as_ref()
                .map_or_else(|trap| trap.stats, |done| done.stats);
            report::stderr(&format!(
                "note: the run ended after {} fuel, before --pause-after {}; no checkpoint was \
                 written\n",
                stats.fuel_used, pause.after
            ));
        }
        return Ok(Stepped::Finished(finished));
    }
}

fn save_checkpoint(
    vm: &mut Vm,
    program: &Program,
    pause: &PauseArgs,
    seal: Option<&ResolvedSeal>,
    json: bool,
) -> Result<(), Failure> {
    let mrck = vm
        .snapshot(program, None)
        .map_err(|err| Failure::Error(format!("cannot save checkpoint: {err}")))?;
    let (bytes, sealed_meta) = match seal {
        Some(seal) => {
            let meta = SealMeta::new(seal.key_id.clone(), seal.workflow_id.clone(), now_unix_ms());
            let sealed = seal_checkpoint(&mrck, &seal.key, &meta)
                .map_err(|err| Failure::Error(format!("cannot seal checkpoint: {err}")))?;
            (sealed, Some(meta))
        }
        None => (mrck, None),
    };
    let stats = vm.stats();
    vm.cancel();
    let path = &pause.checkpoint;
    write_private(path, &bytes)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    let shown = path.display().to_string();
    let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if json {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":true,\"paused\":true,\"checkpoint\":");
        w.push_str(&shown);
        w.push_raw(",\"checkpoint_bytes\":");
        w.push_u64(size);
        if let Some(meta) = &sealed_meta {
            w.push_raw(",\"sealed\":true,\"key_id\":");
            w.push_str(&meta.key_id);
            w.push_raw(",\"workflow_id\":");
            w.push_str(&meta.workflow_id);
        }
        w.push_raw(",\"fuel_used\":");
        w.push_u64(stats.fuel_used);
        w.push_raw(",\"mem_peak\":");
        w.push_u64(stats.mem_peak);
        w.push_raw("}\n");
        report::stdout(w.as_str())
    } else if sealed_meta.is_some() {
        report::stderr(&format!(
            "paused after {} fuel; sealed checkpoint saved to {shown} ({size} bytes)\n\
             continue with `morrow resume --seal-key-env <VAR> {shown} <program>`\n",
            stats.fuel_used
        ));
        Ok(())
    } else {
        report::stderr(&format!(
            "paused after {} fuel; checkpoint saved to {shown} ({size} bytes)\n\
             continue with `morrow resume {shown} <program>`\n",
            stats.fuel_used
        ));
        Ok(())
    }
}

fn open_resume_checkpoint(
    checkpoint: &Path,
    seal: Option<&SealArgs>,
) -> Result<(Vec<u8>, Option<ResolvedSeal>), Failure> {
    let raw_bytes = read_bytes(checkpoint)?;
    if let Some(seal_args) = seal {
        let key = resolve_seal_key(&seal_args.key)?;
        let (meta, mrck) =
            open_sealed_checkpoint(&raw_bytes, &key, seal_args.workflow_id.as_deref()).map_err(
                |err| Failure::Error(format!("cannot resume `{}`: {err}", checkpoint.display())),
            )?;
        if let Some(expected_key_id) = &seal_args.key_id
            && meta.key_id != *expected_key_id
        {
            return Err(Failure::Error(format!(
                "cannot resume `{}`: sealed checkpoint key_id mismatch: expected `{expected_key_id}`, got `{}`",
                checkpoint.display(),
                meta.key_id
            )));
        }
        let next_seal = ResolvedSeal {
            key,
            key_id: seal_args.key_id.clone().unwrap_or(meta.key_id),
            workflow_id: seal_args.workflow_id.clone().unwrap_or(meta.workflow_id),
        };
        return Ok((mrck, Some(next_seal)));
    }
    if is_sealed_checkpoint(&raw_bytes) {
        let detail = match inspect_sealed_checkpoint(&raw_bytes) {
            Ok(meta) if !meta.key_id.is_empty() || !meta.workflow_id.is_empty() => format!(
                " (key_id=`{}`, workflow_id=`{}`)",
                meta.key_id, meta.workflow_id
            ),
            _ => String::new(),
        };
        return Err(Failure::Error(format!(
            "cannot resume `{}`: checkpoint is sealed (MRSE v1){detail}; pass `--seal-key` or `--seal-key-env`",
            checkpoint.display()
        )));
    }
    Ok((raw_bytes, None))
}

/// `morrow resume`: thaw a checkpoint over the same program and finish (or pause) the run.
pub fn resume(args: &ResumeArgs) -> Result<(), Failure> {
    let run = &args.run;
    let loaded = load_run_program(run)?;
    let program = &loaded.program;
    let Some((export_idx, _)) = program.find_export(&run.export) else {
        return Err(missing_export(program, &run.export));
    };
    let plan = sys::plan(program, &run.export, &run.permissions, run.json)?;
    if !plan.missing.is_empty() {
        return Err(Failure::Error(plan.refusal(&run.export)));
    }
    let ceilings = run_limits(run, &loaded, plan.uses_sys());
    let (mrck_bytes, save_seal) = open_resume_checkpoint(&args.checkpoint, run.seal.as_ref())?;
    let mut vm = Vm::new();
    let restored = vm.restore(program, &mrck_bytes, ceilings).map_err(|err| {
        Failure::Error(format!(
            "cannot resume `{}`: {err}",
            args.checkpoint.display()
        ))
    })?;
    if vm.suspended_export() != Some(export_idx) {
        let started = vm
            .suspended_export()
            .and_then(|idx| usize::try_from(idx).ok())
            .and_then(|idx| program.funcs.get(idx))
            .map_or("another export", |func| func.name.as_str());
        vm.cancel();
        return Err(Failure::Error(format!(
            "checkpoint was taken in export `{started}`, not `{}`; pass `--fn {started}`",
            run.export
        )));
    }
    if let RestoredState::HostCall(call) = restored {
        vm.cancel();
        return Err(Failure::Error(format!(
            "checkpoint waits on a reply from host function #{}, which `morrow resume` \
             cannot provide",
            call.extern_idx
        )));
    }
    let limits = vm.suspended_limits().unwrap_or(ceilings);
    let mut host = SysHost::new(
        program,
        &run.permissions,
        run.json,
        run.script_args.clone(),
        limits.memory_bytes,
    )?;
    match run_stepped(
        &mut vm,
        program,
        &mut host,
        run.pause.as_ref(),
        save_seal.as_ref(),
        run.json,
    )? {
        Stepped::Finished(result) => report_result(run, &loaded, &host, result),
        Stepped::Paused => Ok(()),
    }
}

/// The `--json` result of a finished run; `-e` results embed the expression's JSON as is.
fn value_json(outcome: &Outcome, eval: bool) -> String {
    let canonical = outcome.value.format_canonical();
    let mut w = JsonWriter::new();
    w.push_raw("{\"ok\":true,\"value\":");
    match &outcome.value {
        HostValue::String(json) if eval => w.push_raw(json),
        value => value.write_json(&mut w),
    }
    w.push_raw(",\"canonical\":");
    match &outcome.value {
        HostValue::String(json) if eval => w.push_str(json),
        _ => w.push_str(&canonical),
    }
    w.push_raw(",\"fuel_used\":");
    w.push_u64(outcome.stats.fuel_used);
    w.push_raw(",\"mem_peak\":");
    w.push_u64(outcome.stats.mem_peak);
    w.push_raw("}\n");
    w.into_string()
}

/// Print what `main` returned: nothing for `()` and `Ok(())`, the `Ok` payload or the value
/// otherwise, and `Err(msg)` as `error: msg` on stderr with exit code 1.
fn print_main_value(value: &HostValue) -> Result<(), Failure> {
    match value {
        HostValue::Unit => Ok(()),
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } if type_name == "Result" => match (variant_name.as_str(), fields.as_slice()) {
            ("Ok", [HostValue::Unit]) => Ok(()),
            ("Ok", [inner]) => report::stdout(&format!("{}\n", inner.format_canonical())),
            ("Err", [HostValue::String(message)]) => {
                report::stderr(&format!("error: {message}\n"));
                Err(Failure::Reported)
            }
            ("Err", [inner]) => {
                report::stderr(&format!("error: {}\n", inner.format_canonical()));
                Err(Failure::Reported)
            }
            _ => report::stdout(&format!("{}\n", value.format_canonical())),
        },
        other => report::stdout(&format!("{}\n", other.format_canonical())),
    }
}

/// `morrow run --plan`: everything the run would need, without running anything.
fn print_plan(
    program: &Program,
    args: &RunArgs,
    plan: &Plan,
    limits: Limits,
) -> Result<(), Failure> {
    let perms = &args.permissions;
    let mut granted = Vec::new();
    if perms.stdin {
        granted.push(String::from("--allow-stdin"));
    }
    granted.extend(sys::describe_grant(&perms.read, "--allow-read"));
    granted.extend(sys::describe_grant(&perms.write, "--allow-write"));
    granted.extend(sys::describe_grant(&perms.env, "--allow-env"));
    granted.extend(sys::describe_grant(&perms.exec, "--allow-exec"));
    if perms.clock {
        granted.push(String::from("--allow-clock"));
    }
    let missing: Vec<&str> = plan.missing.iter().filter_map(|cap| cap.flag()).collect();
    let runtime_checked: Vec<&str> = plan
        .reaches
        .iter()
        .filter_map(|r| r.capability)
        .filter(|cap| sys::is_scoped(*cap, perms))
        .filter_map(Capability::flag)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let export = program
        .find_export(&args.export)
        .map(|(_, f)| {
            format!(
                "{}({}) -> {}",
                f.name,
                type_list(program, &f.sig.params),
                f.sig.ret.display_with(&program.types)
            )
        })
        .unwrap_or_default();
    let sha = morrow::program_sha256(program);
    if args.json {
        let lists = PlanLists {
            granted: &granted,
            missing: &missing,
            runtime_checked: &runtime_checked,
        };
        return report::stdout(&plan_json(args, plan, limits, &sha, &export, &lists));
    }
    let mut out = format!("program sha256: {sha}\nexport: {export}\n");
    let _ = writeln!(
        out,
        "limits: fuel={} memory={} depth={}",
        limits.fuel, limits.memory_bytes, limits.call_depth
    );
    out.push_str("\nhost functions it may call:\n");
    if plan.reaches.is_empty() {
        out.push_str("  (none: a pure function of its arguments)\n");
    }
    let need = |reach: &sys::Reach| {
        reach.capability.map_or("not bound by `morrow run`", |cap| {
            cap.flag().unwrap_or("no flag needed")
        })
    };
    let width = plan.reaches.iter().map(|r| r.name.len()).max().unwrap_or(0);
    let need_width = plan
        .reaches
        .iter()
        .map(|r| need(r).len())
        .max()
        .unwrap_or(0);
    for reach in &plan.reaches {
        let _ = writeln!(
            out,
            "  {:width$}  {:need_width$}  [{}]",
            reach.name,
            need(reach),
            reach_status(reach, plan, perms)
        );
    }
    let _ = writeln!(
        out,
        "\ngranted: {}",
        if granted.is_empty() {
            String::from("(none)")
        } else {
            granted.join(" ")
        }
    );
    if !runtime_checked.is_empty() {
        let _ = writeln!(
            out,
            "scoped (checked again on every call): {}",
            runtime_checked.join(" ")
        );
    }
    if plan.missing.is_empty() {
        out.push_str("verdict: ready to run\n");
    } else {
        let _ = writeln!(out, "missing: {}", missing.join(" "));
        out.push_str("verdict: `morrow run` would refuse to start\n");
    }
    report::stdout(&out)
}

/// The display lists of a `--plan` report.
struct PlanLists<'a> {
    granted: &'a [String],
    missing: &'a [&'a str],
    runtime_checked: &'a [&'a str],
}

fn plan_json(
    args: &RunArgs,
    plan: &Plan,
    limits: Limits,
    sha: &str,
    export: &str,
    lists: &PlanLists<'_>,
) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"ok\":true,\"program_sha256\":");
    w.push_str(sha);
    w.push_raw(",\"export\":");
    w.push_str(&args.export);
    w.push_raw(",\"signature\":");
    w.push_str(export);
    w.push_raw(",\"limits\":{\"fuel\":");
    w.push_u64(limits.fuel);
    w.push_raw(",\"memory\":");
    w.push_u64(limits.memory_bytes);
    w.push_raw(",\"depth\":");
    w.push_u64(u64::from(limits.call_depth));
    w.push_raw("},\"reaches\":[");
    for (i, reach) in plan.reaches.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"name\":");
        w.push_str(&reach.name);
        w.push_raw(",\"permission\":");
        match reach.capability {
            Some(cap) => w.push_str(cap.name()),
            None => w.push_raw("null"),
        }
        w.push_raw(",\"status\":");
        w.push_str(reach_status(reach, plan, &args.permissions));
        w.push_char('}');
    }
    w.push_raw("],\"granted\":");
    push_str_list(&mut w, lists.granted.iter().map(String::as_str));
    w.push_raw(",\"missing\":");
    push_str_list(&mut w, lists.missing.iter().copied());
    w.push_raw(",\"runtime_checked\":");
    push_str_list(&mut w, lists.runtime_checked.iter().copied());
    w.push_raw(",\"runnable\":");
    w.push_raw(if plan.missing.is_empty() {
        "true"
    } else {
        "false"
    });
    w.push_raw("}\n");
    w.into_string()
}

fn reach_status(reach: &sys::Reach, plan: &Plan, perms: &Permissions) -> &'static str {
    match reach.capability {
        None => "unbound",
        Some(cap) if plan.missing.contains(&cap) => "missing",
        Some(cap) if sys::is_scoped(cap, perms) => "scoped",
        Some(Capability::Always | Capability::Stdout) => "allowed",
        Some(_) => "granted",
    }
}

fn push_str_list<'a>(w: &mut JsonWriter, items: impl Iterator<Item = &'a str>) {
    w.push_char('[');
    for (i, item) in items.enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(item);
    }
    w.push_char(']');
}

/// Run with a flight recorder and write the transcript to `path` (mode 0600 on Unix: it
/// holds everything the script read).
fn record(
    vm: &mut Vm,
    program: &Program,
    host: &mut dyn Host,
    args: &RunArgs,
    call_args: &[HostValue],
    limits: Limits,
    path: &Path,
) -> Result<Result<Outcome, Trap>, Failure> {
    let (result, transcript) =
        morrow::record_run_on(vm, program, host, &args.export, call_args, limits)
            .map_err(|err| Failure::Error(err.to_string()))?;
    let mut text = transcript.to_json();
    text.push('\n');
    write_private(path, text.as_bytes())
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))?;
    Ok(result)
}

/// Write `text` to `path`, readable and writable only by the owner on Unix.
fn write_private(path: &Path, bytes: impl AsRef<[u8]>) -> std::io::Result<()> {
    use std::io::Write as _;
    let bytes = bytes.as_ref();
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(0o600);
        let mut file = options.open(path)?;
        // `mode` applies only to new files; tighten an existing one too.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        options.open(path)?.write_all(bytes)
    }
}

/// The OS-entropy seed for `--seed random`. Only the CLI reads entropy; the generator in
/// the core stays deterministic for a given seed.
pub fn random_seed() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut hasher = RandomState::new().build_hasher();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    hasher.write_u128(nanos);
    hasher.write_u32(std::process::id());
    hasher.finish()
}

/// Property-test options from `--fuzz`, `--cases`, `--seed`, and `--shrink-limit`.
fn fuzz_options(args: &TestArgs) -> (FuzzOptions, bool) {
    let mut options = if args.fuzz {
        FuzzOptions::fuzz()
    } else {
        FuzzOptions::sample()
    };
    let mut random = false;
    match args.seed {
        Some(SeedArg::Fixed(seed)) => options.seed = seed,
        Some(SeedArg::Random) => {
            options.seed = random_seed();
            random = true;
        }
        None => {}
    }
    if let Some(cases) = args.cases {
        options.cases = cases;
    }
    if let Some(limit) = args.shrink_limit {
        options.shrink_limit = limit;
    }
    (options, random)
}

/// File-name stem for a test: lowercase ASCII letters and digits joined by `-`.
fn test_slug(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        slug.push_str("test");
    }
    slug
}

/// Where `--fuzz-out` saved one failing property's artifacts.
struct SavedFailure {
    args: std::path::PathBuf,
    transcript: Option<std::path::PathBuf>,
}

/// Save each failing property's minimized arguments, transcript, and the runnable test
/// image (`tests.mrb`) in `dir`.
fn save_fuzz_artifacts(
    dir: &Path,
    program: &Program,
    report: &TestReport,
) -> Result<BTreeMap<String, SavedFailure>, Failure> {
    let failures: Vec<_> = report
        .results
        .iter()
        .filter_map(|case| {
            let failure = case.fuzz.as_ref()?.failure.as_ref()?;
            Some((case, failure))
        })
        .collect();
    let mut saved = BTreeMap::new();
    if failures.is_empty() {
        return Ok(saved);
    }
    let io_err = |path: &Path, err: std::io::Error| {
        Failure::Error(format!("cannot write `{}`: {err}", path.display()))
    };
    fs::create_dir_all(dir).map_err(|err| io_err(dir, err))?;
    let image = dir.join("tests.mrb");
    fs::write(&image, morrow::encode(&morrow::runnable_view(program)))
        .map_err(|err| io_err(&image, err))?;
    let mut used: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (case, failure) in failures {
        let base = test_slug(&case.name);
        let mut stem = base.clone();
        let mut n = 2_u32;
        while !used.insert(stem.clone()) {
            stem = format!("{base}-{n}");
            n = n.saturating_add(1);
        }
        let args_path = dir.join(format!("{stem}.args.json"));
        let mut w = JsonWriter::new();
        w.push_raw("{\"test\":");
        w.push_str(&case.name);
        w.push_raw(",\"seed\":");
        w.push_str(&failure.seed.to_string());
        w.push_raw(",\"case_index\":");
        w.push_u64(failure.case_index);
        w.push_raw(",\"shrink_steps\":");
        w.push_u64(failure.shrink_steps);
        w.push_raw(",\"minimized_args\":");
        w.push_raw(&failure.minimized_json);
        w.push_raw(",\"original_args\":");
        w.push_raw(&failure.original_json);
        w.push_raw("}\n");
        write_private(&args_path, w.as_str()).map_err(|err| io_err(&args_path, err))?;
        let transcript = match &failure.transcript {
            Some(transcript) => {
                let path = dir.join(format!("{stem}.transcript.json"));
                let mut text = transcript.to_json();
                text.push('\n');
                write_private(&path, &text).map_err(|err| io_err(&path, err))?;
                Some(path)
            }
            None => None,
        };
        saved.insert(
            case.name.clone(),
            SavedFailure {
                args: args_path,
                transcript,
            },
        );
    }
    Ok(saved)
}

fn case_summary(case: &TestCaseResult) -> String {
    let status = if case.passed { "ok" } else { "FAILED" };
    let Some(fuzz) = &case.fuzz else {
        return status.to_owned();
    };
    let discarded = if fuzz.discarded > 0 {
        format!(", {} discarded", fuzz.discarded)
    } else {
        String::new()
    };
    if is_inconclusive(case) {
        return format!(
            "{status} (inconclusive: {} cases ran{discarded})",
            fuzz.cases_run
        );
    }
    fuzz.failure.as_ref().map_or_else(
        || format!("{status} ({} cases{discarded})", fuzz.cases_run),
        |failure| {
            format!(
                "{status} (failed at case {}, shrunk in {} step(s){discarded})",
                failure.case_index, failure.shrink_steps
            )
        },
    )
}

/// A run that checks nothing should not look like a passing one: refuse a filter that
/// matches no test, and refuse (`--require-tests`) or warn about a script without tests.
fn check_selection(args: &TestArgs, declared: usize, any_selected: bool) -> Result<(), Failure> {
    if any_selected {
        return Ok(());
    }
    let input = args.input.display();
    if declared == 0 {
        if args.require_tests || args.filter.is_some() {
            return Err(Failure::Error(format!("`{input}` has no tests")));
        }
        report::stderr(&format!("warning: `{input}` has no tests\n"));
        return Ok(());
    }
    let filter = args.filter.as_deref().unwrap_or_default();
    Err(Failure::Error(format!(
        "no test name in `{input}` contains `{filter}` ({declared} declared)"
    )))
}

pub fn test(args: &TestArgs) -> Result<(), Failure> {
    let loaded = load_program_with(&args.input, &args.libs, args.json, true)?;
    let program = &*loaded.program;
    let selected = |test: &morrow::TestDesc| {
        args.filter
            .as_deref()
            .is_none_or(|text| test.name.contains(text))
    };
    check_selection(
        args,
        program.tests.len(),
        program.tests.iter().any(selected),
    )?;
    let (options, random) = fuzz_options(args);
    if random {
        report::stderr(&format!("morrow test: random seed {}\n", options.seed));
    }
    let limits = args.limits.resolve(loaded.limits);
    let report = morrow::run_selected_tests(program, limits, &options, selected);
    let saved = match &args.fuzz_out {
        Some(dir) => save_fuzz_artifacts(dir, program, &report)?,
        None => BTreeMap::new(),
    };
    let source_text = read_text(&args.input).ok();
    let saved_tests = match &args.save_test {
        Some(path) => save_counterexample_tests(path, program, &report, source_text.as_deref())?,
        None => Vec::new(),
    };
    if args.json {
        let mut text = report.to_json();
        text.push('\n');
        report::stdout(&text)?;
        for line in &saved_tests {
            report::stderr(&format!("{line}\n"));
        }
    } else {
        let names: BTreeMap<String, Vec<String>> = source_text
            .as_deref()
            .map(|text| morrow::test_param_names(text).into_iter().collect())
            .unwrap_or_default();
        let view = morrow::runnable_view(program);
        let mut text = String::new();
        for case in &report.results {
            let _ = writeln!(text, "test {} ... {}", case.name, case_summary(case));
        }
        for (case, test) in report
            .results
            .iter()
            .zip(view.tests.iter().filter(|test| selected(test)))
        {
            let Some(trap) = &case.trap else {
                continue;
            };
            let _ = writeln!(text, "\n---- {} ----", case.name);
            if is_inconclusive(case) {
                text.push_str(&inconclusive_text(case));
                continue;
            }
            if let Some(failure) = case.fuzz.as_ref().and_then(|f| f.failure.as_ref()) {
                let context = CounterexampleContext {
                    args,
                    program,
                    limits,
                    names: names.get(&case.name),
                    saved: saved.get(&case.name),
                };
                text.push_str(&counterexample_text(&context, &view, test, case, failure));
            }
            text.push_str(&report::render_trap(
                trap,
                loaded.sources.as_ref(),
                Stream::Stdout,
            ));
        }
        if !saved_tests.is_empty() {
            text.push('\n');
            for line in &saved_tests {
                let _ = writeln!(text, "{line}");
            }
        }
        let verdict = if report.all_passed() { "ok" } else { "FAILED" };
        let skipped = program.tests.len().saturating_sub(report.results.len());
        let skipped = if skipped > 0 {
            format!("; {skipped} filtered out")
        } else {
            String::new()
        };
        let _ = writeln!(
            text,
            "\ntest result: {verdict}. {} passed; {} failed{skipped}",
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

/// What a counterexample block needs besides the failing case itself.
struct CounterexampleContext<'a> {
    args: &'a TestArgs,
    program: &'a Program,
    limits: Limits,
    /// Parameter names from the source, when it could be read.
    names: Option<&'a Vec<String>>,
    /// Where `--fuzz-out` saved this case's artifacts.
    saved: Option<&'a SavedFailure>,
}

/// Why a test that `assume(...)` discarded checked nothing.
fn inconclusive_text(case: &TestCaseResult) -> String {
    case.fuzz.as_ref().map_or_else(
        || {
            String::from(
                "  Inconclusive: an assume(...) condition was false, so the test checked \
                 nothing.\n",
            )
        },
        |fuzz| {
            format!(
                "  Inconclusive: all {} generated cases were discarded by assume(...), so the \
                 property checked nothing.\n  Loosen the assumptions or generate more cases \
                 with --cases <N>.\n",
                fuzz.discarded
            )
        },
    )
}

/// The counterexample block of a failing property test: the minimized input by parameter
/// name, the `assert_eq` operands, how far it shrank, and how to reproduce and keep it.
fn counterexample_text(
    ctx: &CounterexampleContext<'_>,
    view: &Program,
    test: &morrow::TestDesc,
    case: &TestCaseResult,
    failure: &morrow::FuzzFailure,
) -> String {
    let program = ctx.program;
    let display = |v: &HostValue| morrow::testgen::display_value(v, &program.types);
    let params = morrow::testing::test_params(view, test);
    let names = param_labels(ctx.names, params.len());
    let plural = |n: u64| if n == 1 { "" } else { "s" };
    let mut out = String::new();
    let executions = case.fuzz.as_ref().map_or(0, |f| f.cases_run);
    let _ = writeln!(
        out,
        "  Found a counterexample after {executions} execution{}.\n",
        plural(executions)
    );
    let values: Vec<String> = failure.minimized_args.iter().map(display).collect();
    out.push_str(&crate::explore_cmd::arg_table("    ", &names, &values));
    if let Some(detail) = morrow::capture_assertion_detail(
        program,
        test.func_idx,
        &failure.minimized_args,
        ctx.limits,
    ) && let (Some(left), Some(right)) = (&detail.left, &detail.right)
    {
        let _ = writeln!(out, "\n    Expected: {right}\n    Actual:   {left}");
    }
    if failure.shrink_steps > 0 && failure.minimized_args != failure.original_args {
        let original: Vec<String> = failure
            .original_args
            .iter()
            .zip(&names)
            .map(|(v, name)| format!("{name} = {}", display(v)))
            .collect();
        let _ = writeln!(
            out,
            "\n    Reduced from {} ({} shrink step{}).",
            original.join(", "),
            failure.shrink_steps,
            plural(failure.shrink_steps)
        );
    }
    let input = ctx.args.input.display();
    let fuzz_flag = if ctx.args.fuzz { "--fuzz " } else { "" };
    let _ = writeln!(
        out,
        "\n  Seed {seed} found it at case {}. Reproduce: morrow test {fuzz_flag}--seed {seed} {input}",
        failure.case_index,
        seed = failure.seed,
    );
    if ctx.args.save_test.is_none() {
        let _ = writeln!(
            out,
            "  Keep it as a regression test: morrow test --save-test {input} {input}"
        );
    }
    if let Some(saved) = ctx.saved {
        let _ = writeln!(out, "  Saved: {}", saved.args.display());
        if let Some(path) = &saved.transcript {
            let _ = writeln!(
                out,
                "  Replay: morrow replay --tests {input} {}",
                path.display()
            );
        }
    }
    out.push('\n');
    out
}

/// A test that failed only because `assume(...)` discarded everything it would check.
fn is_inconclusive(case: &TestCaseResult) -> bool {
    !case.passed
        && case.fuzz.as_ref().is_none_or(|f| f.failure.is_none())
        && case
            .trap
            .as_ref()
            .is_some_and(|t| t.message.starts_with("inconclusive:"))
}

/// Parameter names from the source, falling back to `arg0`, `arg1`, ... when unknown.
fn param_labels(names: Option<&Vec<String>>, count: usize) -> Vec<String> {
    (0..count)
        .map(|i| {
            names
                .and_then(|names| names.get(i))
                .cloned()
                .unwrap_or_else(|| format!("arg{i}"))
        })
        .collect()
}

/// Text of `span` in `text`.
fn span_text(text: &str, span: morrow::Span) -> Option<&str> {
    text.get(usize::try_from(span.start).ok()?..usize::try_from(span.end).ok()?)
}

/// A plain `test` block that runs the body of property test `name` (declared in `source`)
/// on one concrete input: the leading mocks, then a typed `let` per parameter bound to its
/// minimized value, then the original body.
fn counterexample_test(
    source: &str,
    name: &str,
    test_name: &str,
    program: &Program,
    params: &[TypeRef],
    args: &[HostValue],
) -> Result<String, String> {
    let mut diags = Vec::new();
    let module = morrow_syntax::parse(
        morrow::SourceId(0),
        source,
        &CompileLimits::default(),
        &mut diags,
    );
    let decl = module
        .items
        .iter()
        .find_map(|item| match item {
            morrow_syntax::Item::Test(test) if test.name == name && !test.params.is_empty() => {
                Some(test)
            }
            _ => None,
        })
        .ok_or_else(|| format!("property test \"{name}\" is not declared in the input file"))?;
    let text = span_text(source, decl.span).ok_or("test span out of range")?;
    let params_end = decl
        .params
        .last()
        .map_or(decl.span.start, |p| p.span.end)
        .saturating_sub(decl.span.start);
    let open = text
        .get(usize::try_from(params_end).unwrap_or(0)..)
        .and_then(|rest| rest.find('{'))
        .and_then(|i| i.checked_add(usize::try_from(params_end).ok()?))
        .ok_or("cannot find the test body")?;
    let close = text
        .rfind('}')
        .ok_or("cannot find the end of the test body")?;
    let body_start = match decl.mocks.last() {
        Some(mock) => usize::try_from(mock.span.end.saturating_sub(decl.span.start))
            .map_err(|_| "mock span out of range")?,
        None => open.saturating_add(1),
    };
    let body = text
        .get(body_start..close)
        .ok_or("test body out of range")?;
    let mut out = format!("test {} {{\n", morrow::testgen::string_literal(test_name));
    if let (Some(first), Some(last)) = (decl.mocks.first(), decl.mocks.last()) {
        let start = first.span;
        let mocks = span_text(
            source,
            morrow::Span {
                end: last.span.end,
                ..start
            },
        )
        .ok_or("mock span out of range")?;
        let _ = writeln!(out, "    {mocks}");
    }
    for ((param, ty), value) in decl.params.iter().zip(params).zip(args) {
        let literal = morrow::mr_literal(value, ty, &program.types, None)
            .map_err(|err| format!("cannot write `{}` as a literal: {err}", param.name))?;
        let binding = span_text(source, param.span).unwrap_or(&param.name);
        let _ = writeln!(out, "    let {binding} = {literal}");
    }
    out.push_str(
        body.trim_start_matches([' ', '\t'])
            .trim_start_matches('\n'),
    );
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str("}\n");
    Ok(morrow::format_source(&out).unwrap_or(out))
}

/// Reserve names across both the destination module and the tests in one save operation.
pub struct TestNames(BTreeSet<String>);

impl TestNames {
    pub fn from_source(source: &str) -> Self {
        // Parse so that escaped names and unusual spacing still count, and comments do not.
        let module = morrow_syntax::parse(
            morrow::SourceId(0),
            source,
            &CompileLimits::default(),
            &mut Vec::new(),
        );
        Self(
            module
                .items
                .into_iter()
                .filter_map(|item| match item {
                    morrow_syntax::Item::Test(test) => Some(test.name),
                    _ => None,
                })
                .collect(),
        )
    }

    pub fn claim(&mut self, base: &str) -> String {
        let mut name = base.to_owned();
        let mut n = 2_usize;
        while self.0.contains(&name) {
            name = format!("{base} {n}");
            n = n.saturating_add(1);
        }
        self.0.insert(name.clone());
        name
    }
}

/// `--save-test`: append a concrete regression test for each failing property test to
/// `path`. Returns one human-readable line per saved (or skipped) test.
fn save_counterexample_tests(
    path: &Path,
    program: &Program,
    report: &TestReport,
    source: Option<&str>,
) -> Result<Vec<String>, Failure> {
    let view = morrow::runnable_view(program);
    let existing = if path.exists() {
        read_text(path)?
    } else {
        String::new()
    };
    let mut names = TestNames::from_source(&existing);
    let mut lines = Vec::new();
    let mut tests = Vec::new();
    for (case, test) in report.results.iter().zip(&view.tests) {
        let Some(failure) = case.fuzz.as_ref().and_then(|f| f.failure.as_ref()) else {
            continue;
        };
        let Some(source) = source else {
            lines.push(format!(
                "Skipped \"{}\": the input source could not be read",
                case.name
            ));
            continue;
        };
        let test_name = names.claim(&format!("{} (counterexample)", case.name));
        let params = morrow::testing::test_params(&view, test);
        match counterexample_test(
            source,
            &case.name,
            &test_name,
            program,
            params,
            &failure.minimized_args,
        ) {
            Ok(test_source) => {
                lines.push(format!(
                    "Saved regression test \"{test_name}\" to {}.",
                    path.display()
                ));
                tests.push(test_source);
            }
            Err(message) => lines.push(format!("Skipped \"{}\": {message}", case.name)),
        }
    }
    if !tests.is_empty() {
        crate::explore_cmd::save_tests(path, &tests)?;
    }
    Ok(lines)
}

pub fn type_list(program: &Program, types: &[morrow::TypeRef]) -> String {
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

pub fn missing_export(program: &Program, export: &str) -> Failure {
    let exports = export_names(program);
    let available = if exports.is_empty() {
        String::from("the program has no `pub fn` exports")
    } else {
        format!("available exports: {}", exports.join(", "))
    };
    Failure::Error(format!("export `{export}` not found; {available}"))
}

pub fn reach(args: &ReachArgs) -> Result<(), Failure> {
    if let Some(diff) = &args.diff {
        return reach_diff(args, diff);
    }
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
        let mut text = ReachSnapshot::from_program(program).to_json();
        text.push('\n');
        return report::stdout(&text);
    }
    let mut out = String::new();
    for export in &exports {
        let names = morrow::export_reaches(program, export).unwrap_or_default();
        let _ = writeln!(out, "{export}: {}", may_call_text(&names));
    }
    report::stdout(&out)
}

/// `morrow reach --diff OLD NEW`: exit 0 when clean or the gate passed, 1 when `--fail-on`
/// triggered, 2 for usage or load errors.
fn reach_diff(args: &ReachArgs, diff: &ReachDiffArgs) -> Result<(), Failure> {
    let sides = reach_side(&args.input, &args.libs, &diff.old_libs, args.json).and_then(|old| {
        reach_side(&diff.new, &args.libs, &diff.new_libs, args.json).map(|new| (old, new))
    });
    let (old, new) = sides.map_err(|failure| load_failure(failure, args.json))?;
    if let Some(export) = &args.export
        && old.export(export).is_none()
        && new.export(export).is_none()
    {
        let message = format!("export `{export}` is in neither OLD nor NEW");
        return Err(load_failure(Failure::Error(message), args.json));
    }
    let result = morrow::reach_diff(&old, &new, args.export.as_deref());
    if args.json {
        let mut text = result.to_json();
        text.push('\n');
        report::stdout(&text)?;
    } else {
        report::stdout(&result.render_text())?;
    }
    let failed = match diff.fail_on {
        Some(FailOn::Added) => result.widens(),
        Some(FailOn::Any) => result.has_any_change(),
        None => false,
    };
    if failed {
        Err(Failure::Exit(1))
    } else {
        Ok(())
    }
}

/// Report a load failure of `reach --diff` and turn it into exit code 2.
fn load_failure(failure: Failure, json: bool) -> Failure {
    match failure {
        Failure::Exit(code) => Failure::Exit(code),
        Failure::Reported => Failure::Exit(2),
        Failure::Error(message) => {
            if json {
                let _ = report::stdout(&report::error_json(&message));
            } else {
                report::stderr(&format!("error: {message}\n"));
            }
            Failure::Exit(2)
        }
    }
}

/// One side of a reach diff: a saved `reach --json` snapshot, `.mrb` bytecode, or `.mr`
/// source compiled with the shared `--lib` modules plus this side's own.
fn reach_side(
    path: &Path,
    shared: &[Lib],
    own: &[Lib],
    json: bool,
) -> Result<ReachSnapshot, Failure> {
    let bytes = read_bytes(path)?;
    let looks_json = path.extension().is_some_and(|ext| ext == "json")
        || bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{');
    let source = !looks_json && !is_bytecode(path, &bytes);
    if !source && !own.is_empty() {
        return Err(Failure::Error(format!(
            "`--old-lib`/`--new-lib` apply only to .mr sources, not `{}`",
            path.display()
        )));
    }
    if looks_json {
        let text = String::from_utf8(bytes)
            .map_err(|_| Failure::Error(format!("`{}` is not valid UTF-8", path.display())))?;
        return ReachSnapshot::from_json(&text).map_err(|err| {
            Failure::Error(format!(
                "invalid reach snapshot `{}`: {err}",
                path.display()
            ))
        });
    }
    let mut libs: Vec<Lib> = shared
        .iter()
        .filter(|lib| !own.iter().any(|o| o.name == lib.name))
        .cloned()
        .collect();
    if source {
        libs.extend(own.iter().cloned());
    } else {
        // Bytecode already contains every module; shared `--lib`s are for the source side.
        libs.clear();
    }
    let loaded = load_program(path, &libs, json)?;
    Ok(ReachSnapshot::from_program(&loaded.program))
}

pub fn replay(args: &ReplayArgs) -> Result<(), Failure> {
    if args.debug {
        return crate::debug_cmd::replay_debug(args);
    }
    let loaded = load_program_with(&args.input, &args.libs, args.json, args.tests)?;
    // Test transcripts start a test function, which only the runnable view exports.
    let view = args.tests.then(|| morrow::runnable_view(&loaded.program));
    let program = view.as_ref().unwrap_or(&*loaded.program);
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
