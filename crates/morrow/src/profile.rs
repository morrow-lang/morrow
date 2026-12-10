//! Deterministic observed-run profiler.
//!
//! A profile re-executes one run (a direct export call with a caller-supplied host, or a
//! recorded [`Transcript`] answered offline) one instruction at a time through
//! [`Vm::resume`] with a one-fuel slice, outside the VM's hot loop. After every instruction
//! it reads the VM's fuel and live-memory counters and its innermost position, keeps a
//! shadow call stack, and attributes the instruction's cost to the frame that executed it.
//!
//! Because fuel and logical memory are deterministic, a profile is exact and reproducible:
//! the same program, arguments, and host replies always produce byte-identical reports, so
//! two profiles can be diffed in CI without flakes ([`diff_profiles`]).
//!
//! Per function, per call-stack path (for flame graphs), and per source line it reports:
//!
//! - **self fuel**: fuel of instructions executed while the function was innermost (host
//!   fuel charged by a host call counts toward the calling function);
//! - **inclusive fuel**: fuel from entering the outermost activation to its return, so
//!   recursion is never counted twice;
//! - **calls**;
//! - **allocation volume**: the sum of positive live-byte deltas of the function's own
//!   instructions (self) and of everything it called (inclusive);
//! - **live-memory peak**: the largest live-byte count observed while the function was on
//!   the stack.
//!
//! Collection ([`profile_run`], [`profile_transcript`]) needs the `debug` feature (VM
//! inspection); reports, JSON, diffs, and flame graphs are always available.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use morrow_core::Limits;
use morrow_core::json::JsonWriter;

use crate::json_read::{self, Json};
use crate::replay_diff::{CostDelta, Percent};
use crate::transcript::ReplayError;

#[cfg(feature = "debug")]
mod collect;

#[cfg(feature = "debug")]
pub use collect::{profile_run, profile_transcript};

/// Version of the profile JSON format written by [`ProfileReport::to_json`].
pub const PROFILE_VERSION: u32 = 1;

/// Value of the `"format"` member that identifies a profile JSON document.
pub const PROFILE_FORMAT: &str = "morrow-profile";

/// Bounds on the work a profile may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileOptions {
    /// Most instructions the profiled run may execute before profiling gives up.
    pub max_steps: u64,
}

impl Default for ProfileOptions {
    fn default() -> Self {
        Self {
            max_steps: 200_000_000,
        }
    }
}

/// Why a run could not be profiled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileError {
    ExportNotFound(String),
    /// The transcript does not replay exactly against the program.
    Replay(ReplayError),
    /// The host deferred a call (`HostReply::Pending`); profiles need synchronous replies.
    DeferredHostCall {
        extern_name: String,
    },
    /// The run executes more than [`ProfileOptions::max_steps`] instructions.
    TooManySteps {
        max_steps: u64,
    },
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found"),
            Self::Replay(err) => write!(f, "transcript does not replay: {err}"),
            Self::DeferredHostCall { extern_name } => write!(
                f,
                "host deferred the call to `{extern_name}`; profiling needs synchronous host replies"
            ),
            Self::TooManySteps { max_steps } => write!(
                f,
                "run executes more than {max_steps} instructions; too long to profile"
            ),
        }
    }
}

impl std::error::Error for ProfileError {}

/// How the profiled run was driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileMode {
    /// A direct export call against a live host.
    Run,
    /// An offline replay of a recorded transcript.
    Replay,
}

impl ProfileMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Replay => "replay",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "run" => Some(Self::Run),
            "replay" => Some(Self::Replay),
            _ => None,
        }
    }
}

/// How the profiled run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileOutcome {
    /// Returned this value (canonical Morrow text).
    Value(String),
    Trap {
        kind: String,
        message: String,
    },
}

impl ProfileOutcome {
    /// One-line description (`42`, `trap division_by_zero: ...`).
    pub fn describe(&self) -> String {
        match self {
            Self::Value(value) => value.clone(),
            Self::Trap { kind, message } => format!("trap {kind}: {message}"),
        }
    }
}

/// Totals of one function over the whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionProfile {
    pub name: String,
    /// Source (module) name of the function's first debug location, if known.
    pub source: Option<String>,
    /// First source line with code in the function, if known.
    pub line: Option<u32>,
    pub calls: u64,
    pub self_fuel: u64,
    pub inclusive_fuel: u64,
    /// Positive live-byte deltas of the function's own instructions.
    pub alloc_bytes: u64,
    /// Positive live-byte deltas while the function was on the stack.
    pub inclusive_alloc_bytes: u64,
    /// Largest live-byte count observed while the function was on the stack.
    pub peak_live_bytes: u64,
}

/// Totals of one source line over the whole run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineProfile {
    pub source: String,
    pub line: u32,
    pub fuel: u64,
    pub alloc_bytes: u64,
    /// Instructions executed on this line.
    pub steps: u64,
}

/// Totals of one call-stack path (root export first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackProfile {
    pub path: Vec<String>,
    pub calls: u64,
    pub self_fuel: u64,
    pub alloc_bytes: u64,
    pub peak_live_bytes: u64,
}

/// Exact, deterministic profile of one run. See the module docs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileReport {
    pub version: u32,
    pub mode: ProfileMode,
    pub program_sha256: String,
    pub export: String,
    /// Arguments in canonical Morrow text.
    pub args: Vec<String>,
    pub limits: Limits,
    /// Fuel used by the whole run.
    pub total_fuel: u64,
    /// Peak logical memory of the whole run.
    pub mem_peak: u64,
    /// Instructions executed.
    pub instructions: u64,
    pub host_calls: u64,
    pub outcome: ProfileOutcome,
    /// Sorted by inclusive fuel (descending), then self fuel (descending), then name.
    pub functions: Vec<FunctionProfile>,
    /// Sorted by fuel (descending), then source and line.
    pub lines: Vec<LineProfile>,
    /// Every call-stack path, sorted by path.
    pub stacks: Vec<StackProfile>,
}

#[cfg(feature = "debug")]
pub(crate) fn sort_functions(functions: &mut [FunctionProfile]) {
    functions.sort_by(|a, b| {
        b.inclusive_fuel
            .cmp(&a.inclusive_fuel)
            .then_with(|| b.self_fuel.cmp(&a.self_fuel))
            .then_with(|| a.name.cmp(&b.name))
    });
}

// -------------------------------------------------------------------------------------------
// JSON
// -------------------------------------------------------------------------------------------

fn push_opt_str(w: &mut JsonWriter, value: Option<&str>) {
    match value {
        Some(s) => w.push_str(s),
        None => w.push_null(),
    }
}

fn push_opt_u32(w: &mut JsonWriter, value: Option<u32>) {
    match value {
        Some(n) => w.push_u32(n),
        None => w.push_null(),
    }
}

impl ProfileReport {
    /// Self fuel of every function, summed (always equal to `total_fuel` for a profile
    /// produced by this module).
    pub fn attributed_fuel(&self) -> u64 {
        self.functions
            .iter()
            .fold(0u64, |sum, f| sum.saturating_add(f.self_fuel))
    }

    /// Canonical JSON (stable member order, sorted arrays, no whitespace) plus a newline.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.push_char('\n');
        w.into_string()
    }

    #[allow(clippy::too_many_lines)] // one flat, ordered JSON document
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"format\":");
        w.push_str(PROFILE_FORMAT);
        w.push_raw(",\"version\":");
        w.push_u32(self.version);
        w.push_raw(",\"mode\":");
        w.push_str(self.mode.as_str());
        w.push_raw(",\"program_sha256\":");
        w.push_str(&self.program_sha256);
        w.push_raw(",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"args\":[");
        for (i, arg) in self.args.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(arg);
        }
        w.push_raw("],\"limits\":{\"fuel\":");
        w.push_u64(self.limits.fuel);
        w.push_raw(",\"memory_bytes\":");
        w.push_u64(self.limits.memory_bytes);
        w.push_raw(",\"call_depth\":");
        w.push_u32(self.limits.call_depth);
        w.push_raw("},\"total_fuel\":");
        w.push_u64(self.total_fuel);
        w.push_raw(",\"mem_peak\":");
        w.push_u64(self.mem_peak);
        w.push_raw(",\"instructions\":");
        w.push_u64(self.instructions);
        w.push_raw(",\"host_calls\":");
        w.push_u64(self.host_calls);
        w.push_raw(",\"outcome\":");
        match &self.outcome {
            ProfileOutcome::Value(value) => {
                w.push_raw("{\"value\":");
                w.push_str(value);
                w.push_char('}');
            }
            ProfileOutcome::Trap { kind, message } => {
                w.push_raw("{\"trap\":{\"kind\":");
                w.push_str(kind);
                w.push_raw(",\"message\":");
                w.push_str(message);
                w.push_raw("}}");
            }
        }
        w.push_raw(",\"functions\":[");
        for (i, f) in self.functions.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"name\":");
            w.push_str(&f.name);
            w.push_raw(",\"source\":");
            push_opt_str(w, f.source.as_deref());
            w.push_raw(",\"line\":");
            push_opt_u32(w, f.line);
            w.push_raw(",\"calls\":");
            w.push_u64(f.calls);
            w.push_raw(",\"self_fuel\":");
            w.push_u64(f.self_fuel);
            w.push_raw(",\"inclusive_fuel\":");
            w.push_u64(f.inclusive_fuel);
            w.push_raw(",\"alloc_bytes\":");
            w.push_u64(f.alloc_bytes);
            w.push_raw(",\"inclusive_alloc_bytes\":");
            w.push_u64(f.inclusive_alloc_bytes);
            w.push_raw(",\"peak_live_bytes\":");
            w.push_u64(f.peak_live_bytes);
            w.push_char('}');
        }
        w.push_raw("],\"lines\":[");
        for (i, l) in self.lines.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"source\":");
            w.push_str(&l.source);
            w.push_raw(",\"line\":");
            w.push_u32(l.line);
            w.push_raw(",\"fuel\":");
            w.push_u64(l.fuel);
            w.push_raw(",\"alloc_bytes\":");
            w.push_u64(l.alloc_bytes);
            w.push_raw(",\"steps\":");
            w.push_u64(l.steps);
            w.push_char('}');
        }
        w.push_raw("],\"stacks\":[");
        for (i, s) in self.stacks.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_raw("{\"path\":[");
            for (j, name) in s.path.iter().enumerate() {
                if j > 0 {
                    w.push_char(',');
                }
                w.push_str(name);
            }
            w.push_raw("],\"calls\":");
            w.push_u64(s.calls);
            w.push_raw(",\"self_fuel\":");
            w.push_u64(s.self_fuel);
            w.push_raw(",\"alloc_bytes\":");
            w.push_u64(s.alloc_bytes);
            w.push_raw(",\"peak_live_bytes\":");
            w.push_u64(s.peak_live_bytes);
            w.push_char('}');
        }
        w.push_raw("]}");
    }

    /// Parse a profile written by [`ProfileReport::to_json`].
    pub fn from_json(text: &str) -> Result<Self, String> {
        let root = json_read::parse(text)?;
        let format = str_field(&root, "format")?;
        if format != PROFILE_FORMAT {
            return Err(format!(
                "`format` is `{format}`, expected `{PROFILE_FORMAT}`"
            ));
        }
        let version = u32_field(&root, "version")?;
        if version != PROFILE_VERSION {
            return Err(format!("unsupported profile version {version}"));
        }
        let mode_text = str_field(&root, "mode")?;
        let mode = ProfileMode::parse(&mode_text)
            .ok_or_else(|| format!("unknown profile mode `{mode_text}`"))?;
        let limits_obj = field(&root, "limits")?;
        let limits = Limits {
            fuel: u64_field(limits_obj, "fuel")?,
            memory_bytes: u64_field(limits_obj, "memory_bytes")?,
            call_depth: u32_field(limits_obj, "call_depth")?,
        };
        let outcome_obj = field(&root, "outcome")?;
        let outcome = if let Some(value) = member(outcome_obj, "value") {
            ProfileOutcome::Value(as_string(value, "outcome.value")?)
        } else {
            let trap = field(outcome_obj, "trap")?;
            ProfileOutcome::Trap {
                kind: str_field(trap, "kind")?,
                message: str_field(trap, "message")?,
            }
        };
        let args = array_field(&root, "args")?
            .iter()
            .map(|a| as_string(a, "args[]"))
            .collect::<Result<Vec<_>, _>>()?;
        let functions = array_field(&root, "functions")?
            .iter()
            .map(|f| {
                Ok(FunctionProfile {
                    name: str_field(f, "name")?,
                    source: opt_str_field(f, "source")?,
                    line: opt_u32_field(f, "line")?,
                    calls: u64_field(f, "calls")?,
                    self_fuel: u64_field(f, "self_fuel")?,
                    inclusive_fuel: u64_field(f, "inclusive_fuel")?,
                    alloc_bytes: u64_field(f, "alloc_bytes")?,
                    inclusive_alloc_bytes: u64_field(f, "inclusive_alloc_bytes")?,
                    peak_live_bytes: u64_field(f, "peak_live_bytes")?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let lines = array_field(&root, "lines")?
            .iter()
            .map(|l| {
                Ok(LineProfile {
                    source: str_field(l, "source")?,
                    line: u32_field(l, "line")?,
                    fuel: u64_field(l, "fuel")?,
                    alloc_bytes: u64_field(l, "alloc_bytes")?,
                    steps: u64_field(l, "steps")?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let stacks = array_field(&root, "stacks")?
            .iter()
            .map(|s| {
                Ok(StackProfile {
                    path: array_field(s, "path")?
                        .iter()
                        .map(|p| as_string(p, "path[]"))
                        .collect::<Result<Vec<_>, _>>()?,
                    calls: u64_field(s, "calls")?,
                    self_fuel: u64_field(s, "self_fuel")?,
                    alloc_bytes: u64_field(s, "alloc_bytes")?,
                    peak_live_bytes: u64_field(s, "peak_live_bytes")?,
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        Ok(Self {
            version,
            mode,
            program_sha256: str_field(&root, "program_sha256")?,
            export: str_field(&root, "export")?,
            args,
            limits,
            total_fuel: u64_field(&root, "total_fuel")?,
            mem_peak: u64_field(&root, "mem_peak")?,
            instructions: u64_field(&root, "instructions")?,
            host_calls: u64_field(&root, "host_calls")?,
            outcome,
            functions,
            lines,
            stacks,
        })
    }
}

fn member<'j>(obj: &'j Json, key: &str) -> Option<&'j Json> {
    match obj {
        Json::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn field<'j>(obj: &'j Json, key: &str) -> Result<&'j Json, String> {
    member(obj, key).ok_or_else(|| format!("missing `{key}`"))
}

fn as_string(value: &Json, what: &str) -> Result<String, String> {
    match value {
        Json::String(s) => Ok(s.clone()),
        other => Err(format!("`{what}` must be a string, not {}", other.kind())),
    }
}

fn str_field(obj: &Json, key: &str) -> Result<String, String> {
    as_string(field(obj, key)?, key)
}

fn opt_str_field(obj: &Json, key: &str) -> Result<Option<String>, String> {
    match field(obj, key)? {
        Json::Null => Ok(None),
        other => as_string(other, key).map(Some),
    }
}

fn u64_field(obj: &Json, key: &str) -> Result<u64, String> {
    match field(obj, key)? {
        Json::Number(text) => text
            .parse::<u64>()
            .map_err(|_| format!("`{key}` must be a non-negative integer, got {text}")),
        other => Err(format!("`{key}` must be a number, not {}", other.kind())),
    }
}

fn u32_field(obj: &Json, key: &str) -> Result<u32, String> {
    let value = u64_field(obj, key)?;
    u32::try_from(value).map_err(|_| format!("`{key}` is out of range: {value}"))
}

fn opt_u32_field(obj: &Json, key: &str) -> Result<Option<u32>, String> {
    match field(obj, key)? {
        Json::Null => Ok(None),
        _ => u32_field(obj, key).map(Some),
    }
}

fn array_field<'j>(obj: &'j Json, key: &str) -> Result<&'j [Json], String> {
    match field(obj, key)? {
        Json::Array(items) => Ok(items),
        other => Err(format!("`{key}` must be an array, not {}", other.kind())),
    }
}

// -------------------------------------------------------------------------------------------
// Diff
// -------------------------------------------------------------------------------------------

/// Regression budgets for [`diff_profiles`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileThresholds {
    /// Total fuel may grow by at most this much.
    pub max_fuel_regression: Option<Percent>,
    /// Peak memory may grow by at most this much.
    pub max_memory_regression: Option<Percent>,
}

/// How one function changed between two profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FunctionChange {
    Added,
    Removed,
    Regressed,
    Improved,
}

impl FunctionChange {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Regressed => "regressed",
            Self::Improved => "improved",
        }
    }
}

/// Cost change of one function (by name; zero when absent from one side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionDelta {
    pub name: String,
    pub change: FunctionChange,
    pub calls: CostDelta,
    pub self_fuel: CostDelta,
    pub inclusive_fuel: CostDelta,
    pub alloc_bytes: CostDelta,
    pub peak_live_bytes: CostDelta,
}

/// Comparison of two profiles with a CI verdict.
#[allow(clippy::struct_excessive_bools)] // independent verdict flags, mirrored in the JSON
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDiff {
    pub base_export: String,
    pub head_export: String,
    /// Whether both profiles describe the same program digest.
    pub same_program: bool,
    pub fuel: CostDelta,
    pub memory: CostDelta,
    pub instructions: CostDelta,
    pub fuel_regressed: bool,
    pub memory_regressed: bool,
    /// Functions that got more expensive or appeared, largest inclusive growth first.
    pub regressions: Vec<FunctionDelta>,
    /// Functions that got cheaper or disappeared, largest inclusive saving first.
    pub improvements: Vec<FunctionDelta>,
    /// Functions whose every counter is identical.
    pub unchanged: usize,
    pub thresholds: ProfileThresholds,
    /// Verdict: no budget exceeded.
    pub ok: bool,
}

#[derive(Default, Clone, Copy)]
struct FnTotals {
    calls: u64,
    self_fuel: u64,
    inclusive_fuel: u64,
    alloc: u64,
    peak: u64,
}

fn totals_by_name(report: &ProfileReport) -> BTreeMap<&str, FnTotals> {
    let mut out: BTreeMap<&str, FnTotals> = BTreeMap::new();
    for f in &report.functions {
        let t = out.entry(f.name.as_str()).or_default();
        t.calls = t.calls.saturating_add(f.calls);
        t.self_fuel = t.self_fuel.saturating_add(f.self_fuel);
        t.inclusive_fuel = t.inclusive_fuel.saturating_add(f.inclusive_fuel);
        t.alloc = t.alloc.saturating_add(f.alloc_bytes);
        t.peak = t.peak.max(f.peak_live_bytes);
    }
    out
}

/// Compare `head` against `base` and judge it against `thresholds`.
///
/// Totals compare `total_fuel` and `mem_peak`. Per function (matched by name), a function
/// regressed when its inclusive fuel grew, or stayed equal while its self fuel, allocation,
/// or peak live memory grew; it improved in the mirrored cases. Lists are sorted by the
/// size of the inclusive change, then by name, so the output is deterministic.
pub fn diff_profiles(
    base: &ProfileReport,
    head: &ProfileReport,
    thresholds: ProfileThresholds,
) -> ProfileDiff {
    let old = totals_by_name(base);
    let new = totals_by_name(head);
    let mut names: Vec<&str> = old.keys().chain(new.keys()).copied().collect();
    names.sort_unstable();
    names.dedup();
    let mut regressions = Vec::new();
    let mut improvements = Vec::new();
    let mut unchanged = 0usize;
    for name in names {
        let a = old.get(name);
        let b = new.get(name);
        let x = a.copied().unwrap_or_default();
        let y = b.copied().unwrap_or_default();
        let delta = |change| FunctionDelta {
            name: name.to_owned(),
            change,
            calls: CostDelta::new(x.calls, y.calls),
            self_fuel: CostDelta::new(x.self_fuel, y.self_fuel),
            inclusive_fuel: CostDelta::new(x.inclusive_fuel, y.inclusive_fuel),
            alloc_bytes: CostDelta::new(x.alloc, y.alloc),
            peak_live_bytes: CostDelta::new(x.peak, y.peak),
        };
        match (a, b) {
            (None, Some(_)) => regressions.push(delta(FunctionChange::Added)),
            (Some(_), None) => improvements.push(delta(FunctionChange::Removed)),
            _ => {
                let key = |t: FnTotals| (t.inclusive_fuel, t.self_fuel, t.alloc, t.peak);
                let grew = (key(y), y.calls).cmp(&(key(x), x.calls));
                match grew {
                    std::cmp::Ordering::Greater => {
                        regressions.push(delta(FunctionChange::Regressed));
                    }
                    std::cmp::Ordering::Less => {
                        improvements.push(delta(FunctionChange::Improved));
                    }
                    std::cmp::Ordering::Equal => unchanged = unchanged.saturating_add(1),
                }
            }
        }
    }
    regressions.sort_by(|a, b| {
        b.inclusive_fuel
            .delta
            .cmp(&a.inclusive_fuel.delta)
            .then_with(|| b.self_fuel.delta.cmp(&a.self_fuel.delta))
            .then_with(|| a.name.cmp(&b.name))
    });
    improvements.sort_by(|a, b| {
        a.inclusive_fuel
            .delta
            .cmp(&b.inclusive_fuel.delta)
            .then_with(|| a.self_fuel.delta.cmp(&b.self_fuel.delta))
            .then_with(|| a.name.cmp(&b.name))
    });
    let fuel = CostDelta::new(base.total_fuel, head.total_fuel);
    let memory = CostDelta::new(base.mem_peak, head.mem_peak);
    let fuel_regressed = thresholds
        .max_fuel_regression
        .is_some_and(|max| fuel.exceeds(max));
    let memory_regressed = thresholds
        .max_memory_regression
        .is_some_and(|max| memory.exceeds(max));
    ProfileDiff {
        base_export: base.export.clone(),
        head_export: head.export.clone(),
        same_program: base.program_sha256 == head.program_sha256,
        fuel,
        memory,
        instructions: CostDelta::new(base.instructions, head.instructions),
        fuel_regressed,
        memory_regressed,
        regressions,
        improvements,
        unchanged,
        thresholds,
        ok: !fuel_regressed && !memory_regressed,
    }
}

fn write_cost(w: &mut JsonWriter, cost: &CostDelta) {
    w.push_raw("{\"old\":");
    w.push_u64(cost.old);
    w.push_raw(",\"new\":");
    w.push_u64(cost.new);
    w.push_raw(",\"delta\":");
    w.push_i64(cost.delta);
    w.push_raw(",\"pct\":");
    match cost.pct {
        Some(pct) => w.push_raw(&pct.decimal()),
        None => w.push_null(),
    }
    w.push_char('}');
}

fn write_deltas(w: &mut JsonWriter, deltas: &[FunctionDelta]) {
    w.push_char('[');
    for (i, d) in deltas.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"name\":");
        w.push_str(&d.name);
        w.push_raw(",\"change\":");
        w.push_str(d.change.as_str());
        w.push_raw(",\"calls\":");
        write_cost(w, &d.calls);
        w.push_raw(",\"self_fuel\":");
        write_cost(w, &d.self_fuel);
        w.push_raw(",\"inclusive_fuel\":");
        write_cost(w, &d.inclusive_fuel);
        w.push_raw(",\"alloc_bytes\":");
        write_cost(w, &d.alloc_bytes);
        w.push_raw(",\"peak_live_bytes\":");
        write_cost(w, &d.peak_live_bytes);
        w.push_char('}');
    }
    w.push_char(']');
}

fn push_opt_pct(w: &mut JsonWriter, pct: Option<Percent>) {
    match pct {
        Some(p) => w.push_raw(&p.decimal()),
        None => w.push_null(),
    }
}

impl ProfileDiff {
    /// Canonical JSON plus a newline.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_bool(self.ok);
        w.push_raw(",\"base_export\":");
        w.push_str(&self.base_export);
        w.push_raw(",\"head_export\":");
        w.push_str(&self.head_export);
        w.push_raw(",\"same_program\":");
        w.push_bool(self.same_program);
        w.push_raw(",\"fuel\":");
        write_cost(&mut w, &self.fuel);
        w.push_raw(",\"memory\":");
        write_cost(&mut w, &self.memory);
        w.push_raw(",\"instructions\":");
        write_cost(&mut w, &self.instructions);
        w.push_raw(",\"fuel_regressed\":");
        w.push_bool(self.fuel_regressed);
        w.push_raw(",\"memory_regressed\":");
        w.push_bool(self.memory_regressed);
        w.push_raw(",\"max_fuel_regression_pct\":");
        push_opt_pct(&mut w, self.thresholds.max_fuel_regression);
        w.push_raw(",\"max_memory_regression_pct\":");
        push_opt_pct(&mut w, self.thresholds.max_memory_regression);
        w.push_raw(",\"regressions\":");
        write_deltas(&mut w, &self.regressions);
        w.push_raw(",\"improvements\":");
        write_deltas(&mut w, &self.improvements);
        w.push_raw(",\"unchanged\":");
        w.push_u64(u64::try_from(self.unchanged).unwrap_or(u64::MAX));
        w.push_raw("}\n");
        w.into_string()
    }
}

// -------------------------------------------------------------------------------------------
// Formatting helpers
// -------------------------------------------------------------------------------------------

/// `part / whole` as a percentage with two decimals (`12.34%`), `0.00%` when `whole` is 0.
pub fn percent_of(part: u64, whole: u64) -> String {
    if whole == 0 {
        return String::from("0.00%");
    }
    let hundredths = u128::from(part)
        .saturating_mul(10_000)
        .checked_div(u128::from(whole))
        .unwrap_or(0);
    let whole_part = hundredths.checked_div(100).unwrap_or(0);
    let frac = hundredths.checked_rem(100).unwrap_or(0);
    format!("{whole_part}.{frac:02}%")
}

/// Human-readable byte count (`512 B`, `1.5 KiB`, `2.25 MiB`), exact and deterministic.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut scale: u64 = 1024;
    let mut unit = "KiB";
    let last = UNITS.len().saturating_sub(1);
    for (i, name) in UNITS.iter().enumerate() {
        let next = scale.saturating_mul(1024);
        unit = name;
        if bytes < next || i == last {
            break;
        }
        scale = next;
    }
    let hundredths = u128::from(bytes)
        .saturating_mul(100)
        .checked_div(u128::from(scale))
        .unwrap_or(0);
    let whole = hundredths.checked_div(100).unwrap_or(0);
    let frac = hundredths.checked_rem(100).unwrap_or(0);
    let mut text = format!("{whole}.{frac:02}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    format!("{text} {unit}")
}

// -------------------------------------------------------------------------------------------
// HTML flame graph
// -------------------------------------------------------------------------------------------

#[derive(Default)]
struct Tree {
    self_fuel: u64,
    calls: u64,
    alloc: u64,
    peak: u64,
    children: BTreeMap<String, Self>,
}

impl Tree {
    fn insert(&mut self, stack: &StackProfile) {
        let mut node = self;
        for name in &stack.path {
            node = node.children.entry(name.clone()).or_default();
        }
        node.self_fuel = node.self_fuel.saturating_add(stack.self_fuel);
        node.calls = node.calls.saturating_add(stack.calls);
        node.alloc = node.alloc.saturating_add(stack.alloc_bytes);
        node.peak = node.peak.max(stack.peak_live_bytes);
    }

    fn inclusive(&self) -> u64 {
        self.children
            .values()
            .fold(self.self_fuel, |sum, c| sum.saturating_add(c.inclusive()))
    }

    fn write_json(&self, name: &str, w: &mut JsonWriter, depth: usize) {
        w.push_raw("{\"n\":");
        w.push_str(name);
        w.push_raw(",\"s\":");
        w.push_u64(self.self_fuel);
        w.push_raw(",\"v\":");
        w.push_u64(self.inclusive());
        w.push_raw(",\"c\":");
        w.push_u64(self.calls);
        w.push_raw(",\"a\":");
        w.push_u64(self.alloc);
        w.push_raw(",\"p\":");
        w.push_u64(self.peak);
        w.push_raw(",\"k\":[");
        if depth < MAX_FLAME_DEPTH {
            for (i, (child_name, child)) in self.children.iter().enumerate() {
                if i > 0 {
                    w.push_char(',');
                }
                child.write_json(child_name, w, depth.saturating_add(1));
            }
        }
        w.push_raw("]}");
    }
}

/// Deepest call-stack level drawn by the flame graph.
const MAX_FLAME_DEPTH: usize = 256;

fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// JSON safe to embed in a `<script>` element (`<` escaped as `\u003c`; it only occurs in
/// strings).
fn script_safe(json: &str) -> String {
    json.replace('<', "\\u003c")
}

const FLAME_CSS: &str = r"
:root{--bg:#fbfaf7;--fg:#1d1b18;--muted:#6b665d;--panel:#ffffff;--border:#e3ded4;--accent:#b4441b;--match:#2f6fdf;--tip:#1d1b18;--tipfg:#fbfaf7;--l:62%}
@media (prefers-color-scheme:dark){:root:not([data-theme=light]){--bg:#14130f;--fg:#ece7dc;--muted:#a39d90;--panel:#1d1b17;--border:#34302a;--accent:#f08a5d;--match:#7aa7ff;--tip:#ece7dc;--tipfg:#14130f;--l:42%}}
:root[data-theme=dark]{--bg:#14130f;--fg:#ece7dc;--muted:#a39d90;--panel:#1d1b17;--border:#34302a;--accent:#f08a5d;--match:#7aa7ff;--tip:#ece7dc;--tipfg:#14130f;--l:42%}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--fg);font:14px/1.45 ui-sans-serif,system-ui,-apple-system,'Segoe UI',sans-serif}
main{max-width:1200px;margin:0 auto;padding:24px 16px 48px}
h1{font-size:20px;margin:0 0 4px}
h2{font-size:15px;margin:28px 0 8px}
.sub{color:var(--muted);margin:0 0 16px;word-break:break-all}
.stats{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:8px;margin:0 0 16px}
.stat{background:var(--panel);border:1px solid var(--border);border-radius:8px;padding:8px 10px}
.stat b{display:block;font-size:16px;font-variant-numeric:tabular-nums}
.stat span{color:var(--muted);font-size:12px}
.bar{display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin:0 0 8px}
input[type=search]{flex:1 1 220px;min-width:0;padding:6px 10px;border-radius:6px;border:1px solid var(--border);background:var(--panel);color:var(--fg);font:inherit}
button{padding:6px 12px;border-radius:6px;border:1px solid var(--border);background:var(--panel);color:var(--fg);font:inherit;cursor:pointer}
#crumbs,#matched{color:var(--muted);font-size:12px}
#flame{position:relative;width:100%;overflow:hidden;background:var(--panel);border:1px solid var(--border);border-radius:8px}
.f{position:absolute;height:20px;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;font:12px/20px ui-monospace,SFMono-Regular,Menlo,monospace;padding:0 4px;color:#1d1b18;border-right:1px solid var(--panel);border-bottom:1px solid var(--panel);cursor:pointer}
.f.m{outline:2px solid var(--match);outline-offset:-2px}
.f.dim{opacity:.35}
#tip{position:fixed;pointer-events:none;background:var(--tip);color:var(--tipfg);padding:8px 10px;border-radius:6px;font-size:12px;line-height:1.5;max-width:340px;display:none;z-index:2}
#tip b{display:block;font-size:13px;word-break:break-all}
.tbl{overflow-x:auto;border:1px solid var(--border);border-radius:8px;background:var(--panel)}
table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}
th,td{text-align:right;padding:6px 10px;border-bottom:1px solid var(--border);white-space:nowrap}
th:first-child,td:first-child{text-align:left}
th{color:var(--muted);font-weight:600;font-size:12px}
tr:last-child td{border-bottom:0}
";

const FLAME_JS: &str = r"
(function(){
var data=JSON.parse(document.getElementById('profile-data').textContent);
var root=data.tree,total=root.v||1,ROW=21;
var flame=document.getElementById('flame'),tip=document.getElementById('tip');
var search=document.getElementById('search'),crumbs=document.getElementById('crumbs'),matched=document.getElementById('matched');
var zoom=[root];
function hue(name){var h=0;for(var i=0;i<name.length;i++){h=(h*31+name.charCodeAt(i))>>>0}return h}
function color(name){var h=hue(name);return 'hsl('+(8+h%42)+','+(62+h%20)+'%,var(--l))'}
function pct(v){return (v*100/total).toFixed(2)+'%'}
function bytes(b){if(b<1024)return b+' B';var u=['KiB','MiB','GiB','TiB'],i=-1;do{b/=1024;i++}while(b>=1024&&i<3);return b.toFixed(2).replace(/\.?0+$/,'')+' '+u[i]}
function depth(n){var d=0;for(var i=0;i<n.k.length;i++){d=Math.max(d,depth(n.k[i]))}return d+1}
function render(){
  var top=zoom[zoom.length-1];flame.innerHTML='';
  var rows=Math.min(depth(top),256);flame.style.height=(rows*ROW+zoom.length*0)+'px';
  var q=search.value.trim().toLowerCase(),hit=0;
  function draw(n,d,x,w,inMatch){
    if(w<0.0005)return;
    var el=document.createElement('div');el.className='f';
    el.style.left=(x*100)+'%';el.style.width=(w*100)+'%';el.style.top=(d*ROW)+'px';
    el.style.background=color(n.n);el.textContent=n.n;
    var m=q&&n.n.toLowerCase().indexOf(q)>=0;
    if(m){el.className+=' m';if(!inMatch)hit+=n.v}
    else if(q&&!inMatch)el.className+=' dim';
    el.onmousemove=function(e){show(n,e)};el.onmouseleave=function(){tip.style.display='none'};
    el.onclick=function(){focus(n)};
    flame.appendChild(el);
    var cx=x;for(var i=0;i<n.k.length;i++){var c=n.k[i],cw=top.v?w*c.v/n.v:0;draw(c,d+1,cx,cw,inMatch||m);cx+=cw}
  }
  if(top.v>0)draw(top,0,0,1,false);
  crumbs.textContent=zoom.map(function(n){return n.n}).join(' \u203a ');
  matched.textContent=q?('matched '+pct(hit)+' of total fuel'):'';
}
function path(target){var out=[];function walk(n,acc){acc.push(n);if(n===target){out=acc.slice();return true}for(var i=0;i<n.k.length;i++){if(walk(n.k[i],acc))return true}acc.pop();return false}walk(root,[]);return out}
function focus(n){zoom=path(n);if(!zoom.length)zoom=[root];render()}
function show(n,e){
  tip.innerHTML='';var b=document.createElement('b');b.textContent=n.n;tip.appendChild(b);
  var lines=['self fuel: '+n.s.toLocaleString()+' ('+pct(n.s)+')','inclusive fuel: '+n.v.toLocaleString()+' ('+pct(n.v)+')','calls: '+n.c.toLocaleString(),'allocated: '+bytes(n.a),'peak live: '+bytes(n.p)];
  for(var i=0;i<lines.length;i++){var s=document.createElement('div');s.textContent=lines[i];tip.appendChild(s)}
  tip.style.display='block';
  var x=e.clientX+14,y=e.clientY+14,r=tip.getBoundingClientRect();
  if(x+r.width>window.innerWidth-8)x=Math.max(8,e.clientX-r.width-14);
  if(y+r.height>window.innerHeight-8)y=Math.max(8,e.clientY-r.height-14);
  tip.style.left=x+'px';tip.style.top=y+'px';
}
document.getElementById('reset').onclick=function(){zoom=[root];search.value='';render()};
search.oninput=render;
render();
})();
";

/// Render `report` as a self-contained, interactive HTML flame graph.
///
/// The page loads no external resources. Hover a frame for its self and inclusive fuel,
/// share of the total, calls, allocation, and peak live memory; click to zoom; type to
/// highlight matching frames.
pub fn render_flamegraph_html(report: &ProfileReport) -> String {
    let mut tree = Tree::default();
    for stack in &report.stacks {
        tree.insert(stack);
    }
    let root_name = format!("all ({})", report.export);
    let mut w = JsonWriter::new();
    w.push_raw("{\"tree\":");
    tree.write_json(&root_name, &mut w, 0);
    w.push_char('}');
    let data = script_safe(w.as_str());

    let title = format!("Morrow profile: {}", report.export);
    let args = if report.args.is_empty() {
        String::from("no arguments")
    } else {
        format!("args: {}", report.args.join(", "))
    };
    let mut html = String::new();
    html.push_str("<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    let _ = writeln!(html, "<title>{}</title>", html_escape(&title));
    let _ = writeln!(html, "<style>{FLAME_CSS}</style>\n</head>\n<body>\n<main>");
    let _ = writeln!(html, "<h1>{}</h1>", html_escape(&title));
    let _ = writeln!(
        html,
        "<p class=\"sub\">{} · {} mode · program {}</p>",
        html_escape(&args),
        report.mode.as_str(),
        html_escape(&report.program_sha256)
    );
    html.push_str("<div class=\"stats\">\n");
    let stats: [(&str, String); 5] = [
        ("total fuel", report.total_fuel.to_string()),
        ("peak memory", format_bytes(report.mem_peak)),
        ("instructions", report.instructions.to_string()),
        ("host calls", report.host_calls.to_string()),
        ("outcome", report.outcome.describe()),
    ];
    for (label, value) in stats {
        let _ = writeln!(
            html,
            "<div class=\"stat\"><b>{}</b><span>{label}</span></div>",
            html_escape(&value)
        );
    }
    html.push_str("</div>\n<h2>Flame graph</h2>\n");
    html.push_str(
        "<div class=\"bar\"><input id=\"search\" type=\"search\" placeholder=\"Highlight functions…\" aria-label=\"Search functions\">\
         <button id=\"reset\" type=\"button\">Reset zoom</button><span id=\"matched\"></span></div>\n",
    );
    html.push_str("<div id=\"crumbs\"></div>\n<div id=\"flame\"></div>\n<div id=\"tip\"></div>\n");
    html.push_str("<h2>Functions</h2>\n<div class=\"tbl\"><table>\n");
    html.push_str(
        "<tr><th>function</th><th>calls</th><th>self fuel</th><th>self %</th><th>inclusive fuel</th>\
         <th>inclusive %</th><th>allocated</th><th>peak live</th></tr>\n",
    );
    for f in &report.functions {
        let _ = writeln!(
            html,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            html_escape(&f.name),
            f.calls,
            f.self_fuel,
            percent_of(f.self_fuel, report.total_fuel),
            f.inclusive_fuel,
            percent_of(f.inclusive_fuel, report.total_fuel),
            format_bytes(f.alloc_bytes),
            format_bytes(f.peak_live_bytes)
        );
    }
    html.push_str("</table></div>\n");
    if !report.lines.is_empty() {
        html.push_str("<h2>Hot lines</h2>\n<div class=\"tbl\"><table>\n");
        html.push_str(
            "<tr><th>line</th><th>fuel</th><th>%</th><th>instructions</th><th>allocated</th></tr>\n",
        );
        for l in report.lines.iter().take(25) {
            let _ = writeln!(
                html,
                "<tr><td>{}:{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&l.source),
                l.line,
                l.fuel,
                percent_of(l.fuel, report.total_fuel),
                l.steps,
                format_bytes(l.alloc_bytes)
            );
        }
        html.push_str("</table></div>\n");
    }
    html.push_str("</main>\n");
    let _ = writeln!(
        html,
        "<script id=\"profile-data\" type=\"application/json\">{data}</script>"
    );
    let _ = writeln!(html, "<script>{FLAME_JS}</script>\n</body>\n</html>");
    html
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn percent_and_bytes_format_exactly() {
        assert_eq!(percent_of(1, 3), "33.33%");
        assert_eq!(percent_of(0, 0), "0.00%");
        assert_eq!(percent_of(5, 5), "100.00%");
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3 MiB");
    }

    #[test]
    fn html_escaping_and_script_safety() {
        assert_eq!(html_escape("<a&\"b'>"), "&lt;a&amp;&quot;b&#39;&gt;");
        assert_eq!(
            script_safe("{\"n\":\"</script>\"}"),
            "{\"n\":\"\\u003c/script>\"}"
        );
    }

    #[test]
    fn tree_inclusive_sums_children() {
        let mut tree = Tree::default();
        for (path, fuel) in [
            (vec!["main"], 3),
            (vec!["main", "f"], 5),
            (vec!["main", "g"], 2),
        ] {
            tree.insert(&StackProfile {
                path: path.into_iter().map(String::from).collect(),
                calls: 1,
                self_fuel: fuel,
                alloc_bytes: 0,
                peak_live_bytes: 0,
            });
        }
        assert_eq!(tree.inclusive(), 10);
        assert_eq!(tree.children.get("main").map(Tree::inclusive), Some(10));
    }
}
