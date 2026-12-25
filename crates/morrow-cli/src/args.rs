//! Hand-written, dependency-free argument parsing for the `morrow` CLI.

use std::fmt;
use std::path::{Path, PathBuf};

use morrow::{ConfigFormat, Limits, Percent};

/// Subcommands understood by the CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sub {
    Check,
    Fmt,
    Compile,
    Run,
    Disasm,
    Test,
    Compare,
    Explore,
    Schema,
    Reach,
    Replay,
    Impact,
    Profile,
    Resume,
    Fix,
    Explain,
    Bindgen,
    Interface,
    Config,
    Repl,
    Skills,
    Init,
    Lsp,
    Dap,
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
            "compare" => Some(Self::Compare),
            "explore" => Some(Self::Explore),
            "schema" => Some(Self::Schema),
            "reach" => Some(Self::Reach),
            "replay" => Some(Self::Replay),
            "impact" => Some(Self::Impact),
            "profile" => Some(Self::Profile),
            "resume" => Some(Self::Resume),
            "fix" => Some(Self::Fix),
            "explain" => Some(Self::Explain),
            "bindgen" => Some(Self::Bindgen),
            "interface" => Some(Self::Interface),
            "config" => Some(Self::Config),
            "repl" => Some(Self::Repl),
            "skills" => Some(Self::Skills),
            "init" => Some(Self::Init),
            "lsp" => Some(Self::Lsp),
            "dap" => Some(Self::Dap),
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
            Self::Compare => "compare",
            Self::Explore => "explore",
            Self::Schema => "schema",
            Self::Reach => "reach",
            Self::Replay => "replay",
            Self::Impact => "impact",
            Self::Profile => "profile",
            Self::Resume => "resume",
            Self::Fix => "fix",
            Self::Explain => "explain",
            Self::Bindgen => "bindgen",
            Self::Interface => "interface",
            Self::Config => "config",
            Self::Repl => "repl",
            Self::Skills => "skills",
            Self::Init => "init",
            Self::Lsp => "lsp",
            Self::Dap => "dap",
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
                "morrow run [--json] [--plan] [--allow-*]... [--lib <name>=<path>]... \
                 [--fn <export>] [--fuel <N>] [--memory <N>] [--depth <N>] \
                 [--record <transcript.json>] [--pause-after <N> --save-checkpoint <path> \
                 [--seal-key <key> | --seal-key-env <VAR>] [--seal-key-id <id>] \
                 [--seal-workflow <id>]] \
                 (<file.mr|file.mrb> [--] [args...] | -e <expr>)"
            }
            Self::Disasm => "morrow disasm [--lib <name>=<path>]... <file.mr|file.mrb>",
            Self::Test => {
                "morrow test [--json] [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] \
                 [--depth <N>] [--fuzz] [--cases <N>] [--seed <N|random>] \
                 [--shrink-limit <N>] [--fuzz-out <dir>] [--save-test <path.mr>] \
                 [--filter <text>] [--require-tests] <file.mr>\n       \
                 morrow test --replay <trace.json|dir> [--json] [--lib <name>=<path>]... \
                 [--fuel <N>] [--memory <N>] [--depth <N>] [--allow-output-change] \
                 [--max-fuel-regression-pct <P>] [--max-memory-regression-pct <P>] [file.mr|file.mrb]"
            }
            Self::Compare => {
                "morrow compare [--fn <export>] [--cases <N>] [--seed <N|random>] \
                 [--shrink-limit <N>] [--domain <json|@path>] [--save-test <path.mr>] [--json] \
                 [--lib|--old-lib|--new-lib <name>=<path>]... [--fuel <N>] [--memory <N>] \
                 [--depth <N>] <old.mr|old.mrb> <new.mr|new.mrb>"
            }
            Self::Explore => EXPLORE_USAGE,
            Self::Schema => "morrow schema [--json] [--lib <name>=<path>]... <file.mr|file.mrb>",
            Self::Reach => {
                "morrow reach [--json] [--lib <name>=<path>]... <file.mr|file.mrb> [export]\n       \
                 morrow reach --diff [--export <name>] [--json] [--fail-on added|any] \
                 [--exit-code] [--lib|--old-lib|--new-lib <name>=<path>]... <old> <new>"
            }
            Self::Replay => {
                "morrow replay [--json | --debug [--source <file.mr>]] [--tests] \
                 [--lib <name>=<path>]... <file.mr|file.mrb> <transcript.json>\n       \
                 morrow replay --diff [--json] [--lib <name>=<path>]... [--allow-output-change] \
                 [--max-fuel-regression-pct <P>] [--max-memory-regression-pct <P>] \
                 <old.json|file.mr|file.mrb> <new.json|transcript.json>"
            }
            Self::Impact => {
                "morrow impact --against <trace.json|dir> [--baseline <old.mr|old.mrb|reach.json>] \
                 [--inspect <group> | --save-test <group> [--out <path.mr>]] \
                 [--fail-on behavior|permissions|any|none] [--json] [--lib <name>=<path>]... \
                 [--fuel <N>] [--memory <N>] [--depth <N>] [file.mr|file.mrb]"
            }
            Self::Profile => {
                "morrow profile [--json] [--html <out.html>] [--lines] [--top <N>] \
                 [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] [--depth <N>] \
                 (<file.mr|file.mrb> [--export <fn>] [--arg <value>]... | \
                 --replay <trace.json> <file.mr|file.mrb>)\n       \
                 morrow profile --diff [--json] [--max-fuel-regression-pct <P>] \
                 [--max-memory-regression-pct <P>] <base.json> <head.json>"
            }
            Self::Resume => {
                "morrow resume [--json] [--allow-*]... [--lib <name>=<path>]... [--fn <export>] \
                 [--max-fuel <N>] [--max-memory <N>] [--max-depth <N>] \
                 [--seal-key <key> | --seal-key-env <VAR>] [--seal-key-id <id>] \
                 [--seal-workflow <id>] [--pause-after <N> --save-checkpoint <path>] \
                 <checkpoint.mrck|mrse> <file.mr|file.mrb> [--] [args...]"
            }
            Self::Fix => "morrow fix [--dry-run] [--json] [--lib <name>=<path>]... <file.mr>",
            Self::Explain => "morrow explain [--list] <CODE>",
            Self::Bindgen => {
                "morrow bindgen [--lang <lang>] --interface [<name>=]<iface.mr> \
                 [--exports <contract.mr>] [--mode both|stepped|blocking] [--serde] \
                 [--package <name>] [--namespace <name>] [--lib <name>=<path>]... \
                 [--out <path> | --check <path>]"
            }
            Self::Interface => {
                "morrow interface from-mcp|from-json-schema <input.json> [--out <path.mr> | \
                 --check <path.mr>] [--json] (see `morrow interface --help`)"
            }
            Self::Config => {
                "morrow config eval|diff|schema|explain [options] <file.mr> (see `morrow config \
                 --help`)"
            }
            Self::Repl => {
                "morrow repl [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] [--depth <N>]"
            }
            Self::Skills => {
                "morrow skills list|show|install [options] (see `morrow skills --help`)"
            }
            Self::Init => {
                "morrow init --host <rust|go|typescript|python> [--template plugin|rules|agent] \
                 [--name <name>] [--force] [--dry-run] [--json] [dir]"
            }
            Self::Lsp => "morrow lsp [--stdio]",
            Self::Dap => "morrow dap",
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
            Self::Compare => COMPARE_HELP,
            Self::Explore => EXPLORE_HELP,
            Self::Schema => SCHEMA_HELP,
            Self::Reach => REACH_HELP,
            Self::Replay => REPLAY_HELP,
            Self::Impact => IMPACT_HELP,
            Self::Profile => PROFILE_HELP,
            Self::Resume => RESUME_HELP,
            Self::Fix => FIX_HELP,
            Self::Explain => EXPLAIN_HELP,
            Self::Bindgen => BINDGEN_HELP,
            Self::Interface => INTERFACE_HELP,
            Self::Config => CONFIG_HELP,
            Self::Repl => REPL_HELP,
            Self::Skills => SKILLS_HELP,
            Self::Init => INIT_HELP,
            Self::Lsp => LSP_HELP,
            Self::Dap => DAP_HELP,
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
  compare   Find the smallest input on which two versions of an export disagree
  explore   Map which branches of an export are reached, uncovered, or proven dead,
            or check a rule in every state a state machine can reach
  schema    Print the capability manifest: exports, externs, and types
  reach     List the host functions each export may call
  replay    Replay a recorded transcript and verify it matches exactly
            (`--debug` steps through it forwards and backwards)
  impact    Replay recorded runs against a changed script offline and group
            what behavior changed, with causes and permission changes
  profile   Profile a run's exact fuel and memory per function, stack, and line;
            write a flame graph; diff two profiles in CI
  resume    Continue a run from a checkpoint saved by `morrow run --pause-after`
  disasm    Print a deterministic disassembly of a .mr or .mrb file
  fix       Apply machine-applicable compiler fixes to a script
  explain   Explain an error code with a broken and a fixed example
  bindgen   Generate typed host bindings (Rust, Go, TS, Python, Swift, C#, Zig)
  interface Generate a .mr host interface from MCP tools/list or JSON Schema
  config    Evaluate, compare, describe, or explain a pure configuration
  repl      Start an interactive type-checked Morrow shell
  skills    List, inspect, or install bundled AI agent skills
  init      Scaffold a host app with a typed interface, generated bindings, a
            tested plugin, a live reloader, a permission baseline, and traces
  lsp       Run the Morrow language server over stdio
  dap       Run the time-travel debug adapter (DAP) over stdio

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
Run an exported function of a .mr source or .mrb bytecode file, or evaluate an expression.

Usage:
  morrow run [options] <file.mr|file.mrb> [--] [args...]
  morrow run [options] -e <expr>
  morrow <file.mr> [args...]            (shorthand; works as `#!/usr/bin/env morrow`)

Options:
  --fn <export>         Exported function to call (default: main)
  -e, --eval <expr>     Evaluate <expr> (after optional `import ...;` items) and print
                        its JSON
  --plan                Print what the run would need (reachable host functions,
                        permissions, limits) and exit without running anything
  --fuel <N>            Instruction fuel budget (default: [limits], else 100000, or
                        10000000 for scripts that use `sys`)
  --memory <N>          Logical memory budget in bytes (default: [limits], else 1048576,
                        or 33554432 for scripts that use `sys`)
  --depth <N>           Maximum call depth (default: [limits] or 64)
  --record <path>       Write a replayable transcript of the run to <path> (mode 0600)
  --pause-after <N>     Stop once the run has used at least <N> fuel and save a
                        checkpoint (requires --save-checkpoint; continue it with
                        `morrow resume`)
  --save-checkpoint <path>
                        Where --pause-after writes the MRCK checkpoint (mode 0600)
  --seal-key <hex-or-utf8>
                        Wrap the saved checkpoint in an HMAC-SHA256 MRSE v1 envelope
                        (hex:, 0x, utf8:, 32+ hex chars, or UTF-8; prefer --seal-key-env)
  --seal-key-env <VAR>  Read the MRSE v1 HMAC key from environment variable <VAR>
  --seal-key-id <id>    Key identifier stored in the MRSE v1 header (for key rotation)
  --seal-workflow <id>  Workflow identifier authenticated in the MRSE v1 header
  --json                Print the value or trap as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Permissions for the `sys` host module (`import sys`):
  --allow-stdin         sys.read_stdin, sys.read_line
  --allow-read[=<path>] sys.cwd, sys.read_text, sys.list_dir, sys.path_kind
  --allow-write[=<path>] sys.write_text, sys.append_text, sys.make_dir, sys.remove
  --allow-env[=<VAR>]   sys.env
  --allow-exec[=<cmd>]  sys.exec (no shell, empty environment)
  --allow-clock         sys.now_ms
  -A, --allow-all       Every permission above, unscoped
  sys.args, sys.print, sys.println, sys.eprint, sys.eprintln, and sys.exit need no
  flag (sys.print and sys.println are refused with --json, which owns stdout).
  Scoped flags repeat; a path scope covers everything below that directory.

Before running a single instruction, `morrow run` finds every host function the
export may call and refuses to start if one needs a permission that was not given.
Scoped paths, variables, and commands are checked again on every call; a denied call
traps with HostError.

Everything after the script is passed to it: `sys.args()` returns those arguments,
and `pub fn main(args: List<String>)` receives them. A `main` returning `Unit` prints
nothing; one returning `Result` prints `Ok` values (except `()`) and reports `Err` as
`error: <message>` on stderr with exit code 1. `sys.exit(code)` exits with <code>.

Bytecode is detected by the `MRBC` magic or the .mrb extension. Host functions other
than `sys` are not bound, so calling one traps with HostError. Replay a recorded run
offline with `morrow replay <file> <transcript.json>`.
";

const RESUME_HELP: &str = "\
Continue a run from an MRCK checkpoint saved by `morrow run --pause-after`.

Usage:
  morrow resume [options] <checkpoint.mrck> <file.mr|file.mrb> [--] [args...]

Options:
  --fn <export>         Export the checkpointed run was started with (default: main)
  --max-fuel <N>        Highest fuel budget the checkpoint may carry (default: the
                        limit `morrow run` would use for this program)
  --max-memory <N>      Highest memory budget the checkpoint may carry (same default)
  --max-depth <N>       Highest call depth limit the checkpoint may carry (same default)
  --pause-after <N>     Pause again once the run has used at least <N> fuel in total
                        (requires --save-checkpoint)
  --save-checkpoint <path>
                        Where --pause-after writes the next checkpoint (mode 0600)
  --seal-key <hex-or-utf8>
                        Authenticate an MRSE v1 sealed checkpoint (and re-seal if saving)
  --seal-key-env <VAR>  Read the MRSE v1 HMAC key from environment variable <VAR>
  --seal-key-id <id>    Require matching key_id on open (and tag saved checkpoint)
  --seal-workflow <id>  Require matching workflow_id on open (and tag saved checkpoint)
  --json                Print the value or trap as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  --allow-*, -A         Grant `sys` permissions exactly as for `morrow run`
  -h, --help            Print help

The checkpoint keeps the run's fuel, memory, and depth limits; a checkpoint whose
limits exceed the --max-* ceilings is rejected, never lowered. The program must be
the exact program the checkpoint was taken from. Host state is not part of the
checkpoint: pass the same script arguments and permissions again, and output that
was printed before the pause is not repeated.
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
              [--depth <N>] [--fuzz] [--cases <N>] [--seed <N|random>]
              [--shrink-limit <N>] [--fuzz-out <dir>] [--save-test <path.mr>]
              [--filter <text>] [--require-tests] <file.mr>

Options:
  --filter <text>       Run only the tests whose name contains <text>; it is an error
                        when none does
  --require-tests       Fail when the script has no tests (default: only warn)
  --fuel <N>            Fuel budget per test run (default: [limits] or 100000)
  --memory <N>          Memory budget per test run in bytes (default: [limits] or 1048576)
  --depth <N>           Maximum call depth (default: [limits] or 64)
  --fuzz                Run property tests with the full case budget (256 cases)
  --cases <N>           Cases per property test (default: 16, or 256 with --fuzz)
  --seed <N|random>     Seed for property tests, decimal or 0x hex (default: 0x5EED0007);
                        `random` picks one from OS entropy and prints it
  --shrink-limit <N>    Maximum shrink steps for a failing property (default: 200)
  --fuzz-out <dir>      Save each failing property's minimized arguments (JSON),
                        replayable transcript, and runnable .mrb test image in <dir>
  --save-test <path.mr> Append a concrete regression test for each failing property
                        (its minimized arguments) to <path.mr>, creating it if needed
  --json                Print the test report as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Each test runs on a fresh VM. A test's `mock` lambdas answer the host calls it
makes; calling any other `extern fn` fails the test with HostError.

A property test takes typed parameters, `test \"sorts\"(xs: List<Int>) { ... }`, and
runs once per generated case. A case whose `assume(cond)` is false is discarded;
a property whose every case was discarded fails as inconclusive. The first
failing case is shrunk to a minimal counterexample with the same failure. The same seed always generates the same
cases, so failures reproduce; replay a saved transcript with
`morrow replay --tests <file.mr> <transcript.json>`. Exit code 1 if any test
fails, if --filter matches no test, or if --require-tests finds none.

Regression replay:
  morrow test --replay <trace.json|dir> [options] [file.mr|file.mrb]

  --replay <path>       Replay one recorded transcript (`morrow run --record`) or
                        every *.json transcript in a directory against the script
  --allow-output-change A changed value or trap does not fail the run
  --max-fuel-regression-pct <P>
                        Fail when fuel_used grows by more than P percent (e.g. 5, 2.5)
  --max-memory-regression-pct <P>
                        Fail when mem_peak grows by more than P percent
  --fuel, --memory, --depth
                        Override the recorded limits

Without a script, the single entry of the nearest morrow.toml is used. Unlike
`morrow replay`, the program may differ from the recorded one: host calls are
matched in order by extern name and arguments, recorded replies must fit the
current return types, and each trace reports its output and exact fuel and
memory deltas. Exit code 1 on a host-call mismatch, an output change (unless
allowed), or a cost regression beyond a given budget.
";

const COMPARE_HELP: &str = "\
Run the same inputs through an export of two program versions and report the
first input on which they disagree: a different return value, a trap on only
one side, or different traps.

Usage:
  morrow compare [options] <old.mr|old.mrb> <new.mr|new.mrb>

Options:
  --fn <export>         Export to compare (default: the only pure export both
                        programs share)
  --cases <N>           Most inputs evaluated (default: 256)
  --seed <N|random>     Seed for generated inputs, decimal or 0x hex
                        (default: 0x5EED0007); `random` picks one and prints it
  --shrink-limit <N>    Most shrink steps for a disagreement (default: 200)
  --domain <json|@path> Finite input domain, one entry per parameter:
                        {\"int\": [min, max]}, {\"bool\": true}, or
                        {\"explicit\": [values...]}. A domain that fits --cases is
                        enumerated exhaustively, smallest inputs first
  --save-test <path.mr> Append a regression test that pins the old program's
                        result on the disagreeing input to <path.mr>
  --json                Print the report as JSON on stdout
  --lib <name>=<path>   Add a module for both programs (repeatable)
  --old-lib, --new-lib <name>=<path>
                        Add a module for one side only
  --fuel, --memory, --depth
                        Limits for every run
  -h, --help            Print help

Without --domain, inputs are boundary values (0, 1, -1, and every integer
constant of either program, plus or minus one) and then pseudo-random cases.
A disagreement is shrunk and reported as minimized; only exhaustive
enumeration of a domain reports the smallest disagreeing input. No
disagreement after a bounded search is not a proof of equivalence.

Exit codes: 0 no disagreement found, 1 disagreement or inconclusive,
2 usage error.
";

const EXPLORE_USAGE: &str = "morrow explore [--fn <export>] [--cases <N>] [--seed <N|random>] [--exhaustive] \
                 [--symbolic] [--max-states <N>] [--domain <json|@path>] [--json] \
                 [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] [--depth <N>] \
                 <file.mr|file.mrb>\n       \
                 morrow explore [--init <export>] [--step <export>] [--rule <export>] \
                 [--actions <export> | --domain <json|@path>] [--max-states <N>] \
                 [--save-test <path.mr>] [--json] [--lib <name>=<path>]... [--fuel <N>] \
                 [--memory <N>] [--depth <N>] <file.mr|file.mrb>";

const EXPLORE_HELP: &str = "\
Explore which branches of an export inputs can reach, or which states a state
machine can reach.

Usage:
  morrow explore [options] <file.mr|file.mrb>
  morrow explore --step <export> --rule <export> [options] <file.mr|file.mrb>

Branches: each edge of every `if`, `match` arm, `while`, `&&`, and `||` is
reported as reached (with the simplest input that takes it), proven
unreachable, or uncovered.

  --fn <export>         Export to explore (default: the program's only pure export)
  --cases <N>           Most concrete VM runs (default: 1024)
  --seed <N|random>     Seed for generated inputs (default: 0x5EED0007)
  --exhaustive          Enumerate every input of --domain when it fits --cases
  --symbolic            Run the bounded interval explorer over Int and Bool
                        parameters to prove edges unreachable
  --max-states <N>      Most symbolic path states (default: 4096)
  --domain <json|@path> Finite input domain (see `morrow compare --help`)

States: --init, --step, --rule, --actions, or --save-test starts a state search.
It runs every action in every state that can be reached and prints the shortest
path to a state that breaks the rule or to an action that traps. All exports
must be pure.

  --init <export>       Starting state, `fn() -> State` (default: init)
  --step <export>       `fn(State, Action) -> State`, or `-> Option<State>` where
                        None means the action is not possible (default: step)
  --rule <export>       What must hold in every state, `fn(State) -> Bool`
                        (default: none, look only for traps)
  --actions <export>    Actions to try, `fn() -> List<Action>` (default: every
                        value of an action type without numbers, text, or lists)
  --domain <json|@path> Actions to try, as a domain with one entry
  --max-states <N>      Most states visited (default: 10000)
  --save-test <path.mr> Append the failing path as a regression test

Common options:
  --json                Print the report as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  --fuel, --memory, --depth
                        Limits for every run
  -h, --help            Print help

An uncovered edge was not reached by a bounded search; that is not a claim
that it is unreachable. Every reported witness is a real VM run.

A state search that visits every state proves the rule for the listed actions.
One that hits --max-states is inconclusive, and says how many actions deep it
checked every path.

Exit codes: 0 explored (also with uncovered edges) or every state is fine,
1 trap found, rule broken, or inconclusive, 2 usage error.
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
List the host functions an export may call, found statically from bytecode, or
compare the capabilities of two versions of a program.

Usage:
  morrow reach [--json] [--lib <name>=<path>]... <file.mr|file.mrb> [export]
  morrow reach --diff [options] <old.mr|old.mrb|old.json> <new.mr|new.mrb>

Options:
  --json                Print the result as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

Diff options:
  --diff                Compare OLD with NEW by qualified names
  --export <name>       Compare only this export
  --fail-on <what>      Exit 1 when capabilities changed: `added` (a new export ->
                        extern edge or a reachable extern signature change) or
                        `any` (any difference, including removals)
  --exit-code           Same as `--fail-on any`
  --old-lib <name>=<path>
                        Add a module to OLD only (repeatable)
  --new-lib <name>=<path>
                        Add a module to NEW only (repeatable)

Without [export], every export is listed. `--json` without an export prints a
snapshot (exports, extern signatures, program hash) that can be committed and
passed back as OLD, so CI does not have to rebuild the old revision. Diffs are a
static upper bound on reachable externs. Exit codes for --diff: 0 when clean or
the gate passed, 1 when --fail-on triggered, 2 for usage or load errors.
";

const IMPACT_HELP: &str = "\
Replay recorded production runs against a changed script, offline, and group
what behavior changed.

Usage:
  morrow impact --against <trace.json|dir> [options] [file.mr|file.mrb]
  morrow impact --against <dir> --inspect <group> [options] [file.mr|file.mrb]
  morrow impact --against <dir> --save-test <group> [--out <path.mr>] [options] [file.mr]

Options:
  --against <path>      One transcript, or a directory of *.json transcripts
                        (from `morrow run --record`)
  --baseline <path>     The program the runs were recorded with (.mr or .mrb), or a
                        `morrow reach --json` snapshot. Enables the permission diff and
                        matches record fields by name across schema changes
  --inspect <group>     Print the representative run of one group (g1, g2, ...)
  --save-test <group>   Generate a regression test from the group's representative run
  --out <path.mr>       Append the generated test to this file (default: print it)
  --fail-on <what>      Exit 1 when `behavior` changed, `permissions` widened, `any`
                        of both (the default), or never (`none`)
  --json                Print the morrow-impact v1 report as JSON on stdout
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable; also
                        used to compile a .mr baseline)
  --fuel <N>, --memory <N>, --depth <N>
                        Run every trace under these limits instead of the recorded
                        ones (unset limits take the defaults)
  -h, --help            Print help

Each run is replayed against the script with the recorded host replies; nothing
calls a live host. A call to the same extern has its arguments compared field by
field and is answered with the recorded reply, so later changes show up too
(marked uncertain). A call to a different extern, or an extra call, cannot be
answered: that run stops there and counts as incomplete. Changes are grouped by
kind, call site, and path. With debug info, a changed field that came from an
omitted record field default is traced to its constructor and declaration.

Without --baseline, permissions are reported as unknown, never guessed from the
recorded calls. Without a script argument, the single entry of the nearest
morrow.toml is used. Exit codes: 0 when clean or the gate passed, 1 when
--fail-on triggered or the group was not found, 2 for usage errors.
";

const PROFILE_HELP: &str = "\
Profile one run exactly: fuel and memory per function, call stack, and source line.

Usage:
  morrow profile [options] <file.mr|file.mrb> [--export <fn>] [--arg <value>]...
  morrow profile [options] --replay <trace.json> <file.mr|file.mrb>
  morrow profile --diff [--json] [--max-fuel-regression-pct <P>]
      [--max-memory-regression-pct <P>] <base.json> <head.json>

Options:
  --export, --fn <fn>   Exported function to profile (default: main)
  --arg <value>         One argument, as JSON typed by the parameter (`--arg 20`,
                        `--arg '[1,2]'`); a String parameter also takes plain text.
                        Repeat once per parameter, in order. A `main(args:
                        List<String>)` export receives every --arg as one list
  --replay <trace.json> Profile a recorded transcript (`morrow run --record`)
                        offline; host replies come from the recording
  --json                Print the profile as canonical JSON on stdout
  --html <out.html>     Write a self-contained interactive flame graph
  --lines               Print hot lines with source excerpts for .mr input
  --top <N>             Rows per table (default: 20)
  --fuel <N>, --memory <N>, --depth <N>
                        Limits of a direct run (default: morrow.toml [limits])
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  -h, --help            Print help

Profiles are deterministic: the same program, arguments, and host replies give
byte-identical output. Self fuel counts each instruction once, toward the
function that ran it (host fuel toward the caller); inclusive fuel covers the
outermost activation, so recursion is never counted twice. Allocation is the sum
of positive live-memory changes; peak live is the largest live memory while the
function was on the stack. A direct run cannot call host functions: record a
transcript and pass it with --replay.

Diff:
  --diff                Compare two `--json` profiles (base, then head)
  --max-fuel-regression-pct <P>
                        Fail when total fuel grows by more than P percent
  --max-memory-regression-pct <P>
                        Fail when peak memory grows by more than P percent

The diff lists per-function regressions and improvements and exits 1 when a
budget is exceeded.
";

const REPLAY_HELP: &str = "\
Replay a recorded transcript offline and verify it reproduces bit for bit.

Usage:
  morrow replay [--json] [--tests] [--lib <name>=<path>]... <file.mr|file.mrb> <transcript.json>
  morrow replay --debug [--tests] [--source <file.mr>] [--lib <name>=<path>]... \
      <file.mr|file.mrb> <transcript.json>
  morrow replay --fork <call> (--reply <json> | --reply-error <msg>) [fork options] \
      <file.mr|file.mrb> <transcript.json>

Options:
  --json                Print the result as JSON on stdout
  --tests               Compile the source with its `test` blocks and replay a test
                        transcript (from `morrow test --fuzz-out`)
  --debug               Open an interactive time-travel debugger on the replayed run
                        (step, back, next, seek <fuel>, break <line>, continue,
                        reverse-continue, frames, locals, calls, fork, provide,
                        timelines, switch, compare, save-test; `help` lists all)
  --source <file.mr>    Source of a .mrb program, for line excerpts while debugging
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

The program must match the transcript's SHA-256. Every host call must match the
recording in order, and the value or trap, fuel_used, and mem_peak must be
identical. Exit code 1 on any divergence.

Fork (Morrow Replay what-if, never calls a live host):
  --fork <call>         Re-run the recording with host call <call> (0-based)
                        answered differently
  --reply <json|@path>  The overriding reply, as tagged transcript JSON
                        (e.g. {\"string\":\"hi\"}) or @file holding it
  --reply-error <msg>   The overridden call fails with <msg> instead
  --provide <json|@path>
                        Answer the next host call the recording cannot answer
                        (repeatable, used in order)
  --provide-error <msg> Fail the next unanswerable host call with <msg>
  --out <fork.json>     Write the finished forked run as a v1 transcript
  --save-test <file.mr> Write the program plus a generated `test` block that
                        reproduces the forked run with mocks
  --compare             Show the recorded and forked runs side by side

Later host calls reuse the recorded reply when the extern and arguments are
unchanged; any other call needs a --provide. Exit code 1 when the fork still
awaits a reply after every --provide is used.

Diff:
  morrow replay --diff [options] <old.json> <new.json>
  morrow replay --diff [options] <file.mr|file.mrb> <transcript.json>

  --diff                Compare two transcripts, or the current program run against
                        a recorded transcript (old = the transcript, new = the program)
  --allow-output-change A changed value or trap does not fail the diff
  --max-fuel-regression-pct <P>
                        Fail when fuel_used grows by more than P percent
  --max-memory-regression-pct <P>
                        Fail when mem_peak grows by more than P percent

The diff shows the outcome change, the first divergent host call, the trap
location when known, and exact fuel_used and mem_peak deltas. Exit code 1 when
the host calls, export, or arguments differ, when the outcome changed (unless
allowed), or when a cost budget is exceeded.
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

const INIT_HELP: &str = "\
Scaffold a host application that embeds Morrow plugins.

Usage:
  morrow init --host <rust|go|typescript|python> [--template plugin|rules|agent]
              [--name <name>] [--force] [--dry-run] [--json] [dir]

Options:
  --host <lang>         Host language: rust, go, typescript (ts), or python (py)
  --template <kind>     plugin  typed extension plugin with refined types (default)
                        rules   deterministic pricing rules with contracts
                        agent   AI agent script behind an explicit host policy
  --name <name>         Project name (default: the directory name, or morrow-plugin)
  --force               Overwrite files that already exist
  --dry-run             Print the planned files without writing anything
  --json                Print {\"ok\", \"host\", \"template\", \"dir\", \"dry_run\", \"files\"}
                        as JSON on stdout
  -h, --help            Print help

Files go to [dir]; without it, to ./<name> when --name is given, else to the
current directory. Existing files are never overwritten without --force.

Every project contains morrow.toml, the typed host interface interfaces/host.mr,
bindings generated from it for the host language, a sample plugin with tests,
a host application with a transactional live reloader that records a
replayable transcript, the permission baseline permissions.reach.json, sample
transcripts in traces/, and a README with the commands to try next.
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
  morrow bindgen [--lang <lang>] --interface [<name>=]<iface.mr>
                 [--exports <contract.mr>] [--mode both|stepped|blocking] [--serde]
                 [--package <name>] [--namespace <name>] [--lib <name>=<path>]...
                 [--out <path> | --check <path>]

Options:
  --lang <lang>             Target language: rust (default), go, ts (typescript),
                            python (py), swift, csharp (cs), zig, or contract (JSON)
  --interface [<name>=]<path>
                            Host interface module with the `pub record`, `pub enum`,
                            and `pub extern fn` items plugins import (required).
                            Use `expect pub fn` and `expect pub const` in the same file
                            to declare guest exports and metadata. The module name is
                            <name>, or the file stem by default
  --exports <path>          Optional contract module with additional root `pub fn`
                            exports. Shared exports must match the interface
  --mode <mode>             Host style to generate: `both` (default), `stepped`
                            (deferred externs only), or `blocking` (Externs trait only)
  --serde                   Rust only: also derive `serde::Serialize` and
                            `serde::Deserialize` on generated records, enums,
                            `ExternCall`, and `Capability`
  --package <name>          Go only: package clause of the generated file (default:
                            the interface module name)
  --namespace <name>        C# only: namespace of the generated file (default: the
                            interface module name in PascalCase)
  --lib <name>=<path>       Add a module imported by the interface or the contract
                            (repeatable)
  -o, --out <path>          Write the bindings to <path>, creating parent directories
                            (default: print to stdout)
  --check <path>            Exit 0 if <path> already holds exactly this output, else
                            exit 1 and say whether the contract changed
  -h, --help                Print help

Every language's output starts with a `do not edit` header, `CONTRACT_SHA256` (the
SHA-256 of the canonical contract manifest), and `CONTRACT_JSON` (the manifest itself).

The Rust output depends only on `std` and the `morrow` crate (plus `serde` with
--serde). It contains `INTERFACE_SOURCE` (the interface module's exact text), a Rust
type with `IntoValue` and `FromValue` for every record and enum, a `Capability`
enum with one variant per extern and `reachable_capabilities(&Program, export)`,
a structural `verify(&Program)` contract check, typed metadata accessors, and per mode:

  blocking  `trait Externs` with one method per extern, `linker`, `instantiate`,
            and a typed `<export>` call per contract export
  stepped   `deferred_linker`, `instantiate_deferred`, `ExternCall`,
            `decode_pending_call`, and `start_<export>` and
            `decode_<export>_return` per contract export
  both      everything above

The Go, TypeScript, Python, Swift, C#, and Zig outputs build on the host library of
that language in this repository (no raw FFI). Each holds typed records and enums with
conversions to and from the library's value type, `MorrowOption` and `MorrowResult`
wrappers so `Some(None)` and a guest `Err` never collapse into a host null or exception,
a `verify` that runs the library's shared contract verifier on `CONTRACT_JSON`, and per
mode a typed host-extern interface with a `bind` helper (blocking; async where the
language has it) and typed export calls, or a typed `ExternCall` with
`decodePendingCall` and typed `start`/`decode` helpers (stepped).

No `morrow.toml` is read: pass every imported module with --lib.
";

const CONFIG_HELP: &str = "\
Evaluate a pure config export and write it as JSON, YAML, TOML, or KDL; compare two
configs semantically; print the JSON Schema of a config; or explain where one input
value came from.

Usage:
  morrow config eval [options] <file.mr>
  morrow config diff [options] <old.mr> <new.mr>
  morrow config schema [options] <file.mr>
  morrow config explain [options] <file.mr> <param.path>
  morrow config explain [options] --without-layer <layer> <file.mr>
  morrow config explain [options] --output-path <pointer> <file.mr>

Common options:
  --fn <export>         Exported function to evaluate (default: main)
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable;
                        overrides a `morrow.toml` lib of the same name)
  -h, --help            Print help

eval options:
  --format <fmt>        json (default), yaml, toml, or kdl
  --pretty              Indent JSON output with two spaces
  --arg <name>=<json>   Pass parameter <name> as typed JSON (repeatable)
  --stamp               Start YAML/TOML/KDL output with a provenance comment:
                        `morrow: sha256=<canonical JSON digest> source=<file>`
  --check <path>        Exit 0 if <path> already holds exactly this output, else
                        exit 1 and explain (with a semantic diff for JSON)
  -o, --output <path>   Write to <path> (atomically) instead of stdout
  --fuel <N>            Instruction fuel budget (default: [limits] or 100000)
  --memory <N>          Logical memory budget in bytes (default: [limits] or 1048576)
  --depth <N>           Maximum call depth (default: [limits] or 64)

diff options:
  --arg <name>=<json>   Pass the same typed JSON argument to both configs
  --json                Print the diff as JSON (RFC 6902-style operations)
  --exit-code           Exit 1 when the configs differ (default: exit 0)
  --fuel, --memory, --depth   As for eval, per config

schema options:
  --of output|input     Describe the export's value (default; an outer
                        `Result<T, String>` describes T) or its parameters object
  --strict              Describe the strict input or output representation,
                        including nested options and sparse patch fields

Strict input options (eval, diff, explain):
  --strict              Check sparse layers, apply declared defaults, then run
                        the export. Later writes replace earlier ones. Records
                        combine by field. Lists and maps replace as a unit.
  --layer <file>        Add a layer: a JSON object of named arguments, or a
                        .toml, .yaml, .yml, or .kdl file converted to JSON by a
                        sandboxed std.* adapter under the same limits (repeatable,
                        in order; implies --strict)
  --deny-conflicts      Fail when two layers set the same value differently
                        (implies --strict)
  With --strict, all `--arg` values form one final layer and a name may appear
  only once. Layers and `--arg` values may hold at most 4 MiB in all, and a
  command takes at most 64 layers, counting the `--arg` layer.

explain options:
  <param.path>          The input value to explain, starting with the parameter
                        name, such as `opts.web.port`
                        A path may enter lists, maps, options and variants, such
                        as `opts.hosts[0].port`, `opts.env.HOME`, or
                        `opts.env[\"a.b\"]`, to list every write of the enclosing
                        value, including ones that remove or clear the entry
  --without-layer <layer>
                        Instead of one input, compare two complete plans: every
                        layer, and every layer except <layer> (as given to
                        `--layer`, or `--without-layer=--arg` for the `--arg`
                        layer). Both read the same layer files
                        and run under the same limits. Prints the input and
                        output changes, or why a plan could not be validated
  --output-path <pointer>
                        Test how a selected output changes when one input changes.
                        Use a JSON Pointer such as /firewall/1. Each probe runs
                        independently with the same limits. Unchanged probes do
                        not establish independence.
  --json                Print the explanation as JSON
  explain always composes strictly and evaluates the export first, so a value
  that breaks a contract is reported instead of explained.

A config export must be pure: `morrow config` refuses, before running anything, an
export from which any `extern fn` is reachable. An export returning
`Result<T, String>` that yields `Err(message)` fails with that message.
TOML and KDL need a record or map at the top level; TOML omits `None` fields.
";

const REPL_HELP: &str = "\
Start an interactive type-checked Morrow REPL.

Usage:
  morrow repl [--lib <name>=<path>]... [--fuel <N>] [--memory <N>] [--depth <N>]

Options:
  --lib <name>=<path>   Add the module at <path> as `import <name>` (repeatable)
  --fuel <N>            Instruction fuel budget per evaluation (default: 100000)
  --memory <N>          Logical memory budget in bytes (default: 1048576)
  --depth <N>           Maximum call depth (default: 64)
  -h, --help            Print help

Inside the REPL, type :help for meta-commands (:type, :fuel, :reach, :load, :reset, :quit).
";

const INTERFACE_HELP: &str = "\
Generate a Morrow host interface module offline from MCP tool definitions or JSON Schema.

Usage:
  morrow interface from-mcp <tools.json> [--expect <fn>] [--direct]
                   [--out <path.mr> | --check <path.mr>] [--json]
  morrow interface from-json-schema <schema.json> [--name <Root>]
                   [--out <path.mr> | --check <path.mr>] [--json]

Commands:
  from-mcp           Read a captured MCP `tools/list` result ({\"tools\": [...]}, the
                     JSON-RPC response, or a bare array) and emit one `pub extern fn` per
                     tool plus the records and enums its input and output schemas need
  from-json-schema   Read a JSON Schema document and emit `pub record` and `pub enum`
                     declarations for its root and every `$defs` entry

Options:
  --expect <fn>      from-mcp: also emit `expect pub fn <fn>(task: String)`, a starter
                     contract for the guest script's entry point
  --direct           from-mcp: return the tool result directly instead of
                     `Result<T, String>`
  --name <Root>      from-json-schema: name of the root type (default: the schema
                     `title`, else the input file stem)
  -o, --out <path>   Write the interface to <path>, creating parent directories
                     (default: print to stdout)
  --check <path>     Exit 0 if <path> already holds exactly this output, else exit 1
                     (the interface drifted from the schema)
  --json             Print a JSON report (types, functions, warnings, and the source
                     unless --out or --check is given) instead of the module text
  -h, --help         Print help

Generation is offline and deterministic: no network access, sorted output, and
`morrow fmt`-clean text. The input must stay inside a strict JSON Schema subset;
recursive `$ref`s, open objects, and unions other than nullable `[T, null]` are
rejected with the JSON pointer of the offending schema. Validation keywords such as
`pattern` or `minimum` are accepted but reported as warnings, because the Morrow
type does not enforce them, and a tool without an `outputSchema` returns its text
content as `String` (also reported).
";

const SKILLS_HELP: &str = "\
List, print, or install bundled AI agent skills shipped inside the `morrow` binary.

Usage:
  morrow skills list [--dir <path> | --user] [--json]
  morrow skills show <name>[/<ref>] [--json]
  morrow skills install [names...] [--dir <path> | --user] [--check] [--dry-run] [--force] [--json]

Bundled skills:
  morrow-language    Write, test, format, and debug Morrow (.mr) scripts and std.* modules
  morrow-embedding   Embed Morrow in Rust, C ABI v1 (15 languages), or JS/TS WASM
                     (references: rust, c-abi, wasm)
  morrow-config      Author, render, diff, and generate JSON Schema for typed Morrow configs

Options:
  --dir <path>   Base directory for `.agents/skills` and `.claude/skills` (default: cwd)
  --user         Install into your home directory (`$HOME/.agents/skills` and `$HOME/.claude/skills`)
  --check        Verify installed skills match this binary without writing (exits 1 on drift)
  --dry-run      Show planned changes without writing files
  --force        Overwrite modified or unmanaged skill directories
  --json         Emit structured JSON output
  -h, --help     Print help
";

const DAP_HELP: &str = "\
Run the Morrow time-travel debug adapter (Debug Adapter Protocol) over stdio.

Usage:
  morrow dap

Options:
  -h, --help   Print help

Editors start this command themselves. A `launch` request names `program`
(.mr or .mrb), `transcript` (a recorded run), and optionally `source` (the
.mr source of a .mrb program) and `stopOnEntry` (default true). The adapter
replays the run offline and supports stepping, breakpoints, `stepBack`, and
`reverseContinue`.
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

/// What `morrow run` runs: a file, or a `-e` one-liner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunSource {
    File(PathBuf),
    Eval(String),
}

/// One scoped capability class (`--allow-read[=path]` and friends).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Grant {
    /// Not granted.
    #[default]
    Denied,
    /// Granted without a scope (`--allow-read`).
    All,
    /// Granted only for the listed paths, variables, or commands.
    Scoped(Vec<String>),
}

impl Grant {
    /// Add one flag occurrence: a bare flag widens to `All`, a value adds a scope.
    fn add(&mut self, value: Option<String>) {
        match (std::mem::take(self), value) {
            (Self::All, _) | (_, None) => *self = Self::All,
            (Self::Denied, Some(value)) => *self = Self::Scoped(vec![value]),
            (Self::Scoped(mut values), Some(value)) => {
                if !values.contains(&value) {
                    values.push(value);
                }
                *self = Self::Scoped(values);
            }
        }
    }

    pub const fn is_granted(&self) -> bool {
        !matches!(self, Self::Denied)
    }
}

/// The `--allow-*` permissions of `morrow run` for the `sys` host interface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Permissions {
    pub stdin: bool,
    pub read: Grant,
    pub write: Grant,
    pub env: Grant,
    pub exec: Grant,
    pub clock: bool,
}

impl Permissions {
    /// Every permission without a scope (`-A`, `--allow-all`).
    pub const fn all() -> Self {
        Self {
            stdin: true,
            read: Grant::All,
            write: Grant::All,
            env: Grant::All,
            exec: Grant::All,
            clock: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub source: RunSource,
    pub export: String,
    pub limits: LimitArgs,
    pub record: Option<PathBuf>,
    pub permissions: Permissions,
    /// Print the static run plan instead of running (`--plan`).
    pub plan: bool,
    /// Arguments after the script, for `sys.args()` and `main(args: List<String>)`.
    pub script_args: Vec<String>,
    /// Pause into a checkpoint (`--pause-after` with `--save-checkpoint`).
    pub pause: Option<PauseArgs>,
    /// Optional `MRSE` v1 sealed-checkpoint options (`--seal-key` / `--seal-key-env`).
    pub seal: Option<SealArgs>,
}

/// Key source for sealing or authenticating an `MRSE` v1 checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SealKeySource {
    /// Literal key (`--seal-key <hex-or-utf8>`).
    Literal(String),
    /// Environment variable containing the key (`--seal-key-env <VAR>`).
    Env(String),
}

/// `--seal-key` / `--seal-key-env` and optional metadata flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealArgs {
    pub key: SealKeySource,
    pub key_id: Option<String>,
    pub workflow_id: Option<String>,
}

/// `--pause-after <N> --save-checkpoint <path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PauseArgs {
    /// Total fuel used at which the run pauses.
    pub after: u64,
    pub checkpoint: PathBuf,
}

/// `morrow resume`: the run options plus the checkpoint to continue from. `run.limits`
/// holds the `--max-*` ceilings and `run.source` the program file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResumeArgs {
    pub checkpoint: PathBuf,
    pub run: RunArgs,
}

/// `--seed` of `morrow test`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedArg {
    Fixed(u64),
    /// Pick a seed from OS entropy (in the CLI only) and print it.
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub limits: LimitArgs,
    /// `--fuzz`: the full case budget for property tests.
    pub fuzz: bool,
    pub cases: Option<u64>,
    pub seed: Option<SeedArg>,
    pub shrink_limit: Option<u64>,
    pub fuzz_out: Option<PathBuf>,
    /// `--save-test`: append a regression test for each failing property here.
    pub save_test: Option<PathBuf>,
    /// `--filter`: run only the tests whose name contains this text.
    pub filter: Option<String>,
    /// `--require-tests`: a script without tests fails.
    pub require_tests: bool,
}

/// `morrow compare`: differential comparison of one export across two programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareArgs {
    pub json: bool,
    pub export: Option<String>,
    pub cases: Option<u64>,
    pub seed: Option<SeedArg>,
    pub shrink_limit: Option<u64>,
    /// `--domain`: inline JSON or `@path`.
    pub domain: Option<String>,
    pub save_test: Option<PathBuf>,
    pub libs: Vec<Lib>,
    pub old_libs: Vec<Lib>,
    pub new_libs: Vec<Lib>,
    pub limits: LimitArgs,
    pub old: PathBuf,
    pub new: PathBuf,
}

/// `morrow explore`: branch-coverage exploration of one export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExploreArgs {
    pub json: bool,
    pub export: Option<String>,
    pub cases: Option<u64>,
    pub seed: Option<SeedArg>,
    pub exhaustive: bool,
    pub symbolic: bool,
    pub max_states: Option<usize>,
    /// `--domain`: inline JSON or `@path`.
    pub domain: Option<String>,
    /// Present when any state-search option was given.
    pub states: Option<StateArgs>,
    pub libs: Vec<Lib>,
    pub limits: LimitArgs,
    pub input: PathBuf,
}

/// The state-search options of `morrow explore`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateArgs {
    pub init: Option<String>,
    pub step: Option<String>,
    pub rule: Option<String>,
    pub actions: Option<String>,
    pub save_test: Option<PathBuf>,
}

/// Regression gates shared by `morrow test --replay` and `morrow replay --diff`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GateArgs {
    pub allow_output_change: bool,
    pub max_fuel_regression: Option<Percent>,
    pub max_memory_regression: Option<Percent>,
}

impl GateArgs {
    const fn is_set(&self) -> bool {
        self.allow_output_change
            || self.max_fuel_regression.is_some()
            || self.max_memory_regression.is_some()
    }
}

/// `morrow test --replay`: replay recorded transcripts against the current program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestReplayArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    /// The script; `None` uses the single entry of the nearest `morrow.toml`.
    pub input: Option<PathBuf>,
    /// One transcript, or a directory of `*.json` transcripts.
    pub traces: PathBuf,
    /// Overrides of the recorded limits.
    pub limits: LimitArgs,
    pub gate: GateArgs,
}

/// When `morrow impact` exits 1.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ImpactFailOn {
    /// Any execution changed, stopped early, or could not be replayed.
    Behavior,
    /// The static capability diff widened (needs `--baseline`).
    Permissions,
    /// Either of the above.
    #[default]
    Any,
    /// Report only.
    None,
}

/// What `morrow impact` prints besides the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImpactAction {
    Report,
    Inspect(String),
    SaveTest { group: String, out: Option<PathBuf> },
}

/// `morrow impact`: offline behavioral impact of a change on recorded runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImpactArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    /// The candidate script; `None` uses the single entry of the nearest `morrow.toml`.
    pub input: Option<PathBuf>,
    pub against: PathBuf,
    pub baseline: Option<PathBuf>,
    pub action: ImpactAction,
    pub fail_on: ImpactFailOn,
    pub limits: LimitArgs,
}

/// `morrow profile`: profile one run (direct or replayed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub export: String,
    /// `--arg` values, in order.
    pub args: Vec<String>,
    /// Transcript to profile offline instead of a direct run.
    pub replay: Option<PathBuf>,
    pub limits: LimitArgs,
    pub html: Option<PathBuf>,
    pub lines: bool,
    pub top: usize,
}

/// `morrow profile --diff <base.json> <head.json>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDiffArgs {
    pub json: bool,
    pub base: PathBuf,
    pub head: PathBuf,
    pub max_fuel_regression: Option<Percent>,
    pub max_memory_regression: Option<Percent>,
    pub top: usize,
}

/// `morrow replay --diff`: compare two transcripts, or a program run against a transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayDiffArgs {
    pub json: bool,
    pub libs: Vec<Lib>,
    pub old: PathBuf,
    pub new: PathBuf,
    pub gate: GateArgs,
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
    /// The program, or OLD with `--diff`.
    pub input: PathBuf,
    pub export: Option<String>,
    /// Set by `--diff`.
    pub diff: Option<ReachDiffArgs>,
}

/// `morrow reach --diff` settings beyond the shared ones in [`ReachArgs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachDiffArgs {
    pub new: PathBuf,
    pub old_libs: Vec<Lib>,
    pub new_libs: Vec<Lib>,
    pub fail_on: Option<FailOn>,
}

/// When `morrow reach --diff` exits 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailOn {
    /// A new capability edge or a reachable extern signature change.
    Added,
    /// Any difference at all.
    Any,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayArgs {
    pub json: bool,
    /// `--tests`: replay against the test runnable view of the source.
    pub tests: bool,
    /// Open the interactive time-travel debugger instead of verifying.
    pub debug: bool,
    /// Source text of a `.mrb` program, for excerpts while debugging.
    pub source: Option<PathBuf>,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub transcript: PathBuf,
    /// `--fork`: branch the recorded run at a host call instead of verifying it.
    pub fork: Option<ReplayForkArgs>,
}

/// A host reply given on the command line: tagged JSON (inline or `@path`) or an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyArg {
    /// `--reply` / `--provide`: a tagged JSON value, or `@<path>` to read one from a file.
    Value(String),
    /// `--reply-error` / `--provide-error`: the host call fails with this message.
    Error(String),
}

/// `morrow replay --fork <call> --reply <json>`: a non-interactive Morrow Replay fork.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayForkArgs {
    /// Host call (0-based) whose reply is overridden.
    pub call_index: usize,
    pub reply: ReplyArg,
    /// Replies for later host calls the recording cannot answer, in order.
    pub provide: Vec<ReplyArg>,
    /// Write the finished forked run as a v1 transcript.
    pub out: Option<PathBuf>,
    /// Write the program with a generated regression test for the forked run.
    pub save_test: Option<PathBuf>,
    /// Print the original and forked runs side by side.
    pub compare: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixArgs {
    pub dry_run: bool,
    pub json: bool,
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

/// Host language of `morrow init`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitHost {
    Rust,
    Go,
    TypeScript,
    Python,
}

impl InitHost {
    /// Every host language, in documentation order.
    #[cfg(test)]
    pub const ALL: [Self; 4] = [Self::Rust, Self::Go, Self::TypeScript, Self::Python];

    /// Parse a `--host` value, accepting `ts` and `py`.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "rust" => Self::Rust,
            "go" => Self::Go,
            "typescript" | "ts" => Self::TypeScript,
            "python" | "py" => Self::Python,
            _ => return None,
        })
    }

    /// Canonical `--host` spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Go => "go",
            Self::TypeScript => "typescript",
            Self::Python => "python",
        }
    }
}

/// Project template of `morrow init`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InitTemplate {
    #[default]
    Plugin,
    Rules,
    Agent,
}

impl InitTemplate {
    /// Every template, in documentation order.
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::Plugin, Self::Rules, Self::Agent];

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "plugin" => Self::Plugin,
            "rules" => Self::Rules,
            "agent" => Self::Agent,
            _ => return None,
        })
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Rules => "rules",
            Self::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitArgs {
    pub host: InitHost,
    pub template: InitTemplate,
    pub name: Option<String>,
    pub force: bool,
    pub dry_run: bool,
    pub json: bool,
    pub dir: Option<PathBuf>,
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
    /// The canonical contract JSON checked by `morrow::verify_contract` and the C ABI's
    /// `morrow_program_verify_contract_report_json`.
    Contract,
    Go,
    TypeScript,
    Python,
    Swift,
    CSharp,
    Zig,
}

impl BindgenLang {
    /// Parse a `--lang` value, accepting the documented aliases.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "rust" | "rs" => Self::Rust,
            "contract" => Self::Contract,
            "go" => Self::Go,
            "ts" | "typescript" => Self::TypeScript,
            "python" | "py" => Self::Python,
            "swift" => Self::Swift,
            "csharp" | "cs" | "c#" => Self::CSharp,
            "zig" => Self::Zig,
            _ => return None,
        })
    }

    /// Canonical `--lang` spelling.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Contract => "contract",
            Self::Go => "go",
            Self::TypeScript => "ts",
            Self::Python => "python",
            Self::Swift => "swift",
            Self::CSharp => "csharp",
            Self::Zig => "zig",
        }
    }
}

/// Which host styles `morrow bindgen` generates code for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BindgenMode {
    /// Blocking and stepped APIs.
    #[default]
    Both,
    /// Only the deferred, stepped API.
    Stepped,
    /// Only the blocking `Externs` API.
    Blocking,
}

impl BindgenMode {
    /// Whether the blocking `Externs` API is generated.
    pub const fn blocking(self) -> bool {
        !matches!(self, Self::Stepped)
    }

    /// Whether the stepped, deferred API is generated.
    pub const fn stepped(self) -> bool {
        !matches!(self, Self::Blocking)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindgenArgs {
    pub lang: BindgenLang,
    pub mode: BindgenMode,
    /// Derive `serde::Serialize` and `serde::Deserialize` on generated types (Rust only).
    pub serde: bool,
    /// Go package name (`--package`, Go only).
    pub package: Option<String>,
    /// C# namespace (`--namespace`, C# only).
    pub namespace: Option<String>,
    /// The interface module: its import name and path.
    pub interface: Lib,
    pub exports: Option<PathBuf>,
    pub libs: Vec<Lib>,
    pub out: Option<PathBuf>,
    /// Compare the output with this file instead of writing it.
    pub check: Option<PathBuf>,
}

/// Input format of `morrow interface`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterfaceFrom {
    Mcp,
    JsonSchema,
}

impl InterfaceFrom {
    pub const fn command(self) -> &'static str {
        match self {
            Self::Mcp => "from-mcp",
            Self::JsonSchema => "from-json-schema",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceArgs {
    pub from: InterfaceFrom,
    pub input: PathBuf,
    /// Root type name (`--name`, JSON Schema only).
    pub name: Option<String>,
    /// Starter `expect pub fn` name (`--expect`, MCP only).
    pub expect: Option<String>,
    /// Return tool results directly instead of `Result<T, String>` (`--direct`, MCP only).
    pub direct: bool,
    pub out: Option<PathBuf>,
    /// Compare the output with this file instead of writing it.
    pub check: Option<PathBuf>,
    pub json: bool,
}

/// One `--arg <name>=<json>` of `morrow config`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigArg {
    pub name: String,
    pub json: String,
}

/// Most layers one `morrow config` command composes, counting the `--arg` layer.
pub const MAX_CONFIG_LAYERS: usize = 64;

/// Strict input composition: `--strict`, `--layer`, and `--deny-conflicts`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigCompose {
    /// Compose arguments strictly (given `--strict`, or implied by the other two flags).
    pub strict: bool,
    /// `--layer` files, in order.
    pub layers: Vec<PathBuf>,
    pub deny_conflicts: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEvalArgs {
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub export: String,
    pub format: ConfigFormat,
    pub args: Vec<ConfigArg>,
    pub compose: ConfigCompose,
    pub stamp: bool,
    pub check: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub limits: LimitArgs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigDiffArgs {
    pub libs: Vec<Lib>,
    pub old: PathBuf,
    pub new: PathBuf,
    pub export: String,
    pub args: Vec<ConfigArg>,
    pub compose: ConfigCompose,
    pub json: bool,
    pub exit_code: bool,
    pub limits: LimitArgs,
}

/// What `morrow config schema` describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaOf {
    Output,
    Input,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigSchemaArgs {
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    pub export: String,
    pub of: SchemaOf,
    /// Use the source-aware strict wire representation.
    pub strict: bool,
}

/// `morrow config explain`: always strict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigExplainArgs {
    pub libs: Vec<Lib>,
    pub input: PathBuf,
    /// The input value to explain, starting with the parameter name (`opts.web.port`).
    /// Empty when explaining a layer or output.
    pub path: String,
    /// `--without-layer <label>`: compare the validated plans with and without this
    /// layer instead of explaining one input path.
    pub without_layer: Option<String>,
    pub output_path: Option<String>,
    pub export: String,
    pub args: Vec<ConfigArg>,
    pub compose: ConfigCompose,
    pub json: bool,
    pub limits: LimitArgs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigArgs {
    Eval(ConfigEvalArgs),
    Diff(ConfigDiffArgs),
    Schema(ConfigSchemaArgs),
    Explain(ConfigExplainArgs),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisasmArgs {
    pub libs: Vec<Lib>,
    pub input: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplArgs {
    pub libs: Vec<Lib>,
    pub limits: LimitArgs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsListArgs {
    pub dir: Option<PathBuf>,
    pub user: bool,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsShowArgs {
    pub target: String,
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillsInstallMode {
    Apply { force: bool },
    DryRun { force: bool },
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillsInstallArgs {
    pub names: Vec<String>,
    pub dir: Option<PathBuf>,
    pub user: bool,
    pub mode: SkillsInstallMode,
    pub json: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillsArgs {
    List(SkillsListArgs),
    Show(SkillsShowArgs),
    Install(SkillsInstallArgs),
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
    TestReplay(TestReplayArgs),
    Compare(CompareArgs),
    Explore(ExploreArgs),
    Schema(SchemaArgs),
    Reach(ReachArgs),
    Replay(ReplayArgs),
    ReplayDiff(ReplayDiffArgs),
    Impact(ImpactArgs),
    Profile(ProfileArgs),
    ProfileDiff(ProfileDiffArgs),
    Resume(ResumeArgs),
    Fix(FixArgs),
    Explain(ExplainArgs),
    Bindgen(BindgenArgs),
    Interface(InterfaceArgs),
    Config(ConfigArgs),
    Repl(ReplArgs),
    Skills(SkillsArgs),
    Init(InitArgs),
    Lsp,
    Dap,
}

impl Command {
    /// Whether errors for this command should be reported as JSON on stdout.
    pub const fn wants_json(&self) -> bool {
        match self {
            Self::Check(a) => a.json,
            Self::Compile(a) => a.json,
            Self::Run(a) => a.json,
            Self::Test(a) => a.json,
            Self::TestReplay(a) => a.json,
            Self::Compare(a) => a.json,
            Self::Explore(a) => a.json,
            Self::Schema(a) => a.json,
            Self::Reach(a) => a.json,
            Self::Replay(a) => a.json,
            Self::ReplayDiff(a) => a.json,
            Self::Impact(a) => a.json,
            Self::Profile(a) => a.json,
            Self::ProfileDiff(a) => a.json,
            Self::Resume(a) => a.run.json,
            Self::Fix(a) => a.json,
            Self::Interface(a) => a.json,
            Self::Config(ConfigArgs::Diff(a)) => a.json,
            Self::Config(ConfigArgs::Explain(a)) => a.json,
            Self::Skills(SkillsArgs::List(a)) => a.json,
            Self::Skills(SkillsArgs::Show(a)) => a.json,
            Self::Skills(SkillsArgs::Install(a)) => a.json,
            Self::Init(a) => a.json,
            Self::Config(ConfigArgs::Eval(_) | ConfigArgs::Schema(_))
            | Self::Help(_)
            | Self::Version
            | Self::Fmt(_)
            | Self::Disasm(_)
            | Self::Explain(_)
            | Self::Bindgen(_)
            | Self::Repl(_)
            | Self::Lsp
            | Self::Dap => false,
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

    /// The value of `-e`: unlike other values it may start with `-` (`-e '-1 + 2'`).
    fn eval_value(&mut self, flag: &str, inline: Option<String>) -> Result<String, UsageError> {
        if let Some(value) = inline {
            return Ok(value);
        }
        self.items
            .next()
            .ok_or_else(|| UsageError::new(self.sub, format!("`{flag}` requires a value")))
    }

    /// Every remaining argument, verbatim; one leading `--` separator is dropped.
    fn rest(&mut self) -> Vec<String> {
        let mut rest: Vec<String> = self.items.by_ref().collect();
        if !self.positional_only && rest.first().is_some_and(|first| first == "--") {
            rest.remove(0);
        }
        rest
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
    if Sub::from_name(&first).is_none() && implies_run(&first) {
        // `morrow <file> [args...]` (and `#!/usr/bin/env morrow`) is `morrow run`.
        let mut all = vec![first];
        all.extend(items);
        let mut tokens = Tokens {
            sub: Some(Sub::Run),
            items: all.into_iter(),
            positional_only: false,
        };
        return parse_run(&mut tokens);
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
        Sub::Compare => parse_compare(&mut tokens),
        Sub::Explore => parse_explore(&mut tokens),
        Sub::Schema => parse_schema(&mut tokens),
        Sub::Reach => parse_reach(&mut tokens),
        Sub::Replay => parse_replay(&mut tokens),
        Sub::Impact => parse_impact(&mut tokens),
        Sub::Profile => parse_profile(&mut tokens),
        Sub::Resume => parse_resume(&mut tokens),
        Sub::Fix => parse_fix(&mut tokens),
        Sub::Explain => parse_explain(&mut tokens),
        Sub::Bindgen => parse_bindgen(&mut tokens),
        Sub::Interface => parse_interface_cmd(&mut tokens),
        Sub::Config => parse_config(&mut tokens),
        Sub::Repl => parse_repl(&mut tokens),
        Sub::Skills => parse_skills(&mut tokens),
        Sub::Init => parse_init(&mut tokens),
        Sub::Lsp => parse_lsp(&mut tokens),
        Sub::Dap => parse_dap(&mut tokens),
    }
}

/// Whether a first argument that is not a subcommand starts a `morrow run` shorthand: a
/// script path (`.mr`/`.mrb`, a path with a separator, or an existing file) or a
/// permission flag such as `--allow-read` or `-A`.
fn implies_run(first: &str) -> bool {
    if first.starts_with('-') {
        return first.starts_with("--allow-") || first == "-A";
    }
    let path = std::path::Path::new(first);
    first.contains('/')
        || first.contains(std::path::MAIN_SEPARATOR)
        || path
            .extension()
            .is_some_and(|ext| ext == "mr" || ext == "mrb")
        || path.is_file()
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
    let mut input: Option<PathBuf> = None;
    let mut eval = None;
    let mut export = String::from("main");
    let mut limits = LimitArgs::default();
    let mut record = None;
    let mut permissions = Permissions::default();
    let mut allow_all = false;
    let mut plan = false;
    let mut script_args = Vec::new();
    let mut pause = PauseFlags::default();
    let mut seal = SealFlags::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--plan" => {
                    t.switch(&name, inline.as_ref())?;
                    plan = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fn" => export = t.value(&name, inline)?,
                "-e" | "--eval" => {
                    if eval.is_some() {
                        return Err(UsageError::new(t.sub, "`-e` may be given only once"));
                    }
                    eval = Some(t.eval_value(&name, inline)?);
                }
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "--record" => record = Some(PathBuf::from(t.value(&name, inline)?)),
                "--pause-after" | "--save-checkpoint" => pause.set(t, &name, inline)?,
                "--seal-key" | "--seal-key-env" | "--seal-key-id" | "--seal-workflow" => {
                    seal.set(t, &name, inline)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Run))),
                _ => {
                    if !permission_flag(t, &name, inline, &mut permissions, &mut allow_all)? {
                        return Err(t.unknown(&name));
                    }
                }
            },
            Arg::Positional(value) if eval.is_some() => script_args.push(value),
            Arg::Positional(value) => {
                input = Some(PathBuf::from(value));
                // Like Deno: everything after the script belongs to the script.
                script_args = t.rest();
                break;
            }
        }
    }
    if allow_all {
        permissions = Permissions::all();
    }
    let (pause, seal) =
        finish_run_checkpoint_flags(t.sub, pause, seal, record.is_some(), plan, eval.is_some())?;
    // A positional after `-e` is a script argument, so `input` and `eval` never both exist.
    let source = match (input, eval) {
        (_, Some(code)) => RunSource::Eval(code),
        (Some(path), None) => RunSource::File(path),
        (None, None) => {
            return Err(UsageError::new(
                t.sub,
                "missing input file (or `-e <expr>` to evaluate an expression)",
            ));
        }
    };
    Ok(Command::Run(RunArgs {
        json,
        libs,
        source,
        export,
        limits,
        record,
        permissions,
        plan,
        script_args,
        pause,
        seal,
    }))
}

/// Validate `--pause-after` / `--save-checkpoint` and `--seal-*` combinations for `morrow run`.
fn finish_run_checkpoint_flags(
    sub: Option<Sub>,
    pause: PauseFlags,
    seal: SealFlags,
    has_record: bool,
    plan: bool,
    has_eval: bool,
) -> Result<(Option<PauseArgs>, Option<SealArgs>), UsageError> {
    let pause = pause.finish(sub)?;
    let seal = seal.finish(sub)?;
    if seal.is_some() && pause.is_none() {
        return Err(UsageError::new(
            sub,
            "`--seal-key` / `--seal-key-env` require `--save-checkpoint <path>` (with `--pause-after <N>`)",
        ));
    }
    if pause.is_some() {
        let conflict = if has_record {
            Some("--record")
        } else if plan {
            Some("--plan")
        } else if has_eval {
            Some("-e")
        } else {
            None
        };
        if let Some(flag) = conflict {
            return Err(UsageError::new(
                sub,
                format!("`--pause-after` cannot be combined with `{flag}`"),
            ));
        }
    }
    Ok((pause, seal))
}

/// `--seal-key`, `--seal-key-env`, `--seal-key-id`, and `--seal-workflow`.
#[derive(Default)]
struct SealFlags {
    literal: Option<String>,
    env: Option<String>,
    key_id: Option<String>,
    workflow_id: Option<String>,
}

impl SealFlags {
    fn set(
        &mut self,
        t: &mut Tokens,
        flag: &str,
        inline: Option<String>,
    ) -> Result<(), UsageError> {
        let value = t.value(flag, inline)?;
        match flag {
            "--seal-key" => self.literal = Some(value),
            "--seal-key-env" => self.env = Some(value),
            "--seal-key-id" => self.key_id = Some(value),
            _ => self.workflow_id = Some(value),
        }
        Ok(())
    }

    fn finish(self, sub: Option<Sub>) -> Result<Option<SealArgs>, UsageError> {
        let key = match (self.literal, self.env) {
            (Some(_), Some(_)) => {
                return Err(UsageError::new(
                    sub,
                    "cannot combine `--seal-key` and `--seal-key-env`",
                ));
            }
            (Some(value), None) => Some(SealKeySource::Literal(value)),
            (None, Some(var)) => Some(SealKeySource::Env(var)),
            (None, None) => None,
        };
        match key {
            Some(key) => Ok(Some(SealArgs {
                key,
                key_id: self.key_id,
                workflow_id: self.workflow_id,
            })),
            None if self.key_id.is_some() || self.workflow_id.is_some() => Err(UsageError::new(
                sub,
                "`--seal-key-id` and `--seal-workflow` require `--seal-key` or `--seal-key-env`",
            )),
            None => Ok(None),
        }
    }
}

/// `--pause-after` and `--save-checkpoint`, which only make sense together.
#[derive(Default)]
struct PauseFlags {
    after: Option<u64>,
    checkpoint: Option<PathBuf>,
}

impl PauseFlags {
    fn set(
        &mut self,
        t: &mut Tokens,
        flag: &str,
        inline: Option<String>,
    ) -> Result<(), UsageError> {
        let value = t.value(flag, inline)?;
        if flag == "--pause-after" {
            self.after = Some(parse_number(t.sub, flag, &value)?);
        } else {
            self.checkpoint = Some(PathBuf::from(value));
        }
        Ok(())
    }

    fn finish(self, sub: Option<Sub>) -> Result<Option<PauseArgs>, UsageError> {
        match (self.after, self.checkpoint) {
            (Some(after), Some(checkpoint)) => Ok(Some(PauseArgs { after, checkpoint })),
            (None, None) => Ok(None),
            (Some(_), None) => Err(UsageError::new(
                sub,
                "`--pause-after` requires `--save-checkpoint <path>`",
            )),
            (None, Some(_)) => Err(UsageError::new(
                sub,
                "`--save-checkpoint` requires `--pause-after <N>`",
            )),
        }
    }
}

/// Handle a `sys` permission flag; `false` when `flag` is not one.
fn permission_flag(
    t: &Tokens,
    flag: &str,
    inline: Option<String>,
    permissions: &mut Permissions,
    allow_all: &mut bool,
) -> Result<bool, UsageError> {
    match flag {
        "-A" | "--allow-all" => {
            t.switch(flag, inline.as_ref())?;
            *allow_all = true;
        }
        "--allow-stdin" => {
            t.switch(flag, inline.as_ref())?;
            permissions.stdin = true;
        }
        "--allow-clock" => {
            t.switch(flag, inline.as_ref())?;
            permissions.clock = true;
        }
        "--allow-read" | "--allow-write" | "--allow-env" | "--allow-exec" => {
            let value = scope_value(t.sub, flag, inline)?;
            let grant = match flag {
                "--allow-read" => &mut permissions.read,
                "--allow-write" => &mut permissions.write,
                "--allow-env" => &mut permissions.env,
                _ => &mut permissions.exec,
            };
            grant.add(value);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn parse_resume(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut export = String::from("main");
    let mut limits = LimitArgs::default();
    let mut permissions = Permissions::default();
    let mut allow_all = false;
    let mut pause = PauseFlags::default();
    let mut seal = SealFlags::default();
    let mut checkpoint: Option<PathBuf> = None;
    let mut input: Option<PathBuf> = None;
    let mut script_args = Vec::new();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fn" => export = t.value(&name, inline)?,
                "--max-fuel" | "--max-memory" | "--max-depth" => {
                    let value = t.value(&name, inline)?;
                    let limit = name.replacen("--max-", "--", 1);
                    set_limit(t.sub, &mut limits, &limit, &value)?;
                }
                "--pause-after" | "--save-checkpoint" => pause.set(t, &name, inline)?,
                "--seal-key" | "--seal-key-env" | "--seal-key-id" | "--seal-workflow" => {
                    seal.set(t, &name, inline)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Resume))),
                _ => {
                    if !permission_flag(t, &name, inline, &mut permissions, &mut allow_all)? {
                        return Err(t.unknown(&name));
                    }
                }
            },
            Arg::Positional(value) if checkpoint.is_none() => {
                checkpoint = Some(PathBuf::from(value));
            }
            Arg::Positional(value) => {
                input = Some(PathBuf::from(value));
                script_args = t.rest();
                break;
            }
        }
    }
    if allow_all {
        permissions = Permissions::all();
    }
    let checkpoint = checkpoint.ok_or_else(|| UsageError::new(t.sub, "missing checkpoint file"))?;
    let input = input.ok_or_else(|| {
        UsageError::new(
            t.sub,
            "missing program file (the .mr or .mrb the checkpoint was taken from)",
        )
    })?;
    Ok(Command::Resume(ResumeArgs {
        checkpoint,
        run: RunArgs {
            json,
            libs,
            source: RunSource::File(input),
            export,
            limits,
            record: None,
            permissions,
            plan: false,
            script_args,
            pause: pause.finish(t.sub)?,
            seal: seal.finish(t.sub)?,
        },
    }))
}

/// The scope of `--allow-read=<path>` and friends; `None` for the bare flag.
fn scope_value(
    sub: Option<Sub>,
    flag: &str,
    inline: Option<String>,
) -> Result<Option<String>, UsageError> {
    match inline {
        Some(value) if value.is_empty() => Err(UsageError::new(
            sub,
            format!("`{flag}=` needs a value; use `{flag}` alone to allow everything"),
        )),
        Some(value) => Ok(Some(value)),
        None => Ok(None),
    }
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

fn parse_init(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut host = None;
    let mut template = InitTemplate::default();
    let mut name = None;
    let mut force = false;
    let mut dry_run = false;
    let mut json = false;
    let mut dir = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name: flag, inline } => match flag.as_str() {
                "--host" => {
                    let value = t.value(&flag, inline)?;
                    host = Some(InitHost::parse(&value).ok_or_else(|| {
                        UsageError::new(
                            t.sub,
                            format!(
                                "unknown host `{value}`; expected rust, go, typescript (ts), \
                                 or python (py)"
                            ),
                        )
                    })?);
                }
                "--template" => {
                    let value = t.value(&flag, inline)?;
                    template = InitTemplate::parse(&value).ok_or_else(|| {
                        UsageError::new(
                            t.sub,
                            format!("unknown template `{value}`; expected plugin, rules, or agent"),
                        )
                    })?;
                }
                "--name" => {
                    let value = t.value(&flag, inline)?;
                    if !is_project_name(&value) {
                        return Err(UsageError::new(
                            t.sub,
                            format!(
                                "invalid project name `{value}`; use letters, digits, `-`, and \
                                 `_`, starting with a letter"
                            ),
                        ));
                    }
                    name = Some(value);
                }
                "--force" => {
                    t.switch(&flag, inline.as_ref())?;
                    force = true;
                }
                "--dry-run" => {
                    t.switch(&flag, inline.as_ref())?;
                    dry_run = true;
                }
                "--json" => {
                    t.switch(&flag, inline.as_ref())?;
                    json = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Init))),
                _ => return Err(t.unknown(&flag)),
            },
            Arg::Positional(value) => {
                if let Some(prev) = &dir {
                    return Err(UsageError::new(
                        t.sub,
                        format!(
                            "expected at most one directory, got `{}` and `{value}`",
                            Path::new(prev).display()
                        ),
                    ));
                }
                dir = Some(PathBuf::from(value));
            }
        }
    }
    let host =
        host.ok_or_else(|| UsageError::new(t.sub, "missing `--host <rust|go|typescript|python>`"))?;
    Ok(Command::Init(InitArgs {
        host,
        template,
        name,
        force,
        dry_run,
        json,
        dir,
    }))
}

/// A project name usable as a Cargo, Go, npm, and Python package name: an ASCII letter, then
/// ASCII letters, digits, `-`, and `_`, at most 64 bytes.
pub fn is_project_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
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
    let mut mode = BindgenMode::default();
    let mut serde = false;
    let mut package = None;
    let mut namespace = None;
    let mut interface = None;
    let mut exports = None;
    let mut libs = Vec::new();
    let mut out = None;
    let mut check = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--lang" => lang = parse_bindgen_lang(t.sub, &t.value(&name, inline)?)?,
                "--package" => {
                    let value = t.value(&name, inline)?;
                    if !is_plain_identifier(&value) {
                        return Err(UsageError::new(
                            t.sub,
                            format!("`--package {value}` must be a plain identifier"),
                        ));
                    }
                    package = Some(value);
                }
                "--namespace" => {
                    let value = t.value(&name, inline)?;
                    if value.is_empty() || !value.split('.').all(is_plain_identifier) {
                        return Err(UsageError::new(
                            t.sub,
                            format!("`--namespace {value}` must be dotted identifiers"),
                        ));
                    }
                    namespace = Some(value);
                }
                "--check" => check = Some(PathBuf::from(t.value(&name, inline)?)),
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
                "--mode" => mode = parse_bindgen_mode(t.sub, &t.value(&name, inline)?)?,
                "--serde" => {
                    t.switch(&name, inline.as_ref())?;
                    serde = true;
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
    let args = BindgenArgs {
        lang,
        mode,
        serde,
        package,
        namespace,
        interface,
        exports,
        libs,
        out,
        check,
    };
    validate_bindgen(t.sub, &args)?;
    Ok(Command::Bindgen(args))
}

fn parse_bindgen_lang(sub: Option<Sub>, value: &str) -> Result<BindgenLang, UsageError> {
    BindgenLang::parse(value).ok_or_else(|| {
        UsageError::new(
            sub,
            format!(
                "unsupported `--lang {value}` (supported: rust, go, ts, python, swift, csharp, zig)"
            ),
        )
    })
}

fn parse_bindgen_mode(sub: Option<Sub>, value: &str) -> Result<BindgenMode, UsageError> {
    match value {
        "both" => Ok(BindgenMode::Both),
        "stepped" => Ok(BindgenMode::Stepped),
        "blocking" => Ok(BindgenMode::Blocking),
        _ => Err(UsageError::new(
            sub,
            format!("unsupported `--mode {value}` (supported: both, stepped, blocking)"),
        )),
    }
}

/// Reject options that do not apply to the chosen language, and `--check` with `--out`.
fn validate_bindgen(sub: Option<Sub>, args: &BindgenArgs) -> Result<(), UsageError> {
    let only = |flag: &str, given: bool, target: BindgenLang| {
        if given && args.lang != target {
            Err(UsageError::new(
                sub,
                format!(
                    "`{flag}` applies only to `--lang {}`, not `--lang {}`",
                    target.name(),
                    args.lang.name()
                ),
            ))
        } else {
            Ok(())
        }
    };
    only("--serde", args.serde, BindgenLang::Rust)?;
    only("--package", args.package.is_some(), BindgenLang::Go)?;
    only("--namespace", args.namespace.is_some(), BindgenLang::CSharp)?;
    if args.check.is_some() && args.out.is_some() {
        return Err(UsageError::new(
            sub,
            "`--check` and `--out` cannot be combined",
        ));
    }
    Ok(())
}

/// ASCII identifier: a letter or `_`, then letters, digits, or `_`.
fn is_plain_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Every flag any `morrow config` command accepts, collected before validation.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools)] // one bool per independent command-line switch
struct ConfigFlags {
    libs: Vec<Lib>,
    export: Option<String>,
    format: Option<ConfigFormat>,
    pretty: bool,
    args: Vec<ConfigArg>,
    stamp: bool,
    check: Option<PathBuf>,
    output: Option<PathBuf>,
    limits: LimitArgs,
    json: bool,
    exit_code: bool,
    of: Option<SchemaOf>,
    strict: bool,
    layers: Vec<PathBuf>,
    deny_conflicts: bool,
    without_layer: Option<String>,
    output_path: Option<String>,
    /// Flags given, for rejecting the ones the chosen command does not take.
    seen: Vec<String>,
    positionals: Vec<String>,
}

fn parse_config_arg(sub: Option<Sub>, spec: &str) -> Result<ConfigArg, UsageError> {
    let Some((name, json)) = spec.split_once('=') else {
        return Err(UsageError::new(
            sub,
            format!("`--arg {spec}` must have the form <name>=<json>"),
        ));
    };
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(UsageError::new(
            sub,
            format!("`--arg` parameter name `{name}` is not an identifier"),
        ));
    }
    Ok(ConfigArg {
        name: name.to_owned(),
        json: json.to_owned(),
    })
}

/// Collect the flags of a `morrow config` command. `Ok(None)` means help was requested.
fn parse_config_flags(t: &mut Tokens) -> Result<Option<ConfigFlags>, UsageError> {
    let mut flags = ConfigFlags::default();
    while let Some(arg) = t.next_arg() {
        let (name, inline) = match arg {
            Arg::Flag { name, inline } => (name, inline),
            Arg::Positional(value) => {
                flags.positionals.push(value);
                continue;
            }
        };
        match name.as_str() {
            "-h" | "--help" => return Ok(None),
            "--lib" => flags.libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
            "--fn" => flags.export = Some(t.value(&name, inline)?),
            "--format" => {
                let value = t.value(&name, inline)?;
                let format = ConfigFormat::from_name(&value).ok_or_else(|| {
                    UsageError::new(
                        t.sub,
                        format!(
                            "unsupported `--format {value}` (supported: json, yaml, toml, kdl)"
                        ),
                    )
                })?;
                flags.format = Some(format);
            }
            "--arg" => flags
                .args
                .push(parse_config_arg(t.sub, &t.value(&name, inline)?)?),
            "--check" => flags.check = Some(PathBuf::from(t.value(&name, inline)?)),
            "--layer" => flags.layers.push(PathBuf::from(t.value(&name, inline)?)),
            "--output-path" => flags.output_path = Some(t.value(&name, inline)?),
            "--without-layer" => flags.without_layer = Some(t.value(&name, inline)?),
            "-o" | "--output" => flags.output = Some(PathBuf::from(t.value(&name, inline)?)),
            "--fuel" | "--memory" | "--depth" => {
                let value = t.value(&name, inline)?;
                set_limit(t.sub, &mut flags.limits, &name, &value)?;
            }
            "--of" => {
                let value = t.value(&name, inline)?;
                flags.of = Some(match value.as_str() {
                    "output" => SchemaOf::Output,
                    "input" => SchemaOf::Input,
                    _ => {
                        return Err(UsageError::new(
                            t.sub,
                            format!("unsupported `--of {value}` (supported: output, input)"),
                        ));
                    }
                });
            }
            "--pretty" | "--stamp" | "--json" | "--exit-code" | "--strict" | "--deny-conflicts" => {
                t.switch(&name, inline.as_ref())?;
                match name.as_str() {
                    "--pretty" => flags.pretty = true,
                    "--stamp" => flags.stamp = true,
                    "--json" => flags.json = true,
                    "--strict" => flags.strict = true,
                    "--deny-conflicts" => flags.deny_conflicts = true,
                    _ => flags.exit_code = true,
                }
            }
            _ => return Err(t.unknown(&name)),
        }
        let canonical = if name == "-o" { "--output" } else { &name };
        flags.seen.push(canonical.to_owned());
    }
    Ok(Some(flags))
}

impl ConfigFlags {
    /// Reject any flag outside `allowed` for `command`.
    fn only(&self, sub: Option<Sub>, command: &str, allowed: &[&str]) -> Result<(), UsageError> {
        self.seen
            .iter()
            .find(|f| !allowed.contains(&f.as_str()))
            .map_or(Ok(()), |flag| {
                Err(UsageError::new(
                    sub,
                    format!("`{flag}` is not an option of `morrow config {command}`"),
                ))
            })
    }

    fn export(&mut self) -> String {
        self.export.take().unwrap_or_else(|| String::from("main"))
    }

    /// The strict composition flags. `--layer` and `--deny-conflicts` imply `--strict`;
    /// `always` makes it strict regardless (`explain`).
    fn compose(&mut self, sub: Option<Sub>, always: bool) -> Result<ConfigCompose, UsageError> {
        let layers = std::mem::take(&mut self.layers);
        let strict = always || self.strict || self.deny_conflicts || !layers.is_empty();
        let count = layers
            .len()
            .saturating_add(usize::from(strict && !self.args.is_empty()));
        if count > MAX_CONFIG_LAYERS {
            return Err(UsageError::new(
                sub,
                format!(
                    "too many layers: {count} (at most {MAX_CONFIG_LAYERS}, counting the \
                     `--arg` layer)"
                ),
            ));
        }
        Ok(ConfigCompose {
            strict,
            layers,
            deny_conflicts: self.deny_conflicts,
        })
    }
}

fn config_positionals(
    sub: Option<Sub>,
    positionals: Vec<String>,
    names: &[&str],
) -> Result<Vec<PathBuf>, UsageError> {
    if positionals.len() > names.len() {
        let extra = positionals.get(names.len()).cloned().unwrap_or_default();
        return Err(UsageError::new(
            sub,
            format!("unexpected argument `{extra}`"),
        ));
    }
    if let Some(missing) = names.get(positionals.len()) {
        return Err(UsageError::new(sub, format!("missing {missing}")));
    }
    Ok(positionals.into_iter().map(PathBuf::from).collect())
}

fn parse_config(t: &mut Tokens) -> Result<Command, UsageError> {
    let Some(action) = t.items.next() else {
        return Err(UsageError::new(
            t.sub,
            "missing config command (`eval`, `diff`, `schema`, or `explain`)",
        ));
    };
    let help = Ok(Command::Help(Some(Sub::Config)));
    if matches!(action.as_str(), "-h" | "--help" | "help") {
        return help;
    }
    if !matches!(action.as_str(), "eval" | "diff" | "schema" | "explain") {
        return Err(UsageError::new(
            t.sub,
            format!(
                "unknown config command `{action}` (expected `eval`, `diff`, `schema`, or \
                 `explain`)"
            ),
        ));
    }
    let Some(mut flags) = parse_config_flags(t)? else {
        return help;
    };
    let positionals = std::mem::take(&mut flags.positionals);
    let sub = t.sub;
    match action.as_str() {
        "eval" => parse_config_eval(sub, flags, positionals),
        "explain" => parse_config_explain(sub, flags, positionals),
        "diff" => {
            flags.only(
                sub,
                "diff",
                &[
                    "--lib",
                    "--fn",
                    "--arg",
                    "--json",
                    "--exit-code",
                    "--fuel",
                    "--memory",
                    "--depth",
                    "--strict",
                    "--layer",
                    "--deny-conflicts",
                ],
            )?;
            let compose = flags.compose(sub, false)?;
            let mut paths =
                config_positionals(sub, positionals, &["old config file", "new config file"])?
                    .into_iter();
            let old = paths.next().unwrap_or_default();
            let new = paths.next().unwrap_or_default();
            Ok(Command::Config(ConfigArgs::Diff(ConfigDiffArgs {
                export: flags.export(),
                libs: flags.libs,
                old,
                new,
                args: flags.args,
                compose,
                json: flags.json,
                exit_code: flags.exit_code,
                limits: flags.limits,
            })))
        }
        _ => {
            flags.only(sub, "schema", &["--lib", "--fn", "--of", "--strict"])?;
            let mut paths = config_positionals(sub, positionals, &["input file"])?.into_iter();
            let input = paths.next().unwrap_or_default();
            let of = flags.of.unwrap_or(SchemaOf::Output);
            Ok(Command::Config(ConfigArgs::Schema(ConfigSchemaArgs {
                export: flags.export(),
                libs: flags.libs,
                input,
                of,
                strict: flags.strict,
            })))
        }
    }
}

fn parse_config_explain(
    sub: Option<Sub>,
    mut flags: ConfigFlags,
    positionals: Vec<String>,
) -> Result<Command, UsageError> {
    flags.only(
        sub,
        "explain",
        &[
            "--lib",
            "--fn",
            "--arg",
            "--json",
            "--fuel",
            "--memory",
            "--depth",
            "--strict",
            "--layer",
            "--deny-conflicts",
            "--without-layer",
            "--output-path",
        ],
    )?;
    let compose = flags.compose(sub, true)?;
    if flags.without_layer.is_some() || flags.output_path.is_some() {
        if flags.output_path.is_some() && flags.without_layer.is_some() {
            return Err(UsageError::new(
                sub,
                "choose either `--output-path` or `--without-layer`",
            ));
        }
        let mut paths = config_positionals(sub, positionals, &["input file"])?.into_iter();
        let input = paths.next().unwrap_or_default();
        if flags.without_layer.is_some() && compose.layers.is_empty() && flags.args.is_empty() {
            return Err(UsageError::new(
                sub,
                "`--without-layer` needs the layers to compare: pass `--layer` or `--arg`",
            ));
        }
        return Ok(Command::Config(ConfigArgs::Explain(ConfigExplainArgs {
            export: flags.export(),
            libs: flags.libs,
            input,
            path: String::new(),
            without_layer: flags.without_layer,
            output_path: flags.output_path,
            args: flags.args,
            compose,
            json: flags.json,
            limits: flags.limits,
        })));
    }
    let mut paths =
        config_positionals(sub, positionals, &["input file", "input path to explain"])?.into_iter();
    let input = paths.next().unwrap_or_default();
    let path = paths.next().unwrap_or_default();
    let Some(path) = path.to_str().map(str::to_owned) else {
        return Err(UsageError::new(sub, "the input path must be valid UTF-8"));
    };
    let first = path.split(['.', '[']).next().unwrap_or_default();
    if !is_plain_identifier(first) {
        return Err(UsageError::new(
            sub,
            format!(
                "input path `{path}` must start with a parameter name, such as `opts.web.port`"
            ),
        ));
    }
    Ok(Command::Config(ConfigArgs::Explain(ConfigExplainArgs {
        export: flags.export(),
        libs: flags.libs,
        input,
        path,
        without_layer: None,
        output_path: None,
        args: flags.args,
        compose,
        json: flags.json,
        limits: flags.limits,
    })))
}

fn parse_config_eval(
    sub: Option<Sub>,
    mut flags: ConfigFlags,
    positionals: Vec<String>,
) -> Result<Command, UsageError> {
    flags.only(
        sub,
        "eval",
        &[
            "--lib",
            "--fn",
            "--format",
            "--pretty",
            "--arg",
            "--stamp",
            "--check",
            "--output",
            "--fuel",
            "--memory",
            "--depth",
            "--strict",
            "--layer",
            "--deny-conflicts",
        ],
    )?;
    let compose = flags.compose(sub, false)?;
    let mut paths = config_positionals(sub, positionals, &["input file"])?.into_iter();
    let input = paths.next().unwrap_or_default();
    let format = match (flags.format.unwrap_or(ConfigFormat::Json), flags.pretty) {
        (format, false) => format,
        (ConfigFormat::Json | ConfigFormat::JsonPretty, true) => ConfigFormat::JsonPretty,
        (_, true) => {
            return Err(UsageError::new(
                sub,
                "`--pretty` applies only to `--format json`",
            ));
        }
    };
    if flags.stamp && format.comment_prefix().is_none() {
        return Err(UsageError::new(
            sub,
            "`--stamp` needs a format with comments (yaml, toml, or kdl); JSON has none",
        ));
    }
    if flags.check.is_some() && flags.output.is_some() {
        return Err(UsageError::new(
            sub,
            "`--check` and `--output` cannot be combined",
        ));
    }
    Ok(Command::Config(ConfigArgs::Eval(ConfigEvalArgs {
        export: flags.export(),
        libs: flags.libs,
        input,
        format,
        args: flags.args,
        compose,
        stamp: flags.stamp,
        check: flags.check,
        output: flags.output,
        limits: flags.limits,
    })))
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

fn parse_repl(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut libs = Vec::new();
    let mut limits = LimitArgs::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Repl))),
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
    Ok(Command::Repl(ReplArgs { libs, limits }))
}

fn parse_interface_cmd(t: &mut Tokens) -> Result<Command, UsageError> {
    let help = Ok(Command::Help(Some(Sub::Interface)));
    let Some(action) = t.items.next() else {
        return Err(UsageError::new(
            t.sub,
            "missing interface command (`from-mcp` or `from-json-schema`)",
        ));
    };
    let from = match action.as_str() {
        "-h" | "--help" | "help" => return help,
        "from-mcp" => InterfaceFrom::Mcp,
        "from-json-schema" => InterfaceFrom::JsonSchema,
        _ => {
            return Err(UsageError::new(
                t.sub,
                format!(
                    "unknown interface command `{action}` (expected `from-mcp` or \
                     `from-json-schema`)"
                ),
            ));
        }
    };
    let mut args = InterfaceArgs {
        from,
        input: PathBuf::new(),
        name: None,
        expect: None,
        direct: false,
        out: None,
        check: None,
        json: false,
    };
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    args.json = true;
                }
                "--direct" => {
                    t.switch(&name, inline.as_ref())?;
                    args.direct = true;
                }
                "--name" => args.name = Some(t.value(&name, inline)?),
                "--expect" => args.expect = Some(t.value(&name, inline)?),
                "-o" | "--out" => args.out = Some(PathBuf::from(t.value(&name, inline)?)),
                "--check" => args.check = Some(PathBuf::from(t.value(&name, inline)?)),
                "-h" | "--help" => return help,
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    args.input = t.require_input(input)?;
    validate_interface(t.sub, &args)?;
    Ok(Command::Interface(args))
}

fn validate_interface(sub: Option<Sub>, args: &InterfaceArgs) -> Result<(), UsageError> {
    if args.out.is_some() && args.check.is_some() {
        return Err(UsageError::new(
            sub,
            "`--out` and `--check` cannot be combined",
        ));
    }
    let only = |flag: &str, given: bool, from: InterfaceFrom| {
        if given && args.from != from {
            Err(UsageError::new(
                sub,
                format!(
                    "`{flag}` only applies to `morrow interface {}`",
                    from.command()
                ),
            ))
        } else {
            Ok(())
        }
    };
    only("--name", args.name.is_some(), InterfaceFrom::JsonSchema)?;
    only("--expect", args.expect.is_some(), InterfaceFrom::Mcp)?;
    only("--direct", args.direct, InterfaceFrom::Mcp)
}

fn parse_skills(t: &mut Tokens) -> Result<Command, UsageError> {
    let Some(first) = t.next_arg() else {
        return Ok(Command::Help(Some(Sub::Skills)));
    };
    let action = match first {
        Arg::Flag { name, .. } if name == "-h" || name == "--help" => {
            return Ok(Command::Help(Some(Sub::Skills)));
        }
        Arg::Flag { name, .. } => return Err(t.unknown(&name)),
        Arg::Positional(action) => action,
    };
    match action.as_str() {
        "list" => parse_skills_list(t),
        "show" => parse_skills_show(t),
        "install" => parse_skills_install(t),
        _ => Err(UsageError::new(
            t.sub,
            format!("unknown skills subcommand `{action}` (expected `list`, `show`, or `install`)"),
        )),
    }
}

fn parse_skills_list(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut dir = None;
    let mut user = false;
    let mut json = false;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--dir" => dir = Some(PathBuf::from(t.value(&name, inline)?)),
                "--user" => {
                    t.switch(&name, inline.as_ref())?;
                    user = true;
                }
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Skills))),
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
    if dir.is_some() && user {
        return Err(UsageError::new(
            t.sub,
            "`--dir` and `--user` cannot be used together",
        ));
    }
    Ok(Command::Skills(SkillsArgs::List(SkillsListArgs {
        dir,
        user,
        json,
    })))
}

fn parse_skills_show(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut target = None;
    let mut json = false;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Skills))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => {
                if target.is_some() {
                    return Err(UsageError::new(
                        t.sub,
                        format!("unexpected argument `{value}`"),
                    ));
                }
                target = Some(value);
            }
        }
    }
    let target = target.ok_or_else(|| {
        UsageError::new(t.sub, "missing skill name (for example `morrow-language`)")
    })?;
    Ok(Command::Skills(SkillsArgs::Show(SkillsShowArgs {
        target,
        json,
    })))
}

fn parse_skills_install(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut names = Vec::new();
    let mut dir = None;
    let mut user = false;
    let mut check = false;
    let mut dry_run = false;
    let mut force = false;
    let mut json = false;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--dir" => dir = Some(PathBuf::from(t.value(&name, inline)?)),
                "--user" => {
                    t.switch(&name, inline.as_ref())?;
                    user = true;
                }
                "--check" => {
                    t.switch(&name, inline.as_ref())?;
                    check = true;
                }
                "--dry-run" => {
                    t.switch(&name, inline.as_ref())?;
                    dry_run = true;
                }
                "--force" => {
                    t.switch(&name, inline.as_ref())?;
                    force = true;
                }
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Skills))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => names.push(value),
        }
    }
    if dir.is_some() && user {
        return Err(UsageError::new(
            t.sub,
            "`--dir` and `--user` cannot be used together",
        ));
    }
    let mode = if check {
        SkillsInstallMode::Check
    } else if dry_run {
        SkillsInstallMode::DryRun { force }
    } else {
        SkillsInstallMode::Apply { force }
    };
    Ok(Command::Skills(SkillsArgs::Install(SkillsInstallArgs {
        names,
        dir,
        user,
        mode,
        json,
    })))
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

fn parse_seed(sub: Option<Sub>, value: &str) -> Result<SeedArg, UsageError> {
    if value == "random" {
        return Ok(SeedArg::Random);
    }
    let digits = value.replace('_', "");
    let parsed = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
        .map_or_else(
            || digits.parse::<u64>().ok(),
            |hex| u64::from_str_radix(hex, 16).ok(),
        );
    parsed.map(SeedArg::Fixed).ok_or_else(|| {
        UsageError::new(
            sub,
            format!("`--seed` expects an unsigned 64-bit integer (decimal or 0x hex) or `random`, got `{value}`"),
        )
    })
}

fn parse_dap(t: &mut Tokens) -> Result<Command, UsageError> {
    if let Some(arg) = t.next_arg() {
        return match arg {
            Arg::Flag { name, .. } if name == "-h" || name == "--help" => {
                Ok(Command::Help(Some(Sub::Dap)))
            }
            Arg::Flag { name, .. } => Err(t.unknown(&name)),
            Arg::Positional(value) => Err(UsageError::new(
                t.sub,
                format!("unexpected argument `{value}`"),
            )),
        };
    }
    Ok(Command::Dap)
}

fn parse_test(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    let mut limits = LimitArgs::default();
    let mut fuzz = false;
    let mut cases = None;
    let mut seed = None;
    let mut shrink_limit = None;
    let mut fuzz_out = None;
    let mut save_test = None;
    let mut filter = None;
    let mut require_tests = false;
    let mut replay = None;
    let mut gate = GateArgs::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--replay" => replay = Some(PathBuf::from(t.value(&name, inline)?)),
                "--allow-output-change"
                | "--max-fuel-regression-pct"
                | "--max-memory-regression-pct" => parse_gate_flag(t, &name, inline, &mut gate)?,
                "--fuzz" => {
                    t.switch(&name, inline.as_ref())?;
                    fuzz = true;
                }
                "--cases" => cases = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?),
                "--shrink-limit" => {
                    shrink_limit = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?);
                }
                "--seed" => seed = Some(parse_seed(t.sub, &t.value(&name, inline)?)?),
                "--fuzz-out" => fuzz_out = Some(PathBuf::from(t.value(&name, inline)?)),
                "--save-test" => save_test = Some(PathBuf::from(t.value(&name, inline)?)),
                "--filter" => filter = Some(t.value(&name, inline)?),
                "--require-tests" => {
                    t.switch(&name, inline.as_ref())?;
                    require_tests = true;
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
    if let Some(traces) = replay {
        if fuzz
            || cases.is_some()
            || seed.is_some()
            || shrink_limit.is_some()
            || fuzz_out.is_some()
            || save_test.is_some()
            || filter.is_some()
            || require_tests
        {
            return Err(UsageError::new(
                t.sub,
                "`--replay` cannot be combined with property-test options, `--filter`, or \
                 `--require-tests`",
            ));
        }
        return Ok(Command::TestReplay(TestReplayArgs {
            json,
            libs,
            input,
            traces,
            limits,
            gate,
        }));
    }
    if gate.is_set() {
        return Err(UsageError::new(
            t.sub,
            "`--allow-output-change` and `--max-*-regression-pct` apply only with `--replay`",
        ));
    }
    let input = t.require_input(input)?;
    Ok(Command::Test(TestArgs {
        json,
        libs,
        input,
        limits,
        fuzz,
        cases,
        seed,
        shrink_limit,
        fuzz_out,
        save_test,
        filter,
        require_tests,
    }))
}

fn parse_compare(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut export = None;
    let mut cases = None;
    let mut seed = None;
    let mut shrink_limit = None;
    let mut domain = None;
    let mut save_test = None;
    let mut libs = Vec::new();
    let mut old_libs = Vec::new();
    let mut new_libs = Vec::new();
    let mut limits = LimitArgs::default();
    let mut positionals = Vec::new();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--fn" => export = Some(t.value(&name, inline)?),
                "--cases" => cases = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?),
                "--seed" => seed = Some(parse_seed(t.sub, &t.value(&name, inline)?)?),
                "--shrink-limit" => {
                    shrink_limit = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?);
                }
                "--domain" => domain = Some(t.value(&name, inline)?),
                "--save-test" => save_test = Some(PathBuf::from(t.value(&name, inline)?)),
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--old-lib" => old_libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--new-lib" => new_libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Compare))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => positionals.push(value),
        }
    }
    let mut items = positionals.into_iter();
    let (Some(old), Some(new)) = (items.next(), items.next()) else {
        return Err(UsageError::new(
            t.sub,
            "`compare` needs two programs: <old.mr|old.mrb> <new.mr|new.mrb>",
        ));
    };
    if let Some(extra) = items.next() {
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}` (use `--fn <export>` to pick an export)"),
        ));
    }
    Ok(Command::Compare(CompareArgs {
        json,
        export,
        cases,
        seed,
        shrink_limit,
        domain,
        save_test,
        libs,
        old_libs,
        new_libs,
        limits,
        old: PathBuf::from(old),
        new: PathBuf::from(new),
    }))
}

fn parse_explore(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut export = None;
    let mut cases = None;
    let mut seed = None;
    let mut exhaustive = false;
    let mut symbolic = false;
    let mut max_states = None;
    let mut domain = None;
    let mut states: Option<StateArgs> = None;
    let mut libs = Vec::new();
    let mut limits = LimitArgs::default();
    let mut input = None;
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--exhaustive" => {
                    t.switch(&name, inline.as_ref())?;
                    exhaustive = true;
                }
                "--symbolic" => {
                    t.switch(&name, inline.as_ref())?;
                    symbolic = true;
                }
                "--fn" => export = Some(t.value(&name, inline)?),
                "--cases" => cases = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?),
                "--seed" => seed = Some(parse_seed(t.sub, &t.value(&name, inline)?)?),
                "--max-states" => {
                    max_states = Some(parse_number(t.sub, &name, &t.value(&name, inline)?)?);
                }
                "--domain" => domain = Some(t.value(&name, inline)?),
                "--init" => {
                    states.get_or_insert_default().init = Some(t.value(&name, inline)?);
                }
                "--step" => {
                    states.get_or_insert_default().step = Some(t.value(&name, inline)?);
                }
                "--rule" => {
                    states.get_or_insert_default().rule = Some(t.value(&name, inline)?);
                }
                "--actions" => {
                    states.get_or_insert_default().actions = Some(t.value(&name, inline)?);
                }
                "--save-test" => {
                    states.get_or_insert_default().save_test =
                        Some(PathBuf::from(t.value(&name, inline)?));
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Explore))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let input = t.require_input(input)?;
    if let Some(states) = &states {
        if export.is_some() || cases.is_some() || seed.is_some() || exhaustive || symbolic {
            return Err(UsageError::new(
                t.sub,
                "`--fn`, `--cases`, `--seed`, `--exhaustive`, and `--symbolic` explore branches \
                 and cannot be combined with a state search (`--init`, `--step`, `--rule`, \
                 `--actions`, `--save-test`)",
            ));
        }
        if states.actions.is_some() && domain.is_some() {
            return Err(UsageError::new(
                t.sub,
                "`--actions` and `--domain` both list the actions; pass only one",
            ));
        }
    }
    if exhaustive && domain.is_none() {
        return Err(UsageError::new(
            t.sub,
            "`--exhaustive` needs an explicit `--domain` to enumerate",
        ));
    }
    Ok(Command::Explore(ExploreArgs {
        json,
        export,
        cases,
        seed,
        exhaustive,
        symbolic,
        max_states,
        domain,
        states,
        libs,
        limits,
        input,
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

/// Flags of `morrow reach`, including the `--diff` ones.
#[derive(Default)]
struct ReachFlags {
    json: bool,
    diff: bool,
    libs: Vec<Lib>,
    old_libs: Vec<Lib>,
    new_libs: Vec<Lib>,
    export: Option<String>,
    fail_on: Option<FailOn>,
    /// Diff-only flags seen, to reject them without `--diff`.
    diff_only: Vec<String>,
}

impl ReachFlags {
    fn flag(
        &mut self,
        t: &mut Tokens,
        name: String,
        inline: Option<String>,
    ) -> Result<(), UsageError> {
        match name.as_str() {
            "--json" | "--diff" => {
                t.switch(&name, inline.as_ref())?;
                if name == "--json" {
                    self.json = true;
                } else {
                    self.diff = true;
                }
                return Ok(());
            }
            "--lib" => {
                self.libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?);
                return Ok(());
            }
            "--exit-code" => {
                t.switch(&name, inline.as_ref())?;
                self.fail_on = Some(FailOn::Any);
            }
            "--old-lib" => self
                .old_libs
                .push(parse_lib(t.sub, &t.value(&name, inline)?)?),
            "--new-lib" => self
                .new_libs
                .push(parse_lib(t.sub, &t.value(&name, inline)?)?),
            "--export" => self.export = Some(t.value(&name, inline)?),
            "--fail-on" => {
                let value = t.value(&name, inline)?;
                let parsed = match value.as_str() {
                    "added" => FailOn::Added,
                    "any" => FailOn::Any,
                    _ => {
                        return Err(UsageError::new(
                            t.sub,
                            format!("unsupported `--fail-on {value}` (supported: added, any)"),
                        ));
                    }
                };
                // `--exit-code` is `--fail-on any`; the stricter gate wins.
                if self.fail_on != Some(FailOn::Any) {
                    self.fail_on = Some(parsed);
                }
            }
            _ => return Err(t.unknown(&name)),
        }
        self.diff_only.push(name);
        Ok(())
    }
}

fn parse_reach(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut flags = ReachFlags::default();
    let mut positionals = Vec::new();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, .. } if name == "-h" || name == "--help" => {
                return Ok(Command::Help(Some(Sub::Reach)));
            }
            Arg::Flag { name, inline } => flags.flag(t, name, inline)?,
            Arg::Positional(value) => positionals.push(value),
        }
    }
    let mut items = positionals.into_iter();
    let input = t.require_input(items.next().map(PathBuf::from))?;
    let (export, diff) = if flags.diff {
        let new = items
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| UsageError::new(t.sub, "`--diff` needs an OLD and a NEW program"))?;
        let diff = ReachDiffArgs {
            new,
            old_libs: flags.old_libs,
            new_libs: flags.new_libs,
            fail_on: flags.fail_on,
        };
        (flags.export, Some(diff))
    } else {
        if let Some(flag) = flags.diff_only.first() {
            return Err(UsageError::new(
                t.sub,
                format!("`{flag}` applies only with `--diff`"),
            ));
        }
        (items.next(), None)
    };
    if let Some(extra) = items.next() {
        let hint = if diff.is_some() {
            " (use `--export <name>` to pick an export)"
        } else {
            ""
        };
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}`{hint}"),
        ));
    }
    Ok(Command::Reach(ReachArgs {
        json: flags.json,
        libs: flags.libs,
        input,
        export,
        diff,
    }))
}

fn parse_impact_fail_on(sub: Option<Sub>, value: &str) -> Result<ImpactFailOn, UsageError> {
    match value {
        "behavior" => Ok(ImpactFailOn::Behavior),
        "permissions" => Ok(ImpactFailOn::Permissions),
        "any" => Ok(ImpactFailOn::Any),
        "none" => Ok(ImpactFailOn::None),
        other => Err(UsageError::new(
            sub,
            format!("`--fail-on` must be behavior, permissions, any, or none, not `{other}`"),
        )),
    }
}

fn parse_impact(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut libs = Vec::new();
    let mut input = None;
    let mut against = None;
    let mut baseline = None;
    let mut inspect = None;
    let mut save_test = None;
    let mut out = None;
    let mut fail_on = None;
    let mut limits = LimitArgs::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--against" => against = Some(PathBuf::from(t.value(&name, inline)?)),
                "--baseline" => baseline = Some(PathBuf::from(t.value(&name, inline)?)),
                "--inspect" => inspect = Some(t.value(&name, inline)?),
                "--save-test" => save_test = Some(t.value(&name, inline)?),
                "--out" => out = Some(PathBuf::from(t.value(&name, inline)?)),
                "--fail-on" => {
                    let value = t.value(&name, inline)?;
                    fail_on = Some(parse_impact_fail_on(t.sub, &value)?);
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Impact))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => t.set_input(&mut input, value)?,
        }
    }
    let against = against
        .ok_or_else(|| UsageError::new(t.sub, "`--against <trace.json|dir>` is required"))?;
    if out.is_some() && save_test.is_none() {
        return Err(UsageError::new(
            t.sub,
            "`--out` applies only with `--save-test`",
        ));
    }
    let action = match (inspect, save_test) {
        (Some(_), Some(_)) => {
            return Err(UsageError::new(
                t.sub,
                "`--inspect` and `--save-test` cannot be combined",
            ));
        }
        (Some(group), None) => ImpactAction::Inspect(group),
        (None, Some(group)) => ImpactAction::SaveTest { group, out },
        (None, None) => ImpactAction::Report,
    };
    if fail_on.is_some() && action != ImpactAction::Report {
        return Err(UsageError::new(
            t.sub,
            "`--fail-on` does not apply with `--inspect` or `--save-test`",
        ));
    }
    let fail_on = fail_on.unwrap_or_default();
    if fail_on == ImpactFailOn::Permissions && baseline.is_none() {
        return Err(UsageError::new(
            t.sub,
            "`--fail-on permissions` needs `--baseline`; without it permissions are unknown",
        ));
    }
    Ok(Command::Impact(ImpactArgs {
        json,
        libs,
        input,
        against,
        baseline,
        action,
        fail_on,
        limits,
    }))
}

fn parse_replay(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut tests = false;
    let mut debug = false;
    let mut diff = false;
    let mut gate = GateArgs::default();
    let mut source = None;
    let mut libs = Vec::new();
    let mut positionals = Vec::new();
    let mut fork = ForkFlags::default();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--fork" | "--reply" | "--reply-error" | "--provide" | "--provide-error"
                | "--out" | "--save-test" | "--compare" => fork.flag(t, &name, inline)?,
                "--diff" => {
                    t.switch(&name, inline.as_ref())?;
                    diff = true;
                }
                "--allow-output-change"
                | "--max-fuel-regression-pct"
                | "--max-memory-regression-pct" => parse_gate_flag(t, &name, inline, &mut gate)?,
                "--tests" => {
                    t.switch(&name, inline.as_ref())?;
                    tests = true;
                }
                "--debug" => {
                    t.switch(&name, inline.as_ref())?;
                    debug = true;
                }
                "--source" => source = Some(PathBuf::from(t.value(&name, inline)?)),
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Replay))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => positionals.push(value),
        }
    }
    let fork = fork.finish(t.sub)?;
    if fork.is_some() && (diff || debug || source.is_some()) {
        return Err(UsageError::new(
            t.sub,
            "`--fork` cannot be combined with `--diff`, `--debug`, or `--source` \
             (use `fork` inside `--debug` instead)",
        ));
    }
    if diff {
        if tests || debug || source.is_some() {
            return Err(UsageError::new(
                t.sub,
                "`--diff` cannot be combined with `--tests`, `--debug`, or `--source`",
            ));
        }
        return replay_diff_command(t, json, libs, positionals, gate);
    }
    if gate.is_set() {
        return Err(UsageError::new(
            t.sub,
            "`--allow-output-change` and `--max-*-regression-pct` apply only with `--diff`",
        ));
    }
    if json && debug {
        return Err(UsageError::new(
            t.sub,
            "`--debug` is interactive and cannot be combined with `--json`",
        ));
    }
    if source.is_some() && !debug {
        return Err(UsageError::new(
            t.sub,
            "`--source` applies only with `--debug`",
        ));
    }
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
        tests,
        debug,
        source,
        libs,
        input,
        transcript,
        fork,
    }))
}

/// The `morrow replay --fork` flags as given, validated by [`ForkFlags::finish`].
#[derive(Default)]
struct ForkFlags {
    call_index: Option<usize>,
    reply: Option<ReplyArg>,
    provide: Vec<ReplyArg>,
    out: Option<PathBuf>,
    save_test: Option<PathBuf>,
    compare: bool,
    /// Every fork-only flag seen, for the "needs `--fork`" error.
    seen: Vec<String>,
}

impl ForkFlags {
    fn flag(
        &mut self,
        t: &mut Tokens,
        name: &str,
        inline: Option<String>,
    ) -> Result<(), UsageError> {
        self.seen.push(name.to_owned());
        match name {
            "--fork" => {
                let value = t.value(name, inline)?;
                let index = value.parse::<usize>().map_err(|_| {
                    UsageError::new(
                        t.sub,
                        format!("`--fork` expects a host call index, got `{value}`"),
                    )
                })?;
                if self.call_index.replace(index).is_some() {
                    return Err(UsageError::new(t.sub, "`--fork` given more than once"));
                }
            }
            "--reply" | "--reply-error" => {
                let value = t.value(name, inline)?;
                let reply = if name == "--reply" {
                    ReplyArg::Value(value)
                } else {
                    ReplyArg::Error(value)
                };
                if self.reply.replace(reply).is_some() {
                    return Err(UsageError::new(
                        t.sub,
                        "give one `--reply` or `--reply-error`",
                    ));
                }
            }
            "--provide" => self.provide.push(ReplyArg::Value(t.value(name, inline)?)),
            "--provide-error" => self.provide.push(ReplyArg::Error(t.value(name, inline)?)),
            "--out" => self.out = Some(PathBuf::from(t.value(name, inline)?)),
            "--save-test" => self.save_test = Some(PathBuf::from(t.value(name, inline)?)),
            _ => {
                t.switch(name, inline.as_ref())?;
                self.compare = true;
            }
        }
        Ok(())
    }

    fn finish(self, sub: Option<Sub>) -> Result<Option<ReplayForkArgs>, UsageError> {
        let Some(call_index) = self.call_index else {
            return self.seen.first().map_or(Ok(None), |flag| {
                Err(UsageError::new(
                    sub,
                    format!("`{flag}` applies only with `--fork <call>`"),
                ))
            });
        };
        let reply = self.reply.ok_or_else(|| {
            UsageError::new(
                sub,
                "`--fork` needs `--reply <json>` or `--reply-error <msg>`",
            )
        })?;
        Ok(Some(ReplayForkArgs {
            call_index,
            reply,
            provide: self.provide,
            out: self.out,
            save_test: self.save_test,
            compare: self.compare,
        }))
    }
}

/// Default number of rows per `morrow profile` table.
pub const DEFAULT_PROFILE_TOP: usize = 20;

#[allow(clippy::too_many_lines)] // one flat flag table plus mode validation
fn parse_profile(t: &mut Tokens) -> Result<Command, UsageError> {
    let mut json = false;
    let mut diff = false;
    let mut lines = false;
    let mut libs = Vec::new();
    let mut export = None;
    let mut args = Vec::new();
    let mut replay = None;
    let mut limits = LimitArgs::default();
    let mut html = None;
    let mut top = None;
    let mut gate = GateArgs::default();
    let mut positionals = Vec::new();
    while let Some(arg) = t.next_arg() {
        match arg {
            Arg::Flag { name, inline } => match name.as_str() {
                "--json" => {
                    t.switch(&name, inline.as_ref())?;
                    json = true;
                }
                "--diff" => {
                    t.switch(&name, inline.as_ref())?;
                    diff = true;
                }
                "--lines" => {
                    t.switch(&name, inline.as_ref())?;
                    lines = true;
                }
                "--export" | "--fn" => export = Some(t.value(&name, inline)?),
                // Argument values may start with `-` (`--arg -3`).
                "--arg" => args.push(t.eval_value(&name, inline)?),
                "--replay" => replay = Some(PathBuf::from(t.value(&name, inline)?)),
                "--html" => html = Some(PathBuf::from(t.value(&name, inline)?)),
                "--top" => {
                    let n: usize = parse_number(t.sub, &name, &t.value(&name, inline)?)?;
                    if n == 0 {
                        return Err(UsageError::new(t.sub, "`--top` must be at least 1"));
                    }
                    top = Some(n);
                }
                "--max-fuel-regression-pct" | "--max-memory-regression-pct" => {
                    parse_gate_flag(t, &name, inline, &mut gate)?;
                }
                "--lib" => libs.push(parse_lib(t.sub, &t.value(&name, inline)?)?),
                "--fuel" | "--memory" | "--depth" => {
                    let value = t.value(&name, inline)?;
                    set_limit(t.sub, &mut limits, &name, &value)?;
                }
                "-h" | "--help" => return Ok(Command::Help(Some(Sub::Profile))),
                _ => return Err(t.unknown(&name)),
            },
            Arg::Positional(value) => positionals.push(value),
        }
    }
    let top = top.unwrap_or(DEFAULT_PROFILE_TOP);
    if diff {
        let run_only = !libs.is_empty()
            || export.is_some()
            || !args.is_empty()
            || replay.is_some()
            || html.is_some()
            || lines
            || limits != LimitArgs::default();
        if run_only {
            return Err(UsageError::new(
                t.sub,
                "`--diff` compares two profile JSON files and takes only `--json`, `--top`, \
                 and `--max-*-regression-pct`",
            ));
        }
        let mut items = positionals.into_iter();
        let (Some(base), Some(head)) = (items.next(), items.next()) else {
            return Err(UsageError::new(
                t.sub,
                "`--diff` needs two profiles: <base.json> <head.json>",
            ));
        };
        if let Some(extra) = items.next() {
            return Err(UsageError::new(
                t.sub,
                format!("unexpected argument `{extra}`"),
            ));
        }
        return Ok(Command::ProfileDiff(ProfileDiffArgs {
            json,
            base: PathBuf::from(base),
            head: PathBuf::from(head),
            max_fuel_regression: gate.max_fuel_regression,
            max_memory_regression: gate.max_memory_regression,
            top,
        }));
    }
    if gate.is_set() {
        return Err(UsageError::new(
            t.sub,
            "`--max-*-regression-pct` applies only with `--diff`",
        ));
    }
    if replay.is_some() && (export.is_some() || !args.is_empty()) {
        return Err(UsageError::new(
            t.sub,
            "`--replay` profiles the recorded call; it cannot be combined with `--export` or `--arg`",
        ));
    }
    if replay.is_some() && limits != LimitArgs::default() {
        return Err(UsageError::new(
            t.sub,
            "`--replay` uses the recorded limits; `--fuel`, `--memory`, and `--depth` apply to direct runs",
        ));
    }
    let mut items = positionals.into_iter();
    let input = t.require_input(items.next().map(PathBuf::from))?;
    if let Some(extra) = items.next() {
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}`; pass export arguments with `--arg <value>`"),
        ));
    }
    Ok(Command::Profile(ProfileArgs {
        json,
        libs,
        input,
        export: export.unwrap_or_else(|| String::from("main")),
        args,
        replay,
        limits,
        html,
        lines,
        top,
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

/// The `morrow replay --diff <old> <new>` command from its parsed flags and positionals.
fn replay_diff_command(
    t: &Tokens,
    json: bool,
    libs: Vec<Lib>,
    positionals: Vec<String>,
    gate: GateArgs,
) -> Result<Command, UsageError> {
    let mut items = positionals.into_iter();
    let (Some(old), Some(new)) = (items.next(), items.next()) else {
        return Err(UsageError::new(
            t.sub,
            "`--diff` needs two files: <old.json|file.mr> <new.json>",
        ));
    };
    if let Some(extra) = items.next() {
        return Err(UsageError::new(
            t.sub,
            format!("unexpected argument `{extra}`"),
        ));
    }
    Ok(Command::ReplayDiff(ReplayDiffArgs {
        json,
        libs,
        old: PathBuf::from(old),
        new: PathBuf::from(new),
        gate,
    }))
}

/// Parse one regression gate flag of `morrow test --replay` or `morrow replay --diff`.
fn parse_gate_flag(
    t: &mut Tokens,
    name: &str,
    inline: Option<String>,
    gate: &mut GateArgs,
) -> Result<(), UsageError> {
    if name == "--allow-output-change" {
        t.switch(name, inline.as_ref())?;
        gate.allow_output_change = true;
        return Ok(());
    }
    let value = t.value(name, inline)?;
    let pct = Percent::parse(&value).ok_or_else(|| {
        UsageError::new(
            t.sub,
            format!(
                "`{name}` expects a non-negative percentage with at most two decimals, got `{value}`"
            ),
        )
    })?;
    if name == "--max-fuel-regression-pct" {
        gate.max_fuel_regression = Some(pct);
    } else {
        gate.max_memory_regression = Some(pct);
    }
    Ok(())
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
        assert_eq!(run.source, RunSource::File(PathBuf::from("a.mr")));
    }

    fn run_args(items: &[&str]) -> RunArgs {
        match parse(argv(items)).unwrap() {
            Command::Run(run) => run,
            other => panic!("expected run, got {other:?}"),
        }
    }

    #[test]
    fn parses_permissions_plan_and_script_args() {
        let run = run_args(&[
            "run",
            "--allow-read=./data",
            "--allow-read=/tmp",
            "--allow-write",
            "--allow-env=HOME",
            "--allow-exec=git",
            "--allow-stdin",
            "--plan",
            "tool.mr",
            "--json",
            "x",
        ]);
        assert!(run.plan && !run.json);
        assert_eq!(
            run.permissions.read,
            Grant::Scoped(vec![String::from("./data"), String::from("/tmp")])
        );
        assert_eq!(run.permissions.write, Grant::All);
        assert_eq!(
            run.permissions.env,
            Grant::Scoped(vec![String::from("HOME")])
        );
        assert_eq!(
            run.permissions.exec,
            Grant::Scoped(vec![String::from("git")])
        );
        assert!(run.permissions.stdin && !run.permissions.clock);
        assert_eq!(run.script_args, vec!["--json", "x"]);

        let run = run_args(&["run", "--allow-read=a", "--allow-read", "t.mr", "--", "-v"]);
        assert_eq!(run.permissions.read, Grant::All);
        assert_eq!(run.script_args, vec!["-v"]);

        let run = run_args(&["run", "-A", "t.mr"]);
        assert_eq!(run.permissions, Permissions::all());

        assert!(parse(argv(&["run", "--allow-read=", "t.mr"])).is_err());
        assert!(parse(argv(&["run", "--allow-clock=yes", "t.mr"])).is_err());
    }

    #[test]
    fn parses_eval_and_shorthand() {
        let run = run_args(&["run", "-e", "-1 + 2", "--fuel", "9", "a", "b"]);
        assert_eq!(run.source, RunSource::Eval(String::from("-1 + 2")));
        assert_eq!(run.limits.fuel, Some(9));
        assert_eq!(run.script_args, vec!["a", "b"]);
        let run = run_args(&["run", "--eval=1"]);
        assert_eq!(run.source, RunSource::Eval(String::from("1")));
        assert!(parse(argv(&["run", "-e"])).is_err());
        assert!(parse(argv(&["run", "-e", "1", "-e", "2"])).is_err());
        assert!(parse(argv(&["run"])).is_err());

        let run = run_args(&["tool.mr", "--fuel", "1"]);
        assert_eq!(run.source, RunSource::File(PathBuf::from("tool.mr")));
        assert_eq!(run.script_args, vec!["--fuel", "1"]);
        let run = run_args(&["./bin/tool", "x"]);
        assert_eq!(run.source, RunSource::File(PathBuf::from("./bin/tool")));
        let run = run_args(&["--allow-env", "tool.mr"]);
        assert_eq!(run.permissions.env, Grant::All);
        assert!(parse(argv(&["frobnicate"])).is_err());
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
        assert!(!test.fuzz);
        assert_eq!(test.seed, None);

        let cmd = parse(argv(&[
            "test",
            "--fuzz",
            "--cases",
            "1_000",
            "--seed",
            "0x2A",
            "--shrink-limit=50",
            "--fuzz-out",
            "out",
            "a.mr",
        ]))
        .unwrap();
        let Command::Test(test) = cmd else {
            panic!("expected test, got {cmd:?}");
        };
        assert!(test.fuzz);
        assert_eq!(test.cases, Some(1000));
        assert_eq!(test.seed, Some(SeedArg::Fixed(42)));
        assert_eq!(test.shrink_limit, Some(50));
        assert_eq!(test.fuzz_out, Some(PathBuf::from("out")));
        let cmd = parse(argv(&["test", "--seed", "random", "a.mr"])).unwrap();
        let Command::Test(test) = cmd else {
            panic!("expected test, got {cmd:?}");
        };
        assert_eq!(test.seed, Some(SeedArg::Random));
        assert!(parse(argv(&["test", "--seed", "-1", "a.mr"])).is_err());
        assert!(parse(argv(&["test", "--seed", "soon", "a.mr"])).is_err());

        let cmd = parse(argv(&["reach", "a.mr", "complete"])).unwrap();
        let Command::Reach(reach) = cmd else {
            panic!("expected reach, got {cmd:?}");
        };
        assert_eq!(reach.export.as_deref(), Some("complete"));
        assert!(parse(argv(&["reach", "a.mr", "x", "y"])).is_err());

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
    #[allow(clippy::too_many_lines)] // one table of replay flag combinations
    fn parses_reach_diff_and_replay_debug() {
        assert!(parse(argv(&["reach", "--exit-code", "a.mr"])).is_err());
        assert!(parse(argv(&["reach", "--diff", "a.mr"])).is_err());
        assert!(parse(argv(&["reach", "--diff", "--fail-on", "x", "a", "b"])).is_err());
        let cmd = parse(argv(&[
            "reach",
            "--diff",
            "--export",
            "main",
            "--fail-on=added",
            "--old-lib",
            "h=old.mr",
            "--new-lib",
            "h=new.mr",
            "reach.json",
            "b.mr",
        ]))
        .unwrap();
        let Command::Reach(reach) = cmd else {
            panic!("expected reach, got {cmd:?}");
        };
        assert_eq!(reach.export.as_deref(), Some("main"));
        let diff = reach.diff.unwrap();
        assert_eq!(diff.fail_on, Some(FailOn::Added));
        assert_eq!(diff.new, PathBuf::from("b.mr"));
        assert_eq!(diff.old_libs.len(), 1);
        assert_eq!(diff.new_libs.len(), 1);
        let cmd = parse(argv(&[
            "reach",
            "--diff",
            "--exit-code",
            "--fail-on",
            "added",
            "a",
            "b",
        ]))
        .unwrap();
        let Command::Reach(reach) = cmd else {
            panic!("expected reach, got {cmd:?}");
        };
        assert_eq!(reach.diff.unwrap().fail_on, Some(FailOn::Any));

        let cmd = parse(argv(&["replay", "--json", "a.mr", "t.json"])).unwrap();
        let Command::Replay(replay) = cmd else {
            panic!("expected replay, got {cmd:?}");
        };
        assert_eq!(replay.transcript, PathBuf::from("t.json"));
        assert!(!replay.tests);
        let cmd = parse(argv(&["replay", "--tests", "a.mr", "t.json"])).unwrap();
        let Command::Replay(replay) = cmd else {
            panic!("expected replay, got {cmd:?}");
        };
        assert!(replay.tests);
        assert!(parse(argv(&["replay", "a.mr"])).is_err());
        let Command::Replay(debug) = parse(argv(&[
            "replay", "--debug", "a.mrb", "t.json", "--source", "a.mr",
        ]))
        .unwrap() else {
            panic!("expected replay");
        };
        assert!(debug.debug && !debug.json);
        assert_eq!(debug.source, Some(PathBuf::from("a.mr")));
        assert!(parse(argv(&["replay", "--debug", "--json", "a.mr", "t.json"])).is_err());
        assert!(parse(argv(&["replay", "--source", "a.mr", "a.mrb", "t.json"])).is_err());
        assert!(replay.fork.is_none());

        let Command::Replay(forked) = parse(argv(&[
            "replay",
            "--fork",
            "2",
            "--reply",
            "{\"unit\":null}",
            "--provide",
            "@a.json",
            "--provide-error=boom",
            "--out",
            "f.json",
            "--save-test",
            "f.mr",
            "--compare",
            "--json",
            "a.mr",
            "t.json",
        ]))
        .unwrap() else {
            panic!("expected replay");
        };
        let fork = forked.fork.unwrap();
        assert_eq!(fork.call_index, 2);
        assert_eq!(fork.reply, ReplyArg::Value(String::from("{\"unit\":null}")));
        assert_eq!(
            fork.provide,
            vec![
                ReplyArg::Value(String::from("@a.json")),
                ReplyArg::Error(String::from("boom"))
            ]
        );
        assert_eq!(fork.out, Some(PathBuf::from("f.json")));
        assert_eq!(fork.save_test, Some(PathBuf::from("f.mr")));
        assert!(fork.compare && forked.json);
        let Command::Replay(failing) = parse(argv(&[
            "replay",
            "--fork=0",
            "--reply-error",
            "down",
            "a.mr",
            "t.json",
        ]))
        .unwrap() else {
            panic!("expected replay");
        };
        assert_eq!(
            failing.fork.unwrap().reply,
            ReplyArg::Error(String::from("down"))
        );
        for bad in [
            &["replay", "--fork", "x", "--reply", "{}", "a.mr", "t.json"][..],
            &["replay", "--fork", "0", "a.mr", "t.json"],
            &["replay", "--reply", "{}", "a.mr", "t.json"],
            &["replay", "--compare", "a.mr", "t.json"],
            &[
                "replay",
                "--fork",
                "0",
                "--reply",
                "{}",
                "--reply-error",
                "e",
                "a.mr",
                "t.json",
            ],
            &[
                "replay", "--fork", "0", "--reply", "{}", "--debug", "a.mr", "t.json",
            ],
            &[
                "replay", "--fork", "0", "--reply", "{}", "--diff", "a.json", "b.json",
            ],
        ] {
            assert!(parse(argv(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(parse(argv(&["dap"])).unwrap(), Command::Dap);
        assert!(parse(argv(&["dap", "x"])).is_err());
    }

    #[test]
    fn parses_profile_and_profile_diff() {
        let cmd = parse(argv(&[
            "profile", "fib.mr", "--export", "fib", "--arg", "20", "--arg", "-3", "--lines",
            "--top", "5", "--html", "out.html", "--json", "--fuel", "1_000",
        ]))
        .unwrap();
        let Command::Profile(p) = cmd else {
            panic!("expected profile, got {cmd:?}");
        };
        assert_eq!(p.input, PathBuf::from("fib.mr"));
        assert_eq!(p.export, "fib");
        assert_eq!(p.args, ["20", "-3"]);
        assert!(p.lines && p.json);
        assert_eq!(p.top, 5);
        assert_eq!(p.html, Some(PathBuf::from("out.html")));
        assert_eq!(p.limits.fuel, Some(1000));
        assert_eq!(p.replay, None);

        let Command::Profile(p) =
            parse(argv(&["profile", "--replay", "t.json", "app.mrb"])).unwrap()
        else {
            panic!("expected profile --replay");
        };
        assert_eq!(p.export, "main");
        assert_eq!(p.top, DEFAULT_PROFILE_TOP);
        assert_eq!(p.replay, Some(PathBuf::from("t.json")));

        let cmd = parse(argv(&[
            "profile",
            "--diff",
            "base.json",
            "head.json",
            "--max-fuel-regression-pct",
            "2.5",
            "--max-memory-regression-pct=10",
        ]))
        .unwrap();
        let Command::ProfileDiff(d) = cmd else {
            panic!("expected profile --diff, got {cmd:?}");
        };
        assert_eq!(d.base, PathBuf::from("base.json"));
        assert_eq!(d.head, PathBuf::from("head.json"));
        assert_eq!(d.max_fuel_regression, Some(Percent::from_hundredths(250)));
        assert_eq!(
            d.max_memory_regression,
            Some(Percent::from_hundredths(1000))
        );
        assert!(!d.json);

        for bad in [
            &["profile"][..],
            &["profile", "--diff", "a.json"],
            &["profile", "--diff", "a", "b", "c"],
            &["profile", "--diff", "--arg", "1", "a", "b"],
            &["profile", "x.mr", "--max-fuel-regression-pct", "1"],
            &["profile", "x.mr", "--replay", "t.json", "--fn", "f"],
            &["profile", "x.mr", "--replay", "t.json", "--fuel", "9"],
            &["profile", "x.mr", "--top", "0"],
            &["profile", "x.mr", "y.mr"],
        ] {
            let err = parse(argv(bad)).unwrap_err();
            assert_eq!(err.sub, Some(Sub::Profile), "{bad:?}");
        }
        assert_eq!(
            parse(argv(&["profile", "--help"])).unwrap(),
            Command::Help(Some(Sub::Profile))
        );
    }

    #[test]
    fn parses_regression_replay_and_diff() {
        let cmd = parse(argv(&[
            "test",
            "--replay",
            "traces",
            "--json",
            "--allow-output-change",
            "--max-fuel-regression-pct",
            "2.5",
            "--max-memory-regression-pct=10",
            "--fuel",
            "500",
        ]))
        .unwrap();
        let Command::TestReplay(replay) = cmd else {
            panic!("expected test --replay, got {cmd:?}");
        };
        assert!(replay.json && replay.gate.allow_output_change);
        assert_eq!(replay.input, None);
        assert_eq!(replay.traces, PathBuf::from("traces"));
        assert_eq!(replay.limits.fuel, Some(500));
        assert_eq!(
            replay.gate.max_fuel_regression,
            Some(Percent::from_hundredths(250))
        );
        assert_eq!(
            replay.gate.max_memory_regression,
            Some(Percent::from_hundredths(1000))
        );
        let Command::TestReplay(replay) =
            parse(argv(&["test", "--replay", "t.json", "a.mr"])).unwrap()
        else {
            panic!("expected test --replay");
        };
        assert_eq!(replay.input, Some(PathBuf::from("a.mr")));
        assert!(parse(argv(&["test", "--replay", "t", "--seed", "1", "a.mr"])).is_err());
        assert!(parse(argv(&["test", "--max-fuel-regression-pct", "1", "a.mr"])).is_err());

        let Command::ReplayDiff(diff) =
            parse(argv(&["replay", "--diff", "--json", "a.json", "b.json"])).unwrap()
        else {
            panic!("expected replay --diff");
        };
        assert!(diff.json);
        assert_eq!(
            (diff.old, diff.new),
            (PathBuf::from("a.json"), PathBuf::from("b.json"))
        );
        assert!(parse(argv(&["replay", "--diff", "a.json"])).is_err());
        assert!(parse(argv(&["replay", "--diff", "a", "b", "c"])).is_err());
        assert!(parse(argv(&["replay", "--diff", "--tests", "a", "b"])).is_err());
        assert!(
            parse(argv(&[
                "replay",
                "--max-fuel-regression-pct",
                "1",
                "a",
                "b"
            ]))
            .is_err()
        );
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

        assert_eq!(args.mode, BindgenMode::Both);
        assert!(!args.serde);

        let cmd = parse(argv(&[
            "bindgen",
            "--interface",
            "a.mr",
            "--mode",
            "stepped",
            "--serde",
        ]))
        .unwrap();
        let Command::Bindgen(args) = cmd else {
            panic!("expected bindgen, got {cmd:?}");
        };
        assert_eq!(args.mode, BindgenMode::Stepped);
        assert!(args.serde);
        assert!(!args.mode.blocking() && args.mode.stepped());
        assert!(BindgenMode::Blocking.blocking() && !BindgenMode::Blocking.stepped());
        assert!(parse(argv(&["bindgen", "--interface", "a.mr", "--mode", "async"])).is_err());
        assert!(parse(argv(&["bindgen", "--interface", "a.mr", "--serde=yes"])).is_err());

        assert!(parse(argv(&["bindgen"])).is_err());
        assert!(parse(argv(&["bindgen", "--lang", "cobol", "--interface", "a.mr"])).is_err());
        assert!(parse(argv(&["bindgen", "--interface", "zdeck-v2.mr"])).is_err());
        assert!(parse(argv(&["bindgen", "--interface", "a.mr", "b.mr"])).is_err());
        assert_eq!(
            parse(argv(&["bindgen", "--help"])).unwrap(),
            Command::Help(Some(Sub::Bindgen))
        );
    }

    #[test]
    fn parses_bindgen_languages_and_options() {
        for (lang, expected) in [
            ("rs", BindgenLang::Rust),
            ("go", BindgenLang::Go),
            ("typescript", BindgenLang::TypeScript),
            ("py", BindgenLang::Python),
            ("swift", BindgenLang::Swift),
            ("cs", BindgenLang::CSharp),
            ("zig", BindgenLang::Zig),
        ] {
            let Command::Bindgen(args) =
                parse(argv(&["bindgen", "--lang", lang, "--interface", "a.mr"])).unwrap()
            else {
                panic!("expected bindgen for --lang {lang}");
            };
            assert_eq!(args.lang, expected);
        }
        let Command::Bindgen(args) = parse(argv(&[
            "bindgen",
            "--lang",
            "go",
            "--package",
            "plugins",
            "--interface",
            "a.mr",
            "--check",
            "a.go",
        ]))
        .unwrap() else {
            panic!("expected bindgen");
        };
        assert_eq!(args.package.as_deref(), Some("plugins"));
        assert_eq!(args.check, Some(PathBuf::from("a.go")));
        let Command::Bindgen(args) = parse(argv(&[
            "bindgen",
            "--lang",
            "csharp",
            "--namespace",
            "Acme.Plugins",
            "--interface",
            "a.mr",
        ]))
        .unwrap() else {
            panic!("expected bindgen");
        };
        assert_eq!(args.namespace.as_deref(), Some("Acme.Plugins"));
        assert!(
            parse(argv(&[
                "bindgen",
                "--lang",
                "go",
                "--package",
                "a.b",
                "--interface",
                "a.mr"
            ]))
            .is_err()
        );
        assert!(
            parse(argv(&[
                "bindgen",
                "--lang",
                "go",
                "--namespace",
                "A",
                "--interface",
                "a.mr"
            ]))
            .is_err()
        );
        assert!(
            parse(argv(&[
                "bindgen",
                "--interface",
                "a.mr",
                "--check",
                "a",
                "--out",
                "b"
            ]))
            .is_err()
        );
    }

    #[test]
    fn parses_config() {
        let cmd = parse(argv(&[
            "config",
            "eval",
            "app.mr",
            "--fn",
            "prod",
            "--format",
            "yaml",
            "--stamp",
            "--arg",
            "env=\"prod\"",
            "--arg=n=3",
            "-o",
            "out.yaml",
            "--fuel",
            "500",
        ]))
        .unwrap();
        let Command::Config(ConfigArgs::Eval(args)) = cmd else {
            panic!("expected config eval, got {cmd:?}");
        };
        assert_eq!(args.export, "prod");
        assert_eq!(args.format, ConfigFormat::Yaml);
        assert!(args.stamp);
        assert_eq!(args.args.len(), 2);
        assert_eq!(args.args[0].json, "\"prod\"");
        assert_eq!(args.args[1].name, "n");
        assert_eq!(args.output, Some(PathBuf::from("out.yaml")));
        assert_eq!(args.limits.fuel, Some(500));

        let cmd = parse(argv(&["config", "eval", "--pretty", "app.mr"])).unwrap();
        let Command::Config(ConfigArgs::Eval(args)) = cmd else {
            panic!("expected config eval, got {cmd:?}");
        };
        assert_eq!(args.format, ConfigFormat::JsonPretty);
        assert_eq!(args.export, "main");

        let cmd = parse(argv(&["config", "diff", "--json", "a.mr", "b.mr"])).unwrap();
        assert!(cmd.wants_json());
        let Command::Config(ConfigArgs::Diff(args)) = cmd else {
            panic!("expected config diff, got {cmd:?}");
        };
        assert_eq!(args.old, PathBuf::from("a.mr"));
        assert_eq!(args.new, PathBuf::from("b.mr"));

        let cmd = parse(argv(&["config", "schema", "--of", "input", "a.mr"])).unwrap();
        let Command::Config(ConfigArgs::Schema(args)) = cmd else {
            panic!("expected config schema, got {cmd:?}");
        };
        assert_eq!(args.of, SchemaOf::Input);

        for bad in [
            &["config"][..],
            &["config", "run", "a.mr"],
            &["config", "eval"],
            &["config", "eval", "a.mr", "b.mr"],
            &["config", "eval", "--stamp", "a.mr"],
            &["config", "eval", "--format", "toml", "--pretty", "a.mr"],
            &["config", "eval", "--format", "xml", "a.mr"],
            &["config", "eval", "--check", "x", "-o", "y", "a.mr"],
            &["config", "eval", "--arg", "1x=2", "a.mr"],
            &["config", "eval", "--arg", "novalue", "a.mr"],
            &["config", "eval", "--json", "a.mr"],
            &["config", "diff", "a.mr"],
            &["config", "diff", "--format", "yaml", "a.mr", "b.mr"],
            &["config", "schema", "--of", "both", "a.mr"],
            &[
                "config", "schema", "--layer", "l.json", "--of", "input", "a.mr",
            ],
            &["config", "explain", "a.mr"],
            &["config", "explain", "a.mr", ".port"],
            &["config", "explain", "a.mr", "opts.port", "extra"],
            &["config", "explain", "--format", "yaml", "a.mr", "opts"],
            &["config", "eval", "--strict=yes", "a.mr"],
        ] {
            assert!(parse(argv(bad)).is_err(), "{bad:?}");
        }
        assert_eq!(
            parse(argv(&["config", "--help"])).unwrap(),
            Command::Help(Some(Sub::Config))
        );
        assert_eq!(
            parse(argv(&["config", "diff", "-h"])).unwrap(),
            Command::Help(Some(Sub::Config))
        );
    }

    #[test]
    fn parses_strict_config() {
        let cmd = parse(argv(&["config", "eval", "app.mr"])).unwrap();
        let Command::Config(ConfigArgs::Eval(args)) = cmd else {
            panic!("expected config eval, got {cmd:?}");
        };
        assert_eq!(args.compose, ConfigCompose::default());

        let cmd = parse(argv(&[
            "config",
            "eval",
            "--layer",
            "base.json",
            "--layer=prod.toml",
            "--deny-conflicts",
            "app.mr",
        ]))
        .unwrap();
        let Command::Config(ConfigArgs::Eval(args)) = cmd else {
            panic!("expected config eval, got {cmd:?}");
        };
        assert!(args.compose.strict);
        assert!(args.compose.deny_conflicts);
        assert_eq!(
            args.compose.layers,
            [PathBuf::from("base.json"), PathBuf::from("prod.toml")]
        );

        let cmd = parse(argv(&["config", "diff", "--strict", "a.mr", "b.mr"])).unwrap();
        let Command::Config(ConfigArgs::Diff(args)) = cmd else {
            panic!("expected config diff, got {cmd:?}");
        };
        assert!(args.compose.strict);
        assert_eq!(args.compose.layers, Vec::<PathBuf>::new());

        let cmd = parse(argv(&[
            "config", "schema", "--strict", "--of", "input", "a.mr",
        ]))
        .unwrap();
        let Command::Config(ConfigArgs::Schema(args)) = cmd else {
            panic!("expected config schema, got {cmd:?}");
        };
        assert!(args.strict);

        let cmd = parse(argv(&[
            "config",
            "explain",
            "--json",
            "--arg",
            "opts={}",
            "a.mr",
            "opts.web.port",
        ]))
        .unwrap();
        assert!(cmd.wants_json());
        let Command::Config(ConfigArgs::Explain(args)) = cmd else {
            panic!("expected config explain, got {cmd:?}");
        };
        assert!(args.compose.strict);
        assert_eq!(args.path, "opts.web.port");
        assert_eq!(args.export, "main");
        assert_eq!(args.without_layer, None);
        let mut many: Vec<String> = ["config", "eval"].map(String::from).to_vec();
        for i in 0..MAX_CONFIG_LAYERS {
            many.push(format!("--layer=l{i}.json"));
        }
        many.push(String::from("a.mr"));
        assert!(parse(many.clone()).is_ok());
        many.insert(2, String::from("--arg=x=1"));
        assert!(parse(many).is_err());
    }

    #[test]
    fn parses_config_explain_without_layer() {
        let cmd = parse(argv(&[
            "config",
            "explain",
            "--layer",
            "base.json",
            "--without-layer",
            "base.json",
            "a.mr",
        ]))
        .unwrap();
        let Command::Config(ConfigArgs::Explain(args)) = cmd else {
            panic!("expected config explain, got {cmd:?}");
        };
        assert_eq!(args.without_layer.as_deref(), Some("base.json"));
        assert_eq!(args.path, "");
        for bad in [
            &["config", "explain", "--without-layer", "x", "a.mr"][..],
            &[
                "config",
                "explain",
                "--layer",
                "b.json",
                "--without-layer",
                "b.json",
                "a.mr",
                "p.q",
            ],
            &[
                "config",
                "eval",
                "--layer",
                "b.json",
                "--without-layer",
                "b.json",
                "a.mr",
            ],
        ] {
            assert!(parse(argv(bad)).is_err(), "{bad:?}");
        }
    }
}
