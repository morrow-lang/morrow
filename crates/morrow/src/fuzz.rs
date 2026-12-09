//! Deterministic input generation and shrinking for property tests.
//!
//! A property test is a `test "name"(x: Int, xs: List<String>) { ... }` block. The runner
//! generates its arguments from a *draw tape*: every random choice the generator makes is a
//! `u64` read from a `SplitMix64` stream and recorded on the tape. A tape replays to exactly
//! the same values, and any tape (also a truncated or edited one) replays to *valid* values:
//! draws past the end read as `0`, and every draw is reduced into its range before use.
//!
//! Shrinking therefore edits the tape, not the values. It deletes and zeroes chunks and
//! lowers single draws toward `0`, and keeps an edit when the regenerated arguments still
//! fail the same way. Because `0` always selects the simplest choice (stop a list, `None`,
//! `Ok`, the first variant with the fewest payloads, a small integer), smaller tapes mean
//! simpler inputs: shorter lists and strings, values near zero, and simpler variants. Maps
//! stay sorted with unique keys, and floats stay finite and canonical (never `NaN`, an
//! infinity, or `-0.0`), for every candidate.
//!
//! Everything here is pure and deterministic: no OS randomness, clock, or I/O. Each case's
//! stream is derived from `(seed, test name, case index)`, so adding a test never shifts the
//! cases of another, and any case can be reproduced on its own.

use std::collections::BTreeMap;

use morrow_core::{
    HostValue, MapKey, MapKeyType, RunStats, Trap, TrapKind, TypeDef, TypeRef, TypeTable,
};

use crate::transcript::Transcript;

/// Fixed default seed, so `morrow test` and CI runs are reproducible.
pub const DEFAULT_SEED: u64 = 0x5EED_0007;
/// Cases per property test in a plain `morrow test` run (a bounded sample).
pub const DEFAULT_SAMPLE_CASES: u64 = 16;
/// Cases per property test with `morrow test --fuzz`.
pub const DEFAULT_FUZZ_CASES: u64 = 256;
/// Maximum accepted shrink steps per failing property.
pub const DEFAULT_SHRINK_LIMIT: u64 = 200;

/// Hard cap on the draws one case may make; later draws read as `0`.
const MAX_DRAWS: usize = 1 << 16;
/// Total collection elements (list items, map entries, string characters) per case.
const ELEMENT_BUDGET: u32 = 2048;
/// Safety net against malformed type tables; real types nest far less deeply.
const MAX_GEN_DEPTH: u32 = 128;
/// Candidate runs allowed per accepted shrink step.
const ATTEMPTS_PER_STEP: u64 = 32;

/// How property tests are sampled and shrunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FuzzOptions {
    pub seed: u64,
    /// Cases generated per property test.
    pub cases: u64,
    /// Maximum accepted shrink steps for a failing property (`0` disables shrinking).
    pub shrink_limit: u64,
}

impl FuzzOptions {
    /// The bounded sample of a plain `morrow test` run.
    pub const fn sample() -> Self {
        Self {
            seed: DEFAULT_SEED,
            cases: DEFAULT_SAMPLE_CASES,
            shrink_limit: DEFAULT_SHRINK_LIMIT,
        }
    }

    /// The full budget of `morrow test --fuzz`.
    pub const fn fuzz() -> Self {
        Self {
            seed: DEFAULT_SEED,
            cases: DEFAULT_FUZZ_CASES,
            shrink_limit: DEFAULT_SHRINK_LIMIT,
        }
    }
}

impl Default for FuzzOptions {
    fn default() -> Self {
        Self::sample()
    }
}

/// A property test's failing case: the original input and the minimized one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzFailure {
    pub seed: u64,
    /// Index of the first failing case; it reproduces alone from `(seed, test, case_index)`.
    pub case_index: u64,
    /// Accepted shrink steps between `original_args` and `minimized_args`.
    pub shrink_steps: u64,
    pub original_args: Vec<HostValue>,
    pub minimized_args: Vec<HostValue>,
    /// `original_args` as a typed JSON array (filled in by the test runner).
    pub original_json: String,
    /// `minimized_args` as a typed JSON array (filled in by the test runner).
    pub minimized_json: String,
    /// The trap of the minimized case (same kind and location as the original failure).
    pub trap: Trap,
    /// Replayable record of the minimized case against the test runnable view
    /// ([`crate::testing::runnable_view`]); `None` if it could not be recorded.
    pub transcript: Option<Transcript>,
}

/// Outcome of sampling one property test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuzzReport {
    pub seed: u64,
    /// Cases that ran (discarded cases excluded).
    pub cases_run: u64,
    /// Cases whose arguments the VM refused at start (e.g. too large for the memory limit).
    pub discarded: u64,
    pub failure: Option<FuzzFailure>,
}

impl FuzzReport {
    /// Accepted shrink steps (`0` when the property passed).
    pub fn shrink_steps(&self) -> u64 {
        self.failure.as_ref().map_or(0, |f| f.shrink_steps)
    }
}

/// How one generated case ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseOutcome {
    Passed(RunStats),
    /// The VM refused the arguments at start; not a failure.
    Discarded,
    Failed(Trap),
}

// -------------------------------------------------------------------------------------------
// Random streams
// -------------------------------------------------------------------------------------------

/// `SplitMix64` (Steele, Lea, and Flood): a tiny, fast, well-mixed 64-bit generator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ z.wrapping_shr(30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z.wrapping_shr(27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z.wrapping_shr(31)
    }
}

/// Seed of the stream for case `case_index` of `test_name`.
///
/// Mixing the test name in keeps every test's cases independent of the others, and mixing
/// the index in lets any case be regenerated without generating the ones before it.
pub fn case_seed(seed: u64, test_name: &str, case_index: u64) -> u64 {
    // FNV-1a over the name.
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for byte in test_name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    let per_test = SplitMix64::new(seed ^ hash).next_u64();
    SplitMix64::new(per_test ^ case_index.wrapping_mul(0xD6E8_FEB8_6659_FD93)).next_u64()
}

/// Where draws come from: a live stream, or a recorded (possibly edited) tape.
enum Source<'t> {
    Stream(SplitMix64),
    Tape(&'t [u64]),
}

/// Draw source that records every draw, already reduced into its range.
struct Draws<'t> {
    source: Source<'t>,
    used: Vec<u64>,
    budget: u32,
}

impl<'t> Draws<'t> {
    const fn stream(seed: u64) -> Self {
        Self {
            source: Source::Stream(SplitMix64::new(seed)),
            used: Vec::new(),
            budget: ELEMENT_BUDGET,
        }
    }

    const fn tape(tape: &'t [u64]) -> Self {
        Self {
            source: Source::Tape(tape),
            used: Vec::new(),
            budget: ELEMENT_BUDGET,
        }
    }

    /// A draw in `0..n` (`n == 0` means the full `u64` range).
    ///
    /// The recorded value is the reduced one, so lowering a recorded draw lowers the
    /// choice it makes, and a recorded draw replays to itself.
    fn below(&mut self, n: u64) -> u64 {
        if self.used.len() >= MAX_DRAWS {
            return 0;
        }
        let raw = match &mut self.source {
            Source::Stream(rng) => rng.next_u64(),
            Source::Tape(tape) => tape.get(self.used.len()).copied().unwrap_or(0),
        };
        let value = raw.checked_rem(n).unwrap_or(raw);
        self.used.push(value);
        value
    }

    /// A full-range draw whose live value comes from `pick` (e.g. biased toward edge
    /// values); a tape draw is used as recorded.
    fn mapped(&mut self, pick: impl FnOnce(u64) -> u64) -> u64 {
        if self.used.len() >= MAX_DRAWS {
            return 0;
        }
        let value = match &mut self.source {
            Source::Stream(rng) => pick(rng.next_u64()),
            Source::Tape(tape) => tape.get(self.used.len()).copied().unwrap_or(0),
        };
        self.used.push(value);
        value
    }

    /// Whether a collection of `len` elements at nesting `depth` gets another element.
    ///
    /// A `0` draw stops, so zeroing a flag truncates the collection there.
    fn more(&mut self, len: usize, depth: u32) -> bool {
        let max: usize = match depth {
            0 => 32,
            1 => 12,
            2 => 6,
            _ => 3,
        };
        if len >= max || self.budget == 0 {
            return false;
        }
        let go = self.below(8) != 0;
        if go {
            self.budget = self.budget.saturating_sub(1);
        }
        go
    }
}

// -------------------------------------------------------------------------------------------
// Generation
// -------------------------------------------------------------------------------------------

/// Wide magnitudes that, with either sign, give `0`, `1`, `-1`, `i64::MAX`, and `i64::MIN`.
const WIDE_EDGES: [u64; 4] = [0, 1, (1 << 63) - 1, 1 << 63];
const FLOAT_EDGES: [f64; 10] = [
    0.0,
    1.0,
    -1.0,
    0.5,
    -0.5,
    f64::EPSILON,
    f64::MIN_POSITIVE,
    f64::MAX,
    f64::MIN,
    1.0e15,
];
const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const SPECIAL_CHARS: [char; 8] = [' ', '\n', '\t', '\r', '\0', '"', '\\', '\u{7f}'];

/// Zigzag decoding: `0, 1, 2, 3, 4, ..` to `0, -1, 1, -2, 2, ..`, so small draws are small
/// magnitudes.
fn zigzag(n: u64) -> i64 {
    let half = i64::try_from(n.wrapping_shr(1)).unwrap_or(i64::MAX);
    if n & 1 == 0 { half } else { !half }
}

fn pick<T: Copy>(items: &[T], draws: &mut Draws<'_>, fallback: T) -> T {
    let n = u64::try_from(items.len()).unwrap_or(0);
    let idx = usize::try_from(draws.below(n)).unwrap_or(0);
    items.get(idx).copied().unwrap_or(fallback)
}

/// An `Int` drawn as a magnitude and then a sign, so lowering either draw moves the value
/// toward zero (and a positive value never shrinks into a negative one).
fn gen_int(draws: &mut Draws<'_>) -> i64 {
    let magnitude = match draws.below(16) {
        0..=7 => draws.below(101),
        8..=12 => draws.below((1 << 16) + 1),
        _ => draws.mapped(|raw| {
            if raw & 7 < 4 {
                let idx = usize::try_from(raw.wrapping_shr(3) & 3).unwrap_or(0);
                WIDE_EDGES.get(idx).copied().unwrap_or(0)
            } else {
                raw.wrapping_shr(1)
            }
        }),
    };
    let negative = magnitude != 0 && draws.below(2) == 1;
    let clamped = i64::try_from(magnitude).unwrap_or(i64::MAX);
    if negative {
        // `-(2^63)` is `i64::MIN`; larger magnitudes clamp to it.
        if magnitude > (1 << 63) - 1 {
            i64::MIN
        } else {
            clamped.wrapping_neg()
        }
    } else {
        clamped
    }
}

fn small_i32(draws: &mut Draws<'_>, n: u64) -> i32 {
    i32::try_from(zigzag(draws.below(n))).unwrap_or(0)
}

/// A canonical finite float: never `NaN`, an infinity, or `-0.0`.
fn gen_float(draws: &mut Draws<'_>) -> f64 {
    let value = match draws.below(16) {
        0..=5 => f64::from(small_i32(draws, 201)),
        6..=7 => pick(&FLOAT_EDGES, draws, 0.0),
        8..=11 => {
            let numerator = f64::from(small_i32(draws, 1 << 21));
            let exponent = u32::try_from(draws.below(24)).unwrap_or(0);
            numerator / f64::from(1_u32.wrapping_shl(exponent))
        }
        _ => f64::from_bits(draws.below(0)),
    };
    if !value.is_finite() || value == 0.0 {
        0.0
    } else {
        value
    }
}

fn gen_char(draws: &mut Draws<'_>) -> char {
    match draws.below(16) {
        0..=9 => char::from(pick(ALNUM, draws, b'a')),
        10..=11 => {
            let code = u8::try_from(draws.below(95)).unwrap_or(0);
            char::from(code.saturating_add(0x20))
        }
        12 => pick(&SPECIAL_CHARS, draws, ' '),
        _ => {
            let code = u32::try_from(draws.below(0x11_0000)).unwrap_or(0);
            char::from_u32(code).unwrap_or('\u{FFFD}')
        }
    }
}

fn gen_string(draws: &mut Draws<'_>, depth: u32) -> String {
    let mut out = String::new();
    let mut len = 0_usize;
    while draws.more(len, depth) {
        len = len.saturating_add(1);
        out.push(gen_char(draws));
    }
    out
}

fn variant(type_name: &str, name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: type_name.to_owned(),
        variant_name: name.to_owned(),
        fields,
    }
}

struct Generator<'a, 't> {
    types: &'a TypeTable,
    draws: Draws<'t>,
}

impl Generator<'_, '_> {
    fn value(&mut self, ty: &TypeRef, depth: u32) -> Option<HostValue> {
        if depth > MAX_GEN_DEPTH {
            return None;
        }
        let next = depth.saturating_add(1);
        Some(match ty {
            TypeRef::Unit => HostValue::Unit,
            TypeRef::Bool => HostValue::Bool(self.draws.below(2) == 1),
            TypeRef::Int => HostValue::Int(gen_int(&mut self.draws)),
            TypeRef::Float => HostValue::Float(gen_float(&mut self.draws)),
            TypeRef::String => HostValue::String(gen_string(&mut self.draws, depth)),
            TypeRef::List(inner) => {
                let mut items = Vec::new();
                while self.draws.more(items.len(), depth) {
                    items.push(self.value(inner, next)?);
                }
                HostValue::List(items)
            }
            TypeRef::Map(key_ty, val_ty) => {
                let mut entries: BTreeMap<MapKey, HostValue> = BTreeMap::new();
                let mut len = 0_usize;
                while self.draws.more(len, depth) {
                    len = len.saturating_add(1);
                    let key = match key_ty {
                        MapKeyType::Int => MapKey::Int(gen_int(&mut self.draws)),
                        MapKeyType::String => MapKey::String(gen_string(&mut self.draws, next)),
                    };
                    let value = self.value(val_ty, next)?;
                    // The first entry for a key wins, so later draws never rewrite earlier
                    // ones and the map stays sorted with unique keys.
                    entries.entry(key).or_insert(value);
                }
                HostValue::Map(entries.into_iter().collect())
            }
            TypeRef::Option(inner) => {
                if self.draws.below(4) == 0 {
                    variant("Option", "None", Vec::new())
                } else {
                    let value = self.value(inner, next)?;
                    variant("Option", "Some", vec![value])
                }
            }
            TypeRef::Result(ok, err) => {
                if self.draws.below(2) == 0 {
                    let value = self.value(ok, next)?;
                    variant("Result", "Ok", vec![value])
                } else {
                    let value = self.value(err, next)?;
                    variant("Result", "Err", vec![value])
                }
            }
            TypeRef::Record(id) => {
                let Some(TypeDef::Record { name, fields }) = self.types.get(*id) else {
                    return None;
                };
                let mut values = Vec::with_capacity(fields.len());
                for field in fields {
                    values.push(self.value(&field.ty, next)?);
                }
                HostValue::Record {
                    type_name: name.clone(),
                    fields: values,
                }
            }
            TypeRef::Enum(id) => {
                let Some(TypeDef::Enum { name, variants }) = self.types.get(*id) else {
                    return None;
                };
                // Draw `0` selects the simplest variant: fewest payloads, then declaration
                // order.
                let mut order: Vec<usize> = (0..variants.len()).collect();
                order.sort_by_key(|&idx| variants.get(idx).map_or(0, |v| v.payload.len()));
                let chosen = pick(&order, &mut self.draws, 0);
                let def = variants.get(chosen)?;
                let mut values = Vec::with_capacity(def.payload.len());
                for payload in &def.payload {
                    values.push(self.value(payload, next)?);
                }
                variant(name, &def.name, values)
            }
        })
    }

    fn args(mut self, params: &[TypeRef]) -> Option<(Vec<HostValue>, Vec<u64>)> {
        let mut args = Vec::with_capacity(params.len());
        for ty in params {
            args.push(self.value(ty, 0)?);
        }
        Some((args, self.draws.used))
    }
}

/// Generate arguments for `params` from a live stream, returning them with their tape.
fn generate_from_seed(
    types: &TypeTable,
    params: &[TypeRef],
    stream_seed: u64,
) -> Option<(Vec<HostValue>, Vec<u64>)> {
    Generator {
        types,
        draws: Draws::stream(stream_seed),
    }
    .args(params)
}

/// Regenerate arguments from a (possibly edited) tape, returning them with the draws used.
pub fn generate_from_tape(
    types: &TypeTable,
    params: &[TypeRef],
    tape: &[u64],
) -> Option<(Vec<HostValue>, Vec<u64>)> {
    Generator {
        types,
        draws: Draws::tape(tape),
    }
    .args(params)
}

/// Arguments of case `case_index` of `test_name` under `seed`, with the case's draw tape.
pub fn generate_case(
    types: &TypeTable,
    params: &[TypeRef],
    seed: u64,
    test_name: &str,
    case_index: u64,
) -> Option<(Vec<HostValue>, Vec<u64>)> {
    generate_from_seed(types, params, case_seed(seed, test_name, case_index))
}

// -------------------------------------------------------------------------------------------
// Shrinking
// -------------------------------------------------------------------------------------------

/// What makes two failures "the same failure" while shrinking.
///
/// The trap kind plus the innermost source location, so shrinking never turns a failing
/// assertion into another assertion or an unrelated trap. Resource traps (fuel, memory,
/// call depth) can fire anywhere, so only their kind is compared.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FailureIdentity {
    kind: TrapKind,
    at: Option<(String, u32, u32)>,
}

impl FailureIdentity {
    fn of(trap: &Trap) -> Self {
        let located = !matches!(
            trap.kind,
            TrapKind::OutOfFuel | TrapKind::OutOfMemory | TrapKind::CallDepthExceeded
        );
        Self {
            kind: trap.kind,
            at: trap
                .frames
                .first()
                .filter(|_| located)
                .map(|f| (f.func_name.clone(), f.line, f.col)),
        }
    }
}

/// Shortlex order: shorter tapes first, then lexicographically smaller ones.
fn simpler(a: &[u64], b: &[u64]) -> bool {
    a.len() < b.len() || (a.len() == b.len() && a < b)
}

/// The current best failing case and the shrinking budget.
struct Shrink<'a, F> {
    types: &'a TypeTable,
    params: &'a [TypeRef],
    identity: FailureIdentity,
    run: F,
    best_tape: Vec<u64>,
    best_args: Vec<HostValue>,
    best_trap: Trap,
    steps: u64,
    attempts: u64,
    limit: u64,
}

impl<F: FnMut(&[HostValue]) -> CaseOutcome> Shrink<'_, F> {
    const fn exhausted(&self) -> bool {
        self.steps >= self.limit || self.attempts >= self.limit.saturating_mul(ATTEMPTS_PER_STEP)
    }

    /// Try a candidate tape; keep it if it is simpler and still fails the same way.
    fn try_tape(&mut self, candidate: &[u64]) -> bool {
        if self.exhausted() {
            return false;
        }
        self.attempts = self.attempts.saturating_add(1);
        let Some((args, used)) = generate_from_tape(self.types, self.params, candidate) else {
            return false;
        };
        if !simpler(&used, &self.best_tape) {
            return false;
        }
        match (self.run)(&args) {
            CaseOutcome::Failed(trap) if FailureIdentity::of(&trap) == self.identity => {
                self.best_tape = used;
                self.best_args = args;
                self.best_trap = trap;
                self.steps = self.steps.saturating_add(1);
                true
            }
            _ => false,
        }
    }

    fn delete_chunks(&mut self) {
        for size in [8_usize, 4, 3, 2, 1] {
            let mut start = self.best_tape.len().checked_sub(size);
            while let Some(i) = start {
                if self.exhausted() {
                    return;
                }
                let mut candidate = self.best_tape.clone();
                if i.saturating_add(size) <= candidate.len() {
                    candidate.drain(i..i.saturating_add(size));
                    if self.try_tape(&candidate) {
                        // Retry the same position against the shorter tape.
                        start = Some(i.min(self.best_tape.len().saturating_sub(size)));
                        if self.best_tape.len() < size {
                            break;
                        }
                        continue;
                    }
                }
                start = i.checked_sub(1);
            }
        }
    }

    fn zero_chunks(&mut self) {
        for size in [8_usize, 4, 2, 1] {
            let mut i = 0_usize;
            while i.saturating_add(size) <= self.best_tape.len() {
                if self.exhausted() {
                    return;
                }
                let end = i.saturating_add(size);
                let nonzero = self
                    .best_tape
                    .get(i..end)
                    .is_some_and(|chunk| chunk.iter().any(|&d| d != 0));
                if nonzero {
                    let mut candidate = self.best_tape.clone();
                    if let Some(chunk) = candidate.get_mut(i..end) {
                        chunk.fill(0);
                    }
                    self.try_tape(&candidate);
                }
                i = i.saturating_add(1);
            }
        }
    }

    /// Lower each draw toward `0`: try `0`, then binary-search the smallest failing value.
    fn minimize_draws(&mut self) {
        let mut i = 0_usize;
        while i < self.best_tape.len() {
            if self.exhausted() {
                return;
            }
            let Some(&current) = self.best_tape.get(i) else {
                break;
            };
            if current > 0 && !self.try_draw(i, 0) {
                let mut lo = 0_u64;
                let mut hi = current;
                while lo.saturating_add(1) < hi && !self.exhausted() {
                    let mid = lo.saturating_add(hi.saturating_sub(lo) / 2);
                    if self.try_draw(i, mid) {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
            }
            i = i.saturating_add(1);
        }
    }

    fn try_draw(&mut self, i: usize, value: u64) -> bool {
        let mut candidate = self.best_tape.clone();
        match candidate.get_mut(i) {
            Some(slot) => *slot = value,
            None => return false,
        }
        self.try_tape(&candidate)
    }

    fn run_passes(&mut self) {
        loop {
            let before = self.steps;
            self.delete_chunks();
            self.zero_chunks();
            self.minimize_draws();
            if self.steps == before || self.exhausted() {
                return;
            }
        }
    }
}

/// Run a property test: generate `options.cases` cases for `params`, run each with `run`,
/// and shrink the first failure.
///
/// `run` executes the test body with the given arguments. In the returned report,
/// `failure.transcript` is `None` and the JSON renderings are empty; the test runner fills
/// them in.
pub fn fuzz_property<F>(
    types: &TypeTable,
    params: &[TypeRef],
    test_name: &str,
    options: &FuzzOptions,
    mut run: F,
) -> (FuzzReport, RunStats)
where
    F: FnMut(&[HostValue]) -> CaseOutcome,
{
    let mut report = FuzzReport {
        seed: options.seed,
        cases_run: 0,
        discarded: 0,
        failure: None,
    };
    let mut peak = RunStats::default();
    for case_index in 0..options.cases {
        let Some((args, tape)) = generate_case(types, params, options.seed, test_name, case_index)
        else {
            report.discarded = report.discarded.saturating_add(1);
            continue;
        };
        match run(&args) {
            CaseOutcome::Passed(stats) => {
                report.cases_run = report.cases_run.saturating_add(1);
                peak.fuel_used = peak.fuel_used.max(stats.fuel_used);
                peak.mem_peak = peak.mem_peak.max(stats.mem_peak);
            }
            CaseOutcome::Discarded => {
                report.discarded = report.discarded.saturating_add(1);
            }
            CaseOutcome::Failed(trap) => {
                report.cases_run = report.cases_run.saturating_add(1);
                let mut shrink = Shrink {
                    types,
                    params,
                    identity: FailureIdentity::of(&trap),
                    run: &mut run,
                    best_tape: tape,
                    best_args: args.clone(),
                    best_trap: trap,
                    steps: 0,
                    attempts: 0,
                    limit: options.shrink_limit,
                };
                shrink.run_passes();
                let stats = shrink.best_trap.stats;
                report.failure = Some(FuzzFailure {
                    seed: options.seed,
                    case_index,
                    shrink_steps: shrink.steps,
                    original_args: args,
                    minimized_args: shrink.best_args,
                    original_json: String::new(),
                    minimized_json: String::new(),
                    trap: shrink.best_trap,
                    transcript: None,
                });
                return (report, stats);
            }
        }
    }
    (report, peak)
}

#[cfg(test)]
mod tests {
    use morrow_core::{FieldDef, VariantDef};

    use super::*;

    fn trap(kind: TrapKind, line: u32) -> Trap {
        Trap {
            kind,
            message: String::from("failed"),
            frames: vec![morrow_core::TrapFrame {
                func_id: 0,
                func_name: String::from("test t"),
                pc: 0,
                module: None,
                line,
                col: 1,
            }],
            omitted_frames: 0,
            stats: RunStats::default(),
        }
    }

    fn fuzz<F: FnMut(&[HostValue]) -> CaseOutcome>(
        types: &TypeTable,
        params: &[TypeRef],
        run: F,
    ) -> FuzzReport {
        fuzz_property(types, params, "t", &FuzzOptions::fuzz(), run).0
    }

    fn check(ok: bool) -> CaseOutcome {
        if ok {
            CaseOutcome::Passed(RunStats::default())
        } else {
            CaseOutcome::Failed(trap(TrapKind::AssertionFailed, 1))
        }
    }

    fn minimized(report: &FuzzReport) -> Vec<HostValue> {
        report.failure.as_ref().unwrap().minimized_args.clone()
    }

    #[test]
    fn splitmix_matches_reference_values() {
        // Reference outputs of SplitMix64 seeded with 1234567.
        let mut rng = SplitMix64::new(1_234_567);
        assert_eq!(rng.next_u64(), 6_457_827_717_110_365_317);
        assert_eq!(rng.next_u64(), 3_203_168_211_198_807_973);
    }

    #[test]
    fn cases_are_independent_of_other_tests_and_reproducible() {
        let a = case_seed(DEFAULT_SEED, "a", 3);
        assert_eq!(a, case_seed(DEFAULT_SEED, "a", 3));
        assert_ne!(a, case_seed(DEFAULT_SEED, "b", 3));
        assert_ne!(a, case_seed(DEFAULT_SEED, "a", 4));
        assert_ne!(a, case_seed(DEFAULT_SEED.wrapping_add(1), "a", 3));
    }

    #[test]
    fn tapes_replay_exactly_and_truncated_tapes_stay_valid() {
        let types = TypeTable::new();
        let params = [
            TypeRef::List(Box::new(TypeRef::Int)),
            TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Float)),
            TypeRef::Option(Box::new(TypeRef::String)),
        ];
        for case in 0..200 {
            let (args, tape) = generate_case(&types, &params, 7, "t", case).unwrap();
            let (again, used) = generate_from_tape(&types, &params, &tape).unwrap();
            assert_eq!(args, again);
            assert_eq!(tape, used);
            for cut in [0, tape.len() / 2] {
                let (short, _) = generate_from_tape(&types, &params, &tape[..cut]).unwrap();
                assert_eq!(short.len(), 3);
            }
        }
        let (empty, _) = generate_from_tape(&types, &params, &[]).unwrap();
        assert_eq!(empty[0], HostValue::List(Vec::new()));
        assert_eq!(empty[1], HostValue::Map(Vec::new()));
        assert_eq!(empty[2], variant("Option", "None", Vec::new()));
    }

    #[test]
    fn generated_values_are_canonical() {
        let types = TypeTable::new();
        let params = [
            TypeRef::Map(MapKeyType::Int, Box::new(TypeRef::Float)),
            TypeRef::List(Box::new(TypeRef::Float)),
        ];
        let mut saw_edge = false;
        for case in 0..500 {
            let (args, _) = generate_case(&types, &params, 99, "floats", case).unwrap();
            let HostValue::Map(entries) = &args[0] else {
                panic!("expected a map");
            };
            assert!(
                entries.windows(2).all(|w| w[0].0 < w[1].0),
                "sorted, unique keys"
            );
            let floats = entries.iter().map(|(_, v)| v).chain(match &args[1] {
                HostValue::List(items) => items.iter(),
                _ => panic!("expected a list"),
            });
            for value in floats {
                let HostValue::Float(f) = value else {
                    panic!("expected a float");
                };
                assert!(f.is_finite());
                assert_ne!(f.to_bits(), (-0.0_f64).to_bits());
                saw_edge |= f.to_bits() == f64::MAX.to_bits();
            }
        }
        assert!(saw_edge);
    }

    #[test]
    fn ints_include_edge_values() {
        let types = TypeTable::new();
        let mut seen = std::collections::BTreeSet::new();
        for case in 0..2000 {
            let (args, _) = generate_case(&types, &[TypeRef::Int], 1, "ints", case).unwrap();
            if let HostValue::Int(n) = args[0] {
                seen.insert(n);
            }
        }
        for edge in [0, 1, -1, i64::MAX, i64::MIN] {
            assert!(seen.contains(&edge), "missing {edge}");
        }
    }

    #[test]
    fn shrinks_int_to_the_boundary() {
        let types = TypeTable::new();
        let report = fuzz(&types, &[TypeRef::Int], |args| {
            check(!matches!(args[0], HostValue::Int(n) if n >= 1000))
        });
        assert_eq!(minimized(&report), vec![HostValue::Int(1000)]);
    }

    #[test]
    fn shrinks_list_to_the_smallest_counterexample() {
        let types = TypeTable::new();
        let ty = TypeRef::List(Box::new(TypeRef::Int));
        let report = fuzz(&types, &[ty], |args| {
            let HostValue::List(items) = &args[0] else {
                return check(true);
            };
            check(
                !items
                    .iter()
                    .any(|v| matches!(v, HostValue::Int(n) if *n > 10)),
            )
        });
        assert_eq!(
            minimized(&report),
            vec![HostValue::List(vec![HostValue::Int(11)])]
        );
    }

    #[test]
    fn shrinks_string_and_keeps_failure_identity() {
        let types = TypeTable::new();
        let report = fuzz(&types, &[TypeRef::String], |args| {
            let HostValue::String(s) = &args[0] else {
                return check(true);
            };
            if s.chars().count() >= 3 {
                CaseOutcome::Failed(trap(TrapKind::AssertionFailed, 1))
            } else if !s.is_empty() {
                // A different failure that must not replace the original one.
                CaseOutcome::Failed(trap(TrapKind::IndexOutOfBounds, 2))
            } else {
                check(true)
            }
        });
        let failure = report.failure.unwrap();
        assert_eq!(failure.trap.kind, TrapKind::AssertionFailed);
        assert_eq!(
            failure.minimized_args,
            vec![HostValue::String("aaa".into())]
        );
    }

    #[test]
    fn shrinks_records_and_enums_to_simplest_variants() {
        let mut types = TypeTable::new();
        let shape = types
            .push(TypeDef::Enum {
                name: String::from("Shape"),
                variants: vec![
                    VariantDef {
                        name: String::from("Rect"),
                        payload: vec![TypeRef::Int, TypeRef::Int],
                    },
                    VariantDef {
                        name: String::from("Dot"),
                        payload: Vec::new(),
                    },
                    VariantDef {
                        name: String::from("Circle"),
                        payload: vec![TypeRef::Int],
                    },
                ],
            })
            .unwrap();
        let point = types
            .push(TypeDef::Record {
                name: String::from("Item"),
                fields: vec![
                    FieldDef {
                        name: String::from("shape"),
                        ty: TypeRef::Enum(shape),
                    },
                    FieldDef {
                        name: String::from("tag"),
                        ty: TypeRef::Option(Box::new(TypeRef::Bool)),
                    },
                ],
            })
            .unwrap();
        // Fails whenever the shape carries a payload.
        let report = fuzz(&types, &[TypeRef::Record(point)], |args| {
            let HostValue::Record { fields, .. } = &args[0] else {
                return check(true);
            };
            check(!matches!(&fields[0], HostValue::Variant { fields, .. } if !fields.is_empty()))
        });
        let expected = HostValue::Record {
            type_name: String::from("Item"),
            fields: vec![
                variant("Shape", "Circle", vec![HostValue::Int(0)]),
                variant("Option", "None", Vec::new()),
            ],
        };
        assert_eq!(minimized(&report), vec![expected]);
    }

    #[test]
    fn shrinks_results_and_options() {
        let types = TypeTable::new();
        let ty = TypeRef::Result(
            Box::new(TypeRef::Int),
            Box::new(TypeRef::Option(Box::new(TypeRef::Int))),
        );
        // Fails for any `Err(Some(_))`.
        let report = fuzz(&types, &[ty], |args| {
            check(!matches!(
                &args[0],
                HostValue::Variant { variant_name, fields, .. }
                    if variant_name == "Err"
                        && matches!(&fields[0], HostValue::Variant { variant_name, .. } if variant_name == "Some")
            ))
        });
        let expected = variant(
            "Result",
            "Err",
            vec![variant("Option", "Some", vec![HostValue::Int(0)])],
        );
        assert_eq!(minimized(&report), vec![expected]);
    }

    #[test]
    fn passing_properties_and_discards_report_counts() {
        let types = TypeTable::new();
        let (report, _) = fuzz_property(
            &types,
            &[TypeRef::Int],
            "t",
            &FuzzOptions::sample(),
            |args| {
                if matches!(args[0], HostValue::Int(n) if n % 2 == 0) {
                    CaseOutcome::Discarded
                } else {
                    check(true)
                }
            },
        );
        assert!(report.failure.is_none());
        assert_eq!(report.cases_run + report.discarded, DEFAULT_SAMPLE_CASES);
        assert!(report.discarded > 0);
    }

    #[test]
    fn same_seed_same_failure() {
        let types = TypeTable::new();
        let params = [TypeRef::List(Box::new(TypeRef::String))];
        let run = |args: &[HostValue]| {
            check(!matches!(&args[0], HostValue::List(items) if items.len() > 4))
        };
        let a = fuzz(&types, &params, run);
        let b = fuzz(&types, &params, run);
        assert_eq!(a, b);
        assert!(a.failure.is_some());
    }
}
