//! The CLI-only `sys` host for standalone scripts, guarded by `--allow-*` permissions.
//!
//! The interface (`morrow_project::SYS_INTERFACE`) is pure Morrow source; only this module
//! performs I/O on its behalf. Before a run starts, [`plan`] finds every host function the
//! export may call (`export_reaches`), checks each `sys.*` signature against the interface
//! (so a hand-made `.mrb` cannot smuggle in a different shape), and lists the permissions
//! that are missing. At run time, [`SysHost`] checks scoped paths, variables, and commands
//! again on every call; a denied call traps with `HostError`, so scripts cannot catch the
//! denial to probe the filesystem or environment.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, BufRead as _, Read, Write as _};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use morrow::{
    CompileLimits, Host, HostCtx, HostError, HostValue, Program, SourceSet, TypeDef, TypeRef,
    TypeTable,
};
use morrow_project::{SYS_INTERFACE, SYS_MODULE, SYS_ORIGIN};

use crate::args::{Grant, Permissions};
use crate::report::Failure;

/// Default fuel for scripts that use `sys` when neither `--fuel` nor `[limits]` sets it.
pub const SYS_DEFAULT_FUEL: u64 = 10_000_000;

/// Default memory for scripts that use `sys` when neither `--memory` nor `[limits]` sets it.
pub const SYS_DEFAULT_MEMORY: u64 = 32 * 1024 * 1024;

/// Prefix of the `HostError` message `sys.exit` stops a run with.
const EXIT_PREFIX: &str = "sys.exit(";

/// Bytes of host I/O covered by one unit of fuel.
const BYTES_PER_FUEL: u64 = 64;

/// Fuel charged per directory entry listed.
const FUEL_PER_ENTRY: u64 = 16;

/// What a `sys` function needs before it may run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    /// Always allowed: `args`, `eprint`, `eprintln`, `exit`.
    Always,
    /// Writes to stdout: allowed unless `--json` owns stdout.
    Stdout,
    Stdin,
    Read,
    Write,
    Env,
    Exec,
    Clock,
}

impl Capability {
    /// The flag that grants this capability, if one is needed.
    pub const fn flag(self) -> Option<&'static str> {
        match self {
            Self::Always | Self::Stdout => None,
            Self::Stdin => Some("--allow-stdin"),
            Self::Read => Some("--allow-read"),
            Self::Write => Some("--allow-write"),
            Self::Env => Some("--allow-env"),
            Self::Exec => Some("--allow-exec"),
            Self::Clock => Some("--allow-clock"),
        }
    }

    /// Stable lowercase name for JSON output.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Stdout => "stdout",
            Self::Stdin => "stdin",
            Self::Read => "read",
            Self::Write => "write",
            Self::Env => "env",
            Self::Exec => "exec",
            Self::Clock => "clock",
        }
    }
}

/// One function of the `sys` interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SysFn {
    Args,
    Print,
    Println,
    Eprint,
    Eprintln,
    Exit,
    ReadStdin,
    ReadLine,
    Cwd,
    ReadText,
    ListDir,
    PathKind,
    WriteText,
    AppendText,
    MakeDir,
    Remove,
    Env,
    Exec,
    NowMs,
}

/// Every `sys` function: its name below `sys.`, implementation, and capability.
const SYS_FNS: [(&str, SysFn, Capability); 19] = [
    ("args", SysFn::Args, Capability::Always),
    ("print", SysFn::Print, Capability::Stdout),
    ("println", SysFn::Println, Capability::Stdout),
    ("eprint", SysFn::Eprint, Capability::Always),
    ("eprintln", SysFn::Eprintln, Capability::Always),
    ("exit", SysFn::Exit, Capability::Always),
    ("read_stdin", SysFn::ReadStdin, Capability::Stdin),
    ("read_line", SysFn::ReadLine, Capability::Stdin),
    ("cwd", SysFn::Cwd, Capability::Read),
    ("read_text", SysFn::ReadText, Capability::Read),
    ("list_dir", SysFn::ListDir, Capability::Read),
    ("path_kind", SysFn::PathKind, Capability::Read),
    ("write_text", SysFn::WriteText, Capability::Write),
    ("append_text", SysFn::AppendText, Capability::Write),
    ("make_dir", SysFn::MakeDir, Capability::Write),
    ("remove", SysFn::Remove, Capability::Write),
    ("env", SysFn::Env, Capability::Env),
    ("exec", SysFn::Exec, Capability::Exec),
    ("now_ms", SysFn::NowMs, Capability::Clock),
];

/// The `sys` function a qualified extern name refers to.
fn lookup(qualified: &str) -> Option<(SysFn, Capability)> {
    let name = qualified
        .strip_prefix(SYS_MODULE)
        .and_then(|rest| rest.strip_prefix('.'))?;
    SYS_FNS
        .iter()
        .find(|(fn_name, _, _)| *fn_name == name)
        .map(|(_, func, cap)| (*func, *cap))
}

fn is_sys_name(qualified: &str) -> bool {
    qualified
        .strip_prefix(SYS_MODULE)
        .is_some_and(|rest| rest.starts_with('.'))
}

/// Whether `permissions` (and the output mode) allow `cap`.
pub const fn is_granted(cap: Capability, permissions: &Permissions, json: bool) -> bool {
    match cap {
        Capability::Always => true,
        Capability::Stdout => !json,
        Capability::Stdin => permissions.stdin,
        Capability::Read => permissions.read.is_granted(),
        Capability::Write => permissions.write.is_granted(),
        Capability::Env => permissions.env.is_granted(),
        Capability::Exec => permissions.exec.is_granted(),
        Capability::Clock => permissions.clock,
    }
}

/// Whether `cap` is granted only for some paths, variables, or commands.
pub const fn is_scoped(cap: Capability, permissions: &Permissions) -> bool {
    let grant = match cap {
        Capability::Read => &permissions.read,
        Capability::Write => &permissions.write,
        Capability::Env => &permissions.env,
        Capability::Exec => &permissions.exec,
        _ => return false,
    };
    matches!(grant, Grant::Scoped(_))
}

/// One host function an export may call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reach {
    pub name: String,
    /// The `sys` capability it needs, or `None` for a host function `morrow run` does not
    /// bind (calling it traps).
    pub capability: Option<Capability>,
}

/// What a run of one export needs, found from bytecode alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub reaches: Vec<Reach>,
    /// Capabilities that are needed but not granted, in a stable order.
    pub missing: Vec<Capability>,
}

impl Plan {
    /// Whether the export may call any `sys` function.
    pub fn uses_sys(&self) -> bool {
        self.reaches.iter().any(|r| r.capability.is_some())
    }

    /// The reachable functions that need `cap`.
    pub fn functions_needing(&self, cap: Capability) -> Vec<&str> {
        self.reaches
            .iter()
            .filter(|r| r.capability == Some(cap))
            .map(|r| r.name.as_str())
            .collect()
    }

    /// The refusal message for missing permissions, naming functions and flags.
    pub fn refusal(&self, export: &str) -> String {
        let mut out = format!(
            "refusing to run `{export}`: it may call host functions that need permissions \
             that were not granted\n"
        );
        let mut flags = Vec::new();
        for cap in &self.missing {
            let names = self.functions_needing(*cap).join(", ");
            if let Some(flag) = cap.flag() {
                let _ = writeln!(out, "  {names} needs {flag}");
                flags.push(flag);
            } else {
                let _ = writeln!(
                    out,
                    "  {names} writes to stdout, which `--json` reserves for the result \
                     (use sys.eprint or sys.eprintln, or drop --json)"
                );
            }
        }
        if !flags.is_empty() {
            let _ = writeln!(out, "re-run with: {}", flags.join(" "));
        }
        out.push_str("no code ran; `morrow run --plan <file>` lists everything a script may need");
        out
    }
}

/// Find what running `export` needs and check every reachable `sys` signature.
pub fn plan(
    program: &Program,
    export: &str,
    permissions: &Permissions,
    json: bool,
) -> Result<Plan, Failure> {
    let names = morrow::export_reaches(program, export).unwrap_or_default();
    let mut reaches = Vec::with_capacity(names.len());
    let mut reference: Option<std::sync::Arc<Program>> = None;
    for name in names {
        if !is_sys_name(&name) {
            reaches.push(Reach {
                name,
                capability: None,
            });
            continue;
        }
        let Some((_, cap)) = lookup(&name) else {
            return Err(Failure::Error(format!(
                "`{name}` is not part of the CLI `sys` interface; this program was built \
                 against a different `sys` module"
            )));
        };
        if reference.is_none() {
            reference = Some(reference_program()?);
        }
        let Some(reference) = &reference else {
            continue;
        };
        check_signature(program, reference, &name)?;
        reaches.push(Reach {
            name,
            capability: Some(cap),
        });
    }
    let mut missing: Vec<Capability> = reaches
        .iter()
        .filter_map(|r| r.capability)
        .filter(|cap| !is_granted(*cap, permissions, json))
        .collect();
    missing.sort_unstable();
    missing.dedup();
    Ok(Plan { reaches, missing })
}

/// A program that declares the real `sys` interface, to compare signatures against.
fn reference_program() -> Result<std::sync::Arc<Program>, Failure> {
    let mut sources = SourceSet::new();
    let added = sources
        .add("sysref", "import sys\n")
        .and_then(|_| sources.add_with_origin(SYS_MODULE, SYS_INTERFACE, SYS_ORIGIN));
    if added.is_err() {
        return Err(Failure::Error(String::from(
            "internal error: cannot load the `sys` interface",
        )));
    }
    morrow::compile(&sources, "sysref", &CompileLimits::default()).map_err(|err| {
        Failure::Error(format!(
            "internal error: the `sys` interface does not compile: {}",
            err.to_json()
        ))
    })
}

/// Require `name`'s signature in `program` to match the real interface exactly, including
/// the fields and variants of the records and enums it uses.
fn check_signature(program: &Program, reference: &Program, name: &str) -> Result<(), Failure> {
    let found = program.externs.iter().find(|e| e.qualified_name == name);
    let expected = reference.externs.iter().find(|e| e.qualified_name == name);
    let (Some(found), Some(expected)) = (found, expected) else {
        return Err(Failure::Error(format!(
            "`{name}` is not part of the CLI `sys` interface"
        )));
    };
    let found_shape = sig_shape(&found.sig.params, &found.sig.ret, &program.types);
    let expected_shape = sig_shape(&expected.sig.params, &expected.sig.ret, &reference.types);
    if found_shape == expected_shape {
        return Ok(());
    }
    Err(Failure::Error(format!(
        "`{name}` does not match the CLI `sys` interface:\n  expected {expected_shape}\n  \
         found    {found_shape}"
    )))
}

fn sig_shape(params: &[TypeRef], ret: &TypeRef, table: &TypeTable) -> String {
    let params: Vec<String> = params.iter().map(|ty| type_shape(ty, table, 0)).collect();
    format!("({}) -> {}", params.join(", "), type_shape(ret, table, 0))
}

/// A structural rendering of `ty` that spells out record fields and enum variants.
fn type_shape(ty: &TypeRef, table: &TypeTable, depth: u32) -> String {
    const MAX_DEPTH: u32 = 8;
    let next = depth.saturating_add(1);
    match ty {
        TypeRef::List(inner) => format!("List<{}>", type_shape(inner, table, next)),
        TypeRef::Option(inner) => format!("Option<{}>", type_shape(inner, table, next)),
        TypeRef::Result(ok, err) => format!(
            "Result<{}, {}>",
            type_shape(ok, table, next),
            type_shape(err, table, next)
        ),
        TypeRef::Record(id) | TypeRef::Enum(id) if depth < MAX_DEPTH => match table.get(*id) {
            Some(TypeDef::Record { name, fields }) => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, type_shape(&f.ty, table, next)))
                    .collect();
                format!("{name} {{ {} }}", fields.join(", "))
            }
            Some(TypeDef::Enum { name, variants }) => {
                let variants: Vec<String> = variants
                    .iter()
                    .map(|v| {
                        let payload: Vec<String> = v
                            .payload
                            .iter()
                            .map(|ty| type_shape(ty, table, next))
                            .collect();
                        if payload.is_empty() {
                            v.name.clone()
                        } else {
                            format!("{}({})", v.name, payload.join(", "))
                        }
                    })
                    .collect();
                format!("{name} {{ {} }}", variants.join(", "))
            }
            None => String::from("<invalid type>"),
        },
        other => other.display_with(table),
    }
}

/// Where a scoped capability applies.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Scope<T> {
    Denied,
    All,
    Only(Vec<T>),
}

/// Canonicalize the roots of a path grant. A root that does not exist is an error.
fn path_scope(grant: &Grant, flag: &str) -> Result<Scope<PathBuf>, Failure> {
    match grant {
        Grant::Denied => Ok(Scope::Denied),
        Grant::All => Ok(Scope::All),
        Grant::Scoped(paths) => paths
            .iter()
            .map(|path| {
                fs::canonicalize(path)
                    .map_err(|err| Failure::Error(format!("cannot grant `{flag}={path}`: {err}")))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Scope::Only),
    }
}

fn name_scope(grant: &Grant) -> Scope<String> {
    match grant {
        Grant::Denied => Scope::Denied,
        Grant::All => Scope::All,
        Grant::Scoped(names) => Scope::Only(names.clone()),
    }
}

/// The granted read roots as display strings, for `--plan`.
pub fn describe_grant(grant: &Grant, flag: &str) -> Vec<String> {
    match grant {
        Grant::Denied => Vec::new(),
        Grant::All => vec![String::from(flag)],
        Grant::Scoped(values) => values.iter().map(|v| format!("{flag}={v}")).collect(),
    }
}

/// The CLI host that implements `sys` for `morrow run`.
pub struct SysHost {
    /// The `sys` function behind each extern index (`None`: not bound).
    fns: Vec<Option<SysFn>>,
    names: Vec<String>,
    stdin: bool,
    clock: bool,
    stdout: bool,
    read: Scope<PathBuf>,
    write: Scope<PathBuf>,
    env: Scope<String>,
    exec: Scope<String>,
    args: Vec<String>,
    memory_limit: u64,
    /// The code `sys.exit` was called with; the run then stops with a `HostError` trap.
    pub exit_code: Option<i64>,
}

impl SysHost {
    /// Bind `program`'s `sys` externs. Path grants are canonicalized now, so a granted root
    /// that does not exist fails before anything runs.
    pub fn new(
        program: &Program,
        permissions: &Permissions,
        json: bool,
        args: Vec<String>,
        memory_limit: u64,
    ) -> Result<Self, Failure> {
        Ok(Self {
            fns: program
                .externs
                .iter()
                .map(|ext| lookup(&ext.qualified_name).map(|(func, _)| func))
                .collect(),
            names: program
                .externs
                .iter()
                .map(|ext| ext.qualified_name.clone())
                .collect(),
            stdin: permissions.stdin,
            clock: permissions.clock,
            stdout: !json,
            read: path_scope(&permissions.read, "--allow-read")?,
            write: path_scope(&permissions.write, "--allow-write")?,
            env: name_scope(&permissions.env),
            exec: name_scope(&permissions.exec),
            args,
            memory_limit,
            exit_code: None,
        })
    }

    fn name(&self, idx: usize) -> &str {
        self.names.get(idx).map_or("<unknown>", String::as_str)
    }

    fn dispatch(
        &mut self,
        func: SysFn,
        name: &str,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match func {
            SysFn::Args => Ok(HostValue::List(
                self.args.iter().cloned().map(HostValue::String).collect(),
            )),
            SysFn::Print | SysFn::Println => {
                if !self.stdout {
                    return Err(HostError::new(format!(
                        "{name}: stdout is reserved for the `--json` result"
                    )));
                }
                let text = str_arg(args, 0, name)?;
                charge(ctx, text.len())?;
                write_out(io::stdout().lock(), text, func == SysFn::Println);
                Ok(HostValue::Unit)
            }
            SysFn::Eprint | SysFn::Eprintln => {
                let text = str_arg(args, 0, name)?;
                charge(ctx, text.len())?;
                write_out(io::stderr().lock(), text, func == SysFn::Eprintln);
                Ok(HostValue::Unit)
            }
            SysFn::Exit => {
                let code = int_arg(args, 0, name)?;
                self.exit_code = Some(code);
                Err(HostError::new(format!("{EXIT_PREFIX}{code})")))
            }
            SysFn::ReadStdin => self.read_stdin(ctx),
            SysFn::ReadLine => self.read_line(ctx),
            SysFn::Cwd => Ok(cwd()),
            SysFn::ReadText => self.read_text(str_arg(args, 0, name)?, name, ctx),
            SysFn::ListDir => self.list_dir(str_arg(args, 0, name)?, name, ctx),
            SysFn::PathKind => {
                let path = scoped_path(&self.read, "--allow-read", name, str_arg(args, 0, name)?)?;
                Ok(path_kind_value(&path))
            }
            SysFn::WriteText | SysFn::AppendText => {
                let path = str_arg(args, 0, name)?;
                let text = str_arg(args, 1, name)?;
                charge(ctx, text.len())?;
                let target = self.write_target(path, name)?;
                let done = if func == SysFn::WriteText {
                    write_atomic(&target, text)
                } else {
                    append(&target, text)
                };
                Ok(unit_result(done.map_err(|err| io_message(path, &err))))
            }
            SysFn::MakeDir => {
                let path = str_arg(args, 0, name)?;
                let target = scoped_path(&self.write, "--allow-write", name, path)?;
                Ok(unit_result(
                    fs::create_dir_all(&target).map_err(|err| io_message(path, &err)),
                ))
            }
            SysFn::Remove => {
                let path = str_arg(args, 0, name)?;
                let target = self.write_target(path, name)?;
                Ok(unit_result(
                    remove(&target).map_err(|err| io_message(path, &err)),
                ))
            }
            SysFn::Env => self.env(str_arg(args, 0, name)?, name),
            SysFn::Exec => self.exec(args, name, ctx),
            SysFn::NowMs => Ok(HostValue::Int(now_ms())),
        }
    }

    fn read_stdin(&self, ctx: &mut HostCtx<'_>) -> Result<HostValue, HostError> {
        let mut bytes = Vec::new();
        let read = io::stdin()
            .lock()
            .take(self.memory_limit.saturating_add(1))
            .read_to_end(&mut bytes);
        charge(ctx, bytes.len())?;
        Ok(match read {
            Err(err) => err_value(format!("cannot read stdin: {err}")),
            Ok(_) if len_u64(bytes.len()) > self.memory_limit => err_value(format!(
                "stdin is larger than the memory limit of {} bytes",
                self.memory_limit
            )),
            Ok(_) => String::from_utf8(bytes).map_or_else(
                |_| err_value(String::from("stdin is not valid UTF-8")),
                |text| ok_value(HostValue::String(text)),
            ),
        })
    }

    fn read_line(&self, ctx: &mut HostCtx<'_>) -> Result<HostValue, HostError> {
        let mut bytes = Vec::new();
        let read = io::stdin()
            .lock()
            .take(self.memory_limit)
            .read_until(b'\n', &mut bytes);
        charge(ctx, bytes.len())?;
        match read {
            Ok(0) | Err(_) => Ok(none_value()),
            Ok(_) => {
                if bytes.last() == Some(&b'\n') {
                    bytes.pop();
                    if bytes.last() == Some(&b'\r') {
                        bytes.pop();
                    }
                }
                Ok(some_value(HostValue::String(
                    String::from_utf8_lossy(&bytes).into_owned(),
                )))
            }
        }
    }

    fn read_text(
        &self,
        path: &str,
        name: &str,
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let target = scoped_path(&self.read, "--allow-read", name, path)?;
        let meta = match fs::metadata(&target) {
            Ok(meta) => meta,
            Err(err) => return Ok(err_value(io_message(path, &err))),
        };
        if !meta.is_file() {
            return Ok(err_value(format!("`{path}` is not a regular file")));
        }
        if meta.len() > self.memory_limit {
            return Ok(err_value(format!(
                "`{path}` is {} bytes, more than the memory limit of {} bytes",
                meta.len(),
                self.memory_limit
            )));
        }
        charge(ctx, usize::try_from(meta.len()).unwrap_or(usize::MAX))?;
        let mut bytes = Vec::new();
        let read = fs::File::open(&target)
            .and_then(|file| file.take(self.memory_limit).read_to_end(&mut bytes));
        Ok(match read {
            Err(err) => err_value(io_message(path, &err)),
            Ok(_) => String::from_utf8(bytes).map_or_else(
                |_| err_value(format!("`{path}` is not valid UTF-8")),
                |text| ok_value(HostValue::String(text)),
            ),
        })
    }

    fn list_dir(
        &self,
        path: &str,
        name: &str,
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let target = scoped_path(&self.read, "--allow-read", name, path)?;
        let reader = match fs::read_dir(&target) {
            Ok(reader) => reader,
            Err(err) => return Ok(err_value(io_message(path, &err))),
        };
        let mut entries = Vec::new();
        for entry in reader {
            let entry = match entry {
                Ok(entry) => entry,
                Err(err) => return Ok(err_value(io_message(path, &err))),
            };
            ctx.charge_fuel(FUEL_PER_ENTRY).map_err(fuel_error)?;
            let entry_name = entry.file_name().to_string_lossy().into_owned();
            let kind = path_kind_value(&entry.path());
            entries.push((entry_name, kind));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let list = entries
            .into_iter()
            .map(|(entry_name, kind)| HostValue::Record {
                type_name: format!("{SYS_MODULE}.DirEntry"),
                fields: vec![HostValue::String(entry_name), kind],
            })
            .collect();
        Ok(ok_value(HostValue::List(list)))
    }

    /// Resolve a write target: its name must be a normal component, and with a scoped
    /// grant its parent (and the target itself, through any symlink) must lie inside a root.
    fn write_target(&self, path: &str, name: &str) -> Result<PathBuf, HostError> {
        let raw = Path::new(path);
        if !matches!(raw.components().next_back(), Some(Component::Normal(_))) {
            return Err(HostError::new(format!(
                "{name}: `{path}` does not name a file"
            )));
        }
        scoped_path(&self.write, "--allow-write", name, path)
    }

    fn env(&self, var: &str, name: &str) -> Result<HostValue, HostError> {
        let allowed = match &self.env {
            Scope::Denied => false,
            Scope::All => true,
            Scope::Only(names) => names.iter().any(|n| n == var),
        };
        if !allowed {
            return Err(denied(name, "--allow-env", var));
        }
        if var.is_empty() || var.contains(['=', '\0']) {
            return Ok(none_value());
        }
        Ok(std::env::var_os(var)
            .and_then(|value| value.into_string().ok())
            .map_or_else(none_value, |value| some_value(HostValue::String(value))))
    }

    fn exec(
        &self,
        args: &[HostValue],
        name: &str,
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let cmd = str_arg(args, 0, name)?;
        let child_args = str_list_arg(args, 1, name)?;
        let input = str_arg(args, 2, name)?;
        let allowed = match &self.exec {
            Scope::Denied => false,
            Scope::All => true,
            Scope::Only(cmds) => cmds.iter().any(|c| c == cmd),
        };
        if !allowed {
            return Err(denied(name, "--allow-exec", cmd));
        }
        charge(ctx, input.len())?;
        let run = run_child(cmd, &child_args, input, self.memory_limit);
        Ok(match run {
            Err(message) => err_value(message),
            Ok((code, stdout, stderr)) => {
                charge(ctx, stdout.len().saturating_add(stderr.len()))?;
                ok_value(HostValue::Record {
                    type_name: format!("{SYS_MODULE}.ExecResult"),
                    fields: vec![
                        HostValue::Int(code),
                        HostValue::String(stdout),
                        HostValue::String(stderr),
                    ],
                })
            }
        })
    }

    /// Category-level check, repeated at run time as defense in depth.
    const fn allowed(&self, func: SysFn) -> bool {
        match func {
            SysFn::Args
            | SysFn::Eprint
            | SysFn::Eprintln
            | SysFn::Exit
            | SysFn::Print
            | SysFn::Println => true,
            SysFn::ReadStdin | SysFn::ReadLine => self.stdin,
            SysFn::Cwd | SysFn::ReadText | SysFn::ListDir | SysFn::PathKind => {
                !matches!(self.read, Scope::Denied)
            }
            SysFn::WriteText | SysFn::AppendText | SysFn::MakeDir | SysFn::Remove => {
                !matches!(self.write, Scope::Denied)
            }
            SysFn::Env => !matches!(self.env, Scope::Denied),
            SysFn::Exec => !matches!(self.exec, Scope::Denied),
            SysFn::NowMs => self.clock,
        }
    }
}

impl Host for SysHost {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        let idx = usize::try_from(extern_idx).unwrap_or(usize::MAX);
        let name = self.name(idx).to_owned();
        let Some(func) = self.fns.get(idx).copied().flatten() else {
            return Err(HostError::new(format!(
                "extern fn `{name}` is not bound: `morrow run` provides only the `sys` host \
                 functions"
            )));
        };
        if !self.allowed(func) {
            let flag = lookup(&name)
                .and_then(|(_, cap)| cap.flag())
                .unwrap_or("a permission");
            return Err(HostError::new(format!("{name}: {flag} was not granted")));
        }
        self.dispatch(func, &name, args, ctx)
    }
}

fn denied(name: &str, flag: &str, what: &str) -> HostError {
    HostError::new(format!(
        "{name}: `{what}` is outside what {flag} grants (permission denied)"
    ))
}

/// Resolve `path` for a call that needs `scope`. With a scoped grant the path is resolved
/// through symlinks and must lie inside one of the roots, component by component.
fn scoped_path(
    scope: &Scope<PathBuf>,
    flag: &str,
    name: &str,
    path: &str,
) -> Result<PathBuf, HostError> {
    if path.is_empty() || path.contains('\0') {
        return Err(HostError::new(format!("{name}: invalid path `{path}`")));
    }
    match scope {
        Scope::Denied => Err(HostError::new(format!("{name}: {flag} was not granted"))),
        Scope::All => Ok(PathBuf::from(path)),
        Scope::Only(roots) => {
            let resolved = resolve(Path::new(path)).ok_or_else(|| denied(name, flag, path))?;
            if roots.iter().any(|root| resolved.starts_with(root)) {
                Ok(resolved)
            } else {
                Err(denied(name, flag, path))
            }
        }
    }
}

/// The canonical form of `path`: walks left-to-right from the root, canonicalizing
/// each existing prefix (following symlinks), rejecting `..` over missing directories,
/// and preserving plain trailing components.
fn resolve(path: &Path) -> Option<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    let mut resolved = PathBuf::new();
    let mut still_existing = true;
    for comp in absolute.components() {
        match comp {
            Component::Prefix(_) | Component::RootDir => {
                resolved.push(comp);
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if !still_existing || fs::symlink_metadata(&resolved).is_err() {
                    return None;
                }
                resolved = fs::canonicalize(&resolved).ok()?;
                let _ = resolved.pop();
            }
            Component::Normal(part) => {
                if let Some(text) = part.to_str()
                    && (text == ".." || text.contains('/') || text.contains('\\'))
                {
                    for seg in text.split(['/', '\\']) {
                        if seg.is_empty() || seg == "." {
                            continue;
                        }
                        if seg == ".." {
                            if !still_existing || fs::symlink_metadata(&resolved).is_err() {
                                return None;
                            }
                            resolved = fs::canonicalize(&resolved).ok()?;
                            let _ = resolved.pop();
                        } else {
                            resolved.push(seg);
                            if still_existing {
                                if let Ok(canon) = fs::canonicalize(&resolved) {
                                    resolved = canon;
                                } else {
                                    still_existing = false;
                                }
                            }
                        }
                    }
                } else {
                    resolved.push(part);
                    if still_existing {
                        if let Ok(canon) = fs::canonicalize(&resolved) {
                            resolved = canon;
                        } else {
                            still_existing = false;
                        }
                    }
                }
            }
        }
    }
    Some(resolved)
}

fn path_kind_value(path: &Path) -> HostValue {
    let variant = match fs::metadata(path) {
        Ok(meta) if meta.is_file() => "File",
        Ok(meta) if meta.is_dir() => "Dir",
        Err(err) if err.kind() == io::ErrorKind::NotFound => "Missing",
        Ok(_) | Err(_) => "Other",
    };
    HostValue::Variant {
        type_name: format!("{SYS_MODULE}.PathKind"),
        variant_name: String::from(variant),
        fields: Vec::new(),
    }
}

fn write_atomic(target: &Path, text: &str) -> io::Result<()> {
    let parent = match target.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{file_name}.morrow-{}.tmp", std::process::id()));
    let written = fs::write(&tmp, text).and_then(|()| fs::rename(&tmp, target));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

fn append(target: &Path, text: &str) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(target)?;
    file.write_all(text.as_bytes())
}

fn remove(target: &Path) -> io::Result<()> {
    if fs::symlink_metadata(target)?.is_dir() {
        fs::remove_dir(target)
    } else {
        fs::remove_file(target)
    }
}

fn cwd() -> HostValue {
    match std::env::current_dir() {
        Ok(dir) => dir.into_os_string().into_string().map_or_else(
            |_| err_value(String::from("the working directory is not valid UTF-8")),
            |dir| ok_value(HostValue::String(dir)),
        ),
        Err(err) => err_value(format!("cannot read the working directory: {err}")),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// Run `cmd` directly (no shell) with an empty environment; capture at most `cap` bytes of
/// each output stream. Returns the exit code (`-1` when killed by a signal) and the output.
fn run_child(
    cmd: &str,
    argv: &[String],
    input: &str,
    cap: u64,
) -> Result<(i64, String, String), String> {
    let mut child = Command::new(cmd)
        .args(argv)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("cannot run `{cmd}`: {err}"))?;
    let stdin = child.stdin.take();
    let input = input.as_bytes().to_vec();
    let writer = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            // A child that exits without reading its input is not an error.
            let _ = stdin.write_all(&input);
        }
    });
    let stderr = child.stderr.take();
    let err_reader = std::thread::spawn(move || stderr.map(|s| read_capped(s, cap)));
    let out = child.stdout.take().map(|s| read_capped(s, cap));
    let err = err_reader.join().ok().flatten();
    let _ = writer.join();
    let status = child
        .wait()
        .map_err(|e| format!("cannot wait for `{cmd}`: {e}"))?;
    let (out, out_over) = out.unwrap_or_default();
    let (err, err_over) = err.unwrap_or_default();
    if out_over || err_over {
        return Err(format!(
            "output of `{cmd}` is larger than the memory limit of {cap} bytes"
        ));
    }
    Ok((
        status.code().map_or(-1, i64::from),
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    ))
}

/// Read at most `cap` bytes, then drain the rest so the child never blocks on a full pipe.
fn read_capped(reader: impl Read, cap: u64) -> (Vec<u8>, bool) {
    let mut bytes = Vec::new();
    let mut limited = reader.take(cap.saturating_add(1));
    let _ = limited.read_to_end(&mut bytes);
    let over = len_u64(bytes.len()) > cap;
    if over {
        let _ = io::copy(&mut limited.into_inner(), &mut io::sink());
    }
    (bytes, over)
}

fn write_out(mut stream: impl io::Write, text: &str, newline: bool) {
    // A closed pipe is not the script's fault; there is nowhere to report it.
    let _ = stream.write_all(text.as_bytes());
    if newline {
        let _ = stream.write_all(b"\n");
    }
    let _ = stream.flush();
}

fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Charge fuel proportional to `bytes` of host I/O.
fn charge(ctx: &mut HostCtx<'_>, bytes: usize) -> Result<(), HostError> {
    ctx.charge_fuel(len_u64(bytes) / BYTES_PER_FUEL)
        .map_err(fuel_error)
}

fn fuel_error(_: morrow::TrapKind) -> HostError {
    HostError::new("out of fuel during host I/O")
}

fn io_message(path: &str, err: &io::Error) -> String {
    format!("`{path}`: {err}")
}

fn str_arg<'a>(args: &'a [HostValue], idx: usize, name: &str) -> Result<&'a str, HostError> {
    match args.get(idx) {
        Some(HostValue::String(s)) => Ok(s),
        _ => Err(bad_args(name)),
    }
}

fn int_arg(args: &[HostValue], idx: usize, name: &str) -> Result<i64, HostError> {
    match args.get(idx) {
        Some(HostValue::Int(n)) => Ok(*n),
        _ => Err(bad_args(name)),
    }
}

fn str_list_arg(args: &[HostValue], idx: usize, name: &str) -> Result<Vec<String>, HostError> {
    match args.get(idx) {
        Some(HostValue::List(items)) => items
            .iter()
            .map(|item| match item {
                HostValue::String(s) => Ok(s.clone()),
                _ => Err(bad_args(name)),
            })
            .collect(),
        _ => Err(bad_args(name)),
    }
}

fn bad_args(name: &str) -> HostError {
    HostError::new(format!(
        "{name}: arguments do not match the `sys` interface"
    ))
}

fn variant(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: String::from(type_name),
        variant_name: String::from(variant_name),
        fields,
    }
}

fn ok_value(value: HostValue) -> HostValue {
    variant("Result", "Ok", vec![value])
}

fn err_value(message: String) -> HostValue {
    variant("Result", "Err", vec![HostValue::String(message)])
}

fn unit_result(result: Result<(), String>) -> HostValue {
    match result {
        Ok(()) => ok_value(HostValue::Unit),
        Err(message) => err_value(message),
    }
}

fn some_value(value: HostValue) -> HostValue {
    variant("Option", "Some", vec![value])
}

fn none_value() -> HostValue {
    variant("Option", "None", Vec::new())
}

/// The exit code a `sys.exit` trap stands for, as a process exit status.
pub fn exit_status(code: i64) -> u8 {
    u8::try_from(code).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_interface_extern_has_an_implementation() {
        let program = reference_program().unwrap();
        let names: Vec<&str> = program
            .externs
            .iter()
            .map(|e| e.qualified_name.as_str())
            .collect();
        assert_eq!(names.len(), SYS_FNS.len());
        for name in names {
            assert!(lookup(name).is_some(), "{name} has no implementation");
            check_signature(&program, &program, name).unwrap();
        }
    }

    #[test]
    fn resolve_handles_missing_tails() {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        let missing = base.join("morrow-sys-missing").join("a.txt");
        assert_eq!(resolve(&missing), Some(missing.clone()));
        // Build from raw `temp_dir()` so Rust on Windows does not normalize `..`
        // away inside `Path::join` on a verbatim `\\?\` prefix before `resolve`.
        let traversal = std::env::temp_dir()
            .join("morrow-sys-missing")
            .join("..")
            .join("x");
        assert_eq!(resolve(&traversal), None, "traversal={traversal:?}");
    }

    #[test]
    fn scoped_paths_match_whole_components() {
        let base = fs::canonicalize(std::env::temp_dir()).unwrap();
        let root = base.join("morrow-sys-scope");
        fs::create_dir_all(&root).unwrap();
        let scope = Scope::Only(vec![root.clone()]);
        let inside = root.join("f.txt").display().to_string();
        assert!(scoped_path(&scope, "--allow-read", "sys.read_text", &inside).is_ok());
        let sibling = format!("{}-evil/f.txt", root.display());
        assert!(scoped_path(&scope, "--allow-read", "sys.read_text", &sibling).is_err());
        let escape = root.join("../etc").display().to_string();
        assert!(scoped_path(&scope, "--allow-read", "sys.read_text", &escape).is_err());
    }
}
