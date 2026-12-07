//! Declarative conformance corpus runner for `conformance/**`.
//!
//! Every `.mr` file carrying a `//! expect:` directive is one case; `.mr` files without it are
//! library modules pulled in through `//! lib: <name>=<relative_path>`. Cases are discovered in
//! sorted path order so reports are deterministic.
//!
//! Check cases (`expect: diagnostics ...` or `expect: ok` without `call:`) compare the set of
//! diagnostic codes and validate `diagnostics_to_json` output. Run cases additionally:
//!
//! - check `format_source` idempotency for the case and every library module;
//! - compile, validate, and execute the program;
//! - round-trip it through `encode` + `load_program` and execute again;
//! - compile the formatted sources and execute a third time;
//! - require identical value or trap kind, `fuel_used`, and `mem_peak` across all three runs;
//! - require an empty VM arena after every run;
//! - cross-check pure single-module cases against the independent AST oracle.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use morrow::{
    CallError, CompileLimits, Diagnostic, HostValue, Limits, Linker, Program, RunStats, SourceSet,
    TrapKind, Vm, compile, diagnostics_to_json, encode, format_source, load_program, validate,
};

use crate::json::is_valid_json;
use crate::oracle::{self, OracleResult};
use crate::testhost::bind_testhost;

/// Root module name every case's own source is registered under.
pub const ROOT_MODULE: &str = "main";

/// Default execution limits when a case has no `//! limits:` directive.
pub const DEFAULT_LIMITS: Limits = Limits {
    fuel: 100_000,
    memory_bytes: 1_048_576,
    call_depth: 64,
};

/// Expected result of a conformance case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    /// Canonical `HostValue::format_canonical` rendering of the returned value.
    Value(String),
    Trap(TrapKind),
    Diagnostics(Vec<String>),
    Ok,
}

/// Parsed `//! call:` directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSpec {
    pub func: String,
    pub args: Vec<HostValue>,
}

/// One fully loaded conformance case.
#[derive(Debug, Clone)]
pub struct Case {
    pub path: PathBuf,
    /// Path relative to the corpus root, using `/` separators.
    pub name: String,
    pub source: String,
    /// Library modules as `(module name, source text)`.
    pub libs: Vec<(String, String)>,
    pub call: Option<CallSpec>,
    pub limits: Limits,
    pub expect: Expect,
    pub fuel: Option<u64>,
    pub mem_peak: Option<u64>,
    pub host: bool,
}

/// How the oracle cross-check went for a run case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleCheck {
    Agreed,
    Skipped(String),
    NotApplicable,
}

/// Successful case report.
#[derive(Debug, Clone)]
pub struct CaseReport {
    pub name: String,
    pub stats: Option<RunStats>,
    pub oracle: OracleCheck,
}

/// Aggregate corpus results.
#[derive(Debug, Default)]
pub struct CorpusSummary {
    pub passed: Vec<CaseReport>,
    pub failures: Vec<(String, String)>,
}

impl CorpusSummary {
    pub const fn total(&self) -> usize {
        self.passed.len().saturating_add(self.failures.len())
    }

    pub fn oracle_agreed(&self) -> usize {
        self.passed
            .iter()
            .filter(|r| r.oracle == OracleCheck::Agreed)
            .count()
    }
}

/// Default corpus location: `<workspace>/conformance`.
pub fn default_corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("conformance")
}

/// Discover every case file below `root` in sorted path order.
pub fn discover(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|e| format!("read_dir {}: {e}", dir.display()))?;
        for entry in entries {
            let path = entry
                .map_err(|e| format!("read_dir entry in {}: {e}", dir.display()))?
                .path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().is_some_and(|ext| ext == "mr") {
                let text = fs::read_to_string(&path)
                    .map_err(|e| format!("read {}: {e}", path.display()))?;
                if text
                    .lines()
                    .any(|line| line.trim_start().starts_with("//! expect:"))
                {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Load and parse the case at `path`; `root` is used only for the display name.
pub fn load_case(root: &Path, path: &Path) -> Result<Case, String> {
    let source = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let name = path
        .strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    let dir = path.parent().unwrap_or(root);
    let mut case = Case {
        path: path.to_path_buf(),
        name,
        source: String::new(),
        libs: Vec::new(),
        call: None,
        limits: DEFAULT_LIMITS,
        expect: Expect::Ok,
        fuel: None,
        mem_peak: None,
        host: false,
    };
    let mut saw_expect = false;
    for line in source.lines() {
        let Some(rest) = line.trim_start().strip_prefix("//!") else {
            continue;
        };
        let rest = rest.trim();
        let (key, value) = rest
            .split_once(':')
            .ok_or_else(|| format!("malformed directive `{rest}`"))?;
        let value = value.trim();
        match key.trim() {
            "lib" => {
                let (lib_name, rel) = value
                    .split_once('=')
                    .ok_or_else(|| format!("malformed lib directive `{value}`"))?;
                let lib_path = dir.join(rel.trim());
                let text = fs::read_to_string(&lib_path)
                    .map_err(|e| format!("read lib {}: {e}", lib_path.display()))?;
                case.libs.push((lib_name.trim().to_owned(), text));
            }
            "call" => case.call = Some(parse_call(value)?),
            "limits" => case.limits = parse_limits(value)?,
            "expect" => {
                case.expect = parse_expect(value)?;
                saw_expect = true;
            }
            "fuel" => case.fuel = parse_optional_u64(value)?,
            "mem_peak" => case.mem_peak = parse_optional_u64(value)?,
            "host" => {
                if value != "testhost" {
                    return Err(format!("unknown host `{value}`"));
                }
                case.host = true;
            }
            other => return Err(format!("unknown directive `{other}`")),
        }
    }
    if !saw_expect {
        return Err(String::from("missing `//! expect:` directive"));
    }
    case.source = source;
    Ok(case)
}

fn parse_optional_u64(value: &str) -> Result<Option<u64>, String> {
    if value == "*" {
        return Ok(None);
    }
    value
        .parse::<u64>()
        .map(Some)
        .map_err(|e| format!("invalid integer `{value}`: {e}"))
}

fn parse_limits(value: &str) -> Result<Limits, String> {
    let mut limits = DEFAULT_LIMITS;
    for part in value.split_whitespace() {
        let (k, v) = part
            .split_once('=')
            .ok_or_else(|| format!("malformed limit `{part}`"))?;
        let n = v
            .parse::<u64>()
            .map_err(|e| format!("invalid limit `{part}`: {e}"))?;
        match k {
            "fuel" => limits.fuel = n,
            "memory" => limits.memory_bytes = n,
            "depth" => {
                limits.call_depth =
                    u32::try_from(n).map_err(|_| format!("depth out of range `{part}`"))?;
            }
            other => return Err(format!("unknown limit `{other}`")),
        }
    }
    Ok(limits)
}

fn parse_expect(value: &str) -> Result<Expect, String> {
    let (kind, rest) = value.split_once(' ').unwrap_or((value, ""));
    let rest = rest.trim();
    match kind {
        "value" => Ok(Expect::Value(rest.to_owned())),
        "trap" => TrapKind::from_name(rest)
            .map(Expect::Trap)
            .ok_or_else(|| format!("unknown trap kind `{rest}`")),
        "diagnostics" => {
            let mut codes: Vec<String> = rest
                .split(',')
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect();
            codes.sort();
            codes.dedup();
            if codes.is_empty() {
                return Err(String::from("`diagnostics` needs at least one code"));
            }
            Ok(Expect::Diagnostics(codes))
        }
        "ok" => Ok(Expect::Ok),
        other => Err(format!("unknown expectation `{other}`")),
    }
}

/// Parse `name(arg, ...)` with scalar and list literal arguments.
pub fn parse_call(value: &str) -> Result<CallSpec, String> {
    let open = value
        .find('(')
        .ok_or_else(|| format!("call `{value}` missing `(`"))?;
    let (func, args_part) = value.split_at(open);
    let inner = args_part
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .ok_or_else(|| format!("call `{value}` missing `)`"))?;
    let mut parser = ArgParser {
        chars: inner.chars().collect(),
        pos: 0,
    };
    let mut args = Vec::new();
    parser.skip_ws();
    if !parser.at_end() {
        loop {
            args.push(parser.value()?);
            parser.skip_ws();
            if parser.eat(',') {
                parser.skip_ws();
                continue;
            }
            break;
        }
    }
    if !parser.at_end() {
        return Err(format!("trailing input in call `{value}`"));
    }
    Ok(CallSpec {
        func: func.trim().to_owned(),
        args,
    })
}

struct ArgParser {
    chars: Vec<char>,
    pos: usize,
}

impl ArgParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(c)
    }

    fn eat(&mut self, want: char) -> bool {
        if self.peek() == Some(want) {
            self.pos = self.pos.saturating_add(1);
            true
        } else {
            false
        }
    }

    const fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn value(&mut self) -> Result<HostValue, String> {
        self.skip_ws();
        match self.peek() {
            Some('"') => self.string(),
            Some('[') => {
                self.pos = self.pos.saturating_add(1);
                let mut items = Vec::new();
                self.skip_ws();
                if self.eat(']') {
                    return Ok(HostValue::List(items));
                }
                loop {
                    items.push(self.value()?);
                    self.skip_ws();
                    if self.eat(',') {
                        continue;
                    }
                    if self.eat(']') {
                        return Ok(HostValue::List(items));
                    }
                    return Err(String::from("expected `,` or `]` in list argument"));
                }
            }
            Some('(') => {
                self.pos = self.pos.saturating_add(1);
                if self.eat(')') {
                    Ok(HostValue::Unit)
                } else {
                    Err(String::from("expected `()`"))
                }
            }
            _ => {
                let mut word = String::new();
                while let Some(c) = self.peek() {
                    if c == ',' || c == ']' || c.is_whitespace() {
                        break;
                    }
                    word.push(c);
                    self.pos = self.pos.saturating_add(1);
                }
                scalar_arg(&word)
            }
        }
    }

    fn string(&mut self) -> Result<HostValue, String> {
        let _ = self.bump();
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(String::from("unterminated string argument")),
                Some('"') => return Ok(HostValue::String(out)),
                Some('\\') => match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('0') => out.push('\0'),
                    Some(c @ ('\\' | '"')) => out.push(c),
                    other => return Err(format!("unsupported escape {other:?}")),
                },
                Some(c) => out.push(c),
            }
        }
    }
}

fn scalar_arg(word: &str) -> Result<HostValue, String> {
    match word {
        "true" => return Ok(HostValue::Bool(true)),
        "false" => return Ok(HostValue::Bool(false)),
        _ => {}
    }
    if word.contains(['.', 'e', 'E']) {
        let f = word
            .parse::<f64>()
            .map_err(|e| format!("invalid float argument `{word}`: {e}"))?;
        return HostValue::float(f).map_err(|k| format!("float argument `{word}`: {k}"));
    }
    word.parse::<i64>()
        .map(HostValue::Int)
        .map_err(|e| format!("invalid argument `{word}`: {e}"))
}

/// Result of one execution: returned value or trap kind, plus resource stats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub result: Result<HostValue, TrapKind>,
    pub stats: RunStats,
}

impl RunResult {
    pub fn describe(&self) -> String {
        let what = match &self.result {
            Ok(v) => format!("value {}", v.format_canonical()),
            Err(k) => format!("trap {k}"),
        };
        format!(
            "{what} (fuel {}, mem_peak {})",
            self.stats.fuel_used, self.stats.mem_peak
        )
    }
}

/// Execute `func(args)` on `program`, binding the test host when requested, and assert that
/// the arena is empty afterwards.
pub fn execute(
    program: &Arc<Program>,
    func: &str,
    args: &[HostValue],
    limits: Limits,
    host: bool,
    vm: &mut Vm,
) -> Result<RunResult, String> {
    let mut linker = Linker::<()>::new();
    if host {
        bind_testhost(&mut linker).map_err(|e| format!("bind testhost: {e}"))?;
    }
    let instance = linker
        .instantiate(program)
        .map_err(|e| format!("instantiate: {e}"))?;
    let out = instance.call(vm, &mut (), func, args, limits);
    if vm.live_objects() != 0 || vm.live_bytes() != 0 {
        return Err(format!(
            "arena leak after run: live_objects={} live_bytes={}",
            vm.live_objects(),
            vm.live_bytes()
        ));
    }
    match out {
        Ok(outcome) => Ok(RunResult {
            result: Ok(outcome.value),
            stats: outcome.stats,
        }),
        Err(CallError::Trap(trap)) => Ok(RunResult {
            result: Err(trap.kind),
            stats: trap.stats,
        }),
        Err(CallError::ExportNotFound(name)) => Err(format!("export `{name}` not found")),
    }
}

fn codes_of(diags: &[Diagnostic]) -> Vec<String> {
    let mut codes: Vec<String> = diags.iter().map(|d| d.code.to_owned()).collect();
    codes.sort();
    codes.dedup();
    codes
}

fn describe_diags(diags: &[Diagnostic]) -> String {
    let mut out = String::new();
    for d in diags {
        let _ = write!(out, "\n    {} {}", d.code, d.message);
    }
    out
}

fn source_set(main: &str, libs: &[(String, String)]) -> Result<SourceSet, String> {
    let mut sources = SourceSet::new();
    sources
        .add(ROOT_MODULE, main)
        .map_err(|e| format!("add main: {e}"))?;
    for (name, text) in libs {
        sources
            .add(name.as_str(), text.as_str())
            .map_err(|e| format!("add lib {name}: {e}"))?;
    }
    Ok(sources)
}

fn format_idempotent(label: &str, text: &str) -> Result<String, String> {
    let once = format_source(text)
        .map_err(|d| format!("format_source({label}) failed:{}", describe_diags(&d)))?;
    let twice = format_source(&once)
        .map_err(|d| format!("format_source(fmt({label})) failed:{}", describe_diags(&d)))?;
    if once != twice {
        return Err(format!(
            "formatter not idempotent for {label}:\n--- fmt ---\n{once}\n--- fmt(fmt) ---\n{twice}"
        ));
    }
    Ok(once)
}

/// Run a single loaded case.
pub fn run_case(case: &Case) -> Result<CaseReport, String> {
    let sources = source_set(&case.source, &case.libs)?;
    let compiled = compile(&sources, ROOT_MODULE, &CompileLimits::default());

    let Some(call) = &case.call else {
        return run_check_case(case, &sources, compiled);
    };

    let program = compiled.map_err(|d| format!("compile failed:{}", describe_diags(&d)))?;
    validate(&program).map_err(|e| format!("validate: {e}"))?;

    // Formatter idempotency on the case and every library module.
    let fmt_main = format_idempotent(&case.name, &case.source)?;
    let mut fmt_libs = Vec::with_capacity(case.libs.len());
    for (name, text) in &case.libs {
        fmt_libs.push((name.clone(), format_idempotent(name, text)?));
    }

    let mut vm = Vm::new();
    let first = execute(
        &program,
        &call.func,
        &call.args,
        case.limits,
        case.host,
        &mut vm,
    )?;

    // Bytecode round-trip: encode -> load_program -> identical run; re-encoding is stable.
    let bytes = encode(&program);
    let reloaded = load_program(&bytes).map_err(|e| format!("load_program: {e}"))?;
    if encode(&reloaded) != bytes {
        return Err(String::from("encode(decode(encode(p))) != encode(p)"));
    }
    let second = execute(
        &reloaded,
        &call.func,
        &call.args,
        case.limits,
        case.host,
        &mut vm,
    )?;
    if first != second {
        return Err(format!(
            "round-trip run differs: {} vs {}",
            first.describe(),
            second.describe()
        ));
    }

    // The canonically formatted sources must behave identically.
    let fmt_sources = source_set(&fmt_main, &fmt_libs)?;
    let fmt_program = compile(&fmt_sources, ROOT_MODULE, &CompileLimits::default())
        .map_err(|d| format!("compile formatted source failed:{}", describe_diags(&d)))?;
    let third = execute(
        &fmt_program,
        &call.func,
        &call.args,
        case.limits,
        case.host,
        &mut vm,
    )?;
    if first != third {
        return Err(format!(
            "formatted-source run differs: {} vs {}",
            first.describe(),
            third.describe()
        ));
    }

    check_expectations(case, &first)?;
    let oracle = cross_check_oracle(case, call, &first)?;
    Ok(CaseReport {
        name: case.name.clone(),
        stats: Some(first.stats),
        oracle,
    })
}

fn run_check_case(
    case: &Case,
    sources: &SourceSet,
    compiled: Result<Arc<Program>, Vec<Diagnostic>>,
) -> Result<CaseReport, String> {
    match (&case.expect, compiled) {
        (Expect::Ok, Ok(_)) => {}
        (Expect::Ok, Err(diags)) => {
            return Err(format!(
                "expected ok, got diagnostics:{}",
                describe_diags(&diags)
            ));
        }
        (Expect::Diagnostics(want), Err(diags)) => {
            let got = codes_of(&diags);
            if &got != want {
                return Err(format!(
                    "expected diagnostics {want:?}, got {got:?}:{}",
                    describe_diags(&diags)
                ));
            }
            let json = diagnostics_to_json(&diags, Some(sources));
            if !is_valid_json(&json) {
                return Err(format!("diagnostics_to_json emitted invalid JSON: {json}"));
            }
            if !json.starts_with("{\"ok\":false,") {
                return Err(format!("diagnostics JSON should report ok=false: {json}"));
            }
            for code in want {
                if !json.contains(&format!("\"code\":\"{code}\"")) {
                    return Err(format!("diagnostics JSON missing code {code}: {json}"));
                }
            }
        }
        (Expect::Diagnostics(want), Ok(_)) => {
            return Err(format!(
                "expected diagnostics {want:?}, but compilation succeeded"
            ));
        }
        (other, _) => {
            return Err(format!(
                "expectation {other:?} requires a `//! call:` directive"
            ));
        }
    }
    Ok(CaseReport {
        name: case.name.clone(),
        stats: None,
        oracle: OracleCheck::NotApplicable,
    })
}

fn check_expectations(case: &Case, run: &RunResult) -> Result<(), String> {
    match (&case.expect, &run.result) {
        (Expect::Value(want), Ok(value)) => {
            let got = value.format_canonical();
            if &got != want {
                return Err(format!("expected value {want}, got {}", run.describe()));
            }
        }
        (Expect::Trap(want), Err(kind)) => {
            if want != kind {
                return Err(format!("expected trap {want}, got {}", run.describe()));
            }
        }
        (Expect::Ok, Ok(_)) => {}
        (want, _) => return Err(format!("expected {want:?}, got {}", run.describe())),
    }
    if let Some(fuel) = case.fuel
        && fuel != run.stats.fuel_used
    {
        return Err(format!("expected fuel {fuel}, got {}", run.describe()));
    }
    if let Some(peak) = case.mem_peak
        && peak != run.stats.mem_peak
    {
        return Err(format!("expected mem_peak {peak}, got {}", run.describe()));
    }
    Ok(())
}

fn cross_check_oracle(
    case: &Case,
    call: &CallSpec,
    run: &RunResult,
) -> Result<OracleCheck, String> {
    if case.host || !case.libs.is_empty() {
        return Ok(OracleCheck::NotApplicable);
    }
    if let Err(
        kind @ (TrapKind::OutOfFuel
        | TrapKind::OutOfMemory
        | TrapKind::CallDepthExceeded
        | TrapKind::HostError
        | TrapKind::HostTypeMismatch
        | TrapKind::BadBytecode),
    ) = run.result
    {
        return Ok(OracleCheck::Skipped(format!("resource trap {kind}")));
    }
    match oracle::eval_source(&case.source, &call.func, &call.args) {
        OracleResult::Value(v) => match &run.result {
            Ok(got) if *got == v => Ok(OracleCheck::Agreed),
            _ => Err(format!(
                "oracle disagrees: oracle value {}, vm {}",
                v.format_canonical(),
                run.describe()
            )),
        },
        OracleResult::Trap(k) => match &run.result {
            Err(got) if *got == k => Ok(OracleCheck::Agreed),
            _ => Err(format!(
                "oracle disagrees: oracle trap {k}, vm {}",
                run.describe()
            )),
        },
        OracleResult::Unsupported(why) => Ok(OracleCheck::Skipped(why)),
    }
}

/// Discover, load, and run every case below `root`.
pub fn run_corpus(root: &Path) -> Result<CorpusSummary, String> {
    let mut summary = CorpusSummary::default();
    for path in discover(root)? {
        let outcome = load_case(root, &path).and_then(|case| run_case(&case));
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        match outcome {
            Ok(report) => summary.passed.push(report),
            Err(msg) => summary.failures.push((name, msg)),
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_call_arguments() {
        let call = parse_call(r#"f(1, -2, 1.5, true, "a\"b", [1, 2], ())"#).unwrap();
        assert_eq!(call.func, "f");
        assert_eq!(
            call.args,
            vec![
                HostValue::Int(1),
                HostValue::Int(-2),
                HostValue::Float(1.5),
                HostValue::Bool(true),
                HostValue::String(String::from("a\"b")),
                HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]),
                HostValue::Unit,
            ]
        );
        assert_eq!(parse_call("main()").unwrap().args, Vec::new());
    }

    #[test]
    fn parses_limits_and_expect() {
        let l = parse_limits("fuel=10 memory=20 depth=3").unwrap();
        assert_eq!((l.fuel, l.memory_bytes, l.call_depth), (10, 20, 3));
        assert_eq!(
            parse_expect("diagnostics E0201, E0100").unwrap(),
            Expect::Diagnostics(vec![String::from("E0100"), String::from("E0201")])
        );
        assert_eq!(
            parse_expect("trap OutOfFuel").unwrap(),
            Expect::Trap(TrapKind::OutOfFuel)
        );
    }
}
