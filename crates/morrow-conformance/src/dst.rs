//! Deterministic simulation testing (DST) harness.
//!
//! Everything here is driven by a seeded xorshift64 [`Rng`], so any failure is reproducible
//! from its seed alone (`MORROW_DST_SEED_START=<seed> MORROW_DST_SEEDS=1`).
//!
//! - **Workload 1** generates a random well-typed Morrow program per seed and checks
//!   formatter idempotency, AST invariance under formatting, compilation, bytecode
//!   round-tripping, VM execution with an empty arena afterwards, agreement with the
//!   independent [`crate::oracle`], and exact fuel / memory boundary fault injection. Safe
//!   programs guard every index and map lookup so most complete; every [`HAZARD_EVERY`]-th
//!   seed is an unguarded hazard program that keeps trap paths covered.
//! - **Workload 2** mutates valid encoded `.mrb` images, [`MUTANTS_PER_SEED`] per seed: raw
//!   byte edits, byte edits with the framing repaired or confined to uninterpreted payload
//!   (code words, frame fields, debug entries, constants), and structural program edits
//!   (opcodes, operands, jump targets, frames, signatures, constant and string pools, type
//!   references, export flags). Program edits must be accepted by `validate` exactly when
//!   `decode(encode(p))` accepts them, decoded images must re-encode canonically, and every
//!   export of every valid mutant runs on a planned ([`FastPlan`]) and an unplanned VM with
//!   identical results, within limits, and with an empty arena afterwards. Outcomes are
//!   counted per mutation kind and stage.
//! - **Workload 3** replays every generated program plus a seeded v0.2 base program
//!   (pipelines, lambdas, JSON, digests, patterns, host calls inside lambdas) through
//!   `Vm::start` + `Vm::resume` with single-instruction slices and with a random seeded
//!   slice in `2..=37` (host replies immediate or deferred through `Vm::provide`), and
//!   requires the exact value or trap, `fuel_used`, and `mem_peak` of a blocking call. It
//!   then starts a run, steps `1..=5` slices (sometimes stopping at a pending host call),
//!   cancels it, and requires an empty arena, an idle VM, and identical follow-up runs on
//!   the same VM. It also replays a seeded program shaped to hit the VM's guarded fast
//!   paths (fused loops, list-element branches, and scalar leaf calls), and drives a
//!   planned VM (with its [`FastPlan`]) and an unplanned VM in lockstep: every step result,
//!   trap call chain, recorded host-call sequence, and `MRCK` checkpoint must be identical,
//!   with `slice_fuel = 1`, a random slice, a mid-run checkpoint restore, and exact and
//!   random fuel and memory exhaustion.

use std::collections::BTreeMap;
use std::fmt;
use std::fmt::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};

use morrow::{
    CompileLimits, FastPlan, Host, HostCtx, HostError, HostReply, HostValue, Limits, NoopHost,
    Outcome, Program, RunStats, SourceId, SourceSet, Step, Trap, TrapKind, TypeRef, Vm, compile,
    compile_single, format_source,
};
use morrow_bytecode::opcode::MAX_OPERAND;
use morrow_bytecode::{ConstValue, Op, decode, decode_inst, encode, encode_inst};
use morrow_core::{MapKeyType, TypeId, USER_TYPE_START};
use morrow_syntax::ast::Module;

use crate::corpus::{HostMode, execute_detailed, execute_stepped};
use crate::oracle::{self, OracleConfig, OracleResult};
use crate::testhost::{TESTHOST_MODULE, TESTHOST_SOURCE, TesthostDispatch, deferred_reply};

/// Default number of seeds per workload when `MORROW_DST_SEEDS` is unset.
pub const DEFAULT_SEEDS: u64 = 250;

/// Execution limits for generated programs: generous enough that well-formed programs never
/// hit them, so any resource trap is itself suspicious and reported in the stats.
pub const DST_LIMITS: Limits = Limits {
    fuel: 5_000_000,
    memory_bytes: 16 * 1024 * 1024,
    call_depth: 64,
};

/// Limits for mutated bytecode images.
pub const FUZZ_LIMITS: Limits = Limits {
    fuel: 20_000,
    memory_bytes: 256 * 1024,
    call_depth: 32,
};

/// Seed range selected through `MORROW_DST_SEEDS` and `MORROW_DST_SEED_START`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DstConfig {
    pub start: u64,
    pub seeds: u64,
}

impl DstConfig {
    /// Read the seed range from the environment (defaults: start 0, 250 seeds).
    pub fn from_env() -> Self {
        let read = |name: &str| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        Self {
            start: read("MORROW_DST_SEED_START").unwrap_or(0),
            seeds: read("MORROW_DST_SEEDS").unwrap_or(DEFAULT_SEEDS),
        }
    }

    const fn range(self) -> std::ops::Range<u64> {
        self.start..self.start.saturating_add(self.seeds)
    }
}

/// A reproducible DST failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DstFailure {
    pub workload: &'static str,
    pub seed: u64,
    pub message: String,
    pub source: Option<String>,
}

impl fmt::Display for DstFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "DST {} seed={} (rerun: MORROW_DST_SEED_START={} MORROW_DST_SEEDS=1): {}",
            self.workload, self.seed, self.seed, self.message
        )?;
        if let Some(src) = &self.source {
            write!(f, "\n--- generated source ---\n{src}--- end source ---")?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// RNG
// ---------------------------------------------------------------------------------------

/// Deterministic xorshift64 PRNG.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    /// Seed through a splitmix64 finaliser so nearby seeds diverge and the state is non-zero.
    pub const fn new(seed: u64) -> Self {
        let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ z.wrapping_shr(30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z.wrapping_shr(27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z.wrapping_shr(31);
        Self(if z == 0 { 0x2545_F491_4F6C_DD1D } else { z })
    }

    pub const fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x.wrapping_shl(13);
        x ^= x.wrapping_shr(7);
        x ^= x.wrapping_shl(17);
        self.0 = x;
        x
    }

    /// Uniform-ish value in `0..n` (`0` when `n == 0`).
    pub const fn below(&mut self, n: u64) -> u64 {
        match self.next_u64().checked_rem(n) {
            Some(v) => v,
            None => 0,
        }
    }

    pub fn below_usize(&mut self, n: usize) -> usize {
        let n64 = u64::try_from(n).unwrap_or(u64::MAX);
        usize::try_from(self.below(n64)).unwrap_or(0)
    }

    /// `true` with probability `pct` percent.
    pub const fn chance(&mut self, pct: u64) -> bool {
        self.below(100) < pct
    }

    pub fn pick<T: Copy>(&mut self, items: &[T], fallback: T) -> T {
        let i = self.below_usize(items.len());
        items.get(i).copied().unwrap_or(fallback)
    }
}

// ---------------------------------------------------------------------------------------
// Type-directed program generator
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ty {
    Int,
    Bool,
    Float,
    Str,
    ListInt,
    ListStr,
    MapStrInt,
    OptInt,
    ResInt,
    Point,
    Shape,
    ListPoint,
    MapStrList,
}

const ALL_TYS: [Ty; 13] = [
    Ty::Int,
    Ty::Bool,
    Ty::Float,
    Ty::Str,
    Ty::ListInt,
    Ty::ListStr,
    Ty::MapStrInt,
    Ty::OptInt,
    Ty::ResInt,
    Ty::Point,
    Ty::Shape,
    Ty::ListPoint,
    Ty::MapStrList,
];

/// Types worth holding in `let mut` bindings so mutation statements have targets.
const MUT_TYS: [Ty; 8] = [
    Ty::Int,
    Ty::Str,
    Ty::ListInt,
    Ty::ListStr,
    Ty::MapStrInt,
    Ty::Point,
    Ty::ListPoint,
    Ty::MapStrList,
];

impl Ty {
    const fn name(self) -> &'static str {
        match self {
            Self::Int => "Int",
            Self::Bool => "Bool",
            Self::Float => "Float",
            Self::Str => "String",
            Self::ListInt => "List<Int>",
            Self::ListStr => "List<String>",
            Self::MapStrInt => "Map<String, Int>",
            Self::OptInt => "Option<Int>",
            Self::ResInt => "Result<Int, String>",
            Self::Point => "Point",
            Self::Shape => "Shape",
            Self::ListPoint => "List<Point>",
            Self::MapStrList => "Map<String, List<Int>>",
        }
    }
}

const STR_LITS: [&str; 14] = [
    "\"\"",
    "\"a\"",
    "\"abc\"",
    "\"h\u{e9}llo\"",
    "\"\u{65e5}\u{672c}\"",
    "\" pad \"",
    "\"x,y,z\"",
    "\"Hello World\"",
    "\"a{b}\"",
    "\"tab\\there\"",
    "\"42\"",
    "\"-7\"",
    "\"2.5\"",
    "\"zz\"",
];
const KEY_LITS: [&str; 5] = ["\"a\"", "\"b\"", "\"c\"", "\"zz\"", "\"\""];
const FLOAT_LITS: [&str; 12] = [
    "0.0", "1.5", "2.25", "3.0", "0.1", "100.0", "1e10", "2.5e-3", "0.5", "(-1.5)", "(-0.0)",
    "(-7.75)",
];
const SEP_LITS: [&str; 4] = ["\",\"", "\"\"", "\"a\"", "\" \""];
const FSTR_TEXT: [&str; 7] = ["x", " ", "=", "ab", "{{", "}}", "\u{e9}"];

#[derive(Debug, Clone)]
struct Var {
    name: String,
    ty: Ty,
    mutable: bool,
}

#[derive(Debug, Clone)]
struct Helper {
    name: String,
    params: Vec<Ty>,
    ret: Ty,
}

struct Gen {
    rng: Rng,
    vars: Vec<Var>,
    next_id: u32,
    helpers: Vec<Helper>,
    /// Number of helpers the current function may call (only earlier ones: no recursion).
    callable: usize,
    loop_depth: u32,
    fn_ret: Ty,
    budget: u32,
    indent_unit: &'static str,
    has_consts: bool,
    /// Safe programs guard every list index and map lookup with a length or key check, so
    /// they run to completion and reach fault injection; hazard programs do not.
    safe: bool,
}

impl Gen {
    fn fresh(&mut self, prefix: &str) -> String {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);
        format!("{prefix}{id}")
    }

    fn vars_of(&self, ty: Ty) -> Vec<usize> {
        self.vars
            .iter()
            .enumerate()
            .filter(|(_, v)| v.ty == ty)
            .map(|(i, _)| i)
            .collect()
    }

    fn var_of(&mut self, ty: Ty, mutable_only: bool) -> Option<String> {
        let candidates: Vec<usize> = self
            .vars_of(ty)
            .into_iter()
            .filter(|&i| !mutable_only || self.vars.get(i).is_some_and(|v| v.mutable))
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let pick = self.rng.pick(&candidates, 0);
        self.vars.get(pick).map(|v| v.name.clone())
    }

    fn helper_returning(&mut self, ty: Ty) -> Option<Helper> {
        let found: Vec<&Helper> = self
            .helpers
            .iter()
            .take(self.callable)
            .filter(|h| h.ret == ty)
            .collect();
        let i = self.rng.below_usize(found.len());
        found.get(i).map(|h| (*h).clone())
    }

    fn ind(&self, level: usize) -> String {
        self.indent_unit.repeat(level)
    }

    // ----- literals ---------------------------------------------------------------------

    fn int_lit(&mut self) -> String {
        match self.rng.below(100) {
            0..=64 => self.rng.below(21).to_string(),
            65..=79 => format!("(-{})", self.rng.below(20).saturating_add(1)),
            80..=94 => self.rng.below(10_000).saturating_add(100).to_string(),
            // Safe programs keep most extreme literals, but fewer of them overflow.
            _ if self.safe && self.rng.chance(60) => {
                self.rng.below(1_000_000).saturating_add(10_000).to_string()
            }
            _ => String::from(self.rng.pick(
                &[
                    "9223372036854775807",
                    "(-9223372036854775807)",
                    "(-9223372036854775808)",
                    "4611686018427387904",
                ],
                "0",
            )),
        }
    }

    fn float_lit(&mut self) -> String {
        if self.rng.chance(3) {
            return String::from("1e300");
        }
        String::from(self.rng.pick(&FLOAT_LITS, "0.0"))
    }

    fn str_lit(&mut self) -> String {
        String::from(self.rng.pick(&STR_LITS, "\"\""))
    }

    fn key_lit(&mut self) -> String {
        String::from(self.rng.pick(&KEY_LITS, "\"a\""))
    }

    /// Index operand: never negative in safe programs, sometimes `-1` in hazard programs.
    fn small_index(&mut self) -> String {
        match self.rng.below(100) {
            0..=59 => String::from("0"),
            60..=84 => String::from("1"),
            85..=95 => self.rng.below(4).saturating_add(2).to_string(),
            _ if self.safe => String::from("2"),
            _ => String::from("(-1)"),
        }
    }

    /// Bind `base` to a fresh name `t` and evaluate `then(t)` when `cond(t)` holds, else a
    /// leaf of `default_ty`. Hazard programs evaluate `then` on `(base)` directly.
    fn guarded_read(
        &mut self,
        base: &str,
        cond: impl FnOnce(&str) -> String,
        then: impl FnOnce(&str) -> String,
        default_ty: Ty,
    ) -> String {
        if !self.safe {
            return then(&format!("({base})"));
        }
        let t = self.fresh("g");
        let fallback = self.leaf(default_ty, false);
        format!(
            "{{ let {t} = {base}; if {} {{ {} }} else {{ {fallback} }} }}",
            cond(&t),
            then(&t)
        )
    }

    /// Read element `idx` of the list at `{base}{path}`, then apply `tail`.
    fn list_read(&mut self, base: &str, path: &str, tail: &str, default_ty: Ty) -> String {
        let i = self.small_index();
        self.guarded_read(
            base,
            |t| format!("{i} < {t}{path}.len()"),
            |t| format!("{t}{path}[{i}]{tail}"),
            default_ty,
        )
    }

    /// Read key `k` of the map `base`, then apply `tail`.
    fn map_read(&mut self, base: &str, k: &str, tail: &str, default_ty: Ty) -> String {
        self.guarded_read(
            base,
            |t| format!("{t}.contains_key({k})"),
            |t| format!("{t}[{k}]{tail}"),
            default_ty,
        )
    }

    /// Emit `stmt`, wrapped in `if cond { .. }` in safe programs.
    fn push_guarded(&self, level: usize, cond: &str, stmt: &str, lines: &mut Vec<String>) {
        if self.safe {
            self.push_line(level, &format!("if {cond} {{"), lines);
            self.push_line(level.saturating_add(1), stmt, lines);
            self.push_line(level, "}", lines);
        } else {
            self.push_line(level, stmt, lines);
        }
    }

    /// Map key literal biased towards `"a"`, which map literals usually contain.
    fn hit_key(&mut self) -> String {
        if self.rng.chance(70) {
            String::from("\"a\"")
        } else {
            self.key_lit()
        }
    }

    fn nonzero_int_lit(&mut self) -> String {
        let pick = self.rng.pick(&["1", "2", "3", "7", "(-3)", "10"], "1");
        String::from(pick)
    }

    fn list_lit(&mut self, elem: Ty, depth: u32, typed: bool) -> String {
        if typed && self.rng.chance(20) {
            return String::from("[]");
        }
        let n = self.rng.below(4).saturating_add(1);
        let items: Vec<String> = (0..n).map(|_| self.expr(elem, depth, false)).collect();
        format!("[{}]", items.join(", "))
    }

    fn map_lit(&mut self, depth: u32, typed: bool) -> String {
        if typed && self.rng.chance(20) {
            return String::from("[:]");
        }
        let n = self.rng.below(4).saturating_add(1);
        let items: Vec<String> = (0..n)
            .map(|i| {
                let k = if i == 0 && self.rng.chance(80) {
                    String::from("\"a\"")
                } else {
                    self.key_lit()
                };
                let v = self.expr(Ty::Int, depth, false);
                format!("{k}: {v}")
            })
            .collect();
        format!("[{}]", items.join(", "))
    }

    fn point_lit(&mut self, depth: u32) -> String {
        let mut fields = [
            format!("x: {}", self.expr(Ty::Int, depth, true)),
            format!("y: {}", self.expr(Ty::Int, depth, true)),
            format!("tags: {}", self.expr(Ty::ListStr, depth, true)),
        ];
        // Field order is free in literals and evaluated left to right.
        for i in (1..fields.len()).rev() {
            let j = self.rng.below_usize(i.saturating_add(1));
            fields.swap(i, j);
        }
        format!("Point({})", fields.join(", "))
    }

    fn shape_lit(&mut self, depth: u32) -> String {
        match self.rng.below(3) {
            0 => format!("Shape::Circle({})", self.expr(Ty::Int, depth, false)),
            1 => format!(
                "Shape::Rect({}, {})",
                self.expr(Ty::Int, depth, false),
                self.expr(Ty::Int, depth, false)
            ),
            _ => String::from("Shape::Empty"),
        }
    }

    fn literal(&mut self, ty: Ty, typed: bool) -> String {
        match ty {
            Ty::Int => self.int_lit(),
            Ty::Bool => String::from(if self.rng.chance(50) { "true" } else { "false" }),
            Ty::Float => self.float_lit(),
            Ty::Str => self.str_lit(),
            Ty::ListInt => self.list_lit(Ty::Int, 0, typed),
            Ty::ListStr => self.list_lit(Ty::Str, 0, typed),
            Ty::MapStrInt => self.map_lit(0, typed),
            Ty::OptInt => {
                if typed && self.rng.chance(35) {
                    String::from("None")
                } else if self.rng.chance(25) {
                    String::from("\"zz\".parse_int()")
                } else {
                    format!("Some({})", self.int_lit())
                }
            }
            Ty::ResInt => {
                let inner = if self.rng.chance(60) {
                    format!("Ok({})", self.int_lit())
                } else {
                    format!("Err({})", self.str_lit())
                };
                if typed {
                    inner
                } else {
                    // Give `Ok`/`Err` an expected type through an annotated block binding.
                    let t = self.fresh("t");
                    format!("{{ let {t}: Result<Int, String> = {inner}; {t} }}")
                }
            }
            Ty::Point => self.point_lit(0),
            Ty::Shape => self.shape_lit(0),
            Ty::ListPoint => self.list_lit(Ty::Point, 0, typed),
            Ty::MapStrList => self.map_list_lit(0, typed),
        }
    }

    fn map_list_lit(&mut self, depth: u32, typed: bool) -> String {
        if typed && self.rng.chance(15) {
            return String::from("[:]");
        }
        let n = self.rng.below(3).saturating_add(1);
        let items: Vec<String> = (0..n)
            .map(|i| {
                let k = if i == 0 && self.rng.chance(80) {
                    String::from("\"a\"")
                } else {
                    self.key_lit()
                };
                let v = self.list_lit(Ty::Int, depth, false);
                format!("{k}: {v}")
            })
            .collect();
        format!("[{}]", items.join(", "))
    }

    fn leaf(&mut self, ty: Ty, typed: bool) -> String {
        if self.has_consts && self.rng.chance(8) {
            match ty {
                Ty::Int => return String::from("LIMIT"),
                Ty::Str => return String::from("LABEL"),
                _ => {}
            }
        }
        if self.rng.chance(60)
            && let Some(v) = self.var_of(ty, false)
        {
            return v;
        }
        self.literal(ty, typed)
    }

    // ----- expressions ------------------------------------------------------------------

    fn expr(&mut self, ty: Ty, depth: u32, typed: bool) -> String {
        self.budget = self.budget.saturating_sub(1);
        if depth == 0 || self.budget == 0 || self.rng.chance(25) {
            return self.leaf(ty, typed);
        }
        let d = depth.saturating_sub(1);
        // Shared structural forms first.
        match self.rng.below(100) {
            0..=7 => return self.if_expr(ty, d, typed),
            8..=11 => {
                if let Some(h) = self.helper_returning(ty) {
                    return self.call_helper(&h, d);
                }
            }
            12..=15 => return self.block_expr(ty, d, typed),
            16..=21 => return self.match_expr(ty, d, typed),
            _ => {}
        }
        match ty {
            Ty::Int => self.int_expr(d),
            Ty::Bool => self.bool_expr(d),
            Ty::Float => self.float_expr(d),
            Ty::Str => self.str_expr(d),
            Ty::ListInt => self.list_int_expr(d, typed),
            Ty::ListStr => self.list_str_expr(d, typed),
            Ty::MapStrInt => self.map_lit(d, typed),
            Ty::OptInt => self.opt_expr(d, typed),
            Ty::ResInt => self.res_expr(d, typed),
            Ty::Point => self.point_lit(d),
            Ty::Shape => self.shape_lit(d),
            Ty::ListPoint => self
                .list_common(Ty::ListPoint, d)
                .unwrap_or_else(|| self.list_lit(Ty::Point, d, typed)),
            Ty::MapStrList => self.map_list_lit(d, typed),
        }
    }

    fn call_helper(&mut self, h: &Helper, d: u32) -> String {
        let args: Vec<String> = h.params.iter().map(|&p| self.expr(p, d, true)).collect();
        format!("{}({})", h.name, args.join(", "))
    }

    fn if_expr(&mut self, ty: Ty, d: u32, typed: bool) -> String {
        let c = self.expr(Ty::Bool, d, false);
        let a = self.expr(ty, d, typed);
        let b = self.expr(ty, d, typed);
        format!("if {c} {{ {a} }} else {{ {b} }}")
    }

    fn block_expr(&mut self, ty: Ty, d: u32, typed: bool) -> String {
        let mark = self.vars.len();
        let bind_ty = self
            .rng
            .pick(&[Ty::Int, Ty::Str, Ty::ListInt, Ty::Bool], Ty::Int);
        let value = self.expr(bind_ty, d, false);
        let name = self.fresh("b");
        self.vars.push(Var {
            name: name.clone(),
            ty: bind_ty,
            mutable: false,
        });
        let tail = self.expr(ty, d, typed);
        self.vars.truncate(mark);
        format!("{{ let {name} = {value}; {tail} }}")
    }

    fn with_binding(&mut self, name: &str, ty: Ty, f: impl FnOnce(&mut Self) -> String) -> String {
        let mark = self.vars.len();
        self.vars.push(Var {
            name: name.to_owned(),
            ty,
            mutable: false,
        });
        let out = f(self);
        self.vars.truncate(mark);
        out
    }

    #[allow(clippy::many_single_char_names)]
    fn match_expr(&mut self, ty: Ty, d: u32, typed: bool) -> String {
        match self.rng.below(6) {
            0 => {
                let o = self.expr(Ty::OptInt, d, false);
                let v = self.fresh("m");
                let some = self.with_binding(&v, Ty::Int, |g| g.expr(ty, d, typed));
                let none = self.expr(ty, d, typed);
                if self.rng.chance(30) {
                    let zero = self.expr(ty, d, typed);
                    format!(
                        "match {o} {{ Some(0) => {zero}, Some({v}) => {some}, None => {none} }}"
                    )
                } else {
                    format!("match {o} {{ Some({v}) => {some}, None => {none} }}")
                }
            }
            1 => {
                let r = self.expr(Ty::ResInt, d, false);
                let v = self.fresh("m");
                let e = self.fresh("e");
                let ok = self.with_binding(&v, Ty::Int, |g| g.expr(ty, d, typed));
                let err = self.with_binding(&e, Ty::Str, |g| g.expr(ty, d, typed));
                format!("match {r} {{\n Ok({v}) => {ok}\n Err({e}) => {err}\n }}")
            }
            2 => {
                let s = self.expr(Ty::Shape, d, false);
                let r = self.fresh("r");
                let circle = self.with_binding(&r, Ty::Int, |g| g.expr(ty, d, typed));
                if self.rng.chance(30) {
                    let rest = self.expr(ty, d, typed);
                    return format!("match {s} {{ Shape::Circle({r}) => {circle}, _ => {rest} }}");
                }
                let w = self.fresh("w");
                let h = self.fresh("h");
                let rect = self.with_binding(&w, Ty::Int, |g| {
                    g.with_binding(&h, Ty::Int, |g2| g2.expr(ty, d, typed))
                });
                let empty = self.expr(ty, d, typed);
                format!(
                    "match {s} {{ Shape::Circle({r}) => {circle}, Shape::Rect({w}, {h}) => {rect}, Shape::Empty => {empty} }}"
                )
            }
            3 => {
                let i = self.expr(Ty::Int, d, false);
                let a = self.expr(ty, d, typed);
                let b = self.expr(ty, d, typed);
                let n = self.fresh("n");
                let rest = self.with_binding(&n, Ty::Int, |g| g.expr(ty, d, typed));
                format!("match {i} {{ 0 => {a}, -1 => {b}, {n} => {rest} }}")
            }
            4 => {
                let s = self.expr(Ty::Str, d, false);
                let a = self.expr(ty, d, typed);
                let b = self.expr(ty, d, typed);
                let rest = self.expr(ty, d, typed);
                format!("match {s} {{ \"a\" => {a}, \"abc\" => {b}, _ => {rest} }}")
            }
            _ => {
                let c = self.expr(Ty::Bool, d, false);
                let a = self.expr(ty, d, typed);
                let b = self.expr(ty, d, typed);
                format!("match {c} {{ true => {a}, false => {b} }}")
            }
        }
    }

    fn int_expr(&mut self, d: u32) -> String {
        match self.rng.below(20) {
            0..=2 => {
                let op = self.rng.pick(&["+", "-", "*"], "+");
                let a = self.expr(Ty::Int, d, false);
                let b = self.expr(Ty::Int, d, false);
                format!("({a} {op} {b})")
            }
            3 => {
                let op = self.rng.pick(&["/", "%"], "/");
                let a = self.expr(Ty::Int, d, false);
                let b = if self.rng.chance(80) {
                    self.nonzero_int_lit()
                } else {
                    self.expr(Ty::Int, d, false)
                };
                format!("({a} {op} {b})")
            }
            4 => {
                let inner = self.expr(Ty::Int, d, false);
                format!("(-{inner})")
            }
            5 => {
                let m = self.rng.pick(&["abs()", "min", "max"], "abs()");
                let a = self.expr(Ty::Int, d, false);
                if m == "abs()" {
                    format!("({a}).abs()")
                } else {
                    let b = self.expr(Ty::Int, d, false);
                    format!("({a}).{m}({b})")
                }
            }
            6 => {
                let lt = self
                    .rng
                    .pick(&[Ty::ListInt, Ty::ListStr, Ty::MapStrInt], Ty::ListInt);
                format!("({}).len()", self.expr(lt, d, false))
            }
            7 => {
                let m = self.rng.pick(&["byte_len", "char_len"], "byte_len");
                format!("({}).{m}()", self.expr(Ty::Str, d, false))
            }
            8 => {
                let l = self.expr(Ty::ListInt, d, false);
                self.list_read(&l, "", "", Ty::Int)
            }
            9 => {
                let k = self.hit_key();
                let m = self.expr(Ty::MapStrInt, d, false);
                self.map_read(&m, &k, "", Ty::Int)
            }
            10 => {
                let f = self.rng.pick(&["x", "y"], "x");
                format!("({}).{f}", self.expr(Ty::Point, d, false))
            }
            11 | 12 => {
                let src = self.rng.pick(&[Ty::OptInt, Ty::ResInt], Ty::OptInt);
                let o = self.expr(src, d, false);
                let dflt = self.expr(Ty::Int, d, false);
                format!("({o}).unwrap_or({dflt})")
            }
            13 => format!("({}).to_int()", self.expr(Ty::Float, d, false)),
            14 => {
                let i = self.small_index();
                format!(
                    "({}).get({i}).unwrap_or(0)",
                    self.expr(Ty::ListInt, d, false)
                )
            }
            15 => format!("({}).tags.len()", self.expr(Ty::Point, d, false)),
            16 => {
                let f = self.rng.pick(&["x", "y"], "x");
                let l = self.expr(Ty::ListPoint, d, false);
                self.list_read(&l, "", &format!(".{f}"), Ty::Int)
            }
            17 => {
                let k = self.hit_key();
                let i = self.small_index();
                let m = self.expr(Ty::MapStrList, d, false);
                self.guarded_read(
                    &m,
                    |t| format!("{t}.contains_key({k}) && {i} < {t}[{k}].len()"),
                    |t| format!("{t}[{k}][{i}]"),
                    Ty::Int,
                )
            }
            18 => {
                let k = self.hit_key();
                let m = self.expr(Ty::MapStrList, d, false);
                self.map_read(&m, &k, ".len()", Ty::Int)
            }
            _ => self.leaf(Ty::Int, false),
        }
    }

    fn bool_expr(&mut self, d: u32) -> String {
        match self.rng.below(14) {
            0 | 1 => {
                let op = self.rng.pick(&["<", "<=", ">", ">=", "==", "!="], "<");
                let ty = self.rng.pick(&[Ty::Int, Ty::Float, Ty::Str], Ty::Int);
                let a = self.expr(ty, d, false);
                let b = self.expr(ty, d, false);
                format!("({a} {op} {b})")
            }
            2 | 3 => {
                let ty = self.rng.pick(&ALL_TYS, Ty::Int);
                let op = self.rng.pick(&["==", "!="], "==");
                let a = self.expr(ty, d, false);
                let b = self.expr(ty, d, false);
                format!("({a} {op} {b})")
            }
            4 => format!("!({})", self.expr(Ty::Bool, d, false)),
            5 | 6 => {
                let op = self.rng.pick(&["&&", "||"], "&&");
                let a = self.expr(Ty::Bool, d, false);
                let b = self.expr(Ty::Bool, d, false);
                format!("({a} {op} {b})")
            }
            7 => {
                let (lt, et) = self.rng.pick(
                    &[(Ty::ListInt, Ty::Int), (Ty::ListStr, Ty::Str)],
                    (Ty::ListInt, Ty::Int),
                );
                let l = self.expr(lt, d, false);
                let e = self.expr(et, d, false);
                format!("({l}).contains({e})")
            }
            8 => {
                let m = self
                    .rng
                    .pick(&["starts_with", "ends_with", "contains"], "contains");
                let a = self.expr(Ty::Str, d, false);
                let b = self.expr(Ty::Str, d, false);
                format!("({a}).{m}({b})")
            }
            9 => {
                let k = self.expr(Ty::Str, d, false);
                format!("({}).contains_key({k})", self.expr(Ty::MapStrInt, d, false))
            }
            10 => {
                let m = self.rng.pick(&["is_some()", "is_none()"], "is_some()");
                format!("({}).{m}", self.expr(Ty::OptInt, d, false))
            }
            11 => {
                let m = self.rng.pick(&["is_ok()", "is_err()"], "is_ok()");
                format!("({}).{m}", self.expr(Ty::ResInt, d, false))
            }
            12 => {
                let ty = self
                    .rng
                    .pick(&[Ty::ListInt, Ty::MapStrInt, Ty::Str], Ty::Str);
                format!("({}).is_empty()", self.expr(ty, d, false))
            }
            _ => self.leaf(Ty::Bool, false),
        }
    }

    fn float_expr(&mut self, d: u32) -> String {
        match self.rng.below(8) {
            0 | 1 => {
                let op = self.rng.pick(&["+", "-", "*"], "+");
                let a = self.expr(Ty::Float, d, false);
                let b = self.expr(Ty::Float, d, false);
                format!("({a} {op} {b})")
            }
            2 => {
                let a = self.expr(Ty::Float, d, false);
                let b = if self.rng.chance(85) {
                    String::from(self.rng.pick(&["2.0", "0.5", "(-4.0)", "3.0"], "2.0"))
                } else {
                    self.expr(Ty::Float, d, false)
                };
                format!("({a} / {b})")
            }
            3 => format!("(-{})", self.expr(Ty::Float, d, false)),
            4 => format!("({}).to_float()", self.expr(Ty::Int, d, false)),
            5 | 6 => {
                let m = self
                    .rng
                    .pick(&["abs", "floor", "ceil", "round", "trunc", "sqrt"], "abs");
                format!("({}).{m}()", self.expr(Ty::Float, d, false))
            }
            _ => self.leaf(Ty::Float, false),
        }
    }

    fn fstring(&mut self) -> String {
        let n = self.rng.below(4).saturating_add(1);
        let mut out = String::from("f\"");
        for _ in 0..n {
            if self.rng.chance(40) {
                out.push_str(self.rng.pick(&FSTR_TEXT, "x"));
                continue;
            }
            let ty = self
                .rng
                .pick(&[Ty::Int, Ty::Float, Ty::Bool, Ty::Str], Ty::Int);
            let inner = match self.var_of(ty, false) {
                Some(v) if ty == Ty::Int && self.rng.chance(30) => format!("{v} + 1"),
                Some(v) => v,
                None => self.rng.below(50).to_string(),
            };
            let _ = write!(out, "{{{inner}}}");
        }
        out.push('"');
        out
    }

    fn str_expr(&mut self, d: u32) -> String {
        match self.rng.below(12) {
            0 | 1 => {
                let a = self.expr(Ty::Str, d, false);
                let b = self.expr(Ty::Str, d, false);
                format!("({a} + {b})")
            }
            2 | 3 => self.fstring(),
            4 => {
                let ty = self.rng.pick(&[Ty::Int, Ty::Float, Ty::Bool], Ty::Int);
                format!("({}).to_string()", self.expr(ty, d, false))
            }
            5 => {
                let m = self
                    .rng
                    .pick(&["trim", "to_ascii_upper", "to_ascii_lower"], "trim");
                format!("({}).{m}()", self.expr(Ty::Str, d, false))
            }
            6 => {
                let s = self.expr(Ty::Str, d, false);
                let a = self.str_lit();
                let b = self.str_lit();
                format!("({s}).replace({a}, {b})")
            }
            7 => {
                let sep = self.rng.pick(&SEP_LITS, "\",\"");
                format!("({}).join({sep})", self.expr(Ty::ListStr, d, false))
            }
            8 => {
                let s = self.expr(Ty::Str, d, false);
                let lo = self.small_index();
                let hi = self.rng.below(8).to_string();
                format!("({s}).slice({lo}, {hi}).unwrap_or(\"?\")")
            }
            9 => {
                let l = self.expr(Ty::ListStr, d, false);
                self.list_read(&l, "", "", Ty::Str)
            }
            10 => {
                let p = self.expr(Ty::Point, d, false);
                self.list_read(&p, ".tags", "", Ty::Str)
            }
            _ => self.leaf(Ty::Str, false),
        }
    }

    fn list_common(&mut self, ty: Ty, d: u32) -> Option<String> {
        match self.rng.below(4) {
            0 => {
                let a = self.expr(ty, d, false);
                let b = self.expr(ty, d, false);
                Some(format!("({a}).concat({b})"))
            }
            1 => Some(format!("({}).reverse()", self.expr(ty, d, false))),
            2 => {
                let lo = self.small_index();
                let hi = self.rng.below(6).to_string();
                Some(format!("({}).slice({lo}, {hi})", self.expr(ty, d, false)))
            }
            _ => None,
        }
    }

    fn list_int_expr(&mut self, d: u32, typed: bool) -> String {
        if let Some(e) = self.list_common(Ty::ListInt, d) {
            return e;
        }
        if self.rng.chance(30) {
            return format!("({}).values()", self.expr(Ty::MapStrInt, d, false));
        }
        self.list_lit(Ty::Int, d, typed)
    }

    fn list_str_expr(&mut self, d: u32, typed: bool) -> String {
        if let Some(e) = self.list_common(Ty::ListStr, d) {
            return e;
        }
        match self.rng.below(4) {
            0 => {
                let sep = self.rng.pick(&SEP_LITS, "\",\"");
                format!("({}).split({sep})", self.expr(Ty::Str, d, false))
            }
            1 => format!("({}).keys()", self.expr(Ty::MapStrInt, d, false)),
            2 => format!("({}).tags", self.expr(Ty::Point, d, false)),
            _ => self.list_lit(Ty::Str, d, typed),
        }
    }

    fn opt_expr(&mut self, d: u32, typed: bool) -> String {
        match self.rng.below(6) {
            0 => format!("Some({})", self.expr(Ty::Int, d, false)),
            1 => {
                let i = self.small_index();
                format!("({}).get({i})", self.expr(Ty::ListInt, d, false))
            }
            2 => {
                let k = self.key_lit();
                format!("({}).get({k})", self.expr(Ty::MapStrInt, d, false))
            }
            3 => format!("({}).parse_int()", self.expr(Ty::Str, d, false)),
            _ => self.literal(Ty::OptInt, typed),
        }
    }

    fn res_expr(&mut self, d: u32, typed: bool) -> String {
        if !typed {
            return self.literal(Ty::ResInt, false);
        }
        if self.rng.chance(50) {
            format!("Ok({})", self.expr(Ty::Int, d, false))
        } else {
            format!("Err({})", self.expr(Ty::Str, d, false))
        }
    }

    // ----- statements -------------------------------------------------------------------

    fn stmts(&mut self, count: u64, level: usize, lines: &mut Vec<String>) {
        for _ in 0..count {
            if self.budget == 0 {
                break;
            }
            self.stmt(level, lines);
        }
    }

    fn body(&mut self, count: u64, level: usize, lines: &mut Vec<String>) {
        let mark = self.vars.len();
        self.stmts(count, level, lines);
        self.vars.truncate(mark);
    }

    fn push_line(&self, level: usize, text: &str, lines: &mut Vec<String>) {
        lines.push(format!("{}{text}", self.ind(level)));
    }

    #[allow(clippy::too_many_lines)]
    fn stmt(&mut self, level: usize, lines: &mut Vec<String>) {
        let roll = self.rng.below(100);
        let nested_ok = self.loop_depth < 2 && level < 5;
        match roll {
            0..=19 => {
                let mutable = self.rng.chance(45);
                let ty = if mutable {
                    self.rng.pick(&MUT_TYS, Ty::Int)
                } else {
                    self.rng.pick(&ALL_TYS, Ty::Int)
                };
                let annotate = mutable || self.rng.chance(50);
                let value = self.expr(ty, 3, annotate);
                let name = self.fresh("v");
                let kw = if mutable { "let mut" } else { "let" };
                let line = if annotate {
                    format!("{kw} {name}: {} = {value}", ty.name())
                } else {
                    format!("{kw} {name} = {value}")
                };
                self.push_line(level, &line, lines);
                self.vars.push(Var { name, ty, mutable });
            }
            20..=27 => {
                let ty = self.rng.pick(&MUT_TYS, Ty::Int);
                if let Some(v) = self.var_of(ty, true) {
                    let value = self.expr(ty, 2, false);
                    self.push_line(level, &format!("{v} = {value}"), lines);
                }
            }
            28..=35 => self.compound_assign(level, lines),
            36..=43 => self.collection_mutation(level, lines),
            44..=47 => self.nested_mutation(level, lines),
            48..=52 => {
                if level < 6 {
                    let p = self.ensure_mut_var(Ty::Point, level, lines);
                    let (cond, line) = match self.rng.below(4) {
                        0 => (None, format!("{p}.x = {}", self.expr(Ty::Int, 2, false))),
                        1 => (None, format!("{p}.y += {}", self.expr(Ty::Int, 2, false))),
                        2 => (
                            None,
                            format!("{p}.tags.push({})", self.expr(Ty::Str, 2, false)),
                        ),
                        _ => {
                            let i = self.small_index();
                            let e = self.expr(Ty::Str, 2, false);
                            (
                                Some(format!("{i} < {p}.tags.len()")),
                                format!("{p}.tags[{i}] = {e}"),
                            )
                        }
                    };
                    match cond {
                        Some(c) => self.push_guarded(level, &c, &line, lines),
                        None => self.push_line(level, &line, lines),
                    }
                }
            }
            53..=58 if nested_ok => {
                let lt = self.rng.pick(&[Ty::ListInt, Ty::ListStr], Ty::ListInt);
                let et = if lt == Ty::ListInt { Ty::Int } else { Ty::Str };
                let iter = self.expr(lt, 2, false);
                let x = self.fresh("x");
                self.loop_block(&format!("for {x} in {iter} {{"), &[(x, et)], level, lines);
            }
            59..=63 if nested_ok => {
                let hi = self.rng.below(6);
                let lo = self.rng.below(3);
                let i = self.fresh("i");
                let header = if self.rng.chance(30) {
                    format!(
                        "for {i} in {lo}..({}).len() {{",
                        self.expr(Ty::ListInt, 1, false)
                    )
                } else {
                    format!("for {i} in {lo}..{hi} {{")
                };
                self.loop_block(&header, &[(i, Ty::Int)], level, lines);
            }
            64..=67 if nested_ok => {
                let m = self.expr(Ty::MapStrInt, 2, false);
                let k = self.fresh("k");
                let v = self.fresh("x");
                self.loop_block(
                    &format!("for {k}, {v} in {m} {{"),
                    &[(k, Ty::Str), (v, Ty::Int)],
                    level,
                    lines,
                );
            }
            68..=71 if nested_ok => {
                let w = self.fresh("w");
                let bound = self.rng.below(5).saturating_add(1);
                self.push_line(level, &format!("let mut {w} = 0"), lines);
                self.push_line(level, &format!("while {w} < {bound} {{"), lines);
                self.push_line(level.saturating_add(1), &format!("{w} += 1"), lines);
                self.loop_depth = self.loop_depth.saturating_add(1);
                let n = self.rng.below(3).saturating_add(1);
                self.body(n, level.saturating_add(1), lines);
                self.loop_depth = self.loop_depth.saturating_sub(1);
                self.push_line(level, "}", lines);
            }
            72..=78 if level < 5 => {
                let c = self.expr(Ty::Bool, 2, false);
                self.push_line(level, &format!("if {c} {{"), lines);
                let n = self.rng.below(3).saturating_add(1);
                self.body(n, level.saturating_add(1), lines);
                if self.rng.chance(40) {
                    self.push_line(level, "} else {", lines);
                    let n = self.rng.below(2).saturating_add(1);
                    self.body(n, level.saturating_add(1), lines);
                }
                self.push_line(level, "}", lines);
            }
            79..=83 if self.loop_depth > 0 => {
                let c = self.expr(Ty::Bool, 1, false);
                let kw = if self.rng.chance(50) {
                    "break"
                } else {
                    "continue"
                };
                self.push_line(level, &format!("if {c} {{"), lines);
                self.push_line(level.saturating_add(1), kw, lines);
                self.push_line(level, "}", lines);
            }
            84..=86 => {
                let c = self.expr(Ty::Bool, 1, false);
                let ret = self.fn_ret;
                let e = self.expr(ret, 2, true);
                self.push_line(level, &format!("if {c} {{"), lines);
                self.push_line(level.saturating_add(1), &format!("return {e}"), lines);
                self.push_line(level, "}", lines);
            }
            87..=91 if matches!(self.fn_ret, Ty::OptInt | Ty::ResInt) => {
                let src = self.fn_ret;
                let operand = match self.var_of(src, false) {
                    Some(v) => v,
                    None if src == Ty::OptInt => self.opt_expr(1, false),
                    None => match self.helper_returning(Ty::ResInt) {
                        Some(h) => self.call_helper(&h, 1),
                        None => return,
                    },
                };
                let name = self.fresh("q");
                self.push_line(level, &format!("let {name} = ({operand})?"), lines);
                self.vars.push(Var {
                    name,
                    ty: Ty::Int,
                    mutable: false,
                });
            }
            92..=95 => {
                let ty = self.rng.pick(&ALL_TYS, Ty::Int);
                let e = self.expr(ty, 2, false);
                self.push_line(level, &format!("let _ = {e}"), lines);
            }
            _ => {
                // Two simple statements on one line separated by `;`.
                let a = self.fresh("v");
                let b = self.fresh("v");
                let ea = self.expr(Ty::Int, 1, false);
                let eb = self.expr(Ty::Str, 1, false);
                self.push_line(level, &format!("let {a} = {ea}; let {b} = {eb}"), lines);
                self.vars.push(Var {
                    name: a,
                    ty: Ty::Int,
                    mutable: false,
                });
                self.vars.push(Var {
                    name: b,
                    ty: Ty::Str,
                    mutable: false,
                });
            }
        }
    }

    fn loop_block(
        &mut self,
        header: &str,
        binds: &[(String, Ty)],
        level: usize,
        lines: &mut Vec<String>,
    ) {
        self.push_line(level, header, lines);
        let mark = self.vars.len();
        for (name, ty) in binds {
            self.vars.push(Var {
                name: name.clone(),
                ty: *ty,
                mutable: false,
            });
        }
        self.loop_depth = self.loop_depth.saturating_add(1);
        let n = self.rng.below(3).saturating_add(1);
        self.body(n, level.saturating_add(1), lines);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.vars.truncate(mark);
        self.push_line(level, "}", lines);
    }

    /// Reuse a mutable binding of `ty`, or declare a fresh `let mut` one first.
    fn ensure_mut_var(&mut self, ty: Ty, level: usize, lines: &mut Vec<String>) -> String {
        if self.rng.chance(80)
            && let Some(v) = self.var_of(ty, true)
        {
            return v;
        }
        let value = self.expr(ty, 2, true);
        let name = self.fresh("v");
        self.push_line(
            level,
            &format!("let mut {name}: {} = {value}", ty.name()),
            lines,
        );
        self.vars.push(Var {
            name: name.clone(),
            ty,
            mutable: true,
        });
        name
    }

    /// An index operand that deliberately reads the mutated root (emitter hazard path),
    /// with the condition under which it is in bounds.
    fn hazard_index(&mut self, root: &str) -> (String, String) {
        if self.rng.chance(25) {
            (format!("({root}).len() - 1"), format!("({root}).len() > 0"))
        } else {
            let i = self.small_index();
            let cond = format!("{i} < ({root}).len()");
            (i, cond)
        }
    }

    fn nested_mutation(&mut self, level: usize, lines: &mut Vec<String>) {
        if self.rng.chance(50) {
            let v = self.ensure_mut_var(Ty::ListPoint, level, lines);
            let (i, ok) = self.hazard_index(&v);
            let (cond, line) = match self.rng.below(6) {
                0 => (ok, format!("{v}[{i}].x = {}", self.expr(Ty::Int, 2, false))),
                1 => (
                    ok,
                    format!("{v}[{i}].y += {}", self.expr(Ty::Int, 1, false)),
                ),
                2 => (
                    ok,
                    format!("{v}[{i}].tags.push({})", self.expr(Ty::Str, 2, false)),
                ),
                3 => {
                    let j = self.small_index();
                    let e = self.expr(Ty::Str, 2, false);
                    (
                        format!("{ok} && {j} < {v}[{i}].tags.len()"),
                        format!("{v}[{i}].tags[{j}] = {e}"),
                    )
                }
                4 => {
                    let e = self.expr(Ty::Point, 1, false);
                    self.push_line(level, &format!("{v}.push({e})"), lines);
                    return;
                }
                _ => (ok, format!("let _ = {v}[{i}].tags.pop()")),
            };
            self.push_guarded(level, &cond, &line, lines);
        } else {
            let m = self.ensure_mut_var(Ty::MapStrList, level, lines);
            let k = self.hit_key();
            let has = format!("{m}.contains_key({k})");
            let (cond, line) = match self.rng.below(5) {
                0 => (
                    has,
                    format!("{m}[{k}].push({})", self.expr(Ty::Int, 2, false)),
                ),
                1 => {
                    let i = self.small_index();
                    let e = self.expr(Ty::Int, 2, false);
                    (
                        format!("{has} && {i} < {m}[{k}].len()"),
                        format!("{m}[{k}][{i}] = {e}"),
                    )
                }
                2 => {
                    let i = self.small_index();
                    let e = self.expr(Ty::Int, 1, false);
                    (
                        format!("{has} && {i} < {m}[{k}].len()"),
                        format!("{m}[{k}][{i}] += {e}"),
                    )
                }
                3 => {
                    let e = self.expr(Ty::ListInt, 1, false);
                    self.push_line(level, &format!("{m}.insert({k}, {e})"), lines);
                    return;
                }
                _ => (
                    has,
                    format!("{m}[{k}] = ({m})[{k}].concat([{}])", self.int_lit()),
                ),
            };
            self.push_guarded(level, &cond, &line, lines);
        }
    }

    fn compound_assign(&mut self, level: usize, lines: &mut Vec<String>) {
        let ty = self
            .rng
            .pick(&[Ty::Int, Ty::Int, Ty::Float, Ty::Str], Ty::Int);
        let v = self.ensure_mut_var(ty, level, lines);
        let line = match ty {
            Ty::Int => {
                if self.rng.chance(20) {
                    let op = self.rng.pick(&["/=", "%="], "/=");
                    format!("{v} {op} {}", self.nonzero_int_lit())
                } else {
                    let op = self.rng.pick(&["+=", "-=", "*="], "+=");
                    format!("{v} {op} {}", self.expr(Ty::Int, 2, false))
                }
            }
            Ty::Float => {
                let op = self.rng.pick(&["+=", "-=", "*="], "+=");
                format!("{v} {op} {}", self.expr(Ty::Float, 2, false))
            }
            _ => format!("{v} += {}", self.expr(Ty::Str, 2, false)),
        };
        self.push_line(level, &line, lines);
    }

    fn collection_mutation(&mut self, level: usize, lines: &mut Vec<String>) {
        let ty = self
            .rng
            .pick(&[Ty::ListInt, Ty::ListStr, Ty::MapStrInt], Ty::ListInt);
        let v = self.ensure_mut_var(ty, level, lines);
        let (cond, line) = match ty {
            Ty::ListInt | Ty::ListStr => {
                let et = if ty == Ty::ListInt { Ty::Int } else { Ty::Str };
                match self.rng.below(7) {
                    0 | 1 => (None, format!("{v}.push({})", self.expr(et, 2, false))),
                    6 if et == Ty::Int => (None, format!("{v}.push(({v}).len())")),
                    6 => {
                        let (i, ok) = self.hazard_index(&v);
                        (Some(ok), format!("{v}[{i}] = ({v})[0]"))
                    }
                    2 => (None, format!("let _ = {v}.pop()")),
                    3 => {
                        let i = self.small_index();
                        let e = self.expr(et, 2, false);
                        (
                            Some(format!("{i} < {v}.len()")),
                            format!("{v}.set({i}, {e})"),
                        )
                    }
                    4 => {
                        let i = self.small_index();
                        let e = self.expr(et, 2, false);
                        (Some(format!("{i} < {v}.len()")), format!("{v}[{i}] = {e}"))
                    }
                    _ => {
                        let i = self.small_index();
                        let e = self.expr(et, 1, false);
                        (Some(format!("{i} < {v}.len()")), format!("{v}[{i}] += {e}"))
                    }
                }
            }
            _ => match self.rng.below(5) {
                0 | 1 => {
                    let k = self.key_lit();
                    (
                        None,
                        format!("{v}.insert({k}, {})", self.expr(Ty::Int, 2, false)),
                    )
                }
                2 => {
                    let k = self.key_lit();
                    (None, format!("{v}[{k}] = {}", self.expr(Ty::Int, 2, false)))
                }
                3 => {
                    let k = self.hit_key();
                    let e = self.expr(Ty::Int, 1, false);
                    (
                        Some(format!("{v}.contains_key({k})")),
                        format!("{v}[{k}] += {e}"),
                    )
                }
                _ => {
                    let k = self.key_lit();
                    (None, format!("let _ = {v}.remove({k})"))
                }
            },
        };
        match cond {
            Some(c) => self.push_guarded(level, &c, &line, lines),
            None => self.push_line(level, &line, lines),
        }
    }

    // ----- functions and modules ----------------------------------------------------------

    fn function(&mut self, header: &str, params: &[(String, Ty)], ret: Ty, out: &mut String) {
        self.vars = params
            .iter()
            .map(|(name, ty)| Var {
                name: name.clone(),
                ty: *ty,
                mutable: false,
            })
            .collect();
        self.fn_ret = ret;
        self.loop_depth = 0;
        self.budget = 90;
        let mut lines = Vec::new();
        let n = self.rng.below(6).saturating_add(3);
        self.stmts(n, 1, &mut lines);
        let tail = self.expr(ret, 3, true);
        self.push_line(1, &tail, &mut lines);
        let _ = writeln!(out, "{header} {{");
        for line in lines {
            let _ = writeln!(out, "{line}");
        }
        out.push_str("}\n\n");
    }
}

/// Every `HAZARD_EVERY`-th seed generates a hazard program with unguarded indexing.
///
/// Hazard programs leave list indices and map lookups unguarded (and indices may be
/// negative), so `IndexOutOfBounds` and `KeyNotFound` trap paths stay covered. All other
/// seeds generate safe programs that guard each index and lookup, so most of them run to
/// completion and reach exact fault injection.
pub const HAZARD_EVERY: u64 = 5;

/// Whether [`generate_program`] produces a hazard program for `seed`.
pub const fn is_hazard_seed(seed: u64) -> bool {
    matches!(seed.checked_rem(HAZARD_EVERY), Some(0))
}

/// Generate the deterministic, well-typed Morrow program for `seed`.
pub fn generate_program(seed: u64) -> String {
    let mut rng = Rng::new(seed);
    let indent_unit = rng.pick(&["    ", "  ", "\t"], "    ");
    let mut g = Gen {
        rng,
        vars: Vec::new(),
        next_id: 0,
        helpers: Vec::new(),
        callable: 0,
        loop_depth: 0,
        fn_ret: Ty::Int,
        budget: 0,
        indent_unit,
        has_consts: false,
        safe: !is_hazard_seed(seed),
    };
    let mut out = String::new();
    if g.rng.chance(50) {
        out.push_str("record Point { x: Int, y: Int, tags: List<String> }\n");
        out.push_str("enum Shape { Circle(Int), Rect(Int, Int), Empty }\n\n");
    } else {
        out.push_str("record Point {\n    x: Int,\n    y: Int,\n    tags: List<String>,\n}\n\n");
        out.push_str("enum Shape {\n    Circle(Int),\n    Rect(Int, Int),\n    Empty,\n}\n\n");
    }
    if g.rng.chance(40) {
        out.push_str("const LIMIT = 3\nconst LABEL: String = \"lbl\"\n\n");
        g.has_consts = true;
    }

    let helper_count = g.rng.below(4).saturating_add(1);
    for k in 0..helper_count {
        let nparams = g.rng.below(3);
        let params: Vec<(String, Ty)> = (0..nparams)
            .map(|j| (format!("p{k}_{j}"), g.rng.pick(&ALL_TYS, Ty::Int)))
            .collect();
        let ret = g.rng.pick(&ALL_TYS, Ty::Int);
        let name = format!("h{k}");
        let sig = params
            .iter()
            .map(|(n, t)| format!("{n}: {}", t.name()))
            .collect::<Vec<_>>()
            .join(", ");
        let header = format!("fn {name}({sig}) -> {}", ret.name());
        g.callable = g.helpers.len();
        g.function(&header, &params, ret, &mut out);
        g.helpers.push(Helper {
            name,
            params: params.iter().map(|(_, t)| *t).collect(),
            ret,
        });
    }
    g.callable = g.helpers.len();
    let ret = g.rng.pick(&ALL_TYS, Ty::Int);
    g.function(
        &format!("pub fn main() -> {}", ret.name()),
        &[],
        ret,
        &mut out,
    );
    out
}

// ---------------------------------------------------------------------------------------
// Workload 1: differential oracle + formatter + fault injection
// ---------------------------------------------------------------------------------------

/// Aggregate workload 1 statistics.
#[derive(Debug, Default, Clone)]
pub struct Workload1Stats {
    pub seeds: u64,
    pub values: u64,
    pub traps: BTreeMap<String, u64>,
    pub oracle_agreed: u64,
    pub oracle_skipped: u64,
    pub fault_injections: u64,
    /// Actual VM executions: every compared run calls a planned and an unplanned VM.
    pub vm_runs: u64,
    pub total_fuel: u64,
    pub max_mem_peak: u64,
    /// Hazard programs (unguarded indexing, see [`HAZARD_EVERY`]) and how many trapped.
    pub hazard_programs: u64,
    pub hazard_traps: u64,
    /// Safe (guarded) programs that still trapped with `IndexOutOfBounds` or `KeyNotFound`:
    /// a guard the generator failed to emit. Must stay zero.
    pub guard_escapes: u64,
    pub failures: Vec<DstFailure>,
}

impl fmt::Display for Workload1Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workload1: seeds={} values={} traps={:?} oracle_agreed={} oracle_skipped={} \
             fault_injections={} vm_runs={} total_fuel={} max_mem_peak={} hazard_programs={} \
             hazard_traps={} guard_escapes={} failures={}",
            self.seeds,
            self.values,
            self.traps,
            self.oracle_agreed,
            self.oracle_skipped,
            self.fault_injections,
            self.vm_runs,
            self.total_fuel,
            self.max_mem_peak,
            self.hazard_programs,
            self.hazard_traps,
            self.guard_escapes,
            self.failures.len()
        )
    }
}

/// `count` as a share of `total`, in whole percent (0 when `total` is 0).
fn percent(count: u64, total: u64) -> u64 {
    count.saturating_mul(100).checked_div(total).unwrap_or(0)
}

fn merge_counts<K: Ord>(into: &mut BTreeMap<K, u64>, from: BTreeMap<K, u64>) {
    for (k, v) in from {
        let e = into.entry(k).or_insert(0);
        *e = e.saturating_add(v);
    }
}

impl Workload1Stats {
    /// Add another shard's statistics (soak runs shards on threads).
    pub fn merge(&mut self, other: Self) {
        self.seeds = self.seeds.saturating_add(other.seeds);
        merge(self, &other);
        self.failures.extend(other.failures);
    }

    /// Actual VM executions performed (counted, not estimated).
    pub const fn vm_runs(&self) -> u64 {
        self.vm_runs
    }

    /// Programs that ran to completion and produced a value, in percent of all seeds.
    pub fn completion_percent(&self) -> u64 {
        percent(self.values, self.seeds)
    }

    /// Stable (key, value) counters for the soak JSON report.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        let trap = |kind: &str| self.traps.get(kind).copied().unwrap_or(0);
        vec![
            ("seeds", self.seeds),
            ("values", self.values),
            (
                "traps",
                self.traps.values().fold(0, |a, &b| a.saturating_add(b)),
            ),
            ("traps_index_out_of_bounds", trap("IndexOutOfBounds")),
            ("traps_key_not_found", trap("KeyNotFound")),
            ("completion_percent", self.completion_percent()),
            ("oracle_agreed", self.oracle_agreed),
            ("oracle_skipped", self.oracle_skipped),
            ("fault_injections", self.fault_injections),
            ("vm_runs", self.vm_runs),
            ("total_fuel", self.total_fuel),
            ("max_mem_peak", self.max_mem_peak),
            ("hazard_programs", self.hazard_programs),
            ("hazard_traps", self.hazard_traps),
            ("guard_escapes", self.guard_escapes),
            (
                "failures",
                u64::try_from(self.failures.len()).unwrap_or(u64::MAX),
            ),
        ]
    }

    /// Coverage thresholds; call only after merging all shards, and only from
    /// [`crate::workload::MIN_COVERAGE_SEEDS`] seeds on.
    ///
    /// At least 80% of all programs must complete (90% of safe ones from 100 safe seeds on),
    /// every [`HAZARD_EVERY`]-th seed must be a hazard program, hazard programs must trap
    /// (from 20 of them on, with both `IndexOutOfBounds` and `KeyNotFound` from 100 on),
    /// no safe program may escape its guards, and fault injection and the oracle must run.
    pub fn check_coverage(&self) -> Result<(), String> {
        let mut problems = Vec::new();
        let safe = self.seeds.saturating_sub(self.hazard_programs);
        let hazard_values = self.hazard_programs.saturating_sub(self.hazard_traps);
        let safe_values = self.values.saturating_sub(hazard_values);
        if self.completion_percent() < 80 {
            problems.push(format!(
                "only {}% of programs completed (values {} of {} seeds, want >= 80%)",
                self.completion_percent(),
                self.values,
                self.seeds
            ));
        }
        if safe >= 100 && percent(safe_values, safe) < 90 {
            problems.push(format!(
                "only {safe_values} of {safe} safe programs completed (want >= 90%)"
            ));
        }
        if self.hazard_programs.saturating_mul(HAZARD_EVERY)
            < self.seeds.saturating_sub(HAZARD_EVERY)
        {
            problems.push(format!(
                "only {} hazard programs in {} seeds",
                self.hazard_programs, self.seeds
            ));
        }
        if self.hazard_programs >= 20 && self.hazard_traps == 0 {
            problems.push(String::from("no hazard program trapped"));
        }
        if self.hazard_programs >= 100 {
            for kind in ["IndexOutOfBounds", "KeyNotFound"] {
                if !self.traps.contains_key(kind) {
                    problems.push(format!("no hazard program trapped with {kind}"));
                }
            }
        }
        if self.guard_escapes != 0 {
            problems.push(format!(
                "{} safe programs trapped on a guarded index or lookup",
                self.guard_escapes
            ));
        }
        if self.fault_injections == 0 {
            problems.push(String::from("no exact fuel or memory fault injection ran"));
        }
        if self.oracle_agreed == 0 {
            problems.push(String::from("the oracle never agreed with the VM"));
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!("workload1 coverage: {}", problems.join("; ")))
        }
    }
}

/// Run outcome compared across executions.
type Run = (Result<HostValue, TrapKind>, RunStats);

/// Run `main` on a planned and an unplanned VM, require identical results, and add the two
/// executions to `runs`.
fn run_vm(vm: &mut Vm, program: &Program, limits: Limits, runs: &mut u64) -> Result<Run, String> {
    let (idx, _) = program
        .find_export("main")
        .ok_or_else(|| String::from("export `main` missing"))?;
    let plan = FastPlan::compile(program);
    *runs = runs.saturating_add(2);
    let out = vm.call_planned(program, &plan, &mut NoopHost, idx, &[], limits);
    if vm.live_objects() != 0 || vm.live_bytes() != 0 {
        return Err(format!(
            "arena leak: live_objects={} live_bytes={} (limits {limits:?})",
            vm.live_objects(),
            vm.live_bytes()
        ));
    }
    let raw_out = vm.call(program, &mut NoopHost, idx, &[], limits);
    // Traps must agree in full: kind, message, the call chain with each frame's pc, and
    // the exact counters, including at exhausted fuel and memory boundaries.
    if let (Err(planned), Err(raw)) = (&out, &raw_out)
        && planned != raw
    {
        return Err(format!(
            "FastPlan trap diverged from unplanned VM: planned {} vs raw {}",
            trap_chain(planned),
            trap_chain(raw)
        ));
    }
    let planned_run = match out {
        Ok(o) => (Ok(o.value), o.stats),
        Err(t) => (Err(t.kind), t.stats),
    };
    if vm.live_objects() != 0 || vm.live_bytes() != 0 {
        return Err(format!(
            "arena leak (unplanned): live_objects={} live_bytes={} (limits {limits:?})",
            vm.live_objects(),
            vm.live_bytes()
        ));
    }
    let raw_run = match raw_out {
        Ok(o) => (Ok(o.value), o.stats),
        Err(t) => (Err(t.kind), t.stats),
    };
    if planned_run != raw_run {
        return Err(format!(
            "FastPlan diverged from unplanned VM: planned={} vs raw={}",
            describe(&planned_run),
            describe(&raw_run)
        ));
    }
    Ok(planned_run)
}

/// A trap's kind, message, counters, and call chain (function and pc of every frame).
fn trap_chain(trap: &Trap) -> String {
    let frames = trap
        .frames
        .iter()
        .map(|f| format!("{}@{} ({}:{})", f.func_name, f.pc, f.line, f.col))
        .collect::<Vec<_>>()
        .join(" <- ");
    format!(
        "{} `{}` (fuel {}, mem_peak {}) [{frames}] +{} omitted",
        trap.kind, trap.message, trap.stats.fuel_used, trap.stats.mem_peak, trap.omitted_frames
    )
}

fn describe(run: &Run) -> String {
    let what = match &run.0 {
        Ok(v) => format!("value {}", v.format_canonical()),
        Err(k) => format!("trap {k}"),
    };
    format!(
        "{what} (fuel {}, mem_peak {})",
        run.1.fuel_used, run.1.mem_peak
    )
}

/// Debug rendering of a module with every `Span { .. }` removed, for AST invariance checks.
fn ast_fingerprint(module: &Module) -> String {
    let text = format!("{:?}", module.items);
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split("Span {");
    if let Some(first) = parts.next() {
        out.push_str(first);
    }
    for part in parts {
        out.push_str("Span");
        if let Some((_, rest)) = part.split_once('}') {
            out.push_str(rest);
        }
    }
    out
}

fn parse_module(src: &str) -> Result<Module, String> {
    let mut diags = Vec::new();
    let module = morrow_syntax::parse(SourceId(0), src, &CompileLimits::default(), &mut diags);
    if diags.is_empty() {
        Ok(module)
    } else {
        Err(diags
            .iter()
            .map(|d| format!("{} {}", d.code, d.message))
            .collect::<Vec<_>>()
            .join("; "))
    }
}

/// Run every workload 1 check for one seed.
#[allow(clippy::too_many_lines)]
pub fn check_seed(seed: u64, stats: &mut Workload1Stats) -> Result<(), DstFailure> {
    let src = generate_program(seed);
    let fail = |message: String| DstFailure {
        workload: "workload1",
        seed,
        message,
        source: Some(src.clone()),
    };

    // Formatter idempotency and AST invariance.
    let fmt1 = format_source(&src).map_err(|d| {
        fail(format!(
            "format_source rejected generated program: {}",
            d.iter()
                .map(|x| format!("{} {}", x.code, x.message))
                .collect::<Vec<_>>()
                .join("; ")
        ))
    })?;
    let fmt2 = format_source(&fmt1)
        .map_err(|_| fail(format!("format_source rejected its own output:\n{fmt1}")))?;
    if fmt1 != fmt2 {
        return Err(fail(format!(
            "formatter not idempotent:\n--- fmt ---\n{fmt1}\n--- fmt(fmt) ---\n{fmt2}"
        )));
    }
    let ast = parse_module(&src).map_err(|e| fail(format!("parse failed: {e}")))?;
    let ast_fmt = parse_module(&fmt1)
        .map_err(|e| fail(format!("parse of formatted source failed: {e}\n{fmt1}")))?;
    if ast_fingerprint(&ast) != ast_fingerprint(&ast_fmt) {
        return Err(fail(format!(
            "formatting changed the AST; formatted source:\n{fmt1}"
        )));
    }

    // The formatted spelling parses to the same span-free AST (checked above), so one
    // compilation covers both.
    let program = compile_single("main", &src).map_err(|d| {
        fail(format!(
            "generated program failed to compile: {}",
            d.iter()
                .map(|x| format!("{} {}", x.code, x.message))
                .collect::<Vec<_>>()
                .join("; ")
        ))
    })?;

    // Encode -> decode round trip must be canonical.
    let bytes = encode(&program);
    let reloaded = decode(&bytes).map_err(|e| fail(format!("decode of valid image: {e}")))?;
    if encode(&reloaded) != bytes {
        return Err(fail(String::from("encode(decode(bytes)) != bytes")));
    }

    let mut vm = Vm::new();
    let hazard = is_hazard_seed(seed);
    if hazard {
        stats.hazard_programs = stats.hazard_programs.saturating_add(1);
    }
    let runs = &mut stats.vm_runs;
    let base = run_vm(&mut vm, &reloaded, DST_LIMITS, runs).map_err(&fail)?;
    let direct = run_vm(&mut vm, &program, DST_LIMITS, runs).map_err(&fail)?;
    if base != direct {
        return Err(fail(format!(
            "decoded program differs from compiled program: {} vs {}",
            describe(&base),
            describe(&direct)
        )));
    }
    stats.total_fuel = stats.total_fuel.saturating_add(base.1.fuel_used);
    stats.max_mem_peak = stats.max_mem_peak.max(base.1.mem_peak);

    // Differential comparison against the independent AST oracle. A VM resource trap means
    // the program left the modelled subset, so the (possibly expensive) oracle run is skipped.
    let oracle_out = if matches!(
        base.0,
        Err(TrapKind::OutOfFuel | TrapKind::OutOfMemory | TrapKind::CallDepthExceeded)
    ) {
        OracleResult::Unsupported(String::from("vm resource trap"))
    } else {
        oracle::eval_module(&ast, "main", &[], OracleConfig::default())
    };
    match (&base.0, &oracle_out) {
        (_, OracleResult::Unsupported(_))
        | (Err(TrapKind::OutOfFuel | TrapKind::OutOfMemory | TrapKind::CallDepthExceeded), _) => {
            stats.oracle_skipped = stats.oracle_skipped.saturating_add(1);
        }
        (Ok(v), OracleResult::Value(o)) if v == o => {
            stats.oracle_agreed = stats.oracle_agreed.saturating_add(1);
        }
        (Err(k), OracleResult::Trap(o)) if k == o => {
            stats.oracle_agreed = stats.oracle_agreed.saturating_add(1);
        }
        (_, other) => {
            let oracle_desc = match other {
                OracleResult::Value(v) => format!("value {}", v.format_canonical()),
                OracleResult::Trap(k) => format!("trap {k}"),
                OracleResult::Unsupported(w) => format!("unsupported {w}"),
            };
            return Err(fail(format!(
                "VM/oracle mismatch: vm {} vs oracle {oracle_desc}",
                describe(&base)
            )));
        }
    }

    match &base.0 {
        Ok(_) => stats.values = stats.values.saturating_add(1),
        Err(k) => {
            let entry = stats.traps.entry(k.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
            if hazard {
                stats.hazard_traps = stats.hazard_traps.saturating_add(1);
            } else if matches!(k, TrapKind::IndexOutOfBounds | TrapKind::KeyNotFound) {
                stats.guard_escapes = stats.guard_escapes.saturating_add(1);
            }
            return Ok(());
        }
    }

    // Exact resource boundary fault injection on successful runs.
    let (fuel, mem) = (base.1.fuel_used, base.1.mem_peak);
    let runs = &mut stats.vm_runs;
    let at_fuel = run_vm(&mut vm, &reloaded, Limits { fuel, ..DST_LIMITS }, runs).map_err(&fail)?;
    if at_fuel != base {
        return Err(fail(format!(
            "fuel=F run differs: {} vs {}",
            describe(&at_fuel),
            describe(&base)
        )));
    }
    if let Some(less) = fuel.checked_sub(1) {
        let short = run_vm(
            &mut vm,
            &reloaded,
            Limits {
                fuel: less,
                ..DST_LIMITS
            },
            runs,
        )
        .map_err(&fail)?;
        if short.0 != Err(TrapKind::OutOfFuel) {
            return Err(fail(format!(
                "fuel=F-1 ({less}) should trap OutOfFuel, got {}",
                describe(&short)
            )));
        }
    }
    let at_mem = run_vm(
        &mut vm,
        &reloaded,
        Limits {
            memory_bytes: mem,
            ..DST_LIMITS
        },
        runs,
    )
    .map_err(&fail)?;
    if at_mem != base {
        return Err(fail(format!(
            "memory=M run differs: {} vs {}",
            describe(&at_mem),
            describe(&base)
        )));
    }
    if let Some(less) = mem.checked_sub(1) {
        let short = run_vm(
            &mut vm,
            &reloaded,
            Limits {
                memory_bytes: less,
                ..DST_LIMITS
            },
            runs,
        )
        .map_err(&fail)?;
        if short.0 != Err(TrapKind::OutOfMemory) {
            return Err(fail(format!(
                "memory=M-1 ({less}) should trap OutOfMemory, got {}",
                describe(&short)
            )));
        }
    }
    stats.fault_injections = stats.fault_injections.saturating_add(4);
    Ok(())
}

/// Run workload 1 over the configured seed range, collecting (not stopping at) failures.
pub fn run_workload1(config: DstConfig) -> Workload1Stats {
    let mut stats = Workload1Stats::default();
    for seed in config.range() {
        stats.seeds = stats.seeds.saturating_add(1);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut local = Workload1Stats::default();
            let r = check_seed(seed, &mut local);
            (r, local)
        }));
        match outcome {
            Ok((result, local)) => {
                merge(&mut stats, &local);
                if let Err(f) = result {
                    stats.failures.push(f);
                }
            }
            Err(_) => stats.failures.push(DstFailure {
                workload: "workload1",
                seed,
                message: String::from("panic while checking seed"),
                source: Some(generate_program(seed)),
            }),
        }
    }
    stats
}

fn merge(into: &mut Workload1Stats, from: &Workload1Stats) {
    into.values = into.values.saturating_add(from.values);
    merge_counts(&mut into.traps, from.traps.clone());
    into.hazard_programs = into.hazard_programs.saturating_add(from.hazard_programs);
    into.hazard_traps = into.hazard_traps.saturating_add(from.hazard_traps);
    into.guard_escapes = into.guard_escapes.saturating_add(from.guard_escapes);
    into.oracle_agreed = into.oracle_agreed.saturating_add(from.oracle_agreed);
    into.oracle_skipped = into.oracle_skipped.saturating_add(from.oracle_skipped);
    into.fault_injections = into.fault_injections.saturating_add(from.fault_injections);
    into.vm_runs = into.vm_runs.saturating_add(from.vm_runs);
    into.total_fuel = into.total_fuel.saturating_add(from.total_fuel);
    into.max_mem_peak = into.max_mem_peak.max(from.max_mem_peak);
}

// ---------------------------------------------------------------------------------------
// Workload 2: bytecode mutation fuzzer
// ---------------------------------------------------------------------------------------

/// Aggregate workload 2 statistics.
#[derive(Debug, Default, Clone)]
pub struct Workload2Stats {
    /// Seeds run.
    pub iterations: u64,
    /// Mutated images checked ([`MUTANTS_PER_SEED`] per seed).
    pub images: u64,
    /// Images `decode` rejected, whatever the reason (`validate_rejected` included).
    pub decode_rejected: u64,
    /// Rejected images whose structure was known to be sound (program edits and
    /// payload-only byte edits), so validation rejected them.
    pub validate_rejected: u64,
    /// Images that decoded and validated; every export of each ran.
    pub decoded: u64,
    /// Decoded images on which at least one export ran.
    pub executed: u64,
    /// Mutants equal to their base image, which are not run again.
    pub unchanged: u64,
    /// Exports run, each on a planned and an unplanned VM with identical results.
    pub exports_run: u64,
    /// Actual VM executions (two per export).
    pub vm_runs: u64,
    pub values: u64,
    pub traps: BTreeMap<String, u64>,
    /// Images per mutation kind.
    pub mutations: BTreeMap<&'static str, u64>,
    /// Images per mutation kind and stage reached, keyed `kind.stage` with stage
    /// `parse_rejected`, `validate_rejected`, or `executed`.
    pub stages: BTreeMap<&'static str, u64>,
    pub failures: Vec<DstFailure>,
}

impl fmt::Display for Workload2Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let executed: BTreeMap<&str, u64> = Mutation::ALL
            .iter()
            .map(|m| {
                let n = self
                    .stages
                    .get(m.stage_key(Stage::Executed))
                    .copied()
                    .unwrap_or(0);
                (m.name(), n)
            })
            .collect();
        write!(
            f,
            "workload2: iterations={} images={} decode_rejected={} validate_rejected={} \
             decoded={} exports_run={} vm_runs={} values={} traps={:?} mutations={:?} \
             executed_by_kind={executed:?} failures={}",
            self.iterations,
            self.images,
            self.decode_rejected,
            self.validate_rejected,
            self.decoded,
            self.exports_run,
            self.vm_runs,
            self.values,
            self.traps,
            self.mutations,
            self.failures.len()
        )
    }
}

impl Workload2Stats {
    /// Add another shard's statistics (soak runs shards on threads).
    pub fn merge(&mut self, other: Self) {
        self.iterations = self.iterations.saturating_add(other.iterations);
        self.images = self.images.saturating_add(other.images);
        self.decode_rejected = self.decode_rejected.saturating_add(other.decode_rejected);
        self.validate_rejected = self
            .validate_rejected
            .saturating_add(other.validate_rejected);
        self.decoded = self.decoded.saturating_add(other.decoded);
        self.executed = self.executed.saturating_add(other.executed);
        self.unchanged = self.unchanged.saturating_add(other.unchanged);
        self.exports_run = self.exports_run.saturating_add(other.exports_run);
        self.vm_runs = self.vm_runs.saturating_add(other.vm_runs);
        self.values = self.values.saturating_add(other.values);
        merge_counts(&mut self.traps, other.traps);
        merge_counts(&mut self.mutations, other.mutations);
        merge_counts(&mut self.stages, other.stages);
        self.failures.extend(other.failures);
    }

    /// Actual VM executions performed (counted, not estimated).
    pub const fn vm_runs(&self) -> u64 {
        self.vm_runs
    }

    /// Images that decoded, validated and ran, in percent of all images.
    pub fn executed_percent(&self) -> u64 {
        percent(self.executed, self.images)
    }

    fn stage(&self, kind: Mutation, stage: Stage) -> u64 {
        self.stages.get(kind.stage_key(stage)).copied().unwrap_or(0)
    }

    /// Stable (key, value) counters for the soak JSON report: the totals, then
    /// `kind.parse_rejected`, `kind.validate_rejected` and `kind.executed` per mutation kind.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        let mut out = vec![
            ("iterations", self.iterations),
            ("images", self.images),
            ("decode_rejected", self.decode_rejected),
            ("validate_rejected", self.validate_rejected),
            ("decoded", self.decoded),
            ("executed", self.executed),
            ("unchanged", self.unchanged),
            ("executed_percent", self.executed_percent()),
            ("exports_run", self.exports_run),
            ("vm_runs", self.vm_runs),
            ("values", self.values),
            (
                "traps",
                self.traps.values().fold(0, |a, &b| a.saturating_add(b)),
            ),
            (
                "failures",
                u64::try_from(self.failures.len()).unwrap_or(u64::MAX),
            ),
        ];
        for &kind in Mutation::ALL {
            for stage in [
                Stage::Parse,
                Stage::Validate,
                Stage::NoExport,
                Stage::Unchanged,
                Stage::Executed,
            ] {
                out.push((kind.stage_key(stage), self.stage(kind, stage)));
            }
        }
        out
    }

    /// Coverage thresholds; call only after merging all shards, and only from
    /// [`crate::workload::MIN_COVERAGE_SEEDS`] seeds on.
    ///
    /// At least 25% of images must run an export (about 33% do), validation must reject
    /// some images, exports must produce both values and traps, and from 200 seeds on every
    /// payload and structural mutation kind must reach validation and at least half of them
    /// execution.
    pub fn check_coverage(&self) -> Result<(), String> {
        let mut problems = Vec::new();
        if self.executed_percent() < 25 {
            problems.push(format!(
                "only {}% of mutated images reached execution ({} of {}, want >= 25%)",
                self.executed_percent(),
                self.executed,
                self.images
            ));
        }
        if self.validate_rejected == 0 {
            problems.push(String::from("no image reached and failed validation"));
        }
        if self.values == 0 || self.traps.is_empty() {
            problems.push(format!(
                "exports need both values and traps (values {}, traps {:?})",
                self.values, self.traps
            ));
        }
        if self.vm_runs < self.exports_run.saturating_mul(2) {
            problems.push(String::from("an export ran without its planned twin"));
        }
        if self.iterations >= 200 {
            let structured: Vec<Mutation> = Mutation::ALL
                .iter()
                .copied()
                .filter(|m| m.reaches_validation())
                .collect();
            let unreached: Vec<&str> = structured
                .iter()
                .filter(|&&m| {
                    self.stage(m, Stage::Validate)
                        .saturating_add(self.stage(m, Stage::Executed))
                        == 0
                })
                .map(|m| m.name())
                .collect();
            if !unreached.is_empty() {
                problems.push(format!(
                    "mutation kinds never reached validation: {unreached:?}"
                ));
            }
            let executed = structured
                .iter()
                .filter(|&&m| self.stage(m, Stage::Executed) > 0)
                .count();
            if executed.saturating_mul(2) < structured.len() {
                problems.push(format!(
                    "only {executed} of {} structured mutation kinds reached execution",
                    structured.len()
                ));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!("workload2 coverage: {}", problems.join("; ")))
        }
    }
}

/// Fixed hand-written seed images covering calls, collections, records, and loops.
const FUZZ_BASES: [&str; 3] = [
    "record P { a: Int, b: List<String> }
enum E { X(Int), Y }
fn f(n: Int) -> Int { if n < 2 { n } else { f(n - 1) + f(n - 2) } }
pub fn main() -> List<Int> {
    let mut xs = [1, 2, 3]
    let mut m = [\"a\": 1, \"b\": 2]
    m.insert(\"c\", f(6))
    for k, v in m { xs.push(v) }
    let p = P(a: 1, b: [\"x\"])
    let e = E::X(p.a)
    match e { E::X(n) => xs.push(n), E::Y => xs.push(0) }
    xs
}
",
    "pub fn main() -> String {
    let mut s = \"\"
    let mut i = 0
    while i < 5 { i += 1; s = s + f\"{i},\" }
    s.trim().split(\",\").join(\"-\")
}
",
    "pub fn add(a: Int, b: Float, c: String) -> Float {
    a.to_float() + b + c.byte_len().to_float()
}
pub fn main() -> Option<Int> {
    let r: Result<Int, String> = Ok(3)
    Some(r.unwrap_or(0) * 2)
}
",
];

fn default_arg(ty: &TypeRef) -> HostValue {
    match ty {
        TypeRef::Bool => HostValue::Bool(false),
        TypeRef::Int => HostValue::Int(1),
        TypeRef::Float => HostValue::Float(0.5),
        TypeRef::String => HostValue::String(String::from("s")),
        TypeRef::List(_) => HostValue::List(Vec::new()),
        TypeRef::Map(..) => HostValue::Map(Vec::new()),
        TypeRef::Option(_) => HostValue::Variant {
            type_name: String::from("Option"),
            variant_name: String::from("None"),
            fields: Vec::new(),
        },
        // Nominal values are deliberately left malformed: the VM must reject them cleanly.
        TypeRef::Unit | TypeRef::Result(..) | TypeRef::Record(_) | TypeRef::Enum(_) => {
            HostValue::Unit
        }
    }
}

/// Mutated images checked per workload 2 seed, all from the same base program.
pub const MUTANTS_PER_SEED: u64 = 4;

/// How far a mutated image got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// `decode` rejected it before its structure was known to be sound.
    Parse,
    /// Its structure was sound, but validation rejected it.
    Validate,
    /// It decoded and validated, but it has no export, so nothing ran.
    NoExport,
    /// The mutation left the image byte-for-byte equal to its base; it was not run.
    Unchanged,
    /// It decoded and validated, and every export ran (at least one).
    Executed,
}

macro_rules! mutation_kinds {
    ($($variant:ident => $name:literal,)*) => {
        /// Kinds of change workload 2 applies to a valid image.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Mutation {
            $($variant,)*
        }

        impl Mutation {
            const ALL: &'static [Self] = &[$(Self::$variant,)*];

            const fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            const fn stage_key(self, stage: Stage) -> &'static str {
                match (self, stage) {
                    $(
                        (Self::$variant, Stage::Parse) => concat!($name, ".parse_rejected"),
                        (Self::$variant, Stage::Validate) => concat!($name, ".validate_rejected"),
                        (Self::$variant, Stage::NoExport) => concat!($name, ".no_export"),
                        (Self::$variant, Stage::Unchanged) => concat!($name, ".unchanged"),
                        (Self::$variant, Stage::Executed) => concat!($name, ".executed"),
                    )*
                }
            }
        }
    };
}

mutation_kinds! {
    // Raw byte edits without framing repair: most fail structural decoding.
    BitFlip => "bit_flip",
    Truncate => "truncate",
    HeaderTweak => "header_tweak",
    RandomWord => "random_word",
    InsertBytes => "insert_bytes",
    ByteSaturate => "byte_saturate",
    // Byte edits with the header `total_len` repaired.
    TruncateFramed => "truncate_framed",
    InsertFramed => "insert_framed",
    // Byte edits confined to payload the structural decoder never interprets.
    CodeBitFlip => "code_bit_flip",
    CodeWord => "code_word",
    FieldWord => "field_word",
    // Structural program edits, validated directly and then encoded.
    OpReplace => "op_replace",
    OpSwap => "op_swap",
    OperandTweak => "operand_tweak",
    OpcodeSwap => "opcode_swap",
    JumpTarget => "jump_target",
    Frame => "frame",
    Signature => "signature",
    ConstPool => "const_pool",
    ExportFlip => "export_flip",
    CodeTruncate => "code_truncate",
    TypeRefs => "type_refs",
    StringPool => "string_pool",
}

impl Mutation {
    /// Raw byte edits, which make no attempt to keep the image decodable.
    const fn is_raw(self) -> bool {
        matches!(
            self,
            Self::BitFlip
                | Self::Truncate
                | Self::HeaderTweak
                | Self::RandomWord
                | Self::InsertBytes
                | Self::ByteSaturate
        )
    }

    /// Byte edits whose structure is guaranteed to parse, so a rejection is a validation one.
    const fn keeps_structure(self) -> bool {
        matches!(self, Self::CodeBitFlip | Self::CodeWord | Self::FieldWord)
    }

    /// Edits whose rejection is attributable to validation: payload-only byte edits and
    /// structural program edits.
    const fn reaches_validation(self) -> bool {
        !self.is_raw() && !matches!(self, Self::TruncateFramed | Self::InsertFramed)
    }
}

/// Opcodes with the same verified stack effect, so swapping one for another keeps stack
/// heights valid while confusing operand types.
const OP_GROUPS: [&[Op]; 8] = [
    &[
        Op::AddI,
        Op::SubI,
        Op::MulI,
        Op::DivI,
        Op::RemI,
        Op::LtI,
        Op::LeI,
        Op::AddF,
        Op::SubF,
        Op::MulF,
        Op::DivF,
        Op::LtF,
        Op::LeF,
        Op::Eq,
        Op::LtS,
        Op::LeS,
        Op::ListGet,
        Op::ListPush,
        Op::MapGet,
    ],
    &[
        Op::NegI,
        Op::NegF,
        Op::Not,
        Op::ToDisplay,
        Op::ListLen,
        Op::MapLen,
    ],
    &[Op::Unit, Op::True, Op::False],
    &[Op::ListSet, Op::MapInsert],
    &[Op::Dup, Op::ListPop],
    &[Op::ListTake, Op::MapTake, Op::MapRemove, Op::MapEntryAt],
    &[Op::JumpIfFalse, Op::JumpIfTrue],
    &[Op::Load, Op::Take],
];

/// A valid image and where its uninterpreted payload lives.
struct FuzzBase {
    source: String,
    program: Program,
    image: Vec<u8>,
    /// Byte offset and word count of the code words.
    code: Option<(usize, usize)>,
    /// Byte offset and word count of other fixed-width payload: function frame fields,
    /// debug entries, and `Int` and `String` constant payloads.
    fields: Vec<(usize, usize)>,
}

/// Offset of the first byte where `edited` encodes differently from `image`, provided the
/// two have the same length and every difference lies within `width` bytes of it.
fn locate(image: &[u8], edited: &Program, width: usize) -> Option<usize> {
    let bytes = encode(edited);
    if bytes.len() != image.len() {
        return None;
    }
    let mut diffs = image
        .iter()
        .zip(&bytes)
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| i);
    let first = diffs.next()?;
    let end = first.saturating_add(width);
    let contained = diffs.all(|i| i < end);
    (contained && first >= morrow_bytecode::codec::HEADER_LEN).then_some(first)
}

impl FuzzBase {
    /// Encode `program` and find its payload by encoding single-field edits.
    fn new(source: String, program: Program) -> Self {
        let image = encode(&program);
        let code = program.code.first().and_then(|&first| {
            let mut q = program.clone();
            if let Some(w) = q.code.first_mut() {
                *w = !first;
            }
            locate(&image, &q, 4).map(|at| (at, program.code.len()))
        });
        let mut fields = Vec::new();
        for i in 0..program.funcs.len() {
            let mut q = program.clone();
            if let Some(f) = q.funcs.get_mut(i) {
                f.local_count = !f.local_count;
            }
            if let Some(at) = locate(&image, &q, 4) {
                // local_count, max_stack, code_start, code_len.
                fields.push((at, 4));
            }
        }
        if let Some(first) = program.debug_entries.first() {
            let mut q = program.clone();
            if let Some(e) = q.debug_entries.first_mut() {
                e.func_idx = !first.func_idx;
            }
            if let Some(at) = locate(&image, &q, 4) {
                let words = program.debug_entries.len().saturating_mul(7);
                fields.push((at, words));
            }
        }
        for (i, c) in program.consts.iter().enumerate() {
            let (edited, words): (ConstValue, usize) = match *c {
                ConstValue::Int(v) => (ConstValue::Int(!v), 2),
                ConstValue::String(idx) => (ConstValue::String(!idx), 1),
                // Float payloads can turn non-finite, which the structural decoder rejects.
                ConstValue::Float(_) => continue,
            };
            let mut q = program.clone();
            if let Some(slot) = q.consts.get_mut(i) {
                *slot = edited;
            }
            if let Some(at) = locate(&image, &q, words.saturating_mul(4)) {
                fields.push((at, words));
            }
        }
        Self {
            source,
            program,
            image,
            code,
            fields,
        }
    }
}

fn read_word(bytes: &[u8], at: usize) -> Option<u32> {
    let raw: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(u32::from_le_bytes(raw))
}

fn write_word(bytes: &mut [u8], at: usize, word: u32) {
    if let Some(slot) = at.checked_add(4).and_then(|end| bytes.get_mut(at..end)) {
        slot.copy_from_slice(&word.to_le_bytes());
    }
}

/// Byte offset of a random word inside a `(start, words)` region.
fn pick_word(rng: &mut Rng, (start, words): (usize, usize)) -> usize {
    start.saturating_add(rng.below_usize(words).saturating_mul(4))
}

/// A nearby or boundary value for an integer field.
fn tweak_u32(old: u32, rng: &mut Rng) -> u32 {
    match rng.below(6) {
        0 => old.wrapping_add(1),
        1 => old.wrapping_sub(1),
        2 => 0,
        3 => old ^ 1u32.wrapping_shl(u32::try_from(rng.below(32)).unwrap_or(0)),
        4 => u32::try_from(rng.below(64)).unwrap_or(0),
        _ => u32::MAX,
    }
}

/// Half the time `word` with its opcode swapped within its [`OP_GROUPS`] group, otherwise
/// [`random_inst`].
fn swap_or_random_inst(word: u32, rng: &mut Rng) -> u32 {
    if rng.chance(50)
        && let Some((op, operand)) = decode_inst(word)
        && let Some(group) = OP_GROUPS.iter().find(|g| g.contains(&op))
    {
        let others: Vec<Op> = group.iter().copied().filter(|&o| o != op).collect();
        return encode_inst(rng.pick(&others, op), operand).unwrap_or(word);
    }
    random_inst(rng)
}

/// A structurally valid instruction word with a small operand, or a random word.
fn random_inst(rng: &mut Rng) -> u32 {
    let byte = u8::try_from(rng.below(0x73)).unwrap_or(0);
    let operand = if rng.chance(50) {
        0
    } else {
        let range = if rng.chance(80) { 8 } else { 256 };
        u32::try_from(rng.below(range)).unwrap_or(0)
    };
    Op::from_byte(byte)
        .and_then(|op| encode_inst(op, operand))
        .unwrap_or_else(|| u32::try_from(rng.below(u64::from(u32::MAX))).unwrap_or(0))
}

fn random_type(rng: &mut Rng, user_types: usize) -> TypeRef {
    let ids = u64::try_from(user_types)
        .unwrap_or(0)
        .saturating_add(u64::from(USER_TYPE_START))
        .saturating_add(1);
    let id = TypeId(u16::try_from(rng.below(ids)).unwrap_or(0));
    match rng.below(12) {
        0 => TypeRef::Unit,
        1 => TypeRef::Bool,
        2 => TypeRef::Int,
        3 => TypeRef::Float,
        4 => TypeRef::String,
        5 => TypeRef::List(Box::new(TypeRef::Int)),
        6 => TypeRef::List(Box::new(TypeRef::String)),
        7 => TypeRef::Map(MapKeyType::String, Box::new(TypeRef::Int)),
        8 => TypeRef::Option(Box::new(TypeRef::Int)),
        9 => TypeRef::Result(Box::new(TypeRef::Int), Box::new(TypeRef::String)),
        10 => TypeRef::Record(id),
        _ => TypeRef::Enum(id),
    }
}

/// Code index of a random word inside function `f`, if it has code.
fn word_in_func(p: &Program, f: usize, rng: &mut Rng) -> Option<usize> {
    let func = p.funcs.get(f)?;
    let start = usize::try_from(func.code_start).ok()?;
    let len = usize::try_from(func.code_len).ok()?;
    let i = start.checked_add(rng.below_usize(len))?;
    (i < p.code.len()).then_some(i)
}

/// Apply one structural edit to a copy of `program`.
#[allow(clippy::too_many_lines, clippy::many_single_char_names)] // one arm per edit kind
fn mutate_program(program: &Program, rng: &mut Rng) -> (Mutation, Program) {
    let mut p = program.clone();
    let user_types = p.types.defs().len();
    let f = rng.below_usize(p.funcs.len());
    let kind = match rng.below(12) {
        0 => {
            if let Some(slot) = word_in_func(&p, f, rng).and_then(|i| p.code.get_mut(i)) {
                *slot = random_inst(rng);
            }
            Mutation::OpReplace
        }
        1 => {
            // Swap two words of one function (mostly) or anywhere in the code.
            let a = word_in_func(&p, f, rng).unwrap_or(0);
            let b = if rng.chance(75) {
                word_in_func(&p, f, rng).unwrap_or(0)
            } else {
                rng.below_usize(p.code.len())
            };
            if a < p.code.len() && b < p.code.len() {
                p.code.swap(a, b);
            }
            Mutation::OpSwap
        }
        2 => {
            // Keep the opcode, change its operand (constant, slot, callee, field, builtin...).
            if let Some(slot) = word_in_func(&p, f, rng).and_then(|i| p.code.get_mut(i))
                && let Some((op, operand)) = decode_inst(*slot)
            {
                let new = tweak_u32(operand, rng) & MAX_OPERAND;
                *slot = encode_inst(op, new).unwrap_or(*slot);
            }
            Mutation::OperandTweak
        }
        3 => {
            // Swap the opcode for another one with the same stack effect.
            let found = (0..8).find_map(|_| {
                let i = word_in_func(&p, f, rng)?;
                let (op, operand) = decode_inst(*p.code.get(i)?)?;
                let group = OP_GROUPS.iter().find(|g| g.contains(&op))?;
                Some((i, operand, *group))
            });
            if let Some((i, operand, group)) = found
                && let Some(slot) = p.code.get_mut(i)
            {
                let current = decode_inst(*slot).map(|(op, _)| op);
                let others: Vec<Op> = group
                    .iter()
                    .copied()
                    .filter(|&o| Some(o) != current)
                    .collect();
                let op = rng.pick(&others, Op::Nop);
                *slot = encode_inst(op, operand).unwrap_or(*slot);
            }
            Mutation::OpcodeSwap
        }
        4 => {
            // Retarget a jump inside its function.
            let jumps: Vec<usize> = p
                .funcs
                .iter()
                .flat_map(|func| {
                    let start = usize::try_from(func.code_start).unwrap_or(0);
                    let len = usize::try_from(func.code_len).unwrap_or(0);
                    start..start.saturating_add(len)
                })
                .filter(|&i| {
                    p.code
                        .get(i)
                        .and_then(|&w| decode_inst(w))
                        .is_some_and(|(op, _)| {
                            matches!(op, Op::Jump | Op::JumpIfFalse | Op::JumpIfTrue)
                        })
                })
                .collect();
            let i = rng.pick(&jumps, usize::MAX);
            let owner = p.funcs.iter().find(|func| {
                let start = usize::try_from(func.code_start).unwrap_or(0);
                let len = usize::try_from(func.code_len).unwrap_or(0);
                (start..start.saturating_add(len)).contains(&i)
            });
            let len = owner.map_or(1, |func| u64::from(func.code_len));
            let target = u32::try_from(rng.below(len)).unwrap_or(0);
            if let Some(slot) = p.code.get_mut(i)
                && let Some((op, _)) = decode_inst(*slot)
            {
                *slot = encode_inst(op, target).unwrap_or(*slot);
            }
            Mutation::JumpTarget
        }
        5 => {
            if let Some(func) = p.funcs.get_mut(f) {
                let field = match rng.below(4) {
                    0 => &mut func.max_stack,
                    1 => &mut func.local_count,
                    2 => &mut func.code_start,
                    _ => &mut func.code_len,
                };
                *field = if rng.chance(50) {
                    field.saturating_sub(1)
                } else {
                    field.saturating_add(1)
                };
            }
            Mutation::Frame
        }
        6 => {
            let ty = random_type(rng, user_types);
            let sig = if rng.chance(20) && !p.externs.is_empty() {
                let e = rng.below_usize(p.externs.len());
                p.externs.get_mut(e).map(|ext| &mut ext.sig)
            } else {
                p.funcs.get_mut(f).map(|func| &mut func.sig)
            };
            if let Some(sig) = sig {
                match rng.below(4) {
                    0 => sig.ret = ty,
                    1 => sig.params.push(ty),
                    2 => {
                        let _ = sig.params.pop();
                    }
                    _ => {
                        let k = rng.below_usize(sig.params.len());
                        if let Some(slot) = sig.params.get_mut(k) {
                            *slot = ty;
                        }
                    }
                }
            }
            Mutation::Signature
        }
        7 => {
            let i = rng.below_usize(p.consts.len());
            let j = rng.below_usize(p.consts.len());
            let strings = u64::try_from(p.strings.len()).unwrap_or(0);
            let other = p.consts.get(j).cloned();
            if let Some(c) = p.consts.get_mut(i) {
                *c = match rng.below(8) {
                    0 => ConstValue::Int(i64::MAX),
                    1 => ConstValue::Int(i64::MIN),
                    2 => ConstValue::Int(-1),
                    3 => match *c {
                        ConstValue::Int(v) => ConstValue::Int(v.wrapping_add(1)),
                        _ => ConstValue::Int(0),
                    },
                    4 => ConstValue::Float(f64::MAX),
                    5 => ConstValue::Float(-0.0),
                    6 => ConstValue::String(
                        u32::try_from(rng.below(strings.saturating_add(2))).unwrap_or(0),
                    ),
                    _ => other.unwrap_or_else(|| c.clone()),
                };
            }
            Mutation::ConstPool
        }
        8 => {
            if let Some(func) = p.funcs.get_mut(f) {
                func.is_export = !func.is_export;
            }
            Mutation::ExportFlip
        }
        9 => {
            let _ = p.code.pop();
            Mutation::CodeTruncate
        }
        10 => {
            let ty = random_type(rng, user_types);
            let k = rng.below_usize(p.type_refs.len());
            match p.type_refs.get_mut(k) {
                Some(slot) => *slot = ty,
                None => p.type_refs.push(ty),
            }
            Mutation::TypeRefs
        }
        _ => {
            let k = rng.below_usize(p.strings.len());
            let other = p.strings.get(rng.below_usize(p.strings.len())).cloned();
            if let Some(s) = p.strings.get_mut(k) {
                match rng.below(4) {
                    0 => s.clear(),
                    1 => s.push('x'),
                    2 => *s = String::from("\u{e9}\u{65e5}"),
                    _ => *s = other.unwrap_or_default(),
                }
            }
            Mutation::StringPool
        }
    };
    (kind, p)
}

/// Apply one raw byte edit (no framing repair).
fn mutate_bytes(bytes: &[u8], rng: &mut Rng) -> (Mutation, Vec<u8>) {
    let mut out = bytes.to_vec();
    let len = out.len();
    let kind = match rng.below(6) {
        0 => {
            let flips = rng.below(4).saturating_add(1);
            for _ in 0..flips {
                let i = rng.below_usize(len);
                let bit = u32::try_from(rng.below(8)).unwrap_or(0);
                if let Some(b) = out.get_mut(i) {
                    *b ^= 1u8.wrapping_shl(bit);
                }
            }
            Mutation::BitFlip
        }
        1 => {
            out.truncate(rng.below_usize(len));
            Mutation::Truncate
        }
        2 => {
            let i = rng.below_usize(morrow_bytecode::codec::HEADER_LEN.min(len));
            if let Some(b) = out.get_mut(i) {
                *b = u8::try_from(rng.below(256)).unwrap_or(0);
            }
            Mutation::HeaderTweak
        }
        3 => {
            let words = len.checked_div(4).unwrap_or(0);
            let w = rng.below_usize(words);
            let start = w.saturating_mul(4);
            let word = rng.next_u64().to_le_bytes();
            for (offset, byte) in word.iter().take(4).enumerate() {
                if let Some(b) = out.get_mut(start.saturating_add(offset)) {
                    *b = *byte;
                }
            }
            Mutation::RandomWord
        }
        4 => {
            insert_random_bytes(&mut out, 0, rng);
            Mutation::InsertBytes
        }
        _ => {
            let i = rng.below_usize(len);
            if let Some(b) = out.get_mut(i) {
                *b = if rng.chance(50) { 0x00 } else { 0xFF };
            }
            Mutation::ByteSaturate
        }
    };
    (kind, out)
}

/// Insert `0..16` random bytes at a random offset at or after `from`.
fn insert_random_bytes(out: &mut Vec<u8>, from: usize, rng: &mut Rng) {
    let span = out.len().saturating_sub(from);
    let i = from.saturating_add(rng.below_usize(span.saturating_add(1)));
    let extra: Vec<u8> = (0..rng.below(16))
        .map(|_| u8::try_from(rng.below(256)).unwrap_or(0))
        .collect();
    let tail = out.split_off(i.min(out.len()));
    out.extend(extra);
    out.extend(tail);
}

/// Flip bits in, or replace, one code word of `out`.
fn mutate_code_word(out: &mut [u8], code: (usize, usize), rng: &mut Rng) -> Mutation {
    let at = pick_word(rng, code);
    let old = read_word(out, at).unwrap_or(0);
    let (kind, word) = if rng.chance(50) {
        // Mostly low operand bits, which keep more words valid.
        let mut w = old;
        for _ in 0..rng.below(3).saturating_add(1) {
            let bit = if rng.chance(60) {
                rng.below(8).saturating_add(8)
            } else {
                rng.below(32)
            };
            w ^= 1u32.wrapping_shl(u32::try_from(bit).unwrap_or(0));
        }
        (Mutation::CodeBitFlip, w)
    } else {
        (Mutation::CodeWord, swap_or_random_inst(old, rng))
    };
    write_word(out, at, word);
    kind
}

/// Apply one byte edit that keeps the image framed: a length change with `total_len`
/// repaired, or an in-place edit of payload the structural decoder never interprets.
fn mutate_framed(base: &FuzzBase, rng: &mut Rng) -> (Mutation, Vec<u8>) {
    let header = morrow_bytecode::codec::HEADER_LEN;
    let mut out = base.image.clone();
    let kind = match rng.below(8) {
        0 => {
            let span = out.len().saturating_sub(header);
            out.truncate(header.saturating_add(rng.below_usize(span)));
            Mutation::TruncateFramed
        }
        1 => {
            insert_random_bytes(&mut out, header, rng);
            Mutation::InsertFramed
        }
        2..=4 => {
            if let Some(code) = base.code {
                mutate_code_word(&mut out, code, rng)
            } else {
                out.truncate(out.len().saturating_sub(1));
                Mutation::TruncateFramed
            }
        }
        _ => {
            let region = base
                .fields
                .get(rng.below_usize(base.fields.len()))
                .copied()
                .or(base.code);
            if let Some(region) = region {
                let at = pick_word(rng, region);
                let old = read_word(&out, at).unwrap_or(0);
                write_word(&mut out, at, tweak_u32(old, rng));
            }
            Mutation::FieldWord
        }
    };
    let total = u32::try_from(out.len()).unwrap_or(u32::MAX);
    write_word(&mut out, morrow_bytecode::codec::TOTAL_LEN_OFFSET, total);
    (kind, out)
}

/// Decode `image` and run every export on a planned and an unplanned VM.
fn fuzz_image(image: &[u8], kind: Mutation, stats: &mut Workload2Stats) -> Result<Stage, String> {
    let Ok(program) = decode(image) else {
        stats.decode_rejected = stats.decode_rejected.saturating_add(1);
        return Ok(if kind.keeps_structure() {
            stats.validate_rejected = stats.validate_rejected.saturating_add(1);
            Stage::Validate
        } else {
            Stage::Parse
        });
    };
    if encode(&program) != image {
        return Err(String::from("decode accepted a non-canonical image"));
    }
    stats.decoded = stats.decoded.saturating_add(1);
    Ok(executed_stage(run_exports(&program, stats)?, stats))
}

/// Stage of an image that decoded and validated, given how many exports ran.
const fn executed_stage(exports: u64, stats: &mut Workload2Stats) -> Stage {
    if exports == 0 {
        return Stage::NoExport;
    }
    stats.executed = stats.executed.saturating_add(1);
    Stage::Executed
}

/// Validate a structurally edited program, require `decode(encode(p))` to agree, and run it.
fn fuzz_program(p: &Program, stats: &mut Workload2Stats) -> Result<Stage, String> {
    let valid = morrow_bytecode::validate(p);
    let image = encode(p);
    match (valid, decode(&image)) {
        (Err(_), Err(_)) => {
            stats.decode_rejected = stats.decode_rejected.saturating_add(1);
            stats.validate_rejected = stats.validate_rejected.saturating_add(1);
            Ok(Stage::Validate)
        }
        (Ok(()), Ok(program)) => {
            if encode(&program) != image {
                return Err(String::from(
                    "decode(encode(p)) does not re-encode canonically",
                ));
            }
            stats.decoded = stats.decoded.saturating_add(1);
            Ok(executed_stage(run_exports(&program, stats)?, stats))
        }
        (Ok(()), Err(e)) => Err(format!(
            "validate accepted, but decode(encode(p)) rejected: {e}"
        )),
        (Err(e), Ok(_)) => Err(format!(
            "validate rejected ({e}), but decode(encode(p)) accepted"
        )),
    }
}

/// Run every export on a planned and an unplanned VM; returns how many exports ran.
fn run_exports(program: &Program, stats: &mut Workload2Stats) -> Result<u64, String> {
    let plan = FastPlan::compile(program);
    let mut vm = Vm::new();
    let mut ran = 0u64;
    for (idx, func) in program.funcs.iter().enumerate() {
        if !func.is_export {
            continue;
        }
        let export = u32::try_from(idx).map_err(|_| String::from("export index overflow"))?;
        let args: Vec<HostValue> = func.sig.params.iter().map(default_arg).collect();
        stats.vm_runs = stats.vm_runs.saturating_add(2);
        let planned = vm.call_planned(program, &plan, &mut NoopHost, export, &args, FUZZ_LIMITS);
        let raw_leak = (vm.live_objects(), vm.live_bytes());
        let raw = vm.call(program, &mut NoopHost, export, &args, FUZZ_LIMITS);
        stats.exports_run = stats.exports_run.saturating_add(1);
        ran = ran.saturating_add(1);
        for (which, (objects, bytes)) in [
            ("planned", raw_leak),
            ("unplanned", (vm.live_objects(), vm.live_bytes())),
        ] {
            if objects != 0 || bytes != 0 {
                return Err(format!(
                    "arena leak after {which} export `{}`: live_objects={objects} live_bytes={bytes}",
                    func.name
                ));
            }
        }
        if planned != raw {
            let show = |r: &Result<Outcome, Trap>| match r {
                Err(t) => trap_chain(t),
                Ok(_) => describe_full(r),
            };
            return Err(format!(
                "FastPlan diverged from unplanned VM on export `{}`: planned {} vs unplanned {}",
                func.name,
                show(&planned),
                show(&raw)
            ));
        }
        let run_stats = match &raw {
            Ok(o) => o.stats,
            Err(t) => t.stats,
        };
        if run_stats.fuel_used > FUZZ_LIMITS.fuel || run_stats.mem_peak > FUZZ_LIMITS.memory_bytes {
            return Err(format!(
                "limits exceeded: fuel_used={} mem_peak={}",
                run_stats.fuel_used, run_stats.mem_peak
            ));
        }
        match raw {
            Ok(_) => stats.values = stats.values.saturating_add(1),
            Err(t) => {
                let e = stats.traps.entry(t.kind.to_string()).or_insert(0);
                *e = e.saturating_add(1);
            }
        }
    }
    Ok(ran)
}

/// Fixed workload 2 bases: the hand-written images, v0.2 and fast-path programs (with
/// `testhost` externs the fuzzer's `NoopHost` refuses), and the first generated programs.
fn fuzz_bases() -> Result<Vec<FuzzBase>, String> {
    let mut bases = Vec::new();
    for src in FUZZ_BASES {
        let p = compile_single("main", src).map_err(|_| String::from("fixed fuzz base"))?;
        bases.push(FuzzBase::new(src.to_owned(), (*p).clone()));
    }
    let shaped = (0..4u64)
        .map(slice_base_program)
        .chain((0..3u64).map(fused_base_program));
    for src in shaped {
        let p = compile_with_testhost(&src)?;
        bases.push(FuzzBase::new(src, (*p).clone()));
    }
    for seed in 0..8u64 {
        let src = generate_program(seed);
        if let Ok(p) = compile_single("main", &src) {
            bases.push(FuzzBase::new(src, (*p).clone()));
        }
    }
    Ok(bases)
}

/// Check the [`MUTANTS_PER_SEED`] mutants of one seed; odd seeds mutate that seed's
/// generated program, even seeds a fixed base.
fn check_mutants(
    seed: u64,
    bases: &[FuzzBase],
    stats: &mut Workload2Stats,
) -> Result<(), DstFailure> {
    let mut rng = Rng::new(seed ^ 0xF0F0_5EED);
    let fresh;
    let base = if seed.checked_rem(2) == Some(1)
        && let Ok(p) = compile_single("main", &generate_program(seed))
    {
        fresh = FuzzBase::new(generate_program(seed), (*p).clone());
        &fresh
    } else {
        let pick = rng.below_usize(bases.len());
        bases.get(pick).ok_or_else(|| DstFailure {
            workload: "workload2",
            seed,
            message: String::from("no fuzz base"),
            source: None,
        })?
    };
    for m in 0..MUTANTS_PER_SEED {
        let roll = rng.below(100);
        let (kind, outcome) = if roll < 45 {
            let (kind, p) = mutate_program(&base.program, &mut rng);
            if encode(&p) == base.image {
                (kind, Ok(Stage::Unchanged))
            } else {
                (kind, fuzz_with_catch(|s| fuzz_program(&p, s), stats))
            }
        } else {
            let (kind, image) = if roll < 75 {
                mutate_framed(base, &mut rng)
            } else {
                mutate_bytes(&base.image, &mut rng)
            };
            if image == base.image {
                (kind, Ok(Stage::Unchanged))
            } else {
                (
                    kind,
                    fuzz_with_catch(|s| fuzz_image(&image, kind, s), stats),
                )
            }
        };
        if matches!(outcome, Ok(Stage::Unchanged)) {
            stats.unchanged = stats.unchanged.saturating_add(1);
        }
        stats.images = stats.images.saturating_add(1);
        let counter = stats.mutations.entry(kind.name()).or_insert(0);
        *counter = counter.saturating_add(1);
        match outcome {
            Ok(stage) => {
                let e = stats.stages.entry(kind.stage_key(stage)).or_insert(0);
                *e = e.saturating_add(1);
            }
            Err(message) => {
                return Err(DstFailure {
                    workload: "workload2",
                    seed,
                    message: format!("mutant {m} ({}): {message}", kind.name()),
                    source: Some(base.source.clone()),
                });
            }
        }
    }
    Ok(())
}

/// Run one mutant check, turning a panic into an error and merging its counters.
fn fuzz_with_catch(
    check: impl FnOnce(&mut Workload2Stats) -> Result<Stage, String>,
    stats: &mut Workload2Stats,
) -> Result<Stage, String> {
    let mut local = Workload2Stats::default();
    let result = catch_unwind(AssertUnwindSafe(|| check(&mut local)));
    stats.merge(local);
    result.unwrap_or_else(|_| {
        Err(String::from(
            "panic while decoding or executing mutated image",
        ))
    })
}

/// Run workload 2 over the configured seed range.
pub fn run_workload2(config: DstConfig) -> Workload2Stats {
    let mut stats = Workload2Stats::default();
    let bases = match fuzz_bases() {
        Ok(bases) => bases,
        Err(message) => {
            stats.failures.push(DstFailure {
                workload: "workload2",
                seed: 0,
                message: format!("fuzz base programs failed to compile: {message}"),
                source: None,
            });
            return stats;
        }
    };
    for seed in config.range() {
        stats.iterations = stats.iterations.saturating_add(1);
        if let Err(f) = check_mutants(seed, &bases, &mut stats) {
            stats.failures.push(f);
        }
    }
    stats
}

// ---------------------------------------------------------------------------------------
// Workload 3: stepped slicing and mid-run cancellation
// ---------------------------------------------------------------------------------------

/// Aggregate workload 3 statistics.
#[derive(Debug, Default, Clone)]
pub struct Workload3Stats {
    pub seeds: u64,
    /// Programs checked (one generated and one v0.2 base program per seed).
    pub programs: u64,
    pub values: u64,
    pub traps: BTreeMap<String, u64>,
    /// `Vm::resume` calls made by the single-instruction (`slice_fuel = 1`) replays.
    pub single_step_slices: u64,
    /// `Vm::resume` calls made by the random-slice replays.
    pub random_slices: u64,
    /// Host calls answered through `Vm::provide`.
    pub provided: u64,
    /// Runs cancelled while still active, and how many of those were awaiting a host reply.
    pub cancelled_mid_run: u64,
    pub cancelled_pending: u64,
    /// Runs that ended before the chosen number of slices, so `cancel` was a no-op.
    pub finished_before_cancel: u64,
    /// Planned-versus-unplanned lockstep runs and the slices they compared.
    pub lockstep_runs: u64,
    pub lockstep_slices: u64,
    /// Suspension points where both VMs produced byte-identical `MRCK` checkpoints.
    pub checkpoint_parity: u64,
    /// Lockstep runs that continued on a VM restored from a mid-run checkpoint.
    pub restores: u64,
    /// Host calls whose sequence (arguments and counters) matched across the two VMs.
    pub recorded_host_calls: u64,
    /// Lockstep runs cut short by an exact or random fuel or memory limit.
    pub boundary_traps: u64,
    /// Actual VM executions: blocking, stepped, cancelled and follow-up runs, and both VMs
    /// of every lockstep run.
    pub vm_runs: u64,
    pub failures: Vec<DstFailure>,
}

impl Workload3Stats {
    /// Add another shard's statistics (soak runs shards on threads).
    pub fn merge(&mut self, other: Self) {
        self.seeds = self.seeds.saturating_add(other.seeds);
        merge3(self, &other);
        self.failures.extend(other.failures);
    }

    /// Actual VM executions performed (counted, not estimated).
    pub const fn vm_runs(&self) -> u64 {
        self.vm_runs
    }

    /// Stable (key, value) counters for the soak JSON report.
    pub fn counters(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("seeds", self.seeds),
            ("programs", self.programs),
            ("values", self.values),
            (
                "traps",
                self.traps.values().fold(0, |a, &b| a.saturating_add(b)),
            ),
            ("single_step_slices", self.single_step_slices),
            ("random_slices", self.random_slices),
            ("provided", self.provided),
            ("cancelled_mid_run", self.cancelled_mid_run),
            ("cancelled_pending", self.cancelled_pending),
            ("finished_before_cancel", self.finished_before_cancel),
            ("lockstep_runs", self.lockstep_runs),
            ("lockstep_slices", self.lockstep_slices),
            ("checkpoint_parity", self.checkpoint_parity),
            ("restores", self.restores),
            ("recorded_host_calls", self.recorded_host_calls),
            ("boundary_traps", self.boundary_traps),
            ("vm_runs", self.vm_runs),
            (
                "failures",
                u64::try_from(self.failures.len()).unwrap_or(u64::MAX),
            ),
        ]
    }

    /// Coverage thresholds; call only after merging all shards, and only from
    /// [`crate::workload::MIN_COVERAGE_SEEDS`] seeds on.
    pub fn check_coverage(&self) -> Result<(), String> {
        let checks = [
            (
                self.programs == self.seeds.saturating_mul(3),
                "not every seed checked its three programs",
            ),
            (
                self.cancelled_mid_run > 0,
                "no run was cancelled mid-flight",
            ),
            (self.provided > 0, "no host call was deferred"),
            (
                self.cancelled_pending > 0,
                "no run was cancelled while awaiting a host reply",
            ),
            (
                self.single_step_slices > self.random_slices,
                "single-instruction slicing did not split runs",
            ),
            (self.lockstep_runs > 0, "no planned/unplanned lockstep run"),
            (
                self.checkpoint_parity > 0,
                "no checkpoint parity comparison",
            ),
            (
                self.restores > 0,
                "no lockstep run continued after a restore",
            ),
            (
                self.recorded_host_calls > 0,
                "no host call sequence was compared",
            ),
            (
                self.boundary_traps > 0,
                "no lockstep run hit a fuel or memory boundary",
            ),
            (self.values > 0, "no program produced a value"),
        ];
        let problems: Vec<&str> = checks
            .iter()
            .filter(|(ok, _)| !ok)
            .map(|(_, what)| *what)
            .collect();
        if problems.is_empty() {
            Ok(())
        } else {
            Err(format!("workload3 coverage: {}", problems.join("; ")))
        }
    }
}

impl fmt::Display for Workload3Stats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "workload3: seeds={} programs={} values={} traps={:?} single_step_slices={} \
             random_slices={} provided={} cancelled_mid_run={} cancelled_pending={} \
             finished_before_cancel={} lockstep_runs={} lockstep_slices={} \
             checkpoint_parity={} restores={} recorded_host_calls={} boundary_traps={} \
             vm_runs={} failures={}",
            self.seeds,
            self.programs,
            self.values,
            self.traps,
            self.single_step_slices,
            self.random_slices,
            self.provided,
            self.cancelled_mid_run,
            self.cancelled_pending,
            self.finished_before_cancel,
            self.lockstep_runs,
            self.lockstep_slices,
            self.checkpoint_parity,
            self.restores,
            self.recorded_host_calls,
            self.boundary_traps,
            self.vm_runs,
            self.failures.len()
        )
    }
}

/// Fixed v0.2 programs replayed by workload 3 next to the generated v0.1 programs. `{N}` is
/// replaced by a seed-derived size so runs differ in length and slice boundaries.
const SLICE_BASES: [&str; 4] = [
    "record Item {
    name: String,
    size: Int = 1,
}

pub fn main() -> Int {
    let n = {N}
    let mut xs: List<Int> = []
    for i in 0..=n {
        xs.push(i * 7 % 11 - 5)
    }
    let items = xs.map(|x| Item(name: x.to_string(), size: x * x))
    let groups = items.sort_by_key(|it| it.size).group_by(|it| it.size % 4)
    let flat = xs.flat_map(|x| [x, -x]).filter(|x| x > 0)
    let found = xs.find(|x| x > 3).map(|x| x * 100).unwrap_or(-1)
    groups.len() + flat.fold(0, |acc, x| acc + x) + found + items.len()
}
",
    "enum Kind {
    Plain,
    Sized(Int),
}

record Entry {
    name: String,
    kind: Kind,
    tags: List<String>,
    note: Option<String>,
}

pub fn main() -> Result<Int, String> {
    let n = {N}
    let mut entries: List<Entry> = []
    for i in 0..n {
        let kind = if i % 2 == 0 { Kind::Plain } else { Kind::Sized(i) }
        entries.push(Entry(name: f\"e{i}\", kind: kind, tags: [\"t\", i.to_string()], note: None))
    }
    let text = entries.to_json()
    let back: List<Entry> = text.parse_json()?
    let bad: Result<List<Entry>, String> = \"[{\\\"name\\\": 1}]\".parse_json()
    let digest = back.digest()
    if back != entries || bad.is_ok() || digest != text.sha256() {
        return Err(\"mismatch\")
    }
    Ok(text.byte_len() + digest.byte_len())
}
",
    "record Point {
    x: Int,
    y: Int,
}

fn classify(p: Point) -> Int {
    match p {
        Point(x: 0, y: 0) => 0,
        Point(x, y) if x == y => 1,
        Point(x: 1 | 2, ..) => 2,
        _ => 3,
    }
}

fn parse(s: String) -> Int {
    let Some(rest) = s.strip_prefix(\"n\") else {
        return -1
    }
    if let Some(v) = rest.parse_int() { v } else { -2 }
}

pub fn main() -> Int {
    let n = {N}
    let mut total = 0
    for i, x in [\"n1\", \"x\", \"n9\", \"nq\", \"src/a.rs\"] {
        total += i * parse(x)
        if x.matches_glob(\"**/*.rs\") {
            total += 100
        }
    }
    let base = Point(x: 0, y: 0)
    for i in -2..=n {
        let p = Point(..base, x: i % 4)
        total += classify(p) + classify(Point(..p, y: p.x))
    }
    let words = r\"alpha
beta\".lines()
    total + [3, 1, 2].sort().fold(0, |acc, x| acc * 10 + x) + words.len()
}
",
    "import testhost

pub fn main() -> Int {
    let n = testhost.echo_int({N})
    let label = testhost.echo_str(f\"{n}\")
    let mut xs: List<Int> = []
    for i in 0..n {
        xs.push(i)
    }
    let echoed = xs.map(|x| testhost.echo_int(x) + 1)
    let charged = echoed.filter(|x| testhost.charge_fuel(x % 3) == 0)
    echoed.fold(0, |acc, x| acc + x) + charged.len() + label.byte_len()
}
",
];

/// Program the same `Vm` runs right after a cancellation to show it is reusable.
const CANCEL_FOLLOWUP: &str = "pub fn main() -> List<String> {
    let words = [\"b\", \"a\", \"c\"]
    words.sort().map(|w| w + \"!\")
}
";

/// Compile `src` as module `main` next to the standard `testhost` interface module.
pub fn compile_with_testhost(src: &str) -> Result<std::sync::Arc<Program>, String> {
    let mut sources = SourceSet::new();
    sources
        .add("main", src)
        .map_err(|e| format!("add main: {e}"))?;
    sources
        .add(TESTHOST_MODULE, TESTHOST_SOURCE)
        .map_err(|e| format!("add testhost: {e}"))?;
    compile(&sources, "main", &CompileLimits::default()).map_err(|d| {
        format!(
            "program failed to compile: {}",
            d.iter()
                .map(|x| format!("{} {}", x.code, x.message))
                .collect::<Vec<_>>()
                .join("; ")
        )
    })
}

fn tally(stats: &mut Workload3Stats, out: &Result<Outcome, Trap>) {
    match out {
        Ok(_) => stats.values = stats.values.saturating_add(1),
        Err(trap) => {
            let e = stats.traps.entry(trap.kind.to_string()).or_insert(0);
            *e = e.saturating_add(1);
        }
    }
}

fn describe_full(out: &Result<Outcome, Trap>) -> String {
    match out {
        Ok(o) => format!(
            "value {} (fuel {}, mem_peak {})",
            o.value.format_canonical(),
            o.stats.fuel_used,
            o.stats.mem_peak
        ),
        Err(t) => format!(
            "trap {} `{}` (fuel {}, mem_peak {}, {} frames)",
            t.kind,
            t.message,
            t.stats.fuel_used,
            t.stats.mem_peak,
            t.frames.len()
        ),
    }
}

/// Workload 3 checks for one program: slicing invariance, then cancellation and VM reuse.
fn check_slicing(
    program: &std::sync::Arc<Program>,
    followup: &(std::sync::Arc<Program>, Result<Outcome, Trap>),
    rng: &mut Rng,
    stats: &mut Workload3Stats,
) -> Result<Result<Outcome, Trap>, String> {
    let mut vm = Vm::new();
    // Blocking, two stepped, the cancelled, the follow-up, and the rerun execution.
    stats.vm_runs = stats.vm_runs.saturating_add(6);
    let blocking = execute_detailed(program, "main", &[], DST_LIMITS, true, &mut vm)?;
    tally(stats, &blocking);

    // 1. Single-instruction slices, then a random slice with a random host mode.
    let (single, c1) =
        execute_stepped(program, "main", &[], DST_LIMITS, 1, HostMode::Sync, &mut vm)?;
    if single != blocking {
        return Err(format!(
            "slice_fuel=1 differs from blocking call: {} vs {}",
            describe_full(&single),
            describe_full(&blocking)
        ));
    }
    let slice = rng.below(36).saturating_add(2);
    let mode = if rng.chance(50) {
        HostMode::Deferred
    } else {
        HostMode::Sync
    };
    let (random, c2) = execute_stepped(program, "main", &[], DST_LIMITS, slice, mode, &mut vm)?;
    if random != blocking {
        return Err(format!(
            "slice_fuel={slice} ({mode:?} host) differs from blocking call: {} vs {}",
            describe_full(&random),
            describe_full(&blocking)
        ));
    }
    stats.single_step_slices = stats.single_step_slices.saturating_add(c1.slices);
    stats.random_slices = stats.random_slices.saturating_add(c2.slices);
    stats.provided = stats
        .provided
        .saturating_add(c1.provided)
        .saturating_add(c2.provided);

    // 2. Start, step 1..=5 slices, cancel: the arena must be empty and the VM idle.
    let wanted = rng.below(5).saturating_add(1);
    let (export_idx, _) = program
        .find_export("main")
        .ok_or_else(|| String::from("export `main` missing"))?;
    let plan = FastPlan::compile(program);
    let mut host = TesthostDispatch::new(program, mode == HostMode::Deferred);
    let mut active = vm.start(program, export_idx, &[], DST_LIMITS).is_ok();
    let mut pending = false;
    let mut taken = 0u64;
    while active && taken < wanted {
        taken = taken.saturating_add(1);
        match vm.resume_planned(program, &plan, &mut host, slice) {
            Ok(Step::Yielded) => {}
            Ok(Step::HostCall(call)) => {
                // Cancel while the host still owes a reply half of the time.
                if rng.chance(50) {
                    pending = true;
                    break;
                }
                let name = host.extern_name(call.extern_idx).unwrap_or("");
                let (reply, host_fuel) = deferred_reply(name, &call.args);
                stats.provided = stats.provided.saturating_add(1);
                active = vm.provide(program, reply, host_fuel).is_ok();
            }
            Ok(Step::Done(_)) | Err(_) => active = false,
        }
    }
    if active {
        stats.cancelled_mid_run = stats.cancelled_mid_run.saturating_add(1);
        if pending {
            stats.cancelled_pending = stats.cancelled_pending.saturating_add(1);
        }
    } else {
        stats.finished_before_cancel = stats.finished_before_cancel.saturating_add(1);
    }
    vm.cancel();
    if vm.live_objects() != 0 || vm.live_bytes() != 0 || vm.is_suspended() {
        return Err(format!(
            "after cancel (slice {slice}, {taken} slices, pending={pending}): live_objects={} \
             live_bytes={} suspended={}",
            vm.live_objects(),
            vm.live_bytes(),
            vm.is_suspended()
        ));
    }
    // A cancelled VM rejects further steps without touching its (empty) arena.
    if vm.resume(program, &mut host, slice).is_ok() || vm.live_objects() != 0 {
        return Err(String::from("resume after cancel was accepted"));
    }

    // 3. The same VM immediately runs another program, then this one, unchanged.
    let (followup_program, followup_ref) = followup;
    let next = execute_detailed(followup_program, "main", &[], DST_LIMITS, false, &mut vm)?;
    if &next != followup_ref {
        return Err(format!(
            "follow-up program after cancel differs: {} vs {}",
            describe_full(&next),
            describe_full(followup_ref)
        ));
    }
    let again = execute_detailed(program, "main", &[], DST_LIMITS, true, &mut vm)?;
    if again != blocking {
        return Err(format!(
            "rerun after cancel differs: {} vs {}",
            describe_full(&again),
            describe_full(&blocking)
        ));
    }
    Ok(blocking)
}

/// Host that records every call the VM makes, with the run's counters at that moment, so
/// two VMs can be compared call for call.
struct RecordingHost<'p> {
    inner: TesthostDispatch<'p>,
    log: Vec<String>,
}

impl<'p> RecordingHost<'p> {
    const fn new(program: &'p Program, deferred: bool) -> Self {
        Self {
            inner: TesthostDispatch::new(program, deferred),
            log: Vec::new(),
        }
    }

    fn record(&mut self, extern_idx: u32, args: &[HostValue], ctx: &HostCtx<'_>) {
        let stats = ctx.stats();
        let args = args
            .iter()
            .map(HostValue::format_canonical)
            .collect::<Vec<_>>()
            .join(", ");
        self.log.push(format!(
            "extern {extern_idx}({args}) at fuel {} mem_peak {}",
            stats.fuel_used, stats.mem_peak
        ));
    }
}

impl Host for RecordingHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        self.record(extern_idx, args, ctx);
        self.inner.call(extern_idx, args, ctx)
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        self.record(extern_idx, args, ctx);
        self.inner.call_step(extern_idx, args, ctx)
    }
}

/// How a lockstep run is sliced and checkpointed.
#[derive(Debug, Clone, Copy)]
struct LockstepPlan {
    limits: Limits,
    slice: u64,
    mode: HostMode,
    /// Compare checkpoints after every `snapshot_every`-th slice (and at every host call).
    snapshot_every: u64,
    /// Replace the planned VM with one restored from its checkpoint after this slice.
    restore_at: Option<u64>,
}

/// Drive a planned VM and an unplanned VM side by side through `main`.
///
/// After every slice both must report the same step (value, host call, or trap with its
/// call chain) and the same counters, and at sampled suspension points both must freeze to
/// byte-identical checkpoints. Host replies are delivered identically to both, and the
/// recorded host-call sequences must match. Returns the shared final result.
#[allow(clippy::too_many_lines)] // one linear driver keeps the comparison order auditable
fn lockstep(
    program: &Program,
    plan: &FastPlan,
    how: LockstepPlan,
    stats: &mut Workload3Stats,
) -> Result<Result<Outcome, Trap>, String> {
    let (export_idx, _) = program
        .find_export("main")
        .ok_or_else(|| String::from("export `main` missing"))?;
    let deferred = how.mode == HostMode::Deferred;
    let mut planned = Vm::new();
    let mut raw = Vm::new();
    let mut planned_host = RecordingHost::new(program, deferred);
    let mut raw_host = RecordingHost::new(program, deferred);
    stats.vm_runs = stats.vm_runs.saturating_add(2);
    let started = planned.start(program, export_idx, &[], how.limits);
    if started != raw.start(program, export_idx, &[], how.limits) {
        return Err(String::from(
            "start differs between planned and unplanned VMs",
        ));
    }
    if let Err(trap) = started {
        return Ok(Err(trap));
    }
    stats.lockstep_runs = stats.lockstep_runs.saturating_add(1);
    let max_slices = how.limits.fuel.saturating_add(2);
    let mut n = 0u64;
    let out = loop {
        if n >= max_slices {
            return Err(format!("lockstep run made no progress after {n} slices"));
        }
        n = n.saturating_add(1);
        stats.lockstep_slices = stats.lockstep_slices.saturating_add(1);
        let step = planned.resume_planned(program, plan, &mut planned_host, how.slice);
        let raw_step = raw.resume(program, &mut raw_host, how.slice);
        if step != raw_step {
            let show = |s: &Result<Step, Trap>| match s {
                Err(t) => trap_chain(t),
                Ok(s) => format!("{s:?}"),
            };
            return Err(format!(
                "slice {n} (slice_fuel {}): planned {} vs unplanned {}",
                how.slice,
                show(&step),
                show(&raw_step)
            ));
        }
        if planned.stats() != raw.stats() {
            return Err(format!(
                "slice {n}: counters differ: planned {:?} vs unplanned {:?}",
                planned.stats(),
                raw.stats()
            ));
        }
        let pending = match step {
            Ok(Step::Done(outcome)) => break Ok(outcome),
            Err(trap) => break Err(trap),
            Ok(Step::Yielded) => None,
            Ok(Step::HostCall(call)) => Some(call),
        };
        let restore = how.restore_at == Some(n);
        if pending.is_some() || restore || n.checked_rem(how.snapshot_every) == Some(0) {
            let frozen = planned
                .snapshot(program, pending.as_ref())
                .map_err(|e| format!("planned snapshot after slice {n}: {e}"))?;
            let raw_frozen = raw
                .snapshot(program, pending.as_ref())
                .map_err(|e| format!("unplanned snapshot after slice {n}: {e}"))?;
            if frozen != raw_frozen {
                return Err(format!(
                    "checkpoints differ after slice {n} (slice_fuel {})",
                    how.slice
                ));
            }
            stats.checkpoint_parity = stats.checkpoint_parity.saturating_add(1);
            if restore {
                let mut thawed = Vm::new();
                thawed
                    .restore(program, &frozen, how.limits)
                    .map_err(|e| format!("restore after slice {n}: {e}"))?;
                planned.cancel();
                planned = thawed;
                stats.restores = stats.restores.saturating_add(1);
            }
        }
        if let Some(call) = pending {
            let name = planned_host
                .inner
                .extern_name(call.extern_idx)
                .unwrap_or("");
            let (reply, host_fuel) = deferred_reply(name, &call.args);
            stats.provided = stats.provided.saturating_add(1);
            let provided = planned.provide(program, reply.clone(), host_fuel);
            if provided != raw.provide(program, reply, host_fuel) {
                return Err(format!("slice {n}: provide differs"));
            }
            if let Err(trap) = provided {
                break Err(trap);
            }
        }
    };
    if planned_host.log != raw_host.log {
        return Err(format!(
            "host call sequences differ:\n planned {:?}\n unplanned {:?}",
            planned_host.log, raw_host.log
        ));
    }
    stats.recorded_host_calls = stats
        .recorded_host_calls
        .saturating_add(u64::try_from(planned_host.log.len()).unwrap_or(u64::MAX));
    for (vm, which) in [(&planned, "planned"), (&raw, "unplanned")] {
        if vm.live_objects() != 0 || vm.live_bytes() != 0 || vm.is_suspended() {
            return Err(format!("{which} VM not empty after a lockstep run"));
        }
    }
    Ok(out)
}

/// Lockstep checks for one program against its blocking result: `slice_fuel = 1` and a
/// random slice, each with sampled checkpoint comparisons and a mid-run restore, then exhaustion at fuel `F - 1`, a random fuel cut, and memory `M - 1`.
fn check_lockstep(
    program: &Program,
    blocking: &Result<Outcome, Trap>,
    rng: &mut Rng,
    stats: &mut Workload3Stats,
) -> Result<(), String> {
    let plan = FastPlan::compile(program);
    // Checkpoints hash the whole program, so they are sampled: every 32nd to 95th
    // single-instruction slice, every 1st to 8th random slice, and every host call.
    let single = LockstepPlan {
        limits: DST_LIMITS,
        slice: 1,
        mode: HostMode::Sync,
        snapshot_every: rng.below(64).saturating_add(32),
        restore_at: Some(rng.below(256).saturating_add(1)),
    };
    let random = LockstepPlan {
        slice: rng.below(36).saturating_add(2),
        mode: if rng.chance(50) {
            HostMode::Deferred
        } else {
            HostMode::Sync
        },
        snapshot_every: rng.below(8).saturating_add(1),
        restore_at: Some(rng.below(16).saturating_add(1)),
        ..single
    };
    for how in [single, random] {
        let out = lockstep(program, &plan, how, stats)?;
        if &out != blocking {
            return Err(format!(
                "lockstep {how:?} differs from blocking call: {} vs {}",
                describe_full(&out),
                describe_full(blocking)
            ));
        }
    }
    let Ok(done) = blocking else {
        return Ok(());
    };
    let (fuel, mem) = (done.stats.fuel_used, done.stats.mem_peak);
    let mut cuts = Vec::new();
    if let Some(less) = fuel.checked_sub(1) {
        cuts.push((
            Limits {
                fuel: less,
                ..DST_LIMITS
            },
            TrapKind::OutOfFuel,
        ));
        let cut = rng.below(fuel);
        cuts.push((
            Limits {
                fuel: cut,
                ..DST_LIMITS
            },
            TrapKind::OutOfFuel,
        ));
    }
    if let Some(less) = mem.checked_sub(1) {
        cuts.push((
            Limits {
                memory_bytes: less,
                ..DST_LIMITS
            },
            TrapKind::OutOfMemory,
        ));
    }
    for (limits, expected) in cuts {
        let how = LockstepPlan {
            limits,
            snapshot_every: 64,
            restore_at: None,
            ..random
        };
        match lockstep(program, &plan, how, stats)? {
            Err(trap) if trap.kind == expected => {
                stats.boundary_traps = stats.boundary_traps.saturating_add(1);
            }
            other => {
                return Err(format!(
                    "limits {limits:?} should trap {expected}, got {}",
                    describe_full(&other)
                ));
            }
        }
    }
    Ok(())
}

/// Programs shaped to exercise the VM's guarded fast paths: fused fill, append, counting,
/// and overflowing loops, list-element branches on a shared (copy-on-write) list, scalar
/// leaf calls, and recursion deep enough to exceed the call depth limit. The placeholders
/// are replaced per seed so traps (index, overflow, call depth) appear on some seeds only.
const FUSED_BASES: [&str; 3] = [
    "pub fn main() -> Int {
    let n = {N}
    let mut flags: List<Bool> = []
    for i in 0..=n {
        flags.push(false)
    }
    let before = flags
    let limit = n + {E}
    let mut count = 0
    for i in 2..=n {
        if !flags[i] {
            count += 1
            let mut j = i * i
            while j <= limit {
                flags[j] = true
                j += i
            }
        }
    }
    let mut k = 0
    let mut hits = 0
    while k < n {
        hits += 1
        k += 3
    }
    count * 1000 + hits + before.len()
}
",
    "fn fib(n: Int) -> Int {
    if n < 2 {
        n
    } else {
        fib(n - 1) + fib(n - 2)
    }
}

fn steps(n: Int) -> Int {
    if n <= 0 {
        0
    } else {
        1 + steps(n - 3)
    }
}

fn small(n: Int) -> Bool {
    if n < 5 {
        true
    } else {
        false
    }
}

fn deep(n: Int) -> Int {
    if n < 1 {
        7
    } else {
        deep(n - 1) + 1
    }
}

pub fn main() -> Int {
    let mut t = 0
    for i in 0..{N} {
        if small(i) {
            t += 1
        }
    }
    fib({F}) + steps({N} * 2) + deep({D}) + t
}
",
    "import testhost

pub fn main() -> Int {
    let n = testhost.echo_int({N})
    let word = testhost.echo_str(f\"w{n}\")
    let mut names: List<String> = []
    for i in 0..=n {
        names.push(word)
    }
    let mut i = 0
    while i < n {
        names[i] = word
        i += 2
    }
    let mut x = {BIG}
    let mut m = 0
    while m < 4 {
        x = x * 3
        m += 1
    }
    names.len() + x % 1000 + testhost.echo_int(m)
}
",
];

/// Source of the fast-path program workload 3 replays for `seed`.
pub fn fused_base_program(seed: u64) -> String {
    let len = u64::try_from(FUSED_BASES.len()).unwrap_or(1);
    let pick = usize::try_from(seed.checked_rem(len).unwrap_or(0)).unwrap_or(0);
    let n = seed.checked_rem(40).unwrap_or(0).saturating_add(3);
    let extra = if seed.checked_rem(7) == Some(0) { 3 } else { 0 };
    let depth = if seed.checked_rem(4) == Some(0) {
        80
    } else {
        seed.checked_rem(30).unwrap_or(0)
    };
    let fib = seed.checked_rem(12).unwrap_or(0).saturating_add(5);
    let big = if seed.checked_rem(2) == Some(0) {
        // `i64::MAX / 3 + 1`: the first `* 3` overflows.
        3_074_457_345_618_258_603
    } else {
        i64::try_from(seed.checked_rem(100).unwrap_or(0))
            .unwrap_or(0)
            .saturating_add(1)
    };
    FUSED_BASES.get(pick).map_or_else(String::new, |base| {
        base.replace("{N}", &n.to_string())
            .replace("{E}", &extra.to_string())
            .replace("{D}", &depth.to_string())
            .replace("{F}", &fib.to_string())
            .replace("{BIG}", &big.to_string())
    })
}

/// Source of the v0.2 base program workload 3 replays for `seed`.
pub fn slice_base_program(seed: u64) -> String {
    let len = u64::try_from(SLICE_BASES.len()).unwrap_or(1);
    let pick = usize::try_from(seed.checked_rem(len).unwrap_or(0)).unwrap_or(0);
    let size = seed.checked_rem(16).unwrap_or(0).saturating_add(3);
    SLICE_BASES
        .get(pick)
        .map_or_else(String::new, |base| base.replace("{N}", &size.to_string()))
}

/// Run every workload 3 check for one seed.
pub fn check_slicing_seed(
    seed: u64,
    followup: &(std::sync::Arc<Program>, Result<Outcome, Trap>),
    stats: &mut Workload3Stats,
) -> Result<(), DstFailure> {
    let mut rng = Rng::new(seed ^ 0x51_1CE5_CA9C_E100);
    for src in [
        generate_program(seed),
        slice_base_program(seed),
        fused_base_program(seed),
    ] {
        let fail = |message: String| DstFailure {
            workload: "workload3",
            seed,
            message,
            source: Some(src.clone()),
        };
        let program = compile_with_testhost(&src).map_err(&fail)?;
        stats.programs = stats.programs.saturating_add(1);
        let blocking = check_slicing(&program, followup, &mut rng, stats).map_err(&fail)?;
        check_lockstep(&program, &blocking, &mut rng, stats).map_err(&fail)?;
    }
    Ok(())
}

/// Run workload 3 over the configured seed range, collecting (not stopping at) failures.
pub fn run_workload3(config: DstConfig) -> Workload3Stats {
    let mut stats = Workload3Stats::default();
    let followup = compile_with_testhost(CANCEL_FOLLOWUP).and_then(|program| {
        let mut vm = Vm::new();
        let reference = execute_detailed(&program, "main", &[], DST_LIMITS, false, &mut vm)?;
        Ok((program, reference))
    });
    let followup = match followup {
        Ok(f) => f,
        Err(message) => {
            stats.failures.push(DstFailure {
                workload: "workload3",
                seed: 0,
                message: format!("follow-up program: {message}"),
                source: Some(String::from(CANCEL_FOLLOWUP)),
            });
            return stats;
        }
    };
    for seed in config.range() {
        stats.seeds = stats.seeds.saturating_add(1);
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut local = Workload3Stats::default();
            let r = check_slicing_seed(seed, &followup, &mut local);
            (r, local)
        }));
        match outcome {
            Ok((result, local)) => {
                merge3(&mut stats, &local);
                if let Err(f) = result {
                    stats.failures.push(f);
                }
            }
            Err(_) => stats.failures.push(DstFailure {
                workload: "workload3",
                seed,
                message: String::from("panic while checking seed"),
                source: Some(generate_program(seed)),
            }),
        }
    }
    stats
}

fn merge3(into: &mut Workload3Stats, from: &Workload3Stats) {
    into.programs = into.programs.saturating_add(from.programs);
    into.values = into.values.saturating_add(from.values);
    merge_counts(&mut into.traps, from.traps.clone());
    into.vm_runs = into.vm_runs.saturating_add(from.vm_runs);
    into.single_step_slices = into
        .single_step_slices
        .saturating_add(from.single_step_slices);
    into.random_slices = into.random_slices.saturating_add(from.random_slices);
    into.provided = into.provided.saturating_add(from.provided);
    into.cancelled_mid_run = into
        .cancelled_mid_run
        .saturating_add(from.cancelled_mid_run);
    into.cancelled_pending = into
        .cancelled_pending
        .saturating_add(from.cancelled_pending);
    into.finished_before_cancel = into
        .finished_before_cancel
        .saturating_add(from.finished_before_cancel);
    into.lockstep_runs = into.lockstep_runs.saturating_add(from.lockstep_runs);
    into.lockstep_slices = into.lockstep_slices.saturating_add(from.lockstep_slices);
    into.checkpoint_parity = into
        .checkpoint_parity
        .saturating_add(from.checkpoint_parity);
    into.restores = into.restores.saturating_add(from.restores);
    into.recorded_host_calls = into
        .recorded_host_calls
        .saturating_add(from.recorded_host_calls);
    into.boundary_traps = into.boundary_traps.saturating_add(from.boundary_traps);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_nonzero() {
        let mut a = Rng::new(0);
        let mut b = Rng::new(0);
        for _ in 0..100 {
            let x = a.next_u64();
            assert_ne!(x, 0);
            assert_eq!(x, b.next_u64());
        }
        assert_ne!(Rng::new(1).next_u64(), Rng::new(2).next_u64());
    }

    #[test]
    fn generation_is_deterministic() {
        assert_eq!(generate_program(7), generate_program(7));
        assert_ne!(generate_program(7), generate_program(8));
    }

    #[test]
    fn slice_bases_compile_and_succeed() {
        for seed in 0..8u64 {
            let src = slice_base_program(seed);
            let program = compile_with_testhost(&src).unwrap();
            let mut vm = Vm::new();
            let out = execute_detailed(&program, "main", &[], DST_LIMITS, true, &mut vm).unwrap();
            let value = out.unwrap().value.format_canonical();
            assert!(!value.contains("mismatch"), "seed {seed}: {value}");
            println!("seed {seed}: {value}");
        }
    }

    #[test]
    fn fused_bases_compile_and_hit_fast_paths() {
        let mut kinds = BTreeMap::new();
        for seed in 0..24u64 {
            let src = fused_base_program(seed);
            let program = compile_with_testhost(&src).unwrap();
            let mut vm = Vm::new();
            let out = execute_detailed(&program, "main", &[], DST_LIMITS, true, &mut vm).unwrap();
            let key = match &out {
                Ok(_) => String::from("value"),
                Err(trap) => trap.kind.to_string(),
            };
            *kinds.entry(key).or_insert(0u32) += 1;
        }
        println!("{kinds:?}");
        for kind in [
            "value",
            "IndexOutOfBounds",
            "IntegerOverflow",
            "CallDepthExceeded",
        ] {
            assert!(
                kinds.contains_key(kind),
                "no seed produced {kind}: {kinds:?}"
            );
        }
    }

    #[test]
    fn fingerprint_ignores_spans() {
        let a = parse_module("pub fn main() -> Int { 1 + 2 }").unwrap();
        let b = parse_module("pub fn main() -> Int {\n    1 + 2\n}\n").unwrap();
        assert_eq!(ast_fingerprint(&a), ast_fingerprint(&b));
        let c = parse_module("pub fn main() -> Int { 1 + 3 }").unwrap();
        assert_ne!(ast_fingerprint(&a), ast_fingerprint(&c));
    }
}
