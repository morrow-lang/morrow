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
}

impl Sub {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "check" => Some(Self::Check),
            "fmt" => Some(Self::Fmt),
            "compile" => Some(Self::Compile),
            "run" => Some(Self::Run),
            "disasm" => Some(Self::Disasm),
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
                 [--memory <N>] [--depth <N>] <file.mr|file.mrb>"
            }
            Self::Disasm => "morrow disasm [--lib <name>=<path>]... <file.mr|file.mrb>",
        }
    }

    pub const fn help(self) -> &'static str {
        match self {
            Self::Check => CHECK_HELP,
            Self::Fmt => FMT_HELP,
            Self::Compile => COMPILE_HELP,
            Self::Run => RUN_HELP,
            Self::Disasm => DISASM_HELP,
        }
    }
}

pub const MAIN_HELP: &str = "\
morrow - check, format, compile, and run Morrow scripts

Usage:
  morrow <command> [options] <file>

Commands:
  check     Typecheck a script and report diagnostics
  fmt       Print, check, or rewrite canonical formatting
  compile   Compile a script to MRBC v1 bytecode (.mrb)
  run       Run an exported function of a .mr or .mrb file
  disasm    Print a deterministic disassembly of a .mr or .mrb file

Options:
  -h, --help      Print help (also `morrow <command> --help`)
  -V, --version   Print version

Exit codes: 0 success, 1 diagnostics/trap/error, 2 usage error.
";

const CHECK_HELP: &str = "\
Typecheck a script and report diagnostics.

Usage:
  morrow check [--json] [--lib <name>=<path>]... <file.mr>

Options:
  --json                Print diagnostics as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  -h, --help            Print help

The root module name is the file stem (or `main` if the stem is not an identifier).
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
Compile a script to MRBC v1 bytecode.

Usage:
  morrow compile [--json] [--lib <name>=<path>]... <file.mr> -o <out.mrb>

Options:
  -o, --output <path>   Write bytecode to <path> (required)
  --json                Print the result or diagnostics as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  -h, --help            Print help
";

const RUN_HELP: &str = "\
Run a zero-argument exported function of a .mr source or .mrb bytecode file.

Usage:
  morrow run [--json] [--lib <name>=<path>]... [--fn <export>] [--fuel <N>]
             [--memory <N>] [--depth <N>] <file.mr|file.mrb>

Options:
  --fn <export>         Exported function to call (default: main)
  --fuel <N>            Instruction fuel budget (default: 100000)
  --memory <N>          Logical memory budget in bytes (default: 1048576)
  --depth <N>           Maximum call depth (default: 64)
  --json                Print the value or trap as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  -h, --help            Print help

Bytecode is detected by the `MRBC` magic or the .mrb extension. `morrow run`
binds no host functions, so calling an `extern fn` traps with HostError.
";

const DISASM_HELP: &str = "\
Print a deterministic disassembly of a .mr source or .mrb bytecode file.

Usage:
  morrow disasm [--lib <name>=<path>]... <file.mr|file.mrb>

Options:
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  -h, --help            Print help
";

/// A library module supplied with `--lib <name>=<path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lib {
    pub name: String,
    pub path: PathBuf,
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
    pub limits: Limits,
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
}

impl Command {
    /// Whether errors for this command should be reported as JSON on stdout.
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Check(a) => a.json,
            Self::Compile(a) => a.json,
            Self::Run(a) => a.json,
            Self::Help(_) | Self::Version | Self::Fmt(_) | Self::Disasm(_) => false,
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
    let mut limits = Limits::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fn" => export = t.value(&name, inline)?,
                "--fuel" => {
                    limits.fuel = parse_number(t.sub, &name, &t.value(&name, inline)?)?;
                }
                "--memory" => {
                    limits.memory_bytes = parse_number(t.sub, &name, &t.value(&name, inline)?)?;
                }
                "--depth" => {
                    limits.call_depth = parse_number(t.sub, &name, &t.value(&name, inline)?)?;
                }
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
    if !is_identifier(name) {
        return Err(UsageError::new(
            sub,
            format!("`--lib` module name `{name}` is not a valid identifier"),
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

/// Whether `name` matches `[A-Za-z_][A-Za-z0-9_]*`.
pub fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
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
        assert_eq!(run.limits.fuel, 1000);
        assert_eq!(run.limits.memory_bytes, 64);
        assert_eq!(run.limits.call_depth, 8);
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
    fn identifiers() {
        assert!(is_identifier("zdeck_completer"));
        assert!(is_identifier("_x1"));
        assert!(!is_identifier(""));
        assert!(!is_identifier("my-file"));
        assert!(!is_identifier("1abc"));
    }
}
