//! Regression replay of production transcripts against modified programs, and structured
//! diffs between two recorded runs.
//!
//! [`replay_transcript`](crate::replay_transcript) proves a run reproduces bit for bit and
//! refuses any other program. This module answers a different question: *what changed* when a
//! modified program meets the same production traffic. [`replay_regression`] runs a new
//! program against the host replies recorded in a [`Transcript`], matching host calls in
//! order by canonical extern name and arguments and checking each recorded reply still fits
//! the extern's declared return type. It never fails on a divergence; it reports it in a
//! [`RegressionReport`] together with the old and new outcome and the exact fuel and memory
//! deltas.
//!
//! [`diff_transcripts`] compares two recorded runs directly: outcome, host-call sequence
//! (first divergent call), trap location when known, and cost deltas.
//!
//! Everything here is pure: no I/O, clocks, or randomness, and percentages are computed in
//! exact integer hundredths of a percent so reports are identical on every host.

use std::fmt;

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::{
    HostError, HostValue, Limits, MapKey, MapKeyType, RunStats, Trap, TypeDef, TypeRef, TypeTable,
};
use morrow_vm::{Host, HostCtx, Outcome, Vm};

use crate::schema::program_sha256;
use crate::transcript::{
    RecordedCall, RecordedOutcome, TRANSCRIPT_VERSION, Transcript, write_host_value,
};

/// Deepest value nesting checked against a return type before giving up as a mismatch.
const MAX_CONFORM_DEPTH: u32 = 256;

// -------------------------------------------------------------------------------------------
// Percentages
// -------------------------------------------------------------------------------------------

/// An exact percentage in hundredths of a percent (`1234` is `12.34%`).
///
/// Integer hundredths keep reports and threshold checks deterministic across hosts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Percent {
    hundredths: i64,
}

impl Percent {
    /// A percentage from hundredths of a percent.
    pub const fn from_hundredths(hundredths: i64) -> Self {
        Self { hundredths }
    }

    /// This percentage in hundredths of a percent.
    pub const fn hundredths(self) -> i64 {
        self.hundredths
    }

    /// Parse a non-negative decimal percentage with at most two fractional digits, such as
    /// `5`, `2.5`, `0.25`, or `10%`.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let text = text.strip_suffix('%').unwrap_or(text);
        let (whole, frac) = match text.split_once('.') {
            Some((_, "")) => return None,
            Some(parts) => parts,
            None => (text, ""),
        };
        if whole.is_empty() || frac.len() > 2 {
            return None;
        }
        if !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let whole: i64 = whole.parse().ok()?;
        let frac_value: i64 = if frac.is_empty() {
            0
        } else {
            let parsed: i64 = frac.parse().ok()?;
            if frac.len() == 1 {
                parsed.checked_mul(10)?
            } else {
                parsed
            }
        };
        whole
            .checked_mul(100)?
            .checked_add(frac_value)
            .map(Self::from_hundredths)
    }

    /// The change from `old` to `new` as a percentage of `old`, rounded toward zero.
    /// `None` when `old` is zero.
    pub fn change(old: u64, new: u64) -> Option<Self> {
        if old == 0 {
            return None;
        }
        let delta = i128::from(new).checked_sub(i128::from(old))?;
        let scaled = delta.checked_mul(10_000)?.checked_div(i128::from(old))?;
        Some(Self::from_hundredths(
            i64::try_from(scaled).unwrap_or(if scaled < 0 { i64::MIN } else { i64::MAX }),
        ))
    }

    /// Decimal text without a `%` sign, always with two fractional digits (`-1.50`).
    pub fn decimal(self) -> String {
        let sign = if self.hundredths < 0 { "-" } else { "" };
        let abs = self.hundredths.unsigned_abs();
        format!(
            "{sign}{}.{:02}",
            abs.checked_div(100).unwrap_or(0),
            abs.checked_rem(100).unwrap_or(0)
        )
    }

    /// Decimal text with an explicit sign for non-negative values (`+2.00`).
    pub fn signed_decimal(self) -> String {
        if self.hundredths < 0 {
            self.decimal()
        } else {
            format!("+{}", self.decimal())
        }
    }
}

impl fmt::Display for Percent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}%", self.decimal())
    }
}

// -------------------------------------------------------------------------------------------
// Shared report pieces
// -------------------------------------------------------------------------------------------

/// Exact change of one cost counter (`fuel_used` or `mem_peak`) between two runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostDelta {
    pub old: u64,
    pub new: u64,
    /// `new - old`, saturated to the `i64` range.
    pub delta: i64,
    /// `delta` as a percentage of `old`; `None` when `old` is zero.
    pub pct: Option<Percent>,
}

impl CostDelta {
    pub fn new(old: u64, new: u64) -> Self {
        let delta = i128::from(new)
            .checked_sub(i128::from(old))
            .and_then(|d| i64::try_from(d).ok())
            .unwrap_or(if new >= old { i64::MAX } else { i64::MIN });
        Self {
            old,
            new,
            delta,
            pct: Percent::change(old, new),
        }
    }

    /// Whether the counter grew by more than `max` percent of the old value. Any growth from
    /// zero exceeds every budget.
    pub fn exceeds(&self, max: Percent) -> bool {
        if self.new <= self.old {
            return false;
        }
        if self.old == 0 {
            return true;
        }
        // Exact: (new - old) * 10_000 > max_hundredths * old.
        let grown = i128::from(self.new)
            .saturating_sub(i128::from(self.old))
            .saturating_mul(10_000);
        let budget = i128::from(max.hundredths()).saturating_mul(i128::from(self.old));
        grown > budget
    }

    /// `old -> new (+delta, +pct%)`.
    pub fn describe(&self) -> String {
        let pct = self.pct.map_or_else(
            || String::from("n/a"),
            |p| format!("{}%", p.signed_decimal()),
        );
        let sign = if self.delta >= 0 { "+" } else { "" };
        format!("{} -> {} ({sign}{}, {pct})", self.old, self.new, self.delta)
    }

    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"old\":");
        w.push_u64(self.old);
        w.push_raw(",\"new\":");
        w.push_u64(self.new);
        w.push_raw(",\"delta\":");
        w.push_i64(self.delta);
        w.push_raw(",\"pct\":");
        match self.pct {
            Some(pct) => w.push_raw(&pct.decimal()),
            None => w.push_raw("null"),
        }
        w.push_char('}');
    }
}

/// Where a run trapped: the innermost frame of the trap's stack trace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrapLocation {
    pub func: String,
    pub module: Option<String>,
    pub line: u32,
    pub col: u32,
}

impl TrapLocation {
    /// The innermost frame of `trap`, if it has one.
    pub fn of(trap: &Trap) -> Option<Self> {
        trap.frames.first().map(|frame| Self {
            func: frame.func_name.clone(),
            module: frame.module.clone(),
            line: frame.line,
            col: frame.col,
        })
    }

    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"func\":");
        w.push_str(&self.func);
        if let Some(module) = &self.module {
            w.push_raw(",\"module\":");
            w.push_str(module);
        }
        w.push_raw(",\"line\":");
        w.push_u32(self.line);
        w.push_raw(",\"col\":");
        w.push_u32(self.col);
        w.push_char('}');
    }
}

impl fmt::Display for TrapLocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.module {
            Some(module) => write!(f, "{} ({module}:{}:{})", self.func, self.line, self.col),
            None => write!(f, "{} (line {}:{})", self.func, self.line, self.col),
        }
    }
}

/// How one side of a comparison ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub outcome: RecordedOutcome,
    /// Where the run trapped. Transcripts do not store trap locations, so this is known only
    /// for a run that was executed (or a recorded run its unchanged program reproduced).
    pub location: Option<TrapLocation>,
    pub stats: RunStats,
}

impl RunSummary {
    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"outcome\":");
        write_outcome(w, &self.outcome);
        w.push_raw(",\"location\":");
        write_location(w, self.location.as_ref());
        w.push_raw(",\"fuel_used\":");
        w.push_u64(self.stats.fuel_used);
        w.push_raw(",\"mem_peak\":");
        w.push_u64(self.stats.mem_peak);
        w.push_char('}');
    }
}

/// One host call: canonical extern name and argument values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallSite {
    pub extern_name: String,
    pub args: Vec<HostValue>,
}

impl CallSite {
    fn of(call: &RecordedCall) -> Self {
        Self {
            extern_name: call.extern_name.clone(),
            args: call.args.clone(),
        }
    }

    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"extern\":");
        w.push_str(&self.extern_name);
        w.push_raw(",\"args\":");
        write_values(w, &self.args);
        w.push_char('}');
    }
}

impl fmt::Display for CallSite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let args: Vec<String> = self.args.iter().map(HostValue::format_canonical).collect();
        write!(f, "{}({})", self.extern_name, args.join(", "))
    }
}

// -------------------------------------------------------------------------------------------
// Regression replay
// -------------------------------------------------------------------------------------------

/// Settings for [`replay_regression`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RegressionOptions {
    /// Run under these limits instead of the recorded ones (for example, more fuel for a
    /// program that is expected to do more work).
    pub limits: Option<Limits>,
    /// A changed value or trap does not fail the report's `ok` verdict.
    pub allow_output_change: bool,
    /// `fuel_used` may grow by at most this much before the run counts as regressed.
    pub max_fuel_regression: Option<Percent>,
    /// `mem_peak` may grow by at most this much before the run counts as regressed.
    pub max_memory_regression: Option<Percent>,
}

/// How the modified program's host calls departed from the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallDivergence {
    /// The new program made host call `index`, beyond the recorded calls.
    ExtraCall { index: usize, actual: CallSite },
    /// The new program finished without making recorded calls `index..` (`missing` of them).
    MissingCall {
        index: usize,
        expected: CallSite,
        missing: usize,
    },
    /// Host call `index` went to a different extern.
    ExternChanged {
        index: usize,
        expected: CallSite,
        actual: CallSite,
    },
    /// Host call `index` went to the same extern with different arguments.
    ArgsChanged {
        index: usize,
        extern_name: String,
        expected: Vec<HostValue>,
        actual: Vec<HostValue>,
    },
    /// The recorded reply of call `index` does not fit the extern's new return type.
    ReturnTypeMismatch {
        index: usize,
        extern_name: String,
        expected_type: String,
        reply: HostValue,
    },
}

impl CallDivergence {
    /// Index of the first host call that diverged.
    pub const fn index(&self) -> usize {
        match self {
            Self::ExtraCall { index, .. }
            | Self::MissingCall { index, .. }
            | Self::ExternChanged { index, .. }
            | Self::ArgsChanged { index, .. }
            | Self::ReturnTypeMismatch { index, .. } => *index,
        }
    }

    /// Stable machine-readable kind.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::ExtraCall { .. } => "extra_call",
            Self::MissingCall { .. } => "missing_call",
            Self::ExternChanged { .. } => "extern_changed",
            Self::ArgsChanged { .. } => "args_changed",
            Self::ReturnTypeMismatch { .. } => "return_type_mismatch",
        }
    }

    fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"kind\":");
        w.push_str(self.kind());
        w.push_raw(",\"index\":");
        w.push_u64(usize_u64(self.index()));
        match self {
            Self::ExtraCall { actual, .. } => {
                w.push_raw(",\"actual\":");
                actual.write_json(w);
            }
            Self::MissingCall {
                expected, missing, ..
            } => {
                w.push_raw(",\"expected\":");
                expected.write_json(w);
                w.push_raw(",\"missing\":");
                w.push_u64(usize_u64(*missing));
            }
            Self::ExternChanged {
                expected, actual, ..
            } => {
                w.push_raw(",\"expected\":");
                expected.write_json(w);
                w.push_raw(",\"actual\":");
                actual.write_json(w);
            }
            Self::ArgsChanged {
                extern_name,
                expected,
                actual,
                ..
            } => {
                w.push_raw(",\"extern\":");
                w.push_str(extern_name);
                w.push_raw(",\"expected_args\":");
                write_values(w, expected);
                w.push_raw(",\"actual_args\":");
                write_values(w, actual);
            }
            Self::ReturnTypeMismatch {
                extern_name,
                expected_type,
                reply,
                ..
            } => {
                w.push_raw(",\"extern\":");
                w.push_str(extern_name);
                w.push_raw(",\"expected_type\":");
                w.push_str(expected_type);
                w.push_raw(",\"reply\":");
                write_host_value(w, reply);
            }
        }
        w.push_raw(",\"message\":");
        w.push_str(&self.to_string());
        w.push_char('}');
    }
}

impl fmt::Display for CallDivergence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExtraCall { index, actual } => {
                write!(
                    f,
                    "host call #{index} {actual} was not recorded (extra call)"
                )
            }
            Self::MissingCall {
                index,
                expected,
                missing,
            } => write!(
                f,
                "recorded host call #{index} {expected} was never made ({missing} missing call(s))"
            ),
            Self::ExternChanged {
                index,
                expected,
                actual,
            } => write!(
                f,
                "host call #{index} changed extern: recorded {expected}, new program made {actual}"
            ),
            Self::ArgsChanged {
                index,
                extern_name,
                expected,
                actual,
            } => {
                let expected: Vec<String> =
                    expected.iter().map(HostValue::format_canonical).collect();
                let actual: Vec<String> = actual.iter().map(HostValue::format_canonical).collect();
                write!(
                    f,
                    "host call #{index} to `{extern_name}` changed arguments: recorded ({}), new program passed ({})",
                    expected.join(", "),
                    actual.join(", ")
                )
            }
            Self::ReturnTypeMismatch {
                index,
                extern_name,
                expected_type,
                reply,
            } => write!(
                f,
                "host call #{index} to `{extern_name}`: recorded reply {} does not fit the new return type {expected_type}",
                reply.format_canonical()
            ),
        }
    }
}

/// How the modified program's host calls compared with the recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCallComparison {
    /// Host calls in the recording.
    pub recorded: usize,
    /// Host calls the new program made that matched the recording, in order.
    pub matched: usize,
    /// The first divergence, if any.
    pub divergence: Option<CallDivergence>,
}

/// Overall verdict category of a regression replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegressionStatus {
    /// Same host calls, same outcome, and costs within budget.
    Pass,
    /// Same host calls, but the outcome changed or a cost budget was exceeded.
    Changed,
    /// The host calls diverged from the recording.
    Mismatch,
}

impl RegressionStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Changed => "changed",
            Self::Mismatch => "mismatch",
        }
    }
}

impl fmt::Display for RegressionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Result of replaying a recorded transcript against a (possibly modified) program.
#[allow(clippy::struct_excessive_bools)] // one flag per independent finding
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegressionReport {
    /// The export that was run.
    pub export: String,
    /// The program's digest differs from the one that was recorded.
    pub program_changed: bool,
    /// The run used different limits than the recording.
    pub limits_changed: bool,
    pub original: RunSummary,
    pub new: RunSummary,
    /// The value or trap (kind and message) differs.
    pub outcome_changed: bool,
    pub calls: HostCallComparison,
    pub fuel: CostDelta,
    pub memory: CostDelta,
    /// `fuel_used` grew beyond [`RegressionOptions::max_fuel_regression`].
    pub fuel_regressed: bool,
    /// `mem_peak` grew beyond [`RegressionOptions::max_memory_regression`].
    pub memory_regressed: bool,
    pub status: RegressionStatus,
    /// Gate verdict: no divergence, no cost regression, and no outcome change unless
    /// [`RegressionOptions::allow_output_change`] was set.
    pub ok: bool,
    /// The new run as a transcript: the matched calls with their recorded replies (and the
    /// divergent call, if any), the new outcome, and the new counters. Useful for diffing or
    /// re-baselining.
    pub new_transcript: Transcript,
}

/// Why a regression replay could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegressionError {
    UnsupportedVersion(u32),
    ExportNotFound(String),
}

impl fmt::Display for RegressionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedVersion(v) => write!(f, "unsupported transcript version {v}"),
            Self::ExportNotFound(name) => {
                write!(f, "export `{name}` recorded in the transcript not found")
            }
        }
    }
}

impl std::error::Error for RegressionError {}

/// Host that answers a modified program from a recording, tolerating divergence.
struct RegressionHost<'t> {
    program: &'t Program,
    calls: &'t [RecordedCall],
    next: usize,
    divergence: Option<CallDivergence>,
    /// Calls the new run made, for its transcript.
    made: Vec<RecordedCall>,
}

impl RegressionHost<'_> {
    fn diverge(&mut self, divergence: CallDivergence, site: CallSite) -> HostError {
        let message = format!(
            "regression replay diverged at host call #{} ({})",
            divergence.index(),
            divergence.kind()
        );
        self.made.push(RecordedCall {
            extern_name: site.extern_name,
            args: site.args,
            host_fuel: 0,
            reply: Err(message.clone()),
        });
        self.divergence = Some(divergence);
        HostError::new(message)
    }
}

impl Host for RegressionHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        if self.divergence.is_some() {
            return Err(HostError::new("regression replay already diverged"));
        }
        let ext = usize::try_from(extern_idx)
            .ok()
            .and_then(|idx| self.program.externs.get(idx));
        let name = ext.map_or_else(
            || format!("<extern {extern_idx}>"),
            |ext| ext.qualified_name.clone(),
        );
        let index = self.next;
        let actual = CallSite {
            extern_name: name,
            args: args.to_vec(),
        };
        let Some(recorded) = self.calls.get(index) else {
            let divergence = CallDivergence::ExtraCall {
                index,
                actual: actual.clone(),
            };
            return Err(self.diverge(divergence, actual));
        };
        if recorded.extern_name != actual.extern_name {
            let divergence = CallDivergence::ExternChanged {
                index,
                expected: CallSite::of(recorded),
                actual: actual.clone(),
            };
            return Err(self.diverge(divergence, actual));
        }
        if recorded.args != actual.args {
            let divergence = CallDivergence::ArgsChanged {
                index,
                extern_name: actual.extern_name.clone(),
                expected: recorded.args.clone(),
                actual: actual.args.clone(),
            };
            return Err(self.diverge(divergence, actual));
        }
        if let (Ok(reply), Some(ext)) = (&recorded.reply, ext)
            && !conforms(reply, &ext.sig.ret, &self.program.types, 0)
        {
            let divergence = CallDivergence::ReturnTypeMismatch {
                index,
                extern_name: actual.extern_name.clone(),
                expected_type: ext.sig.ret.display_with(&self.program.types),
                reply: reply.clone(),
            };
            return Err(self.diverge(divergence, actual));
        }
        self.next = index.saturating_add(1);
        self.made.push(recorded.clone());
        if ctx.charge_fuel(recorded.host_fuel).is_err() {
            // The VM reports `OutOfFuel` regardless of this reply.
            return Err(HostError::new("out of fuel"));
        }
        recorded.reply.clone().map_err(HostError::new)
    }
}

/// Whether `value` has the runtime shape of `ty` (mirrors the VM's host value import).
pub(crate) fn conforms(value: &HostValue, ty: &TypeRef, types: &TypeTable, depth: u32) -> bool {
    if depth > MAX_CONFORM_DEPTH {
        return false;
    }
    let next = depth.saturating_add(1);
    let all = |values: &[HostValue], tys: &mut dyn Iterator<Item = &TypeRef>| {
        values.iter().all(|v| {
            tys.next()
                .is_some_and(|field_ty| conforms(v, field_ty, types, next))
        })
    };
    match (ty, value) {
        (TypeRef::Unit, HostValue::Unit)
        | (TypeRef::Bool, HostValue::Bool(_))
        | (TypeRef::Int, HostValue::Int(_))
        | (TypeRef::String, HostValue::String(_)) => true,
        (TypeRef::Float, HostValue::Float(f)) => f.is_finite(),
        (TypeRef::List(inner), HostValue::List(items)) => {
            items.iter().all(|item| conforms(item, inner, types, next))
        }
        (TypeRef::Map(key_ty, val_ty), HostValue::Map(entries)) => {
            let mut prev: Option<&MapKey> = None;
            for (key, val) in entries {
                let key_ok = matches!(
                    (key_ty, key),
                    (MapKeyType::Int, MapKey::Int(_)) | (MapKeyType::String, MapKey::String(_))
                );
                if !key_ok || prev.is_some_and(|p| p >= key) || !conforms(val, val_ty, types, next)
                {
                    return false;
                }
                prev = Some(key);
            }
            true
        }
        (
            TypeRef::Option(inner),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Option" => match (variant_name.as_str(), fields.as_slice()) {
            ("None", []) => true,
            ("Some", [payload]) => conforms(payload, inner, types, next),
            _ => false,
        },
        (
            TypeRef::Result(ok, err),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Result" => match (variant_name.as_str(), fields.as_slice()) {
            ("Ok", [payload]) => conforms(payload, ok, types, next),
            ("Err", [payload]) => conforms(payload, err, types, next),
            _ => false,
        },
        (TypeRef::Record(id), HostValue::Record { type_name, fields }) => {
            let Some(TypeDef::Record { name, fields: defs }) = types.get(*id) else {
                return false;
            };
            name == type_name
                && defs.len() == fields.len()
                && all(fields, &mut defs.iter().map(|d| &d.ty))
        }
        (
            TypeRef::Enum(id),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) => {
            let Some(TypeDef::Enum { name, variants }) = types.get(*id) else {
                return false;
            };
            name == type_name
                && variants.iter().any(|def| {
                    &def.name == variant_name
                        && def.payload.len() == fields.len()
                        && all(fields, &mut def.payload.iter())
                })
        }
        _ => false,
    }
}

fn summarize(result: &Result<Outcome, Trap>) -> RunSummary {
    let (outcome, stats) = RecordedOutcome::from_result(result);
    RunSummary {
        outcome,
        location: result.as_ref().err().and_then(TrapLocation::of),
        stats,
    }
}

/// Replay `transcript` against a possibly modified `program` and report what changed.
///
/// The recorded export runs with the recorded arguments under the recorded limits (or
/// [`RegressionOptions::limits`]). Each host call the program makes is matched against the
/// next recorded call by canonical extern name and argument values, and the recorded reply
/// must fit the extern's current return type; a matching call is answered with the recorded
/// reply and host fuel. The first divergence stops the run with a `HostError` trap and is
/// reported in [`HostCallComparison::divergence`]; it is never an `Err`.
///
/// Unlike [`replay_transcript`](crate::replay_transcript), the program digest need not match.
pub fn replay_regression(
    program: &Program,
    transcript: &Transcript,
    options: &RegressionOptions,
) -> Result<RegressionReport, RegressionError> {
    if transcript.version != TRANSCRIPT_VERSION {
        return Err(RegressionError::UnsupportedVersion(transcript.version));
    }
    let (export_idx, _) = program
        .find_export(&transcript.export)
        .ok_or_else(|| RegressionError::ExportNotFound(transcript.export.clone()))?;
    let limits = options.limits.unwrap_or(transcript.limits);
    let mut host = RegressionHost {
        program,
        calls: &transcript.calls,
        next: 0,
        divergence: None,
        made: Vec::new(),
    };
    let result = Vm::new().call(program, &mut host, export_idx, &transcript.args, limits);
    let matched = host.next;
    let mut divergence = host.divergence;
    if divergence.is_none()
        && let Some(expected) = transcript.calls.get(matched)
    {
        divergence = Some(CallDivergence::MissingCall {
            index: matched,
            expected: CallSite::of(expected),
            missing: transcript.calls.len().saturating_sub(matched),
        });
    }

    let digest = program_sha256(program);
    let program_changed = digest != transcript.program_sha256;
    let limits_changed = limits != transcript.limits;
    let new = summarize(&result);
    let outcome_changed = new.outcome != transcript.outcome;
    // An unchanged program under unchanged limits that reproduced the recording trapped at
    // the same place, so the original location is known too.
    let reproduced = !program_changed
        && !limits_changed
        && divergence.is_none()
        && !outcome_changed
        && new.stats == transcript.stats;
    let original = RunSummary {
        outcome: transcript.outcome.clone(),
        location: if reproduced {
            new.location.clone()
        } else {
            None
        },
        stats: transcript.stats,
    };
    let fuel = CostDelta::new(transcript.stats.fuel_used, new.stats.fuel_used);
    let memory = CostDelta::new(transcript.stats.mem_peak, new.stats.mem_peak);
    let fuel_regressed = options
        .max_fuel_regression
        .is_some_and(|max| fuel.exceeds(max));
    let memory_regressed = options
        .max_memory_regression
        .is_some_and(|max| memory.exceeds(max));
    let status = if divergence.is_some() {
        RegressionStatus::Mismatch
    } else if outcome_changed || fuel_regressed || memory_regressed {
        RegressionStatus::Changed
    } else {
        RegressionStatus::Pass
    };
    let ok = divergence.is_none()
        && !fuel_regressed
        && !memory_regressed
        && (!outcome_changed || options.allow_output_change);
    let new_transcript = Transcript {
        version: TRANSCRIPT_VERSION,
        program_sha256: digest,
        export: transcript.export.clone(),
        args: transcript.args.clone(),
        limits,
        calls: host.made,
        outcome: new.outcome.clone(),
        stats: new.stats,
    };
    Ok(RegressionReport {
        export: transcript.export.clone(),
        program_changed,
        limits_changed,
        original,
        new,
        outcome_changed,
        calls: HostCallComparison {
            recorded: transcript.calls.len(),
            matched,
            divergence,
        },
        fuel,
        memory,
        fuel_regressed,
        memory_regressed,
        status,
        ok,
        new_transcript,
    })
}

impl RegressionReport {
    /// A structured diff between the recording and the new run, including trap locations.
    pub fn diff(&self, original: &Transcript) -> TranscriptDiff {
        let mut diff = diff_transcripts(original, &self.new_transcript);
        diff.old_location.clone_from(&self.original.location);
        diff.new_location.clone_from(&self.new.location);
        diff
    }

    /// Canonical JSON form of the report.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    /// Write the report as a JSON object.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"ok\":");
        w.push_bool(self.ok);
        w.push_raw(",\"status\":");
        w.push_str(self.status.as_str());
        w.push_raw(",\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"program_changed\":");
        w.push_bool(self.program_changed);
        w.push_raw(",\"limits_changed\":");
        w.push_bool(self.limits_changed);
        w.push_raw(",\"outcome_changed\":");
        w.push_bool(self.outcome_changed);
        w.push_raw(",\"original\":");
        self.original.write_json(w);
        w.push_raw(",\"new\":");
        self.new.write_json(w);
        w.push_raw(",\"calls\":{\"recorded\":");
        w.push_u64(usize_u64(self.calls.recorded));
        w.push_raw(",\"matched\":");
        w.push_u64(usize_u64(self.calls.matched));
        w.push_raw(",\"divergence\":");
        match &self.calls.divergence {
            Some(divergence) => divergence.write_json(w),
            None => w.push_raw("null"),
        }
        w.push_raw("},\"fuel\":");
        self.fuel.write_json(w);
        w.push_raw(",\"memory\":");
        self.memory.write_json(w);
        w.push_raw(",\"fuel_regressed\":");
        w.push_bool(self.fuel_regressed);
        w.push_raw(",\"memory_regressed\":");
        w.push_bool(self.memory_regressed);
        w.push_char('}');
    }
}

// -------------------------------------------------------------------------------------------
// Transcript diff
// -------------------------------------------------------------------------------------------

/// What differs at the first divergent host call of two runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallDiffKind {
    /// Only the new run made this call.
    Extra,
    /// Only the old run made this call.
    Missing,
    ExternChanged,
    ArgsChanged,
    /// Same call, different host reply.
    ReplyChanged,
    /// Same call and reply, different extra host fuel.
    HostFuelChanged,
}

impl CallDiffKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Extra => "extra_call",
            Self::Missing => "missing_call",
            Self::ExternChanged => "extern_changed",
            Self::ArgsChanged => "args_changed",
            Self::ReplyChanged => "reply_changed",
            Self::HostFuelChanged => "host_fuel_changed",
        }
    }
}

/// The first host call at which two runs differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallDiff {
    pub index: usize,
    pub kind: CallDiffKind,
    pub old: Option<RecordedCall>,
    pub new: Option<RecordedCall>,
}

/// Structured comparison of two recorded runs (old `a`, new `b`).
#[allow(clippy::struct_excessive_bools)] // one flag per independent finding
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptDiff {
    pub program_changed: bool,
    pub export_changed: bool,
    pub args_changed: bool,
    pub limits_changed: bool,
    pub old_export: String,
    pub new_export: String,
    pub old_outcome: RecordedOutcome,
    pub new_outcome: RecordedOutcome,
    /// The value or trap (kind and message) differs.
    pub outcome_changed: bool,
    /// Trap locations, when known (transcripts alone do not store them).
    pub old_location: Option<TrapLocation>,
    pub new_location: Option<TrapLocation>,
    pub old_calls: usize,
    pub new_calls: usize,
    /// The first divergent host call; `None` when the call sequences are identical.
    pub first_divergence: Option<CallDiff>,
    pub fuel: CostDelta,
    pub memory: CostDelta,
}

impl TranscriptDiff {
    /// Both trap locations are known and differ.
    pub fn location_changed(&self) -> bool {
        match (&self.old_location, &self.new_location) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        }
    }

    /// Nothing observable differs: same export, arguments, limits, host calls, outcome,
    /// trap location, and counters. The program digest alone may differ.
    pub fn is_identical(&self) -> bool {
        !self.export_changed
            && !self.args_changed
            && !self.limits_changed
            && !self.outcome_changed
            && !self.location_changed()
            && self.first_divergence.is_none()
            && self.fuel.delta == 0
            && self.memory.delta == 0
    }

    /// Canonical JSON form of the diff.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    /// Write the diff as a JSON object.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"identical\":");
        w.push_bool(self.is_identical());
        w.push_raw(",\"program_changed\":");
        w.push_bool(self.program_changed);
        w.push_raw(",\"export\":{\"old\":");
        w.push_str(&self.old_export);
        w.push_raw(",\"new\":");
        w.push_str(&self.new_export);
        w.push_raw(",\"changed\":");
        w.push_bool(self.export_changed);
        w.push_raw("},\"args_changed\":");
        w.push_bool(self.args_changed);
        w.push_raw(",\"limits_changed\":");
        w.push_bool(self.limits_changed);
        w.push_raw(",\"outcome\":{\"old\":");
        write_outcome(w, &self.old_outcome);
        w.push_raw(",\"new\":");
        write_outcome(w, &self.new_outcome);
        w.push_raw(",\"changed\":");
        w.push_bool(self.outcome_changed);
        w.push_raw("},\"trap_location\":{\"old\":");
        write_location(w, self.old_location.as_ref());
        w.push_raw(",\"new\":");
        write_location(w, self.new_location.as_ref());
        w.push_raw(",\"changed\":");
        w.push_bool(self.location_changed());
        w.push_raw("},\"calls\":{\"old\":");
        w.push_u64(usize_u64(self.old_calls));
        w.push_raw(",\"new\":");
        w.push_u64(usize_u64(self.new_calls));
        w.push_raw(",\"first_divergence\":");
        match &self.first_divergence {
            Some(diff) => {
                w.push_raw("{\"index\":");
                w.push_u64(usize_u64(diff.index));
                w.push_raw(",\"kind\":");
                w.push_str(diff.kind.as_str());
                w.push_raw(",\"old\":");
                write_call(w, diff.old.as_ref());
                w.push_raw(",\"new\":");
                write_call(w, diff.new.as_ref());
                w.push_char('}');
            }
            None => w.push_raw("null"),
        }
        w.push_raw("},\"fuel\":");
        self.fuel.write_json(w);
        w.push_raw(",\"memory\":");
        self.memory.write_json(w);
        w.push_char('}');
    }
}

fn first_call_divergence(old: &[RecordedCall], new: &[RecordedCall]) -> Option<CallDiff> {
    let len = old.len().max(new.len());
    (0..len).find_map(|index| {
        let (a, b) = (old.get(index), new.get(index));
        let kind = match (a, b) {
            (Some(a), Some(b)) => {
                if a.extern_name != b.extern_name {
                    CallDiffKind::ExternChanged
                } else if a.args != b.args {
                    CallDiffKind::ArgsChanged
                } else if a.reply != b.reply {
                    CallDiffKind::ReplyChanged
                } else if a.host_fuel != b.host_fuel {
                    CallDiffKind::HostFuelChanged
                } else {
                    return None;
                }
            }
            (Some(_), None) => CallDiffKind::Missing,
            (None, Some(_)) => CallDiffKind::Extra,
            (None, None) => return None,
        };
        Some(CallDiff {
            index,
            kind,
            old: a.cloned(),
            new: b.cloned(),
        })
    })
}

/// Compare two recorded runs: `a` is the old (baseline) run and `b` the new one.
///
/// Reports the outcome change, the first divergent host call with both sides, and exact
/// `fuel_used` and `mem_peak` deltas. Trap locations are `None` because transcripts do not
/// store them; [`RegressionReport::diff`] fills them for an executed run.
pub fn diff_transcripts(a: &Transcript, b: &Transcript) -> TranscriptDiff {
    TranscriptDiff {
        program_changed: a.program_sha256 != b.program_sha256,
        export_changed: a.export != b.export,
        args_changed: a.args != b.args,
        limits_changed: a.limits != b.limits,
        old_export: a.export.clone(),
        new_export: b.export.clone(),
        old_outcome: a.outcome.clone(),
        new_outcome: b.outcome.clone(),
        outcome_changed: a.outcome != b.outcome,
        old_location: None,
        new_location: None,
        old_calls: a.calls.len(),
        new_calls: b.calls.len(),
        first_divergence: first_call_divergence(&a.calls, &b.calls),
        fuel: CostDelta::new(a.stats.fuel_used, b.stats.fuel_used),
        memory: CostDelta::new(a.stats.mem_peak, b.stats.mem_peak),
    }
}

// -------------------------------------------------------------------------------------------
// JSON helpers
// -------------------------------------------------------------------------------------------

fn usize_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn write_values(w: &mut JsonWriter, values: &[HostValue]) {
    w.push_char('[');
    for (i, value) in values.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        write_host_value(w, value);
    }
    w.push_char(']');
}

/// `{"value":<tagged>}` or `{"trap":"Kind","message":"..."}`, as in transcripts.
fn write_outcome(w: &mut JsonWriter, outcome: &RecordedOutcome) {
    match outcome {
        RecordedOutcome::Value(value) => {
            w.push_raw("{\"value\":");
            write_host_value(w, value);
            w.push_char('}');
        }
        RecordedOutcome::Trap { kind, message } => {
            w.push_raw("{\"trap\":");
            w.push_str(kind.as_str());
            w.push_raw(",\"message\":");
            w.push_str(message);
            w.push_char('}');
        }
    }
}

fn write_location(w: &mut JsonWriter, location: Option<&TrapLocation>) {
    match location {
        Some(location) => location.write_json(w),
        None => w.push_raw("null"),
    }
}

fn write_call(w: &mut JsonWriter, call: Option<&RecordedCall>) {
    let Some(call) = call else {
        w.push_raw("null");
        return;
    };
    w.push_raw("{\"extern\":");
    w.push_str(&call.extern_name);
    w.push_raw(",\"args\":");
    write_values(w, &call.args);
    w.push_raw(",\"host_fuel\":");
    w.push_u64(call.host_fuel);
    match &call.reply {
        Ok(value) => {
            w.push_raw(",\"reply\":{\"ok\":");
            write_host_value(w, value);
        }
        Err(message) => {
            w.push_raw(",\"reply\":{\"err\":");
            w.push_str(message);
        }
    }
    w.push_raw("}}");
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use morrow_core::{FieldDef, TypeId, VariantDef};

    use super::*;

    #[test]
    fn percent_parses_and_formats_exactly() {
        for (text, hundredths) in [
            ("5", 500),
            ("2.5", 250),
            ("0.25", 25),
            ("10%", 1000),
            (" 0 ", 0),
            ("12.34", 1234),
        ] {
            assert_eq!(
                Percent::parse(text),
                Some(Percent::from_hundredths(hundredths))
            );
        }
        for bad in ["", "-1", "1.234", ".5", "abc", "1e3", "5.", "1.2.3"] {
            assert_eq!(Percent::parse(bad), None, "{bad}");
        }
        assert_eq!(Percent::from_hundredths(-150).decimal(), "-1.50");
        assert_eq!(Percent::from_hundredths(7).decimal(), "0.07");
        assert_eq!(Percent::from_hundredths(0).signed_decimal(), "+0.00");
        assert_eq!(Percent::from_hundredths(1234).to_string(), "12.34%");
        assert_eq!(Percent::from_hundredths(-5).signed_decimal(), "-0.05");
    }

    #[test]
    fn cost_delta_is_exact_and_saturating() {
        let grown = CostDelta::new(1200, 1260);
        assert_eq!(grown.delta, 60);
        assert_eq!(grown.pct, Some(Percent::from_hundredths(500)));
        assert!(grown.exceeds(Percent::from_hundredths(499)));
        assert!(!grown.exceeds(Percent::from_hundredths(500)));
        assert_eq!(grown.describe(), "1200 -> 1260 (+60, +5.00%)");

        let shrunk = CostDelta::new(3, 2);
        assert_eq!(shrunk.delta, -1);
        assert_eq!(shrunk.pct, Some(Percent::from_hundredths(-3333)));
        assert!(!shrunk.exceeds(Percent::from_hundredths(0)));
        assert_eq!(shrunk.describe(), "3 -> 2 (-1, -33.33%)");

        let from_zero = CostDelta::new(0, 1);
        assert_eq!(from_zero.pct, None);
        assert!(from_zero.exceeds(Percent::from_hundredths(1_000_000)));
        assert_eq!(from_zero.describe(), "0 -> 1 (+1, n/a)");

        let huge = CostDelta::new(0, u64::MAX);
        assert_eq!(huge.delta, i64::MAX);
        let tiny = CostDelta::new(u64::MAX, 0);
        assert_eq!(tiny.delta, i64::MIN);
        assert_eq!(tiny.pct, Some(Percent::from_hundredths(-10_000)));
    }

    fn table() -> TypeTable {
        let mut types = TypeTable::new();
        types
            .push(TypeDef::Record {
                name: String::from("shop.Item"),
                fields: vec![FieldDef {
                    name: String::from("qty"),
                    ty: TypeRef::Int,
                }],
            })
            .unwrap();
        types
            .push(TypeDef::Enum {
                name: String::from("shop.Kind"),
                variants: vec![
                    VariantDef {
                        name: String::from("Fruit"),
                        payload: Vec::new(),
                    },
                    VariantDef {
                        name: String::from("Weight"),
                        payload: vec![TypeRef::Float],
                    },
                ],
            })
            .unwrap();
        types
    }

    #[test]
    fn conformance_mirrors_host_import_rules() {
        let types = table();
        let record = TypeRef::Record(TypeId(2));
        let kind = TypeRef::Enum(TypeId(3));
        let item = |qty: HostValue| HostValue::Record {
            type_name: String::from("shop.Item"),
            fields: vec![qty],
        };
        let variant = |name: &str, fields: Vec<HostValue>| HostValue::Variant {
            type_name: String::from("shop.Kind"),
            variant_name: String::from(name),
            fields,
        };
        let some = |v: HostValue| HostValue::Variant {
            type_name: String::from("Option"),
            variant_name: String::from("Some"),
            fields: vec![v],
        };
        let ok_cases = [
            (HostValue::Unit, TypeRef::Unit),
            (HostValue::Float(1.5), TypeRef::Float),
            (item(HostValue::Int(1)), record.clone()),
            (variant("Fruit", Vec::new()), kind.clone()),
            (variant("Weight", vec![HostValue::Float(2.0)]), kind.clone()),
            (
                some(HostValue::Int(1)),
                TypeRef::Option(Box::new(TypeRef::Int)),
            ),
            (
                HostValue::Map(vec![
                    (MapKey::Int(1), HostValue::Bool(true)),
                    (MapKey::Int(2), HostValue::Bool(false)),
                ]),
                TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Bool)),
            ),
            (
                HostValue::List(vec![HostValue::String(String::from("a"))]),
                TypeRef::List(Box::new(TypeRef::String)),
            ),
        ];
        for (value, ty) in &ok_cases {
            assert!(conforms(value, ty, &types, 0), "{value:?} : {ty:?}");
        }
        let bad_cases = [
            (HostValue::Int(1), TypeRef::Float),
            (HostValue::Float(f64::NAN), TypeRef::Float),
            (item(HostValue::String(String::new())), record),
            (variant("Weight", Vec::new()), kind.clone()),
            (variant("Bogus", Vec::new()), kind),
            (
                HostValue::Map(vec![
                    (MapKey::Int(2), HostValue::Bool(true)),
                    (MapKey::Int(1), HostValue::Bool(false)),
                ]),
                TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Bool)),
            ),
            (
                HostValue::Map(vec![(MapKey::String(String::new()), HostValue::Unit)]),
                TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Unit)),
            ),
            (
                some(HostValue::Unit),
                TypeRef::Result(Box::new(TypeRef::Unit), Box::new(TypeRef::Unit)),
            ),
            (HostValue::Unit, TypeRef::Record(TypeId(99))),
        ];
        for (value, ty) in &bad_cases {
            assert!(!conforms(value, ty, &types, 0), "{value:?} : {ty:?}");
        }
    }
}
