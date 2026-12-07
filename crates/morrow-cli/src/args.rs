//! Hand-written, dependency-free argument parsing for the `morrow` CLI.

use std::fmt;
use std::path::PathBuf;

use morrow::Limits;

/// Subcommands understood by the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    Check,
    Fmt,
    Compile,
    Run,
    Disasm,
    Test,
    Schema,
    Reach,
    Replay,
    Fix,
    Explain,
    Bindgen,
    Lsp,
}

impl Sub {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "check" => Some(Self::Check),
            "fmt" => Some(Self::Fmt),
            "compile" => Some(Self::Compile),
            "run" => Some(Self::Run),
            "disasm" => Some(Self::Disasm),
            "test" => Some(Self::Test),
            "schema" => Some(Self::Schema),
            "reach" => Some(Self::Reach),
            "replay" => Some(Self::Replay),
            "fix" => Some(Self::Fix),
            "explain" => Some(Self::Explain),
            "bindgen" => Some(Self::Bindgen),
            "lsp" => Some(Self::Lsp),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Fmt => "fmt",
            Self::Compile => "compile",
            Self::Run => "run",
            Self::Disasm => "disasm",
            Self::Test => "test",
            Self::Schema => "schema",
            Self::Reach => "reach",
            Self::Replay => "replay",
            Self::Fix => "fix",
            Self::Explain => "explain",
            Self::Bindgen => "bindgen",
            Self::Lsp => "lsp",
        }
    }

    pub const fn usage(self) -> &'static str {
        match self {
            Self::Check => "morrow check [--json] [--lib <name>=<path>]... <file.mr>",
            Self::Fmt => "morrow fmt [--check | --write] <file.mr>",
            Self::Compile => {
                "morrow compile [--json] [--lib <name>=<path>]... <file.mr> -o <out.mrb>"
            }
            Self::Run => {
                "morrow run [--json] [--lib <name>=<path>]... [--fn <export>] [--fuel <N>] \
                 [--memory <N>] [--depth <N>] [--record <transcript.json>] <file.mr|file.mrb>"
            }
            Self::Disasm => "morrow disasm [--lib <name>=<path>]... <file.mr|file.mrb>",
            Self::Test => {
                "morrow test [--json] [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] \
                 [--depth <N>] <file.mr>"
            }
            Self::Schema => "morrow schema [--json] [--lib <name>=<path>]... <file.mr|file.mrb>",
            Self::Reach => {
                "morrow reach [--json] [--lib <name>=<path>]... <file.mr|file.mrb> [export]"
            }
            Self::Replay => {
                "morrow replay [--json] [--lib <name>=<path>]... <file.mr|file.mrb> \
                 <transcript.json>"
            }
            Self::Fix => "morrow fix [--dry-run] [--json] [--lib <name>=<path>]... <file.mr>",
            Self::Explain => "morrow explain [--list] <CODE>",
            Self::Bindgen => {
                "morrow bindgen [--lang rust] --interface [<name>=]<iface.mr> \
                 [--exports <contract.mr>] [--lib <name>=<path>]... [--out <path.rs>]"
            }
            Self::Lsp => "morrow lsp [--stdio]",
        }
    }

    pub const fn help(self) -> &'static str {
        match self {
            Self::Check => CHECK_HELP,
            Self::Fmt => FMT_HELP,
            Self::Compile => COMPILE_HELP,
            Self::Run => RUN_HELP,
            Self::Disasm => DISASM_HELP,
            Self::Test => TEST_HELP,
            Self::Schema => SCHEMA_HELP,
            Self::Reach => REACH_HELP,
            Self::Replay => REPLAY_HELP,
            Self::Fix => FIX_HELP,
            Self::Explain => EXPLAIN_HELP,
            Self::Bindgen => BINDGEN_HELP,
            Self::Lsp => LSP_HELP,
        }
    }
}

pub const MAIN_HELP: &str = "\
morrow - check, format, compile, run, test, and replay Morrow scripts

Usage:
  morrow <command> [options] <file>

Commands:
  check     Typecheck a script and report diagnostics
  fmt       Print, check, or rewrite canonical formatting
  compile   Compile a script to MRBC v2/v3 bytecode (.mrb)
  run       Run an exported function of a .mr or .mrb file
  test      Run the script's `test \"...\"` blocks in the sandbox
  schema    Print the capability manifest: exports, externs, and types
  reach     List the host functions each export may call
  replay    Replay a recorded transcript and verify it matches exactly
  disasm    Print a deterministic disassembly of a .mr or .mrb file
  fix       Apply machine-applicable compiler fixes to a script
  explain   Explain an error code with a broken and a fixed example
  bindgen   Generate typed Rust host bindings and a contract verifier
  lsp       Run the Morrow language server over stdio

Options:
  -h, --help      Print help (also `morrow <command> --help`)
  -V, --version   Print version

Projects: a `morrow.toml` next to or above <file> supplies its [libs], the
modules under [modules].roots, and default [limits], so no `--lib` is needed.

Exit codes: 0 success, 1 diagnostics/trap/error, 2 usage error.
";

const CHECK_HELP: &str = "\
Typecheck a script and report diagnostics.

Usage:
  morrow check [--json] [--lib <name>=<path>]... <file.mr>

Options:
  --json                Print diagnostics as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

The root module name is the file stem (or `main` if the stem is not an identifier).
Inside a `morrow.toml` project, a file under [modules].roots is named by its
path: src/foo/bar.mr is `foo.bar`.
";

const FMT_HELP: &str = "\
Format a script canonically.

Usage:
  morrow fmt [--check | --write] <file.mr>

Options:
  --check       Exit 1 if the file is not canonically formatted (does not modify it)
  -w, --write   Rewrite the file in place
  -h, --help    Print help

Without --check or --write the formatted source is printed to stdout.
";

const COMPILE_HELP: &str = "\
Compile a script to MRBC v2/v3 bytecode.

Usage:
  morrow compile [--json] [--lib <name>=<path>]... <file.mr> -o <out.mrb>

Options:
  -o, --output <path>   Write bytecode to <path> (required)
  --json                Print the result or diagnostics as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help
";

const RUN_HELP: &str = "\
Run a zero-argument exported function of a .mr source or .mrb bytecode file.

Usage:
  morrow run [--json] [--lib <name>=<path>]... [--fn <export>] [--fuel <N>]
             [--memory <N>] [--depth <N>] <file.mr|file.mrb>

Options:
  --fn <export>         Exported function to call (default: main)
  --fuel <N>            Instruction fuel budget (default: [limits] or 100000)
  --memory <N>          Logical memory budget in bytes (default: [limits] or 1048576)
  --depth <N>           Maximum call depth (default: [limits] or 64)
  --record <path>       Write a replayable transcript of the run to <path>
  --json                Print the value or trap as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Bytecode is detected by the `MRBC` magic or the .mrb extension. `morrow run`
binds no host functions, so calling an `extern fn` traps with HostError.
Replay a recorded run with `morrow replay <file> <transcript.json>`.
";

const DISASM_HELP: &str = "\
Print a deterministic disassembly of a .mr source or .mrb bytecode file.

Usage:
  morrow disasm [--lib <name>=<path>]... <file.mr|file.mrb>

Options:
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help
";

const TEST_HELP: &str = "\
Run every `test \"...\"` block of a script in the sandbox.

Usage:
  morrow test [--json] [--lib <name>=<path>]... [--fuel <N>] [--memory <N>]
              [--depth <N>] <file.mr>

Options:
  --fuel <N>            Fuel budget per test (default: [limits] or 100000)
  --memory <N>          Memory budget per test in bytes (default: [limits] or 1048576)
  --depth <N>           Maximum call depth (default: [limits] or 64)
  --json                Print the test report as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Each test runs on a fresh VM. A test's `mock` lambdas answer the host calls it
makes; calling any other `extern fn` fails the test with HostError. Exit code 1
if any test fails.
";

const SCHEMA_HELP: &str = "\
Print the capability manifest of a .mr source or .mrb bytecode file.

Usage:
  morrow schema [--json] [--lib <name>=<path>]... <file.mr|file.mrb>

Options:
  --json                Print the canonical JSON manifest on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

The manifest lists every export with the host functions it may call, every
extern signature, every record and enum, and the default limits. It is
computed from bytecode alone; no code runs.
";

const REACH_HELP: &str = "\
List the host functions an export may call, found statically from bytecode.

Usage:
  morrow reach [--json] [--lib <name>=<path>]... <file.mr|file.mrb> [export]

Options:
  --json                Print the result as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Without [export], every export is listed.
";

const REPLAY_HELP: &str = "\
Replay a recorded transcript offline and verify it reproduces bit for bit.

Usage:
  morrow replay [--json] [--lib <name>=<path>]... <file.mr|file.mrb> <transcript.json>

Options:
  --json                Print the result as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

The program must match the transcript's SHA-256. Every host call must match the
recording in order, and the value or trap, fuel_used, and mem_peak must be
identical. Exit code 1 on any divergence.
";

const FIX_HELP: &str = "\
Apply every machine-applicable compiler fix to a script, in place.

Usage:
  morrow fix [--dry-run] [--json] [--lib <name>=<path>]... <file.mr>

Options:
  --dry-run             Report the fixes without writing the file
  --json                Print {\"ok\", \"applied\", \"fixes\", ...} as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Only fixes marked machine-applicable that edit <file.mr> itself are applied.
Conflicting edits are skipped; fixes run in up to four passes, so a fix
uncovered by an earlier one is applied too. Run `morrow check` afterwards for
anything that still needs a human.
";

const EXPLAIN_HELP: &str = "\
Explain a Morrow error code with a minimal broken example and its fix.

Usage:
  morrow explain <CODE>
  morrow explain --list

Options:
  --list       List every documented code with a one-line summary
  -h, --help   Print help

Codes are case-insensitive: `morrow explain e0210` works too.
";

const BINDGEN_HELP: &str = "\
Generate typed host bindings for a Morrow host interface module.

Usage:
  morrow bindgen [--lang rust] --interface [<name>=]<iface.mr>
                 [--exports <contract.mr>] [--lib <name>=<path>]... [--out <path.rs>]

Options:
  --lang <lang>             Target language (default and only choice: rust)
  --interface [<name>=]<path>
                            Host interface module with the `pub record`, `pub enum`,
                            and `pub extern fn` items plugins import (required). Its
                            module name is <name>, or the file stem by default
  --exports <path>          Contract module whose root `pub fn` items are the exports
                            every plugin must provide (optional)
  --lib <name>=<path>       Add a module imported by the interface or the contract
                            (repeatable)
  -o, --out <path>          Write the bindings to <path>, creating parent directories
                            (default: print to stdout)
  -h, --help                Print help

The Rust output depends only on `std` and the `morrow` crate. It contains a Rust
type with `IntoValue` and `FromValue` for every record and enum, a `trait Externs`
with one method per extern, `linker`, `deferred_linker`, and `decode_pending_call`
for blocking and stepped hosts, a structural `verify(&Program)` contract check
with `instantiate`, and, with --exports, typed `<export>`, `start_<export>`, and
`decode_<export>_return` functions.

No `morrow.toml` is read: pass every imported module with --lib.
";

const LSP_HELP: &str = "\
Run the Morrow language server (LSP) over stdin and stdout.

Usage:
  morrow lsp [--stdio]

Options:
  --stdio      Accepted for editor compatibility; stdio is the only transport
  -h, --help   Print help

Editors start this command themselves; it is not meant to be run by hand.
";

/// A library module supplied with `--lib <name>=<path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lib {
    pub name: String,
    pub path: PathBuf,
}

/// `--fuel`, `--memory`, and `--depth` as given on the command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LimitArgs {
    pub fuel: Option<u64>,
    pub memory: Option<u64>,
    pub depth: Option<u32>,
}

impl LimitArgs {
    /// Flags given on the command line win over `base` (a manifest's `[limits]`).
    pub const fn resolve(self, base: Limits) -> Limits {
        Limits {
            fuel: match self.fuel {
                Some(fuel) => fuel,
                None => base.fuel,
            },
            memory_bytes: match self.memory {
                Some(memory) => memory,
                None => base.memory_bytes,
            },
            call_depth: match self.depth {
                Some(depth) => depth,
                None => base.call_depth,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FmtMode {
    Print,
    Check,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FmtArgs {
    pub mode: FmtMode,
    pub input: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub output: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub export: String,
    pub limits: LimitArgs,
    pub record: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub limits: LimitArgs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub export: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub transcript: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixArgs {
    pub dry_run: bool,
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplainArgs {
    Code(String),
    List,
}

/// Target language of `morrow bindgen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindgenLang {
    Rust,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindgenArgs {
    pub lang: BindgenLang,
    /// The interface module: its import name and path.
    pub interface: Lib,
    pub exports: Option<PathBuf>,
    pub libs: Vec<Lib>,
    pub out: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisasmArgs {
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

/// Fully parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Help(Option<Sub>),
    Version,
    Check(CheckArgs),
    Fmt(FmtArgs),
    Compile(CompileArgs),
    Run(RunArgs),
    Disasm(DisasmArgs),
    Test(TestArgs),
    Schema(SchemaArgs),
    Reach(ReachArgs),
    Replay(ReplayArgs),
    Fix(FixArgs),
    Explain(ExplainArgs),
    Bindgen(BindgenArgs),
    Lsp,
}

impl Command {
    /// Whether errors for this command should be reported as JSON on stdout.
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Check(a) => a.json,
            Self::Compile(a) => a.json,
            Self::Run(a) => a.json,
            Self::Test(a) => a.json,
            Self::Schema(a) => a.json,
            Self::Reach(a) => a.json,
            Self::Replay(a) => a.json,
            Self::Fix(a) => a.json,
            Self::Help(_)
            | Self::Version
            | Self::Fmt(_)
            | Self::Disasm(_)
            | Self::Explain(_)
            | Self::Bindgen(_)
            | Self::Lsp => false,
        }
    }
}

/// Invalid command line; reported with usage and exit code 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError {
    pub message: String,
    pub sub: Option<Sub>,
}

impl UsageError {
    fn new(sub: Option<Sub>, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            sub,
        }
    }
}

impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "error: {}", self.message)?;
        match self.sub {
            Some(sub) => write!(
                f,
                "\nUsage: {}\n\nRun `morrow {} --help` for more information.",
                sub.usage(),
                sub.name()
            ),
            None => write!(
                f,
                "\nUsage: morrow <command> [options] <file>\n\nRun `morrow --help` for more information."
            ),
        }
    }
}

enum Arg {
    Flag {
        name: String,
        inline: Option<String>,
    },
    Positional(String),
}

struct Tokens {
    sub: Option<Sub>,
    items: std::vec::IntoIter<String>,
    positional_only: bool,
}

impl Tokens {
    fn next_arg(&mut self) -> Option<Arg> {
        let raw = self.items.next()?;
        if self.positional_only || raw == "-" || !raw.starts_with('-') {
            return Some(Arg::Positional(raw));
        }
        if raw == "--" {
            self.positional_only = true;
            return self.next_arg();
        }
        if raw.starts_with("--")
            && let Some((name, value)) = raw.split_once('=')
        {
            return Some(Arg::Flag {
                name: name.to_owned(),
                inline: Some(value.to_owned()),
            });
        }
        Some(Arg::Flag {
            name: raw,
            inline: None,
        })
    }

    fn value(&mut self, flag: &str, inline: Option<String>) -> Result<String, UsageError> {
        if let Some(value) = inline {
            return Ok(value);
        }
        match self.items.next() {
            Some(value) if !value.starts_with('-') || value == "-" => Ok(value),
            _ => Err(UsageError::new(
                self.sub,
                format!("`{flag}` requires a value"),
            )),
        }
    }

    fn switch(&self, flag: &str, inline: Option<&String>) -> Result<(), UsageError> {
        match inline {
            None => Ok(()),
            Some(_) => Err(UsageError::new(
                self.sub,
                format!("`{flag}` does not take a value"),
            )),
        }
    }

    fn unknown(&self, flag: &str) -> UsageError {
        UsageError::new(self.sub, format!("unknown option `{flag}`"))
    }

    fn set_input(&self, slot: &mut Option<PathBuf>, value: String) -> Result<(), UsageError> {
        if let Some(prev) = slot {
            return Err(UsageError::new(
                self.sub,
                format!(
                    "expected exactly one input file, got `{}` and `{value}`",
                    prev.display()
                ),
            ));
        }
        *slot = Some(PathBuf::from(value));
        Ok(())
    }

    fn require_input(&self, slot: Option<PathBuf>) -> Result<PathBuf, UsageError> {
        slot.ok_or_else(|| UsageError::new(self.sub, "missing input file"))
    }
}

/// Parse `args` (excluding the program name) into a `Command`.
pub fn parse(args: Vec<String>) -> Result<Command, UsageError> {
    let mut items = args.into_iter();
    let Some(first) = items.next() else {
        return Ok(Command::Help(None));
    };
    match first.as_str() {
        "-h" | "--help" | "help" => {
            return Ok(Command::Help(
                items.next().as_deref().and_then(Sub::from_name),
            ));
        }
        "-V" | "--version" | "version" => return Ok(Command::Version),
        _ => {}
    }
    let Some(sub) = Sub::from_name(&first) else {
        let message = if first.starts_with('-') {
            format!("unknown option `{first}`")
        } else {
            format!("unknown command `{first}`")
        };
        return Err(UsageError::new(None, message));
    };
    let mut tokens = Tokens {
        sub: Some(sub),
        items,
        positional_only: false,
    };
    match sub {
        Sub::Check => parse_check(&mut tokens),
        Sub::Fmt => parse_fmt(&mut tokens),
        Sub::Compile => parse_compile(&mut tokens),
        Sub::Run => parse_run(&mut tokens),
        Sub::Disasm => parse_disasm(&mut tokens),
        Sub::Test => parse_test(&mut tokens),
        Sub::Schema => parse_schema(&mut tokens),
        Sub::Reach => parse_reach(&mut tokens),
        Sub::Replay => parse_replay(&mut tokens),
        Sub::Fix => parse_fix(&mut tokens),
        Sub::Explain => parse_explain(&mut tokens),
        Sub::Bindgen => parse_bindgen(&mut tokens),
        Sub::Lsp => parse_lsp(&mut tokens),
    }
}

fn parse_check(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Check))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    Ok(Command::Check(CheckArgs { json, libs, input }))
}

fn parse_fmt(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut check = false;
    let mut write = false;
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--check" => {
                    t.switch(&name, inline.as_ref())?;
                    check = true;
                }
                "-w" | "--write" => {
                    t.switch(&name, inline.as_ref())?;
                    write = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Fmt))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let mode = match (check, write) {
        (true, true) => {
            return Err(UsageError::new(
                t.sub,
                "`--check` and `--write` cannot be combined",
            ));
        }
        (true, false) => FmtMode::Check,
        (false, true) => FmtMode::Write,
        (false, false) => FmtMode::Print,
    };
    let input = t.require_input(input)?;
    Ok(Command::Fmt(FmtArgs { mode, input }))
}

fn parse_compile(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    let mut output = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-o" | "--output" => output = Some(PathBuf::from(t.value(&name, inline)?)),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Compile))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    let output =
        output.ok_or_else(|| UsageError::new(t.sub, "missing output path (`-o <out.mrb>`)"))?;
    Ok(Command::Compile(CompileArgs {
        json,
        libs,
        input,
        output,
    }))
}

fn parse_run(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    let mut export = String::from("main");
    let mut limits = LimitArgs::default();
    let mut record = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fn" => export = t.value(&name, inline)?,
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "--record" => record = Some(PathBuf::from(t.value(&name, inline)?)),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Run))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    Ok(Command::Run(RunArgs {
        json,
        libs,
        input,
        export,
        limits,
        record,
    }))
}

fn set_limit(
    sub: Option<Sub>,
    limits: &mut LimitArgs,
    flag: &str,
    value: &str,
) -> Result<(), UsageError> {
    match flag {
        "--fuel" => limits.fuel = Some(parse_number(sub, flag, value)?),
        "--memory" => limits.memory = Some(parse_number(sub, flag, value)?),
        _ => limits.depth = Some(parse_number(sub, flag, value)?),
    }
    Ok(())
}

fn parse_fix(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut dry_run = false;
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--dry-run" => {
                    t.switch(&name, inline.as_ref())?;
                    dry_run = true;
                }
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Fix))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    Ok(Command::Fix(FixArgs {
        dry_run,
        json,
        libs,
        input,
    }))
}

fn parse_explain(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut list = false;
    let mut code: Option<String> = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--list" => {
                    t.switch(&name, inline.as_ref())?;
                    list = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Explain))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => {
                if let Some(prev) = &code {
                    return Err(UsageError::new(
                        t.sub,
                        format!("expected exactly one error code, got `{prev}` and `{value}`"),
                    ));
                }
                code = Some(value);
            }
        }
    }
    match (list, code) {
        (true, None) => Ok(Command::Explain(ExplainArgs::List)),
        (true, Some(_)) => Err(UsageError::new(
            t.sub,
            "`--list` does not take an error code",
        )),
        (false, Some(code)) => Ok(Command::Explain(ExplainArgs::Code(code))),
        (false, None) => Err(UsageError::new(t.sub, "missing error code (e.g. `E0210`)")),
    }
}

fn parse_bindgen(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut lang = BindgenLang::Rust;
    let mut interface = None;
    let mut exports = None;
    let mut libs = Vec::new();
    let mut out = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--lang" => {
                    let value = t.value(&name, inline)?;
                    lang = match value.as_str() {
                        "rust" => BindgenLang::Rust,
                        _ => {
                            return Err(UsageError::new(
                                t.sub,
                                format!("unsupported `--lang {value}` (supported: rust)"),
                            ));
                        }
                    };
                }
                "--interface" => {
                    if interface.is_some() {
                        return Err(UsageError::new(t.sub, "`--interface` given twice"));
                    }
                    interface = Some(parse_interface(t.sub, &t.value(&name, inline)?)?);
                }
                "--exports" => {
                    if exports.is_some() {
                        return Err(UsageError::new(t.sub, "`--exports` given twice"));
                    }
                    exports = Some(PathBuf::from(t.value(&name, inline)?));
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-o" | "--out" => out = Some(PathBuf::from(t.value(&name, inline)?)),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Bindgen))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => {
                return Err(UsageError::new(
                    t.sub,
                    format!("unexpected argument `{value}` (use `--interface <path>`)"),
                ));
            }
        }
    }
    let interface =
        interface.ok_or_else(|| UsageError::new(t.sub, "missing `--interface <iface.mr>`"))?;
    Ok(Command::Bindgen(BindgenArgs {
        lang,
        interface,
        exports,
        libs,
        out,
    }))
}

/// `--interface [<name>=]<path>`: the module name defaults to the file stem.
fn parse_interface(sub: Option<Sub>, spec: &str) -> Result<Lib, UsageError> {
    if let Some((name, path)) = spec.split_once('=')
        && morrow_project::is_module_name(name)
    {
        return parse_lib(sub, &format!("{name}={path}"));
    }
    let path = PathBuf::from(spec);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    if !morrow_project::is_module_name(stem) {
        return Err(UsageError::new(
            sub,
            format!(
                "interface file stem `{stem}` is not a valid module name; \
                 pass `--interface <name>={spec}`"
            ),
        ));
    }
    Ok(Lib {
        name: stem.to_owned(),
        path,
    })
}

fn parse_lsp(t: &mut Tokens) -> Result<Command, UsageError> {
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--stdio" => t.switch(&name, inline.as_ref())?,
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Lsp))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => {
                return Err(UsageError::new(
                    t.sub,
                    format!("unexpected argument `{value}`"),
                ));
            }
        }
    }
    Ok(Command::Lsp)
}

fn parse_test(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    let mut limits = LimitArgs::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Test))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    Ok(Command::Test(TestArgs {
        json,
        libs,
        input,
        limits,
    }))
}

/// `--json`, `--lib` modules, and positional arguments of an inspection command.
type Inspect = (bool, Vec<Lib>, Vec<String>);

/// Shared `[--json] [--lib ..]... <positionals>` parser for the inspection commands.
/// Returns `Ok(Err(help))` when help was requested.
fn parse_inspect(t: &mut Tokens, help: Sub) -> Result<Result<Inspect, Command>, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut positionals = Vec::new();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-h" | "--help" => return Ok(Err(Command::Help(Some(help)))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => positionals.push(value),
        }
    }
    Ok(Ok((json, libs, positionals)))
}

fn parse_schema(t: &mut Tokens) -> Result<Command, UsageError> {
    let (json, libs, positionals) = match parse_inspect(t, Sub::Schema)? {
        Ok(parsed) => parsed,
        Err(help) => return Ok(help),
    };
    let mut input = None;
    for value in positionals {
        t.set_input(&mut input, value)?;
    }
    let input = t.require_input(input)?;
    Ok(Command::Schema(SchemaArgs { json, libs, input }))
}

fn parse_reach(t: &mut Tokens) -> Result<Command, UsageError> {
    let (json, libs, positionals) = match parse_inspect(t, Sub::Reach)? {
        Ok(parsed) => parsed,
        Err(help) => return Ok(help),
    };
    let mut items = positionals.into_iter();
    let input = t.require_input(items.next().map(PathBuf::from))?;
    let export = items.next();
    if let Some(extra) = items.next() {
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}`"),
        ));
    }
    Ok(Command::Reach(ReachArgs {
        json,
        libs,
        input,
        export,
    }))
}

fn parse_replay(t: &mut Tokens) -> Result<Command, UsageError> {
    let (json, libs, positionals) = match parse_inspect(t, Sub::Replay)? {
        Ok(parsed) => parsed,
        Err(help) => return Ok(help),
    };
    let mut items = positionals.into_iter();
    let input = t.require_input(items.next().map(PathBuf::from))?;
    let transcript = items
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| UsageError::new(t.sub, "missing transcript file"))?;
    if let Some(extra) = items.next() {
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}`"),
        ));
    }
    Ok(Command::Replay(ReplayArgs {
        json,
        libs,
        input,
        transcript,
    }))
}

fn parse_disasm(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut libs = Vec::new();
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Disasm))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    Ok(Command::Disasm(DisasmArgs { libs, input }))
}

fn parse_lib(sub: Option<Sub>, spec: &str) -> Result<Lib, UsageError> {
    let Some((name, path)) = spec.split_once('=') else {
        return Err(UsageError::new(
            sub,
            format!("`--lib {spec}` must have the form <name>=<path>"),
        ));
    };
    if !morrow_project::is_module_name(name) {
        return Err(UsageError::new(
            sub,
            format!("`--lib` module name `{name}` is not a valid module name"),
        ));
    }
    if path.is_empty() {
        return Err(UsageError::new(
            sub,
            format!("`--lib {name}=` is missing a path"),
        ));
    }
    Ok(Lib {
        name: name.to_owned(),
        path: PathBuf::from(path),
    })
}

fn parse_number<T: std::str::FromStr>(
    sub: Option<Sub>,
    flag: &str,
    value: &str,
) -> Result<T, UsageError> {
    value.replace('_', "").parse::<T>().map_err(|_| {
        UsageError::new(
            sub,
            format!("`{flag}` expects a non-negative integer, got `{value}`"),
        )
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn parses_run_with_limits_and_libs() {
        let cmd = parse(argv(&[
            "run",
            "--lib",
            "zdeck=z.mr",
            "--fuel=1_000",
            "--memory",
            "64",
            "--depth",
            "8",
            "--fn",
            "go",
            "--json",
            "a.mr",
        ]))
        .unwrap();
        let Command::Run(run) = cmd else {
            panic!("expected run, got {cmd:?}");
        };
        assert!(run.json);
        assert_eq!(run.export, "go");
        assert_eq!(run.limits.fuel, Some(1000));
        assert_eq!(run.limits.memory, Some(64));
        assert_eq!(run.limits.depth, Some(8));
        assert_eq!(run.libs.len(), 1);
        assert_eq!(run.input, PathBuf::from("a.mr"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(argv(&["check"])).is_err());
        assert!(parse(argv(&["check", "a.mr", "b.mr"])).is_err());
        assert!(parse(argv(&["check", "--lib", "9x=a.mr", "a.mr"])).is_err());
        assert!(parse(argv(&["check", "--lib", "noequals", "a.mr"])).is_err());
        assert!(parse(argv(&["fmt", "--check", "--write", "a.mr"])).is_err());
        assert!(parse(argv(&["compile", "a.mr"])).is_err());
        assert!(parse(argv(&["run", "--fuel", "-1", "a.mr"])).is_err());
        assert!(parse(argv(&["run", "--bogus", "a.mr"])).is_err());
        assert!(parse(argv(&["frobnicate"])).is_err());
    }

    #[test]
    fn help_and_version() {
        assert_eq!(parse(Vec::new()).unwrap(), Command::Help(None));
        assert_eq!(parse(argv(&["-V"])).unwrap(), Command::Version);
        assert_eq!(
            parse(argv(&["fmt", "--help"])).unwrap(),
            Command::Help(Some(Sub::Fmt))
        );
        assert_eq!(
            parse(argv(&["help", "run"])).unwrap(),
            Command::Help(Some(Sub::Run))
        );
    }

    #[test]
    fn parses_v02_subcommands() {
        let cmd = parse(argv(&["test", "--fuel", "500", "--json", "a.mr"])).unwrap();
        let Command::Test(test) = cmd else {
            panic!("expected test, got {cmd:?}");
        };
        assert!(test.json);
        assert_eq!(test.limits.fuel, Some(500));
        assert_eq!(test.limits.memory, None);

        let cmd = parse(argv(&["reach", "a.mr", "complete"])).unwrap();
        let Command::Reach(reach) = cmd else {
            panic!("expected reach, got {cmd:?}");
        };
        assert_eq!(reach.export.as_deref(), Some("complete"));
        assert!(parse(argv(&["reach", "a.mr", "x", "y"])).is_err());

        let cmd = parse(argv(&["replay", "--json", "a.mr", "t.json"])).unwrap();
        let Command::Replay(replay) = cmd else {
            panic!("expected replay, got {cmd:?}");
        };
        assert_eq!(replay.transcript, PathBuf::from("t.json"));
        assert!(parse(argv(&["replay", "a.mr"])).is_err());

        let cmd = parse(argv(&["run", "--record", "t.json", "a.mr"])).unwrap();
        let Command::Run(run) = cmd else {
            panic!("expected run, got {cmd:?}");
        };
        assert_eq!(run.record, Some(PathBuf::from("t.json")));

        assert_eq!(
            parse(argv(&["schema", "-h"])).unwrap(),
            Command::Help(Some(Sub::Schema))
        );
        assert!(parse(argv(&["schema", "a.mr", "b.mr"])).is_err());
    }

    #[test]
    fn limit_flags_override_manifest_limits() {
        let base = Limits {
            fuel: 10,
            memory_bytes: 20,
            call_depth: 30,
        };
        assert_eq!(LimitArgs::default().resolve(base), base);
        let flags = LimitArgs {
            fuel: Some(1),
            memory: None,
            depth: Some(3),
        };
        assert_eq!(
            flags.resolve(base),
            Limits {
                fuel: 1,
                memory_bytes: 20,
                call_depth: 3
            }
        );
    }

    #[test]
    fn parses_fix_explain_and_lsp() {
        let cmd = parse(argv(&[
            "fix",
            "--dry-run",
            "--lib",
            "util.text=t.mr",
            "a.mr",
        ]))
        .unwrap();
        let Command::Fix(fix) = cmd else {
            panic!("expected fix, got {cmd:?}");
        };
        assert!(fix.dry_run);
        assert!(!fix.json);
        assert_eq!(fix.libs.first().unwrap().name, "util.text");
        assert!(parse(argv(&["fix"])).is_err());

        assert_eq!(
            parse(argv(&["explain", "e0210"])).unwrap(),
            Command::Explain(ExplainArgs::Code(String::from("e0210")))
        );
        assert_eq!(
            parse(argv(&["explain", "--list"])).unwrap(),
            Command::Explain(ExplainArgs::List)
        );
        assert!(parse(argv(&["explain"])).is_err());
        assert!(parse(argv(&["explain", "E1", "E2"])).is_err());

        assert_eq!(parse(argv(&["lsp"])).unwrap(), Command::Lsp);
        assert_eq!(parse(argv(&["lsp", "--stdio"])).unwrap(), Command::Lsp);
        assert!(parse(argv(&["lsp", "file.mr"])).is_err());
        assert!(parse(argv(&["check", "--lib", "a..b=x.mr", "a.mr"])).is_err());
    }

    #[test]
    fn parses_bindgen() {
        let cmd = parse(argv(&[
            "bindgen",
            "--lang",
            "rust",
            "--interface",
            "examples/zdeck.mr",
            "--exports=examples/zdeck_completer.mr",
            "--lib",
            "util=u.mr",
            "-o",
            "out/zdeck.rs",
        ]))
        .unwrap();
        let Command::Bindgen(args) = cmd else {
            panic!("expected bindgen, got {cmd:?}");
        };
        assert_eq!(args.lang, BindgenLang::Rust);
        assert_eq!(args.interface.name, "zdeck");
        assert_eq!(args.interface.path, PathBuf::from("examples/zdeck.mr"));
        assert_eq!(
            args.exports,
            Some(PathBuf::from("examples/zdeck_completer.mr"))
        );
        assert_eq!(args.libs.len(), 1);
        assert_eq!(args.out, Some(PathBuf::from("out/zdeck.rs")));

        let cmd = parse(argv(&["bindgen", "--interface", "deck=api/zdeck-v2.mr"])).unwrap();
        let Command::Bindgen(args) = cmd else {
            panic!("expected bindgen, got {cmd:?}");
        };
        assert_eq!(args.interface.name, "deck");
        assert_eq!(args.out, None);

        assert!(parse(argv(&["bindgen"])).is_err());
        assert!(parse(argv(&["bindgen", "--lang", "go", "--interface", "a.mr"])).is_err());
        assert!(parse(argv(&["bindgen", "--interface", "zdeck-v2.mr"])).is_err());
        assert!(parse(argv(&["bindgen", "--interface", "a.mr", "b.mr"])).is_err());
        assert_eq!(
            parse(argv(&["bindgen", "--help"])).unwrap(),
            Command::Help(Some(Sub::Bindgen))
        );
    }
}
