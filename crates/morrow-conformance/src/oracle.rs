//! Independent naive tree-walking reference interpreter over `morrow_syntax::ast::Module`.
//!
//! The oracle shares no code with the compiler or VM: it uses plain Rust values (`Clone`,
//! `Vec`, `BTreeMap`), no bytecode, no reference counting, and evaluates straight off the
//! parsed AST. It is the "naive model" side of the differential tests: the bytecode VM must
//! produce the same value, or the same trap kind, for every program the oracle supports.
//!
//! Resource limits (fuel, memory, call depth) are not modelled. Instead the oracle stops with
//! [`OracleResult::Unsupported`] when it exceeds its own step or depth budget, or meets a
//! construct outside the supported single-module subset (imports, `extern fn`).
//!
//! Refined type aliases (`type R = B where pred`) are modelled the way the VM runs them:
//! only the runtime-checked sites evaluate predicates (the prologue of a root `pub fn` export
//! and `R.of(x)`), in the compiler's order. [`eval_refined`] additionally checks every
//! internal site the static prover is responsible for (annotated `let`, internal parameters
//! and results, record fields, record updates, enum payloads, and assignments or mutations
//! of a binding whose declared type carries refinements) and reports a violation there as
//! evidence that the prover accepted a program it should have rejected. Those extra checks
//! never change the result: the VM does not run them, so the oracle records them and goes on.
//!
//! Evaluation order mirrors the language contract: operands left to right, record fields in
//! source order, call arguments left to right, and place mutation as documented in
//! `morrow-compiler`'s emitter (interior index steps are checked while walking the path, the
//! final `ListSet` bounds check happens after the value operand is evaluated, and when any
//! operand mentions the root binding every operand is evaluated up front).

use std::collections::BTreeMap;

use morrow_core::{HostValue, MapKey, SourceId, TrapKind};
use morrow_syntax::ast::{
    AssignOp, BinOp, Block, ConstLit, ContractKind, EnumDecl, Expr, ExprKind, FnDecl, Item,
    LValueStep, Module, Pattern, PatternKind, RecordDecl, RecordUpdateExpr, Stmt, StmtKind,
    StringPart, TypeAliasDecl, TypeExpr, TypeExprKind, UnaryOp,
};

/// Final result of an oracle evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OracleResult {
    Value(HostValue),
    Trap(TrapKind),
    /// The program left the supported subset or exceeded the oracle's own budgets.
    Unsupported(String),
}

/// Oracle budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OracleConfig {
    pub max_steps: u64,
    pub max_depth: u32,
}

impl Default for OracleConfig {
    fn default() -> Self {
        Self {
            max_steps: 2_000_000,
            max_depth: 48,
        }
    }
}

/// Where a refined type is introduced.
///
/// [`Site::ExportParam`] and [`Site::Of`] are checked at runtime by the compiled program;
/// every other site relies on the static prover alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Site {
    /// Annotated `let` binding (including `let _: R = ...`).
    Let,
    /// Argument of an internal call (`fn` parameter).
    Param,
    /// Value returned from a function with a refined (or refinement-carrying) result.
    Return,
    /// Record field at construction, including omitted fields filled from defaults.
    RecordField,
    /// Overridden field of a `Name(..base, f: v)` update.
    RecordUpdate,
    /// Payload of a user enum variant at construction.
    EnumPayload,
    /// Plain or compound assignment to a whole binding (`v = e`, `v += e`).
    Assign,
    /// Field, index, or mutating-method write through a binding (`r.f = e`, `xs.push(e)`).
    Mutation,
    /// Host-supplied argument of a root `pub fn` export (runtime prologue check).
    ExportParam,
    /// `R.of(x)` smart constructor (runtime check returning `Option<R>`).
    Of,
    /// Annotated `let` binding inside a `requires` / `ensures` clause.
    ClauseLet,
    /// Annotated `let` binding inside a refinement (`where`) predicate.
    PredicateLet,
}

impl Site {
    pub const ALL: [Self; 12] = [
        Self::Let,
        Self::Param,
        Self::Return,
        Self::RecordField,
        Self::RecordUpdate,
        Self::EnumPayload,
        Self::Assign,
        Self::Mutation,
        Self::ExportParam,
        Self::Of,
        Self::ClauseLet,
        Self::PredicateLet,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Let => "let",
            Self::Param => "param",
            Self::Return => "return",
            Self::RecordField => "record_field",
            Self::RecordUpdate => "record_update",
            Self::EnumPayload => "enum_payload",
            Self::Assign => "assign",
            Self::Mutation => "mutation",
            Self::ExportParam => "export_param",
            Self::Of => "of",
            Self::ClauseLet => "clause_let",
            Self::PredicateLet => "predicate_let",
        }
    }

    /// Whether the compiled program checks this site at runtime.
    pub const fn is_runtime(self) -> bool {
        matches!(self, Self::ExportParam | Self::Of)
    }
}

/// A refinement predicate that failed (or trapped) at an internal, unchecked site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefineViolation {
    pub site: Site,
    /// The refined alias whose predicate failed.
    pub alias: String,
    /// Site detail, such as `let _` or `R.f`.
    pub detail: String,
    /// Function in which the site was reached.
    pub func: String,
    /// The offending value.
    pub value: HostValue,
    /// `Some(kind)` when evaluating the predicate itself trapped.
    pub trap: Option<TrapKind>,
}

impl std::fmt::Display for RefineViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} site `{}` in `{}`: value {} ",
            self.site.name(),
            self.detail,
            self.func,
            self.value.format_canonical()
        )?;
        match self.trap {
            None => write!(f, "violates refined type `{}`", self.alias),
            Some(kind) => write!(f, "makes the predicate of `{}` trap {kind}", self.alias),
        }
    }
}

/// Predicate evaluation outcomes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PredTally {
    pub held: u64,
    pub failed: u64,
    pub trapped: u64,
}

impl PredTally {
    const fn total(self) -> u64 {
        self.held
            .saturating_add(self.failed)
            .saturating_add(self.trapped)
    }
}

/// Internal-site violations kept in a [`RefineReport`].
pub const MAX_VIOLATIONS: usize = 16;

/// Result of [`eval_refined`]: the VM-equivalent result plus the refinement observations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefineReport {
    pub result: OracleResult,
    /// The first [`MAX_VIOLATIONS`] internal-site violations, in evaluation order.
    pub violations: Vec<RefineViolation>,
    /// Number of internal-site violations, including those not kept.
    pub violation_count: u64,
    /// Sites reached that evaluated at least one predicate, per site kind.
    pub obligations: BTreeMap<Site, u64>,
    /// Predicate outcomes at internal (prover-only) sites.
    pub internal: PredTally,
    /// Predicate outcomes at runtime-checked sites (export prologue, `R.of`).
    pub runtime: PredTally,
}

/// Oracle runtime value.
#[derive(Debug, Clone, PartialEq)]
enum Val {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Self>),
    Map(BTreeMap<MapKey, Self>),
    Record {
        name: String,
        fields: Vec<Self>,
    },
    Variant {
        ty: String,
        variant: String,
        fields: Vec<Self>,
    },
}

impl Val {
    fn variant(ty: &str, variant: &str, fields: Vec<Self>) -> Self {
        Self::Variant {
            ty: ty.to_owned(),
            variant: variant.to_owned(),
            fields,
        }
    }

    fn none() -> Self {
        Self::variant("Option", "None", Vec::new())
    }

    fn some(v: Self) -> Self {
        Self::variant("Option", "Some", vec![v])
    }

    fn to_host(&self) -> HostValue {
        match self {
            Self::Unit => HostValue::Unit,
            Self::Bool(b) => HostValue::Bool(*b),
            Self::Int(n) => HostValue::Int(*n),
            Self::Float(f) => HostValue::Float(*f),
            Self::Str(s) => HostValue::String(s.clone()),
            Self::List(items) => HostValue::List(items.iter().map(Self::to_host).collect()),
            Self::Map(m) => {
                HostValue::Map(m.iter().map(|(k, v)| (k.clone(), v.to_host())).collect())
            }
            Self::Record { name, fields } => HostValue::Record {
                type_name: name.clone(),
                fields: fields.iter().map(Self::to_host).collect(),
            },
            Self::Variant {
                ty,
                variant,
                fields,
            } => HostValue::Variant {
                type_name: ty.clone(),
                variant_name: variant.clone(),
                fields: fields.iter().map(Self::to_host).collect(),
            },
        }
    }

    fn from_host(hv: &HostValue) -> Self {
        match hv {
            HostValue::Unit => Self::Unit,
            HostValue::Bool(b) => Self::Bool(*b),
            HostValue::Int(n) => Self::Int(*n),
            HostValue::Float(f) => Self::Float(*f),
            HostValue::String(s) => Self::Str(s.clone()),
            HostValue::List(items) => Self::List(items.iter().map(Self::from_host).collect()),
            HostValue::Map(entries) => Self::Map(
                entries
                    .iter()
                    .map(|(k, v)| (k.clone(), Self::from_host(v)))
                    .collect(),
            ),
            HostValue::Record { type_name, fields } => Self::Record {
                name: type_name.clone(),
                fields: fields.iter().map(Self::from_host).collect(),
            },
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            } => Self::Variant {
                ty: type_name.clone(),
                variant: variant_name.clone(),
                fields: fields.iter().map(Self::from_host).collect(),
            },
        }
    }
}

/// Non-local control flow and terminal conditions.
#[derive(Debug)]
enum Ctrl {
    Break,
    Continue,
    Return(Val),
    Trap(TrapKind),
    Unsupported(String),
}

type R<T> = Result<T, Ctrl>;

fn unsupported<T>(msg: impl Into<String>) -> R<T> {
    Err(Ctrl::Unsupported(msg.into()))
}

const fn trap<T>(kind: TrapKind) -> R<T> {
    Err(Ctrl::Trap(kind))
}

/// Finite-only float contract: reject NaN/inf and normalise `-0.0`.
fn canon(f: f64) -> R<Val> {
    if !f.is_finite() {
        return trap(TrapKind::FloatNotFinite);
    }
    Ok(Val::Float(if f == 0.0 { 0.0 } else { f }))
}

/// Shortest round-trip decimal with a mandatory fractional part for integral values.
fn fmt_float(f: f64) -> String {
    let mut s = format!("{f}");
    if !s.contains(['.', 'e', 'E', 'i', 'N']) {
        s.push_str(".0");
    }
    s
}

#[allow(clippy::as_conversions, clippy::cast_precision_loss)]
const fn int_to_float(n: i64) -> f64 {
    // Round-to-nearest-even, the behaviour the spec requires for `Int.to_float()`.
    n as f64
}

#[allow(clippy::as_conversions, clippy::cast_possible_truncation)]
fn float_to_int(f: f64) -> R<i64> {
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if !(-LIMIT..LIMIT).contains(&f) {
        return trap(TrapKind::IntegerOverflow);
    }
    // In range, so the saturating `as` cast is exact after truncation.
    Ok(f.trunc() as i64)
}

const fn is_trim_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0B' | '\x0C')
}

fn to_key(v: Val) -> R<MapKey> {
    match v {
        Val::Int(n) => Ok(MapKey::Int(n)),
        Val::Str(s) => Ok(MapKey::String(s)),
        other => unsupported(format!("invalid map key {other:?}")),
    }
}

fn key_to_val(k: &MapKey) -> Val {
    match k {
        MapKey::Int(n) => Val::Int(*n),
        MapKey::String(s) => Val::Str(s.clone()),
    }
}

fn list_index(idx: i64, len: usize) -> Option<usize> {
    usize::try_from(idx).ok().filter(|&i| i < len)
}

fn int_of(v: &Val) -> R<i64> {
    match v {
        Val::Int(n) => Ok(*n),
        other => unsupported(format!("expected Int, got {other:?}")),
    }
}

fn bool_of(v: &Val) -> R<bool> {
    match v {
        Val::Bool(b) => Ok(*b),
        other => unsupported(format!("expected Bool, got {other:?}")),
    }
}

fn str_of(v: &Val) -> R<&str> {
    match v {
        Val::Str(s) => Ok(s),
        other => unsupported(format!("expected String, got {other:?}")),
    }
}

fn arg(args: &[Val], i: usize) -> R<&Val> {
    args.get(i)
        .map_or_else(|| unsupported("missing method argument"), Ok)
}

/// Evaluate exported `func(args)` in the Morrow source `src` (single module only).
pub fn eval_source(src: &str, func: &str, args: &[HostValue]) -> OracleResult {
    let mut diags = Vec::new();
    let module = morrow_syntax::parse(
        SourceId(0),
        src,
        &morrow_core::CompileLimits::default(),
        &mut diags,
    );
    if !diags.is_empty() {
        return OracleResult::Unsupported(String::from("source has parse diagnostics"));
    }
    eval_module(&module, func, args, OracleConfig::default())
}

/// Evaluate `func(args)` over an already parsed single module.
pub fn eval_module(
    module: &Module,
    func: &str,
    args: &[HostValue],
    config: OracleConfig,
) -> OracleResult {
    run_module(module, func, args, config, false).result
}

/// Evaluate `func(args)` like [`eval_module`], and also check every internal refinement
/// site the static prover is responsible for.
///
/// The result is the same as [`eval_module`]'s; internal violations are reported next to
/// it. A predicate that exhausts the step budget makes the whole run `Unsupported`.
pub fn eval_refined(
    module: &Module,
    func: &str,
    args: &[HostValue],
    config: OracleConfig,
) -> RefineReport {
    run_module(module, func, args, config, true)
}

fn run_module(
    module: &Module,
    func: &str,
    args: &[HostValue],
    config: OracleConfig,
    check: bool,
) -> RefineReport {
    let unsupported_report = |why: &str| RefineReport {
        result: OracleResult::Unsupported(String::from(why)),
        violations: Vec::new(),
        violation_count: 0,
        obligations: BTreeMap::new(),
        internal: PredTally::default(),
        runtime: PredTally::default(),
    };
    let mut defs = Defs::default();
    for item in &module.items {
        match item {
            Item::TypeAlias(a) => {
                defs.aliases.insert(a.name.as_str(), a);
            }
            Item::Import(_) => return unsupported_report("imports are not supported"),
            Item::Const(c) => {
                defs.consts.insert(c.name.as_str(), &c.value);
            }
            Item::Record(r) => {
                defs.records.insert(r.name.as_str(), r);
            }
            Item::Enum(e) => {
                defs.enums.insert(e.name.as_str(), e);
            }
            Item::Fn(f) => {
                defs.fns.insert(f.name.as_str(), f);
            }
            Item::Impl(_) => return unsupported_report("impl blocks are not supported"),
            Item::ExternFn(_) | Item::Test(_) | Item::ExpectFn(_) | Item::ExpectConst(_) => {}
        }
    }
    let mut interp = Interp {
        defs,
        config,
        steps: 0,
        depth: 0,
        frames: Vec::new(),
        check,
        fn_names: Vec::new(),
        scope: Scope::Body,
        report: unsupported_report(""),
    };
    let vals: Vec<Val> = args.iter().map(Val::from_host).collect();
    let result = match interp.call_fn(func, vals, true) {
        Ok(v) => OracleResult::Value(v.to_host()),
        Err(Ctrl::Trap(k)) => OracleResult::Trap(k),
        Err(Ctrl::Unsupported(why)) => OracleResult::Unsupported(why),
        Err(Ctrl::Return(_) | Ctrl::Break | Ctrl::Continue) => {
            OracleResult::Unsupported(String::from("control flow escaped function"))
        }
    };
    RefineReport {
        result,
        ..interp.report
    }
}

#[derive(Default)]
struct Defs<'m> {
    aliases: BTreeMap<&'m str, &'m TypeAliasDecl>,
    fns: BTreeMap<&'m str, &'m FnDecl>,
    consts: BTreeMap<&'m str, &'m ConstLit>,
    records: BTreeMap<&'m str, &'m RecordDecl>,
    enums: BTreeMap<&'m str, &'m EnumDecl>,
}

/// One step of a mutation place path.
enum PStep<'e> {
    Field(&'e str),
    Index(&'e Expr),
}

/// The final operation applied at the end of a place path.
#[derive(Clone, Copy)]
enum Fin<'e> {
    Assign(AssignOp, &'e Expr),
    Push(&'e Expr),
    Pop,
    Set(&'e Expr, &'e Expr),
    Insert(&'e Expr, &'e Expr),
    Remove(&'e Expr),
}

/// Operand supply for place mutation: either pre-evaluated (hazard) or evaluated lazily.
struct Operands {
    pre: Option<std::vec::IntoIter<Val>>,
}

/// What the oracle is evaluating, which decides the [`Site`] of an annotated `let`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    /// A function body (also a function called from a clause or predicate).
    Body,
    /// A `requires` / `ensures` clause.
    Clause,
    /// A refinement predicate.
    Predicate,
}

/// A local binding with the type it was declared with (`None` when erased to its base:
/// unannotated `let`, loop and pattern bindings).
struct Binding {
    name: String,
    val: Val,
    decl: Option<TypeExpr>,
}

struct Interp<'m> {
    defs: Defs<'m>,
    config: OracleConfig,
    steps: u64,
    depth: u32,
    /// One local frame per active call; each frame is a scope stack of bindings.
    frames: Vec<Vec<Binding>>,
    /// Whether internal (prover-only) refinement sites are checked too.
    check: bool,
    /// Names of the active functions, innermost last.
    fn_names: Vec<&'m str>,
    /// What is being evaluated right now.
    scope: Scope,
    report: RefineReport,
}

impl<'m> Interp<'m> {
    fn tick(&mut self) -> R<()> {
        self.tick_n(1)
    }

    /// Charge `n` units of the step budget (used for work proportional to value size).
    fn tick_n(&mut self, n: u64) -> R<()> {
        self.steps = self.steps.saturating_add(n);
        if self.steps > self.config.max_steps {
            return unsupported("oracle step budget exhausted");
        }
        Ok(())
    }

    fn frame(&mut self) -> R<&mut Vec<Binding>> {
        self.frames
            .last_mut()
            .map_or_else(|| unsupported("no active frame"), Ok)
    }

    fn binding(&self, name: &str) -> Option<&Binding> {
        self.frames.last()?.iter().rev().find(|b| b.name == name)
    }

    fn lookup(&self, name: &str) -> Option<&Val> {
        self.binding(name).map(|b| &b.val)
    }

    fn lookup_mut(&mut self, name: &str) -> R<&mut Val> {
        let frame = self.frame()?;
        frame.iter_mut().rev().find(|b| b.name == name).map_or_else(
            || unsupported(format!("unbound `{name}`")),
            |b| Ok(&mut b.val),
        )
    }

    fn bind(&mut self, name: &str, v: Val) -> R<()> {
        self.bind_typed(name, v, None)
    }

    fn bind_typed(&mut self, name: &str, val: Val, decl: Option<TypeExpr>) -> R<()> {
        self.frame()?.push(Binding {
            name: name.to_owned(),
            val,
            decl,
        });
        Ok(())
    }

    fn mark(&mut self) -> R<usize> {
        Ok(self.frame()?.len())
    }

    fn restore(&mut self, mark: usize) {
        if let Some(frame) = self.frames.last_mut() {
            frame.truncate(mark);
        }
    }

    /// Call `name`. `from_host` is set for the entry call, whose arguments are not an
    /// internal obligation (the export prologue checks them at runtime instead).
    fn call_fn(&mut self, name: &str, args: Vec<Val>, from_host: bool) -> R<Val> {
        let Some(decl) = self.defs.fns.get(name).copied() else {
            return unsupported(format!("unknown or extern function `{name}`"));
        };
        if decl.params.len() != args.len() {
            return unsupported(format!("arity mismatch calling `{name}`"));
        }
        if self.depth >= self.config.max_depth {
            return unsupported("oracle call depth budget exhausted");
        }
        // Argument obligations of an internal call belong to the caller's site.
        if !from_host {
            for (p, v) in decl.params.iter().zip(&args) {
                self.conform(Some(&p.ty), v, Site::Param, &p.name)?;
            }
        }
        self.depth = self.depth.saturating_add(1);
        let frame: Vec<Binding> = decl
            .params
            .iter()
            .zip(args)
            .map(|(p, val)| Binding {
                name: p.name.clone(),
                val,
                decl: Some(p.ty.clone()),
            })
            .collect();
        self.frames.push(frame);
        self.fn_names.push(decl.name.as_str());
        let scope = core::mem::replace(&mut self.scope, Scope::Body);
        let out = self.eval_fn_body(decl);
        self.scope = scope;
        self.fn_names.pop();
        self.frames.pop();
        self.depth = self.depth.saturating_sub(1);
        out
    }

    /// Body of `decl` with its parameters bound: the export prologue (each refined
    /// parameter and the refined values inside it, parameter by parameter) for a root
    /// `pub fn`, every `requires` clause in source order, the body, then every `ensures`
    /// clause with `result` bound to the returned value.
    ///
    /// A clause that evaluates to `false` traps with `AssertionFailed`, as the spec requires
    /// for every normal return path (tail value, `return`, and `?`).
    fn eval_fn_body(&mut self, decl: &'m FnDecl) -> R<Val> {
        if decl.is_pub {
            for (i, p) in decl.params.iter().enumerate() {
                let v = match self.frames.last().and_then(|f| f.get(i)) {
                    Some(b) => b.val.clone(),
                    None => return unsupported("missing parameter binding"),
                };
                self.conform(Some(&p.ty), &v, Site::ExportParam, &p.name)?;
            }
        }
        for clause in decl
            .contracts
            .iter()
            .filter(|c| c.kind == ContractKind::Requires)
        {
            self.check_clause(&clause.pred)?;
        }
        let value = match self.eval_block(&decl.body) {
            Ok(v) | Err(Ctrl::Return(v)) => v,
            Err(other) => return Err(other),
        };
        if let Some(ret) = &decl.ret_ty {
            self.conform(Some(ret), &value, Site::Return, &decl.name)?;
        }
        let mut ensures = decl
            .contracts
            .iter()
            .filter(|c| c.kind == ContractKind::Ensures)
            .peekable();
        if ensures.peek().is_some() {
            let mark = self.mark()?;
            self.bind("result", value.clone())?;
            let checked = ensures.try_for_each(|clause| self.check_clause(&clause.pred));
            self.restore(mark);
            checked?;
        }
        Ok(value)
    }

    /// Evaluate a contract predicate; `false` traps with `AssertionFailed`.
    fn check_clause(&mut self, pred: &Expr) -> R<()> {
        let scope = core::mem::replace(&mut self.scope, Scope::Clause);
        let holds = self.eval(pred);
        self.scope = scope;
        if bool_of(&holds?)? {
            Ok(())
        } else {
            trap(TrapKind::AssertionFailed)
        }
    }

    // ----- refinements ---------------------------------------------------------------

    /// Check that `v` belongs to declared type `ty` (`None`: erased base type) at `site`.
    ///
    /// Membership is deep and inside out, in the compiler's order: the refined record fields
    /// and user enum payloads inside the value (each by its declared type, recursively),
    /// then its declared elements, map keys and values, and `Option` / `Result` payloads,
    /// then the value's own alias chain (innermost alias first). At a runtime-checked site
    /// a failing predicate
    /// traps with `AssertionFailed` and a trapping predicate propagates its trap, exactly
    /// like the compiled check. An internal site is only checked in refinement mode; a
    /// failure there is recorded and evaluation goes on, because the VM runs no check.
    fn conform(&mut self, ty: Option<&TypeExpr>, v: &Val, site: Site, detail: &str) -> R<()> {
        if !site.is_runtime() && !self.check {
            return Ok(());
        }
        let total = |r: &RefineReport| r.internal.total().saturating_add(r.runtime.total());
        let before = total(&self.report);
        let out = self.conform_walk(ty, v, site, detail, 0);
        if total(&self.report) > before {
            let n = self.report.obligations.entry(site).or_insert(0);
            *n = n.saturating_add(1);
        }
        out
    }

    /// The refined aliases `ty` passes through (outermost first) and its base type.
    fn alias_chain<'t>(
        &self,
        ty: Option<&'t TypeExpr>,
    ) -> R<(Vec<&'m TypeAliasDecl>, Option<&'t TypeExpr>)>
    where
        'm: 't,
    {
        let mut preds: Vec<&'m TypeAliasDecl> = Vec::new();
        let mut base = ty;
        while let Some(TypeExpr {
            kind: TypeExprKind::Named { module: None, name },
            ..
        }) = base
        {
            let Some(alias) = self.defs.aliases.get(name.as_str()).copied() else {
                break;
            };
            if preds.len() > 64 {
                return unsupported("alias chain too long");
            }
            if alias.refinement.is_some() {
                preds.push(alias);
            }
            base = Some(&alias.ty);
        }
        if let Some(TypeExpr {
            kind: TypeExprKind::Named {
                module: Some(_), ..
            },
            ..
        }) = base
        {
            return unsupported("module-qualified types are not supported");
        }
        Ok((preds, base))
    }

    /// Full membership of `v` in `ty`, inside out like the compiler's checks
    /// (check.rs `record_fields_check`, export prologue, `boundary_checks`): the refined
    /// fields inside the value, then its refined elements, then its own alias chain
    /// (innermost alias first). A predicate only runs on a value whose inner refinements
    /// held.
    fn conform_walk(
        &mut self,
        ty: Option<&TypeExpr>,
        v: &Val,
        site: Site,
        detail: &str,
        depth: u32,
    ) -> R<()> {
        if depth > 64 {
            return unsupported("refined type nesting too deep");
        }
        self.tick()?;
        let next = depth.saturating_add(1);
        let (preds, base) = self.alias_chain(ty)?;
        self.fields_walk(base, v, site, detail, next)?;
        self.elements_walk(base, v, site, detail, next)?;
        for alias in preds.into_iter().rev() {
            if let Some(refinement) = &alias.refinement {
                self.check_pred(alias, &refinement.pred, v, site, detail)?;
            }
        }
        Ok(())
    }

    /// The refined record fields and enum payloads anywhere inside `v` (of base type
    /// `base`), each by [`Self::conform_walk`] on its declared type. Element aliases are
    /// left to [`Self::elements_walk`], as the compiler's `refined_fields_check` leaves them
    /// to `nested_condition`.
    fn fields_walk(
        &mut self,
        base: Option<&TypeExpr>,
        v: &Val,
        site: Site,
        detail: &str,
        depth: u32,
    ) -> R<()> {
        if depth > 64 {
            return unsupported("refined type nesting too deep");
        }
        self.tick()?;
        let next = depth.saturating_add(1);
        match (base.map(|t| &t.kind), v) {
            (Some(TypeExprKind::List(t)), Val::List(items)) => {
                let b = self.alias_chain(Some(t))?.1;
                for item in items {
                    self.fields_walk(b, item, site, detail, next)?;
                }
                Ok(())
            }
            (Some(TypeExprKind::Map(_, t)), Val::Map(m)) => {
                let b = self.alias_chain(Some(t))?.1;
                for item in m.values() {
                    self.fields_walk(b, item, site, detail, next)?;
                }
                Ok(())
            }
            (Some(TypeExprKind::Option(t)), Val::Variant { fields, .. }) => {
                let b = self.alias_chain(Some(t))?.1;
                for f in fields {
                    self.fields_walk(b, f, site, detail, next)?;
                }
                Ok(())
            }
            (
                Some(TypeExprKind::Result(ok, err)),
                Val::Variant {
                    variant, fields, ..
                },
            ) => {
                let b = self
                    .alias_chain(Some(if variant == "Ok" { ok } else { err }))?
                    .1;
                for f in fields {
                    self.fields_walk(b, f, site, detail, next)?;
                }
                Ok(())
            }
            (_, Val::List(items)) => {
                for item in items {
                    self.fields_walk(None, item, site, detail, next)?;
                }
                Ok(())
            }
            (_, Val::Map(m)) => {
                for item in m.values() {
                    self.fields_walk(None, item, site, detail, next)?;
                }
                Ok(())
            }
            (_, Val::Record { name, fields }) => {
                let Some(decl) = self.defs.records.get(name.as_str()).copied() else {
                    return unsupported(format!("unknown record `{name}`"));
                };
                for (fd, f) in decl.fields.iter().zip(fields) {
                    self.conform_walk(Some(&fd.ty), f, site, detail, next)?;
                }
                Ok(())
            }
            (
                _,
                Val::Variant {
                    ty: enum_name,
                    variant,
                    fields,
                },
            ) => {
                match self.defs.enums.get(enum_name.as_str()).copied() {
                    Some(decl) => {
                        let Some(vd) = decl.variants.iter().find(|x| x.name == *variant) else {
                            return unsupported(format!("unknown variant `{variant}`"));
                        };
                        for (pt, f) in vd.payload.iter().zip(fields) {
                            self.conform_walk(Some(pt), f, site, detail, next)?;
                        }
                    }
                    None => {
                        for f in fields {
                            self.fields_walk(None, f, site, detail, next)?;
                        }
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The refined aliases among the declared elements of `v` (of base type `base`): list
    /// items, map keys and values (entry by entry, key first), and `Option` / `Result`
    /// payloads, like the compiler's `nested_condition`.
    fn elements_walk(
        &mut self,
        base: Option<&TypeExpr>,
        v: &Val,
        site: Site,
        detail: &str,
        depth: u32,
    ) -> R<()> {
        if depth > 64 {
            return unsupported("refined type nesting too deep");
        }
        let next = depth.saturating_add(1);
        match (base.map(|t| &t.kind), v) {
            (Some(TypeExprKind::List(t)), Val::List(items)) => {
                for item in items {
                    self.element(t, item, site, detail, next)?;
                }
                Ok(())
            }
            (Some(TypeExprKind::Map(kt, vt)), Val::Map(m)) => {
                for (k, item) in m {
                    self.element(kt, &key_to_val(k), site, detail, next)?;
                    self.element(vt, item, site, detail, next)?;
                }
                Ok(())
            }
            (Some(TypeExprKind::Option(t)), Val::Variant { fields, .. }) => {
                for f in fields {
                    self.element(t, f, site, detail, next)?;
                }
                Ok(())
            }
            (
                Some(TypeExprKind::Result(ok, err)),
                Val::Variant {
                    variant, fields, ..
                },
            ) => {
                let t = if variant == "Ok" { ok } else { err };
                for f in fields {
                    self.element(t, f, site, detail, next)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// One declared element: its alias chain, then the elements nested inside it.
    fn element(&mut self, ty: &TypeExpr, v: &Val, site: Site, detail: &str, depth: u32) -> R<()> {
        self.tick()?;
        let (preds, base) = self.alias_chain(Some(ty))?;
        for alias in preds.into_iter().rev() {
            if let Some(refinement) = &alias.refinement {
                self.check_pred(alias, &refinement.pred, v, site, detail)?;
            }
        }
        self.elements_walk(base, v, site, detail, depth)
    }

    /// Evaluate one alias predicate for `v` at `site` and account for the outcome.
    fn check_pred(
        &mut self,
        alias: &TypeAliasDecl,
        pred: &Expr,
        v: &Val,
        site: Site,
        detail: &str,
    ) -> R<()> {
        let outcome = self.eval_pred(pred, v)?;
        let runtime = site.is_runtime();
        let tally = if runtime {
            &mut self.report.runtime
        } else {
            &mut self.report.internal
        };
        let failure = match outcome {
            Ok(true) => {
                tally.held = tally.held.saturating_add(1);
                return Ok(());
            }
            Ok(false) => {
                tally.failed = tally.failed.saturating_add(1);
                None
            }
            Err(kind) => {
                tally.trapped = tally.trapped.saturating_add(1);
                Some(kind)
            }
        };
        if runtime {
            return trap(failure.unwrap_or(TrapKind::AssertionFailed));
        }
        self.report.violation_count = self.report.violation_count.saturating_add(1);
        if self.report.violations.len() < MAX_VIOLATIONS {
            self.report.violations.push(RefineViolation {
                site,
                alias: alias.name.clone(),
                detail: detail.to_owned(),
                func: self.fn_names.last().copied().unwrap_or("?").to_owned(),
                value: v.to_host(),
                trap: failure,
            });
        }
        Ok(())
    }

    /// Evaluate predicate `pred` in a fresh frame with only `self` bound to `v`.
    ///
    /// `Ok(Err(kind))` when the predicate itself traps.
    fn eval_pred(&mut self, pred: &Expr, v: &Val) -> R<Result<bool, TrapKind>> {
        self.frames.push(vec![Binding {
            name: String::from("self"),
            val: v.clone(),
            decl: None,
        }]);
        let scope = core::mem::replace(&mut self.scope, Scope::Predicate);
        let out = self.eval(pred);
        self.scope = scope;
        self.frames.pop();
        match out {
            Ok(b) => Ok(Ok(bool_of(&b)?)),
            Err(Ctrl::Trap(kind)) => Ok(Err(kind)),
            Err(Ctrl::Unsupported(why)) => Err(Ctrl::Unsupported(why)),
            Err(Ctrl::Return(_) | Ctrl::Break | Ctrl::Continue) => {
                unsupported("control flow escaped a predicate")
            }
        }
    }

    /// `R.of(x)`: the argument is evaluated once, then each predicate of the alias chain
    /// (innermost first) short-circuits to `None`; a trapping predicate traps.
    fn refined_of(&mut self, alias: &'m TypeAliasDecl, arg: &Expr) -> R<Val> {
        let v = self.eval(arg)?;
        let mut chain: Vec<&'m Expr> = Vec::new();
        let mut cur = Some(alias);
        while let Some(a) = cur {
            if chain.len() > 64 {
                return unsupported("alias chain too long");
            }
            if let Some(r) = &a.refinement {
                chain.push(&r.pred);
            }
            cur = match &a.ty.kind {
                TypeExprKind::Named { module: None, name } => {
                    self.defs.aliases.get(name.as_str()).copied()
                }
                _ => None,
            };
        }
        let n = self.report.obligations.entry(Site::Of).or_insert(0);
        *n = n.saturating_add(1);
        for pred in chain.into_iter().rev() {
            match self.eval_pred(pred, &v)? {
                Ok(true) => {
                    self.report.runtime.held = self.report.runtime.held.saturating_add(1);
                }
                Ok(false) => {
                    self.report.runtime.failed = self.report.runtime.failed.saturating_add(1);
                    return Ok(Val::none());
                }
                Err(kind) => {
                    self.report.runtime.trapped = self.report.runtime.trapped.saturating_add(1);
                    return trap(kind);
                }
            }
        }
        Ok(Val::some(v))
    }

    /// After a successful assignment or mutation through `root`, re-check the binding
    /// against its declared type (which covers the leaf, every refined record on the path,
    /// and the binding itself).
    fn recheck_root(&mut self, root: &str, site: Site) -> R<()> {
        if !self.check {
            return Ok(());
        }
        let Some(b) = self.binding(root) else {
            return unsupported(format!("unbound `{root}`"));
        };
        let (decl, val) = (b.decl.clone(), b.val.clone());
        self.conform(decl.as_ref(), &val, site, root)
    }

    fn eval_block(&mut self, block: &Block) -> R<Val> {
        let mark = self.mark()?;
        let out = self.eval_block_inner(block);
        self.restore(mark);
        out
    }

    fn eval_block_inner(&mut self, block: &Block) -> R<Val> {
        for stmt in &block.stmts {
            self.exec(stmt)?;
        }
        block.tail.as_ref().map_or(Ok(Val::Unit), |e| self.eval(e))
    }

    fn exec(&mut self, stmt: &Stmt) -> R<()> {
        self.tick()?;
        match &stmt.kind {
            StmtKind::Let {
                name, value, ty, ..
            } => {
                let v = self.eval(value)?;
                if let Some(t) = ty {
                    let site = match self.scope {
                        Scope::Body => Site::Let,
                        Scope::Clause => Site::ClauseLet,
                        Scope::Predicate => Site::PredicateLet,
                    };
                    self.conform(Some(t), &v, site, &format!("let {name}"))?;
                }
                if name != "_" {
                    self.bind_typed(name, v, ty.clone())?;
                }
                Ok(())
            }
            StmtKind::LetPattern { .. } => unsupported("let-pattern"),
            StmtKind::LetElse {
                pattern,
                value,
                else_block,
            } => {
                let v = self.eval(value)?;
                let mut binds = Vec::new();
                if pattern_matches(pattern, &v, &mut binds) {
                    for (n, bv) in binds {
                        self.bind(&n, bv)?;
                    }
                    return Ok(());
                }
                // The `else` block must diverge (`return`, `break`, `continue`, or a trap).
                self.eval_block(else_block)?;
                unsupported("let-else block fell through")
            }
            StmtKind::WhileLet(w) => loop {
                self.tick()?;
                let v = self.eval(&w.value)?;
                let mut binds = Vec::new();
                if !pattern_matches(&w.pattern, &v, &mut binds) {
                    return Ok(());
                }
                let binds: Vec<(&str, Val)> = binds
                    .iter()
                    .map(|(n, bv)| (n.as_str(), bv.clone()))
                    .collect();
                if !self.loop_body(binds, &w.body)? {
                    return Ok(());
                }
            },
            StmtKind::Assign { target, op, value } => {
                let steps: Vec<PStep<'_>> = target
                    .steps
                    .iter()
                    .map(|s| match s {
                        LValueStep::Field { name, .. } => PStep::Field(name.as_str()),
                        LValueStep::Index { index, .. } => PStep::Index(index),
                    })
                    .collect();
                self.mutate_place(&target.root, &steps, Fin::Assign(*op, value))?;
                let site = if steps.is_empty() {
                    Site::Assign
                } else {
                    Site::Mutation
                };
                self.recheck_root(&target.root, site)
            }
            StmtKind::For {
                var,
                var2,
                iter,
                body,
            } => self.exec_for(var, var2.as_deref(), iter, body),
            StmtKind::While { cond, body } => {
                loop {
                    let c = self.eval(cond)?;
                    if !bool_of(&c)? {
                        break;
                    }
                    match self.eval_block(body) {
                        Ok(_) | Err(Ctrl::Continue) => {}
                        Err(Ctrl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            StmtKind::Break => Err(Ctrl::Break),
            StmtKind::Continue => Err(Ctrl::Continue),
            StmtKind::Return(value) => {
                let v = match value {
                    Some(e) => self.eval(e)?,
                    None => Val::Unit,
                };
                Err(Ctrl::Return(v))
            }
            StmtKind::Expr(e) => self.eval(e).map(|_| ()),
        }
    }

    fn loop_body(&mut self, binds: Vec<(&str, Val)>, body: &Block) -> R<bool> {
        let mark = self.mark()?;
        for (name, v) in binds {
            self.bind(name, v)?;
        }
        let out = self.eval_block(body);
        self.restore(mark);
        match out {
            Ok(_) | Err(Ctrl::Continue) => Ok(true),
            Err(Ctrl::Break) => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn exec_for(&mut self, var: &str, var2: Option<&str>, iter: &Expr, body: &Block) -> R<()> {
        if let ExprKind::Binary {
            op: op @ (BinOp::Range | BinOp::RangeInclusive),
            left,
            right,
        } = &iter.kind
        {
            let lo = int_of(&self.eval(left)?)?;
            let hi = int_of(&self.eval(right)?)?;
            let inclusive = *op == BinOp::RangeInclusive;
            let mut i = lo;
            while i < hi || (inclusive && i == hi) {
                self.tick()?;
                if !self.loop_body(vec![(var, Val::Int(i))], body)? {
                    break;
                }
                let Some(next) = i.checked_add(1) else { break };
                i = next;
            }
            return Ok(());
        }
        match (self.eval(iter)?, var2) {
            (Val::List(items), None) => {
                for item in items {
                    self.tick()?;
                    if !self.loop_body(vec![(var, item)], body)? {
                        break;
                    }
                }
                Ok(())
            }
            (Val::Map(entries), Some(var2)) => {
                for (k, v) in entries {
                    self.tick()?;
                    if !self.loop_body(vec![(var, key_to_val(&k)), (var2, v)], body)? {
                        break;
                    }
                }
                Ok(())
            }
            (other, _) => unsupported(format!("cannot iterate {other:?}")),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn eval(&mut self, expr: &Expr) -> R<Val> {
        self.tick()?;
        match &expr.kind {
            ExprKind::Unit => Ok(Val::Unit),
            ExprKind::RecordUpdate(update) => self.record_update(update),
            ExprKind::Lambda { .. } | ExprKind::Pipe { .. } => unsupported("v0.2 expr"),
            ExprKind::IfLet {
                pattern,
                value,
                then_block,
                else_expr,
            } => {
                let v = self.eval(value)?;
                let mut binds = Vec::new();
                if pattern_matches(pattern, &v, &mut binds) {
                    let mark = self.mark()?;
                    for (n, bv) in binds {
                        self.bind(&n, bv)?;
                    }
                    let out = self.eval_block(then_block);
                    self.restore(mark);
                    out
                } else if let Some(e) = else_expr {
                    self.eval(e)
                } else {
                    Ok(Val::Unit)
                }
            }
            ExprKind::Bool(b) => Ok(Val::Bool(*b)),
            ExprKind::Int(n) => Ok(Val::Int(*n)),
            ExprKind::Float(f) => canon(*f),
            ExprKind::String(s) => Ok(Val::Str(s.clone())),
            ExprKind::FString(parts) => {
                let mut out = String::new();
                for part in parts {
                    match part {
                        StringPart::Literal(s) => out.push_str(s),
                        StringPart::Expr(e) => match self.eval(e)? {
                            Val::Int(n) => out.push_str(&n.to_string()),
                            Val::Float(f) => out.push_str(&fmt_float(f)),
                            Val::Bool(b) => out.push_str(if b { "true" } else { "false" }),
                            Val::Str(s) => out.push_str(&s),
                            other => return unsupported(format!("cannot interpolate {other:?}")),
                        },
                        StringPart::Formatted { .. } => return unsupported("format-spec"),
                    }
                }
                Ok(Val::Str(out))
            }
            ExprKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval(item)?);
                }
                Ok(Val::List(out))
            }
            ExprKind::Map(entries) => {
                let mut out = BTreeMap::new();
                for (k, v) in entries {
                    let key = to_key(self.eval(k)?)?;
                    let val = self.eval(v)?;
                    out.insert(key, val);
                }
                Ok(Val::Map(out))
            }
            ExprKind::Ident(name) => {
                if let Some(v) = self.lookup(name) {
                    let copy = v.clone();
                    // Deep copies cost work proportional to their size.
                    self.tick_n(weight(&copy))?;
                    return Ok(copy);
                }
                if name == "None" {
                    return Ok(Val::none());
                }
                self.defs.consts.get(name.as_str()).map_or_else(
                    || unsupported(format!("unresolved name `{name}`")),
                    |lit| const_val(lit),
                )
            }
            ExprKind::VariantPath {
                module: None,
                enum_name,
                variant_name,
            } => self.make_variant(enum_name, variant_name, Vec::new()),
            ExprKind::RecordInit {
                module: None,
                name,
                fields,
            } => self.record_init(name, fields),
            ExprKind::VariantPath { .. } | ExprKind::RecordInit { .. } => {
                unsupported("module-qualified items are not supported")
            }
            ExprKind::Unary { op, expr: inner } => {
                let v = self.eval(inner)?;
                match (op, v) {
                    (UnaryOp::Neg, Val::Int(n)) => n
                        .checked_neg()
                        .map_or_else(|| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n))),
                    (UnaryOp::Neg, Val::Float(f)) => canon(-f),
                    (UnaryOp::Not, Val::Bool(b)) => Ok(Val::Bool(!b)),
                    (_, other) => unsupported(format!("bad unary operand {other:?}")),
                }
            }
            ExprKind::Binary { op, left, right } => match op {
                BinOp::And => {
                    if bool_of(&self.eval(left)?)? {
                        Ok(Val::Bool(bool_of(&self.eval(right)?)?))
                    } else {
                        Ok(Val::Bool(false))
                    }
                }
                BinOp::Or => {
                    if bool_of(&self.eval(left)?)? {
                        Ok(Val::Bool(true))
                    } else {
                        Ok(Val::Bool(bool_of(&self.eval(right)?)?))
                    }
                }
                BinOp::Range => unsupported("range outside `for`"),
                _ => {
                    let l = self.eval(left)?;
                    let r = self.eval(right)?;
                    binop(*op, l, r)
                }
            },
            ExprKind::Field { target, field, .. } => {
                let v = self.eval(target)?;
                self.field_of(v, field)
            }
            ExprKind::Index { target, index } => {
                let t = self.eval(target)?;
                let i = self.eval(index)?;
                match t {
                    Val::List(mut items) => list_index(int_of(&i)?, items.len()).map_or_else(
                        || trap(TrapKind::IndexOutOfBounds),
                        |pos| Ok(items.swap_remove(pos)),
                    ),
                    Val::Map(mut m) => {
                        let key = to_key(i)?;
                        m.remove(&key)
                            .map_or_else(|| trap(TrapKind::KeyNotFound), Ok)
                    }
                    other => unsupported(format!("cannot index {other:?}")),
                }
            }
            ExprKind::Call { callee, args } => self.eval_call(callee, args),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let out = self.eval_method(receiver, method, args)?;
                self.tick_n(shallow_len(&out))?;
                Ok(out)
            }
            ExprKind::Try(inner) => match self.eval(inner)? {
                Val::Variant {
                    ty,
                    variant,
                    mut fields,
                } => match (ty.as_str(), variant.as_str(), fields.pop()) {
                    ("Option", "Some", Some(v)) | ("Result", "Ok", Some(v)) => Ok(v),
                    ("Option", "None", None) => Err(Ctrl::Return(Val::none())),
                    ("Result", "Err", Some(e)) => {
                        Err(Ctrl::Return(Val::variant("Result", "Err", vec![e])))
                    }
                    _ => unsupported("bad `?` operand"),
                },
                other => unsupported(format!("bad `?` operand {other:?}")),
            },
            ExprKind::If {
                cond,
                then_block,
                else_expr,
            } => {
                if bool_of(&self.eval(cond)?)? {
                    self.eval_block(then_block)
                } else if let Some(e) = else_expr {
                    self.eval(e)
                } else {
                    Ok(Val::Unit)
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let mut v = self.eval(scrutinee)?;
                // A local scrutinee is read again for every arm (as `emit_match` does), so
                // a failed guard's change to it is seen by the later patterns.
                let local = match &scrutinee.kind {
                    ExprKind::Ident(name) if self.lookup(name).is_some() => Some(name),
                    _ => None,
                };
                for arm in arms {
                    if let Some(now) = local.and_then(|name| self.lookup(name)) {
                        v = now.clone();
                    }
                    let mut binds = Vec::new();
                    if pattern_matches(&arm.pattern, &v, &mut binds) {
                        let mark = self.mark()?;
                        for (n, bv) in binds {
                            self.bind(&n, bv)?;
                        }
                        // A guarded arm evaluates its guard after binding and falls through
                        // to the next arm when it is false.
                        if let Some(guard) = &arm.guard {
                            let holds = self.eval(guard).and_then(|g| bool_of(&g));
                            match holds {
                                Ok(true) => {}
                                Ok(false) => {
                                    self.restore(mark);
                                    continue;
                                }
                                Err(e) => {
                                    self.restore(mark);
                                    return Err(e);
                                }
                            }
                        }
                        let out = self.eval(&arm.body);
                        self.restore(mark);
                        return out;
                    }
                }
                unsupported("non-exhaustive match at runtime")
            }
            ExprKind::Block(block) => self.eval_block(block),
        }
    }

    fn make_variant(&mut self, enum_name: &str, variant: &str, fields: Vec<Val>) -> R<Val> {
        let Some(decl) = self.defs.enums.get(enum_name).copied() else {
            return unsupported(format!("unknown enum `{enum_name}`"));
        };
        let Some(vd) = decl.variants.iter().find(|v| v.name == variant) else {
            return unsupported(format!("unknown variant `{enum_name}::{variant}`"));
        };
        if vd.payload.len() != fields.len() {
            return unsupported("variant payload arity mismatch");
        }
        let detail = format!("{enum_name}::{variant}");
        for (pt, f) in vd.payload.iter().zip(&fields) {
            self.conform(Some(pt), f, Site::EnumPayload, &detail)?;
        }
        Ok(Val::variant(enum_name, variant, fields))
    }

    fn field_index(&self, record: &str, field: &str) -> R<usize> {
        let Some(decl) = self.defs.records.get(record) else {
            return unsupported(format!("unknown record `{record}`"));
        };
        decl.fields
            .iter()
            .position(|f| f.name == field)
            .map_or_else(|| unsupported(format!("unknown field `{field}`")), Ok)
    }

    fn field_of(&self, v: Val, field: &str) -> R<Val> {
        match v {
            Val::Record { name, mut fields } => {
                let idx = self.field_index(&name, field)?;
                if idx < fields.len() {
                    Ok(fields.swap_remove(idx))
                } else {
                    unsupported("field index out of range")
                }
            }
            other => unsupported(format!("field access on {other:?}")),
        }
    }

    fn eval_args(&mut self, args: &[Expr]) -> R<Vec<Val>> {
        let mut out = Vec::with_capacity(args.len());
        for a in args {
            out.push(self.eval(a)?);
        }
        Ok(out)
    }

    /// `Name(field: value, ...)`: explicit fields in source order, then omitted fields from
    /// their defaults in declaration order. Defaults are evaluated in a fresh frame, since
    /// they can only name constants and constructors, never the caller's locals.
    fn record_init(&mut self, name: &str, fields: &[(String, Expr, morrow_core::Span)]) -> R<Val> {
        let Some(decl) = self.defs.records.get(name).copied() else {
            return unsupported(format!("unknown record `{name}`"));
        };
        let mut given: Vec<(&str, Val)> = Vec::with_capacity(fields.len());
        for (fname, fexpr, _) in fields {
            given.push((fname.as_str(), self.eval(fexpr)?));
        }
        let mut out = Vec::with_capacity(decl.fields.len());
        for fd in &decl.fields {
            if let Some(pos) = given.iter().position(|(n, _)| *n == fd.name) {
                out.push(given.swap_remove(pos).1);
                continue;
            }
            let Some(default) = &fd.default else {
                return unsupported(format!("missing field `{}`", fd.name));
            };
            self.frames.push(Vec::new());
            let value = self.eval(default);
            self.frames.pop();
            out.push(value?);
        }
        for (fd, v) in decl.fields.iter().zip(&out) {
            self.conform(
                Some(&fd.ty),
                v,
                Site::RecordField,
                &format!("{name}.{}", fd.name),
            )?;
        }
        Ok(Val::Record {
            name: String::from(name),
            fields: out,
        })
    }

    /// `Name(..base, f: v, ...)`: the base first, then each override in source order.
    fn record_update(&mut self, update: &RecordUpdateExpr) -> R<Val> {
        if update.module.is_some() {
            return unsupported("module-qualified items are not supported");
        }
        let Some(decl) = self.defs.records.get(update.name.as_str()).copied() else {
            return unsupported(format!("unknown record `{}`", update.name));
        };
        let base = self.eval(&update.base)?;
        let Val::Record { name, mut fields } = base else {
            return unsupported("record update of a non-record");
        };
        if name != update.name {
            return unsupported("record update base of another type");
        }
        for (fname, fexpr, _) in &update.fields {
            let v = self.eval(fexpr)?;
            let idx = self.field_index(&name, fname)?;
            let Some(fd) = decl.fields.get(idx) else {
                return unsupported("field index out of range");
            };
            self.conform(
                Some(&fd.ty),
                &v,
                Site::RecordUpdate,
                &format!("{name}.{fname}"),
            )?;
            let Some(slot) = fields.get_mut(idx) else {
                return unsupported("field index out of range");
            };
            *slot = v;
        }
        Ok(Val::Record { name, fields })
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr]) -> R<Val> {
        match &callee.kind {
            ExprKind::Ident(name)
                if args.is_empty() && self.defs.records.contains_key(name.as_str()) =>
            {
                self.record_init(name, &[])
            }
            ExprKind::Ident(name) => {
                let vals = self.eval_args(args)?;
                match (name.as_str(), vals.as_slice()) {
                    ("Some", [_]) => Ok(Val::variant("Option", "Some", vals)),
                    ("Ok", [_]) => Ok(Val::variant("Result", "Ok", vals)),
                    ("Err", [_]) => Ok(Val::variant("Result", "Err", vals)),
                    _ => self.call_fn(name, vals, false),
                }
            }
            ExprKind::VariantPath {
                module: None,
                enum_name,
                variant_name,
            } => {
                let vals = self.eval_args(args)?;
                self.make_variant(enum_name, variant_name, vals)
            }
            _ => unsupported("unsupported callee"),
        }
    }

    fn eval_method(&mut self, receiver: &Expr, method: &str, args: &[Expr]) -> R<Val> {
        if matches!(method, "push" | "pop" | "set" | "insert" | "remove") {
            let mut steps = Vec::new();
            let Some(root) = place_of(receiver, &mut steps) else {
                return unsupported("mutating method on a non-place receiver");
            };
            steps.reverse();
            let fin = match (method, args) {
                ("push", [v]) => Fin::Push(v),
                ("pop", []) => Fin::Pop,
                ("set", [i, v]) => Fin::Set(i, v),
                ("insert", [k, v]) => Fin::Insert(k, v),
                ("remove", [k]) => Fin::Remove(k),
                _ => return unsupported("bad mutating method arity"),
            };
            let out = self.mutate_place(root, &steps, fin)?;
            self.recheck_root(root, Site::Mutation)?;
            return Ok(out);
        }
        if method == "of"
            && let ExprKind::Ident(type_name) = &receiver.kind
            && self.lookup(type_name).is_none()
            && let Some(alias) = self.defs.aliases.get(type_name.as_str()).copied()
            && alias.refinement.is_some()
        {
            let [value] = args else {
                return unsupported("bad `.of` arity");
            };
            return self.refined_of(alias, value);
        }
        let recv = self.eval(receiver)?;
        let vals = self.eval_args(args)?;
        builtin_method(recv, method, &vals)
    }

    // ----- place mutation -----------------------------------------------------------------

    fn mutate_place(&mut self, root: &str, steps: &[PStep<'_>], fin: Fin<'_>) -> R<Val> {
        if steps.is_empty()
            && let Fin::Assign(op, value) = fin
        {
            let old = if op == AssignOp::Assign {
                None
            } else {
                Some(self.lookup_mut(root)?.clone())
            };
            let v = self.eval(value)?;
            let new = match old {
                Some(old) => compound(op, old, v)?,
                None => v,
            };
            *self.lookup_mut(root)? = new;
            return Ok(Val::Unit);
        }

        let mut operand_exprs: Vec<&Expr> = steps
            .iter()
            .filter_map(|s| match s {
                PStep::Index(e) => Some(*e),
                PStep::Field(_) => None,
            })
            .collect();
        match fin {
            Fin::Assign(_, v) | Fin::Push(v) | Fin::Remove(v) => operand_exprs.push(v),
            Fin::Pop => {}
            Fin::Set(a, b) | Fin::Insert(a, b) => {
                operand_exprs.push(a);
                operand_exprs.push(b);
            }
        }
        let hazard = operand_exprs.iter().any(|e| expr_mentions(e, root));
        let mut ops = Operands { pre: None };
        if hazard {
            let mut pre = Vec::with_capacity(operand_exprs.len());
            for e in operand_exprs {
                pre.push(self.eval(e)?);
            }
            ops.pre = Some(pre.into_iter());
        }

        // Take the root out (the binding is not observable while the path is mutated).
        let mut value = std::mem::replace(self.lookup_mut(root)?, Val::Unit);
        let (nav, last) = match fin {
            Fin::Assign(..) => match steps.split_last() {
                Some((last, nav)) => (nav, Some(last)),
                None => (steps, None),
            },
            _ => (steps, None),
        };
        let out = self.apply_path(&mut value, nav, last, fin, &mut ops);
        *self.lookup_mut(root)? = value;
        out
    }

    fn next_operand(&mut self, ops: &mut Operands, expr: &Expr) -> R<Val> {
        if let Some(iter) = ops.pre.as_mut() {
            return iter
                .next()
                .map_or_else(|| unsupported("operand underflow"), Ok);
        }
        self.eval(expr)
    }

    fn apply_path(
        &mut self,
        cur: &mut Val,
        nav: &[PStep<'_>],
        last: Option<&PStep<'_>>,
        fin: Fin<'_>,
        ops: &mut Operands,
    ) -> R<Val> {
        if let Some((step, rest)) = nav.split_first() {
            let child: &mut Val = match step {
                PStep::Field(name) => {
                    let Val::Record { name: rec, fields } = cur else {
                        return unsupported("field step on non-record");
                    };
                    let idx = self.field_index(rec, name)?;
                    match fields.get_mut(idx) {
                        Some(c) => c,
                        None => return unsupported("field index out of range"),
                    }
                }
                PStep::Index(e) => {
                    let key = self.next_operand(ops, e)?;
                    match cur {
                        Val::List(items) => {
                            let len = items.len();
                            match list_index(int_of(&key)?, len).and_then(|i| items.get_mut(i)) {
                                Some(c) => c,
                                None => return trap(TrapKind::IndexOutOfBounds),
                            }
                        }
                        Val::Map(m) => match m.get_mut(&to_key(key)?) {
                            Some(c) => c,
                            None => return trap(TrapKind::KeyNotFound),
                        },
                        _ => return unsupported("index step on non-collection"),
                    }
                }
            };
            return self.apply_path(child, rest, last, fin, ops);
        }
        self.apply_final(cur, last, fin, ops)
    }

    #[allow(clippy::too_many_lines)]
    fn apply_final(
        &mut self,
        cur: &mut Val,
        last: Option<&PStep<'_>>,
        fin: Fin<'_>,
        ops: &mut Operands,
    ) -> R<Val> {
        match fin {
            Fin::Assign(op, value) => match last {
                Some(PStep::Field(name)) => {
                    let Val::Record { name: rec, fields } = cur else {
                        return unsupported("field step on non-record");
                    };
                    let idx = self.field_index(rec, name)?;
                    let v = self.next_operand(ops, value)?;
                    let Some(slot) = fields.get_mut(idx) else {
                        return unsupported("field index out of range");
                    };
                    *slot = if op == AssignOp::Assign {
                        v
                    } else {
                        compound(op, slot.clone(), v)?
                    };
                    Ok(Val::Unit)
                }
                Some(PStep::Index(index)) => {
                    let key = self.next_operand(ops, index)?;
                    if op == AssignOp::Assign {
                        let v = self.next_operand(ops, value)?;
                        match cur {
                            Val::List(items) => {
                                let len = items.len();
                                match list_index(int_of(&key)?, len).and_then(|i| items.get_mut(i))
                                {
                                    Some(slot) => *slot = v,
                                    None => return trap(TrapKind::IndexOutOfBounds),
                                }
                            }
                            Val::Map(m) => {
                                m.insert(to_key(key)?, v);
                            }
                            _ => return unsupported("index assign on non-collection"),
                        }
                        return Ok(Val::Unit);
                    }
                    let slot: &mut Val = match cur {
                        Val::List(items) => {
                            let len = items.len();
                            match list_index(int_of(&key)?, len).and_then(|i| items.get_mut(i)) {
                                Some(slot) => slot,
                                None => return trap(TrapKind::IndexOutOfBounds),
                            }
                        }
                        Val::Map(m) => match m.get_mut(&to_key(key)?) {
                            Some(slot) => slot,
                            None => return trap(TrapKind::KeyNotFound),
                        },
                        _ => return unsupported("index assign on non-collection"),
                    };
                    let old = slot.clone();
                    let v = self.next_operand(ops, value)?;
                    *slot = compound(op, old, v)?;
                    Ok(Val::Unit)
                }
                None => unsupported("empty assignment path"),
            },
            Fin::Push(value) => {
                let v = self.next_operand(ops, value)?;
                match cur {
                    Val::List(items) => {
                        items.push(v);
                        Ok(Val::Unit)
                    }
                    _ => unsupported("push on non-list"),
                }
            }
            Fin::Pop => match cur {
                Val::List(items) => Ok(items.pop().map_or_else(Val::none, Val::some)),
                _ => unsupported("pop on non-list"),
            },
            Fin::Set(index, value) => {
                let i = self.next_operand(ops, index)?;
                let v = self.next_operand(ops, value)?;
                match cur {
                    Val::List(items) => {
                        let len = items.len();
                        let Some(slot) =
                            list_index(int_of(&i)?, len).and_then(|i| items.get_mut(i))
                        else {
                            return trap(TrapKind::IndexOutOfBounds);
                        };
                        *slot = v;
                        Ok(Val::Unit)
                    }
                    _ => unsupported("set on non-list"),
                }
            }
            Fin::Insert(key, value) => {
                let k = self.next_operand(ops, key)?;
                let v = self.next_operand(ops, value)?;
                match cur {
                    Val::Map(m) => {
                        m.insert(to_key(k)?, v);
                        Ok(Val::Unit)
                    }
                    _ => unsupported("insert on non-map"),
                }
            }
            Fin::Remove(key) => {
                let k = self.next_operand(ops, key)?;
                match cur {
                    Val::Map(m) => Ok(m.remove(&to_key(k)?).map_or_else(Val::none, Val::some)),
                    _ => unsupported("remove on non-map"),
                }
            }
        }
    }
}

/// Deep size of a value in budget units (one per node, plus one per 32 string bytes).
fn weight(v: &Val) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![v];
    while let Some(v) = stack.pop() {
        total = total.saturating_add(1);
        match v {
            Val::Str(s) => {
                total = total.saturating_add(u64::try_from(s.len() / 32).unwrap_or(u64::MAX));
            }
            Val::List(items) => stack.extend(items.iter()),
            Val::Map(m) => stack.extend(m.values()),
            Val::Record { fields, .. } | Val::Variant { fields, .. } => stack.extend(fields.iter()),
            Val::Unit | Val::Bool(_) | Val::Int(_) | Val::Float(_) => {}
        }
    }
    total
}

/// Top-level size of a freshly produced value.
fn shallow_len(v: &Val) -> u64 {
    let n = match v {
        Val::Str(s) => s.len() / 32,
        Val::List(items) => items.len(),
        Val::Map(m) => m.len(),
        _ => 0,
    };
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Walk `expr` as a place (`x`, `x.f`, `x[i]`, ...), collecting steps innermost-last.
fn place_of<'e>(expr: &'e Expr, steps: &mut Vec<PStep<'e>>) -> Option<&'e str> {
    match &expr.kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        ExprKind::Field { target, field, .. } => {
            steps.push(PStep::Field(field.as_str()));
            place_of(target, steps)
        }
        ExprKind::Index { target, index } => {
            steps.push(PStep::Index(index));
            place_of(target, steps)
        }
        _ => None,
    }
}

/// Conservative check whether evaluating `expr` could read or write binding `root`
/// (or leave the enclosing loop).
fn expr_mentions(expr: &Expr, root: &str) -> bool {
    let any = |items: &[Expr]| items.iter().any(|e| expr_mentions(e, root));
    match &expr.kind {
        ExprKind::Unit
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::VariantPath { .. } => false,
        ExprKind::Ident(name) => name == root,
        ExprKind::FString(parts) => parts.iter().any(|p| match p {
            StringPart::Literal(_) => false,
            StringPart::Expr(e) | StringPart::Formatted { expr: e, .. } => expr_mentions(e, root),
        }),
        ExprKind::List(items) => any(items),
        ExprKind::RecordUpdate(_)
        | ExprKind::Lambda { .. }
        | ExprKind::Pipe { .. }
        | ExprKind::IfLet { .. } => true,
        ExprKind::Map(entries) => entries
            .iter()
            .any(|(k, v)| expr_mentions(k, root) || expr_mentions(v, root)),
        ExprKind::RecordInit { fields, .. } => {
            fields.iter().any(|(_, e, _)| expr_mentions(e, root))
        }
        ExprKind::Unary { expr: inner, .. }
        | ExprKind::Field { target: inner, .. }
        | ExprKind::Try(inner) => expr_mentions(inner, root),
        ExprKind::Binary { left, right, .. }
        | ExprKind::Index {
            target: left,
            index: right,
        } => expr_mentions(left, root) || expr_mentions(right, root),
        ExprKind::Call { callee, args } => expr_mentions(callee, root) || any(args),
        ExprKind::MethodCall { receiver, args, .. } => expr_mentions(receiver, root) || any(args),
        ExprKind::If {
            cond,
            then_block,
            else_expr,
        } => {
            expr_mentions(cond, root)
                || block_mentions(then_block, root)
                || else_expr.as_ref().is_some_and(|e| expr_mentions(e, root))
        }
        ExprKind::Match { scrutinee, arms } => {
            expr_mentions(scrutinee, root)
                || arms.iter().any(|a| {
                    expr_mentions(&a.body, root)
                        || a.guard.as_ref().is_some_and(|g| expr_mentions(g, root))
                })
        }
        ExprKind::Block(b) => block_mentions(b, root),
    }
}

fn block_mentions(block: &Block, root: &str) -> bool {
    block.stmts.iter().any(|s| stmt_mentions(s, root))
        || block.tail.as_ref().is_some_and(|e| expr_mentions(e, root))
}

fn stmt_mentions(stmt: &Stmt, root: &str) -> bool {
    match &stmt.kind {
        StmtKind::Let { value, .. } | StmtKind::Expr(value) => expr_mentions(value, root),
        StmtKind::Assign { target, value, .. } => {
            target.root == root
                || expr_mentions(value, root)
                || target.steps.iter().any(|s| match s {
                    LValueStep::Field { .. } => false,
                    LValueStep::Index { index, .. } => expr_mentions(index, root),
                })
        }
        StmtKind::For { iter, body, .. } => expr_mentions(iter, root) || block_mentions(body, root),
        StmtKind::While { cond, body } => expr_mentions(cond, root) || block_mentions(body, root),
        StmtKind::Break
        | StmtKind::Continue
        | StmtKind::LetPattern { .. }
        | StmtKind::LetElse { .. }
        | StmtKind::WhileLet(_) => true,
        StmtKind::Return(value) => value.as_ref().is_some_and(|e| expr_mentions(e, root)),
    }
}

fn pattern_matches(pat: &Pattern, v: &Val, binds: &mut Vec<(String, Val)>) -> bool {
    match (&pat.kind, v) {
        (PatternKind::Wildcard, _) => true,
        (PatternKind::Binding(name), _) => {
            binds.push((name.clone(), v.clone()));
            true
        }
        (PatternKind::Bool(b), Val::Bool(x)) => b == x,
        (PatternKind::Int(n), Val::Int(x)) => n == x,
        (
            PatternKind::IntRange {
                start,
                end,
                inclusive,
            },
            Val::Int(x),
        ) => {
            if *inclusive {
                x >= start && x <= end
            } else {
                x >= start && x < end
            }
        }
        (PatternKind::String(s), Val::Str(x)) => s == x,
        (
            PatternKind::Variant {
                variant_name, args, ..
            },
            Val::Variant {
                variant, fields, ..
            },
        ) => {
            variant_name == variant
                && args.len() == fields.len()
                && args
                    .iter()
                    .zip(fields)
                    .all(|(p, f)| pattern_matches(p, f, binds))
        }
        (PatternKind::Or(alts), _) => alts.iter().any(|p| pattern_matches(p, v, binds)),
        _ => false,
    }
}

fn compound(op: AssignOp, old: Val, v: Val) -> R<Val> {
    let bin = match op {
        AssignOp::Assign => return Ok(v),
        AssignOp::AddAssign => BinOp::Add,
        AssignOp::SubAssign => BinOp::Sub,
        AssignOp::MulAssign => BinOp::Mul,
        AssignOp::DivAssign => BinOp::Div,
        AssignOp::RemAssign => BinOp::Rem,
    };
    binop(bin, old, v)
}

fn int_arith(op: BinOp, a: i64, b: i64) -> R<Val> {
    let out = match op {
        BinOp::Add => a.checked_add(b),
        BinOp::Sub => a.checked_sub(b),
        BinOp::Mul => a.checked_mul(b),
        BinOp::Div => {
            if b == 0 {
                return trap(TrapKind::DivisionByZero);
            }
            a.checked_div(b)
        }
        BinOp::Rem => {
            if b == 0 {
                return trap(TrapKind::DivisionByZero);
            }
            if b == -1 { Some(0) } else { a.checked_rem(b) }
        }
        _ => return unsupported("bad int operator"),
    };
    out.map_or_else(|| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n)))
}

#[allow(clippy::float_arithmetic)]
fn float_arith(op: BinOp, a: f64, b: f64) -> R<Val> {
    match op {
        BinOp::Add => canon(a + b),
        BinOp::Sub => canon(a - b),
        BinOp::Mul => canon(a * b),
        BinOp::Div => canon(a / b),
        _ => unsupported("bad float operator"),
    }
}

fn binop(op: BinOp, l: Val, r: Val) -> R<Val> {
    match op {
        BinOp::Eq => return Ok(Val::Bool(l == r)),
        BinOp::NotEq => return Ok(Val::Bool(l != r)),
        BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq => {
            let ord = match (&l, &r) {
                (Val::Int(a), Val::Int(b)) => a.cmp(b),
                (Val::Float(a), Val::Float(b)) => a.total_cmp(b),
                (Val::Str(a), Val::Str(b)) => a.as_bytes().cmp(b.as_bytes()),
                _ => return unsupported("bad comparison operands"),
            };
            let out = match op {
                BinOp::Lt => ord.is_lt(),
                BinOp::LtEq => ord.is_le(),
                BinOp::Gt => ord.is_gt(),
                _ => ord.is_ge(),
            };
            return Ok(Val::Bool(out));
        }
        _ => {}
    }
    match (l, r) {
        (Val::Int(a), Val::Int(b)) => int_arith(op, a, b),
        (Val::Float(a), Val::Float(b)) => float_arith(op, a, b),
        (Val::Str(mut a), Val::Str(b)) if op == BinOp::Add => {
            a.push_str(&b);
            Ok(Val::Str(a))
        }
        (l, r) => unsupported(format!("bad operands {l:?} {op:?} {r:?}")),
    }
}

#[allow(clippy::too_many_lines)]
fn builtin_method(recv: Val, method: &str, args: &[Val]) -> R<Val> {
    match recv {
        Val::Int(n) => match method {
            "to_string" => Ok(Val::Str(n.to_string())),
            "to_float" => canon(int_to_float(n)),
            "abs" => n
                .checked_abs()
                .map_or_else(|| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n))),
            "min" => Ok(Val::Int(n.min(int_of(arg(args, 0)?)?))),
            "max" => Ok(Val::Int(n.max(int_of(arg(args, 0)?)?))),
            _ => unsupported(format!("Int.{method}")),
        },
        Val::Float(f) => match method {
            "to_string" => Ok(Val::Str(fmt_float(f))),
            "to_int" => float_to_int(f).map(Val::Int),
            "abs" => canon(f.abs()),
            "floor" => canon(f.floor()),
            "ceil" => canon(f.ceil()),
            "round" => canon(f.round()),
            "trunc" => canon(f.trunc()),
            "sqrt" => canon(f.sqrt()),
            _ => unsupported(format!("Float.{method}")),
        },
        Val::Bool(b) => match method {
            "to_string" => Ok(Val::Str(String::from(if b { "true" } else { "false" }))),
            _ => unsupported(format!("Bool.{method}")),
        },
        Val::Str(s) => string_method(&s, method, args),
        Val::List(items) => list_method(items, method, args),
        Val::Map(m) => match method {
            "len" => i64::try_from(m.len())
                .map_or_else(|_| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n))),
            "is_empty" => Ok(Val::Bool(m.is_empty())),
            "get" => Ok(m
                .get(&to_key(arg(args, 0)?.clone())?)
                .cloned()
                .map_or_else(Val::none, Val::some)),
            "contains_key" => Ok(Val::Bool(m.contains_key(&to_key(arg(args, 0)?.clone())?))),
            "keys" => Ok(Val::List(m.keys().map(key_to_val).collect())),
            "values" => Ok(Val::List(m.into_values().collect())),
            "merge" => match arg(args, 0)? {
                Val::Map(other) => {
                    let mut out = m;
                    for (k, v) in other {
                        out.insert(k.clone(), v.clone());
                    }
                    Ok(Val::Map(out))
                }
                _ => unsupported("merge argument"),
            },
            _ => unsupported(format!("Map.{method}")),
        },
        Val::Variant {
            ty,
            variant,
            mut fields,
        } => {
            let present = matches!(
                (ty.as_str(), variant.as_str()),
                ("Option", "Some") | ("Result", "Ok")
            );
            match (ty.as_str(), method) {
                ("Option", "is_some") | ("Result", "is_ok") => Ok(Val::Bool(present)),
                ("Option", "is_none") | ("Result", "is_err") => Ok(Val::Bool(!present)),
                ("Option" | "Result", "unwrap_or") => {
                    if present {
                        fields
                            .pop()
                            .map_or_else(|| unsupported("missing payload"), Ok)
                    } else {
                        arg(args, 0).cloned()
                    }
                }
                _ => unsupported(format!("{ty}.{method}")),
            }
        }
        other => unsupported(format!("method `{method}` on {other:?}")),
    }
}

fn string_method(s: &str, method: &str, args: &[Val]) -> R<Val> {
    let usize_int = |n: usize| {
        i64::try_from(n).map_or_else(|_| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n)))
    };
    match method {
        "byte_len" => usize_int(s.len()),
        "char_len" => usize_int(s.chars().count()),
        "is_empty" => Ok(Val::Bool(s.is_empty())),
        "starts_with" => Ok(Val::Bool(s.starts_with(str_of(arg(args, 0)?)?))),
        "ends_with" => Ok(Val::Bool(s.ends_with(str_of(arg(args, 0)?)?))),
        "contains" => Ok(Val::Bool(s.contains(str_of(arg(args, 0)?)?))),
        "slice" => {
            let lo = int_of(arg(args, 0)?)?;
            let hi = int_of(arg(args, 1)?)?;
            let piece = match (usize::try_from(lo), usize::try_from(hi)) {
                (Ok(lo), Ok(hi)) if lo <= hi && hi <= s.len() => s.get(lo..hi),
                _ => None,
            };
            Ok(piece.map_or_else(Val::none, |p| Val::some(Val::Str(p.to_owned()))))
        }
        "split" => Ok(Val::List(
            s.split(str_of(arg(args, 0)?)?)
                .map(|p| Val::Str(p.to_owned()))
                .collect(),
        )),
        "trim" => Ok(Val::Str(s.trim_matches(is_trim_ws).to_owned())),
        "to_ascii_lower" => Ok(Val::Str(s.to_ascii_lowercase())),
        "toggle_case" => {
            let mut out = String::new();
            for c in s.chars() {
                if c.to_uppercase().eq([c]) {
                    out.extend(c.to_lowercase());
                } else {
                    out.extend(c.to_uppercase());
                }
            }
            Ok(Val::Str(out))
        }
        "to_lowercase" => Ok(Val::Str(s.to_lowercase())),
        "to_uppercase" => Ok(Val::Str(s.to_uppercase())),
        "to_ascii_upper" => Ok(Val::Str(s.to_ascii_uppercase())),
        "replace" => Ok(Val::Str(
            s.replace(str_of(arg(args, 0)?)?, str_of(arg(args, 1)?)?),
        )),
        "parse_int" => Ok(s
            .parse::<i64>()
            .map_or_else(|_| Val::none(), |n| Val::some(Val::Int(n)))),
        "parse_float" => Ok(match s.parse::<f64>() {
            Ok(f) if f.is_finite() => Val::some(Val::Float(if f == 0.0 { 0.0 } else { f })),
            _ => Val::none(),
        }),
        _ => unsupported(format!("String.{method}")),
    }
}

fn list_method(mut items: Vec<Val>, method: &str, args: &[Val]) -> R<Val> {
    match method {
        "len" => i64::try_from(items.len())
            .map_or_else(|_| trap(TrapKind::IntegerOverflow), |n| Ok(Val::Int(n))),
        "is_empty" => Ok(Val::Bool(items.is_empty())),
        "get" => {
            let i = int_of(arg(args, 0)?)?;
            Ok(list_index(i, items.len())
                .map_or_else(Val::none, |pos| Val::some(items.swap_remove(pos))))
        }
        "slice" => {
            let len = items.len();
            let clamp = |n: i64| usize::try_from(n.max(0)).map_or(len, |n| n.min(len));
            let lo = clamp(int_of(arg(args, 0)?)?);
            let hi = clamp(int_of(arg(args, 1)?)?).max(lo);
            Ok(Val::List(
                items
                    .into_iter()
                    .skip(lo)
                    .take(hi.saturating_sub(lo))
                    .collect(),
            ))
        }
        "concat" => match arg(args, 0)? {
            Val::List(other) => {
                items.extend(other.iter().cloned());
                Ok(Val::List(items))
            }
            _ => unsupported("concat argument"),
        },
        "contains" => {
            let needle = arg(args, 0)?;
            Ok(Val::Bool(items.iter().any(|x| x == needle)))
        }
        "reverse" => {
            items.reverse();
            Ok(Val::List(items))
        }
        "join" => {
            let sep = str_of(arg(args, 0)?)?;
            let mut parts = Vec::with_capacity(items.len());
            for item in &items {
                parts.push(str_of(item)?);
            }
            Ok(Val::Str(parts.join(sep)))
        }
        "sha256" => {
            let mut raw = Vec::with_capacity(items.len());
            for item in &items {
                let n = int_of(item)?;
                let Ok(b) = u8::try_from(n) else {
                    return Ok(Val::none());
                };
                raw.push(b);
            }
            Ok(Val::some(Val::Str(morrow_core::sha256::sha256_hex(&raw))))
        }
        "unique" => {
            let mut out = Vec::new();
            for item in items {
                if !out.contains(&item) {
                    out.push(item);
                }
            }
            Ok(Val::List(out))
        }
        "chunk" => {
            let size = int_of(arg(args, 0)?)?;
            if size <= 0 || items.is_empty() {
                return Ok(Val::List(Vec::new()));
            }
            let step = usize::try_from(size).unwrap_or(usize::MAX);
            let mut out = Vec::new();
            let mut idx = 0usize;
            while idx < items.len() {
                let end = idx.saturating_add(step).min(items.len());
                if let Some(slice) = items.get(idx..end) {
                    out.push(Val::List(slice.to_vec()));
                }
                idx = end;
            }
            Ok(Val::List(out))
        }
        _ => unsupported(format!("List.{method}")),
    }
}

/// Value of a constant literal; collections are rebuilt at every use.
fn const_val(lit: &ConstLit) -> R<Val> {
    match lit {
        ConstLit::Unit => Ok(Val::Unit),
        ConstLit::Bool(b) => Ok(Val::Bool(*b)),
        ConstLit::Int(n) => Ok(Val::Int(*n)),
        ConstLit::Float(f) => canon(*f),
        ConstLit::String(s) => Ok(Val::Str(s.clone())),
        ConstLit::StringList(items) => Ok(Val::List(
            items.iter().map(|i| Val::Str(i.value.clone())).collect(),
        )),
        ConstLit::List(items) => items
            .iter()
            .map(|i| const_val(&i.value))
            .collect::<Result<Vec<_>, _>>()
            .map(Val::List),
        ConstLit::Map(entries) => {
            let mut out = BTreeMap::new();
            for (k, v) in entries {
                out.insert(to_key(const_val(&k.value)?)?, const_val(&v.value)?);
            }
            Ok(Val::Map(out))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str) -> OracleResult {
        eval_source(src, "main", &[])
    }

    #[test]
    fn evaluates_basic_programs() {
        assert_eq!(
            run("pub fn main() -> Int { let mut x = 1\n x += 41\n x }"),
            OracleResult::Value(HostValue::Int(42))
        );
        assert_eq!(
            run("pub fn main() -> Int { 9223372036854775807 + 1 }"),
            OracleResult::Trap(TrapKind::IntegerOverflow)
        );
        assert_eq!(
            run("pub fn main() -> Int { let xs = [1, 2]\n xs[5] }"),
            OracleResult::Trap(TrapKind::IndexOutOfBounds)
        );
        assert_eq!(
            run("pub fn main() -> Float { -0.0 }"),
            OracleResult::Value(HostValue::Float(0.0))
        );
    }

    #[test]
    fn value_semantics_on_copy() {
        let src = "pub fn main() -> List<Int> {
    let mut a = [1, 2]
    let b = a
    a.push(3)
    b
}";
        assert_eq!(
            run(src),
            OracleResult::Value(HostValue::List(vec![HostValue::Int(1), HostValue::Int(2)]))
        );
    }

    #[test]
    fn contracts_trap_on_every_return_path() {
        let src = "fn pick(xs: List<Int>, early: Bool) -> Result<Int, Int>
    requires !xs.is_empty()
    ensures result != Ok(0)
{
    if early {
        return Ok(xs[0])
    }
    let v = Err(xs[0])?
    Ok(v)
}

pub fn ok() -> Result<Int, Int> {
    pick([1], true)
}

pub fn empty() -> Result<Int, Int> {
    let xs: List<Int> = []
    pick(xs, true)
}

pub fn early() -> Result<Int, Int> {
    pick([0], true)
}

pub fn via_try() -> Result<Int, Int> {
    pick([0], false)
}
";
        let call = |func: &str| eval_source(src, func, &[]);
        let ok_one = HostValue::Variant {
            type_name: String::from("Result"),
            variant_name: String::from("Ok"),
            fields: vec![HostValue::Int(1)],
        };
        assert_eq!(call("ok"), OracleResult::Value(ok_one));
        let failed = OracleResult::Trap(TrapKind::AssertionFailed);
        assert_eq!(call("empty"), failed);
        assert_eq!(call("early"), failed);
        // `?` returns `Err(0)`, which satisfies `result != Ok(0)`.
        let err_zero = HostValue::Variant {
            type_name: String::from("Result"),
            variant_name: String::from("Err"),
            fields: vec![HostValue::Int(0)],
        };
        assert_eq!(call("via_try"), OracleResult::Value(err_zero));
    }

    fn refined(src: &str, args: &[HostValue]) -> RefineReport {
        let mut diags = Vec::new();
        let module = morrow_syntax::parse(
            SourceId(0),
            src,
            &morrow_core::CompileLimits::default(),
            &mut diags,
        );
        assert!(diags.is_empty(), "parse diagnostics: {diags:?}");
        eval_refined(&module, "main", args, OracleConfig::default())
    }

    const POS: &str = "type Pos = Int where self > 0\n";

    #[test]
    fn wildcard_let_is_an_internal_violation() {
        let report = refined(
            &format!("{POS}pub fn main() -> Int {{\n    let _: Pos = -5\n    1\n}}"),
            &[],
        );
        assert_eq!(report.result, OracleResult::Value(HostValue::Int(1)));
        assert_eq!(report.violation_count, 1);
        let v = &report.violations[0];
        assert_eq!((v.site, v.detail.as_str()), (Site::Let, "let _"));
        assert_eq!(v.value, HostValue::Int(-5));
        assert_eq!(report.internal.failed, 1);
    }

    #[test]
    fn export_prologue_traps_before_requires() {
        let src = format!(
            "{POS}pub fn main(p: Pos, q: Int) -> Int\n    requires q / 0 > 0\n{{\n    p\n}}"
        );
        let bad = refined(&src, &[HostValue::Int(0), HostValue::Int(1)]);
        assert_eq!(bad.result, OracleResult::Trap(TrapKind::AssertionFailed));
        assert_eq!(bad.runtime.failed, 1);
        assert_eq!(bad.violation_count, 0);
        let good = refined(&src, &[HostValue::Int(3), HostValue::Int(1)]);
        assert_eq!(good.result, OracleResult::Trap(TrapKind::DivisionByZero));
        assert_eq!(good.obligations.get(&Site::ExportParam), Some(&1));
    }

    #[test]
    fn of_short_circuits_the_alias_chain_and_propagates_traps() {
        let src = "type A = Int where self > 0
type B = A where 10 / (self - 1) > 0
pub fn main(x: Int) -> Int {
    match B.of(x) {
        Some(v) => v,
        None => -1,
    }
}
";
        let call = |x: i64| refined(src, &[HostValue::Int(x)]).result;
        // `A` fails first, so `B`'s predicate (which would divide by zero at 1) never runs.
        assert_eq!(call(0), OracleResult::Value(HostValue::Int(-1)));
        assert_eq!(call(1), OracleResult::Trap(TrapKind::DivisionByZero));
        assert_eq!(call(5), OracleResult::Value(HostValue::Int(5)));
    }

    #[test]
    fn match_guards_fall_through() {
        let src = "pub fn main(x: Int) -> Int {
    match x {
        n if n > 10 => 1,
        n if n > 0 => 2,
        _ => 3,
    }
}
";
        let call = |x: i64| eval_source(src, "main", &[HostValue::Int(x)]);
        assert_eq!(call(11), OracleResult::Value(HostValue::Int(1)));
        assert_eq!(call(5), OracleResult::Value(HostValue::Int(2)));
        assert_eq!(call(0), OracleResult::Value(HostValue::Int(3)));
    }

    #[test]
    fn record_updates_and_mutations_recheck_declared_types() {
        let src = format!(
            "{POS}record R {{\n    a: Pos,\n    n: Int = 0,\n}}
pub fn main(x: Int) -> Int {{
    let r = R(a: 1)
    let mut u = R(..r, a: x)
    u.a += 1
    u.a
}}
"
        );
        let report = refined(&src, &[HostValue::Int(-3)]);
        assert_eq!(report.result, OracleResult::Value(HostValue::Int(-2)));
        let sites: Vec<Site> = report.violations.iter().map(|v| v.site).collect();
        assert_eq!(sites, [Site::RecordUpdate, Site::Mutation]);
        let clean = refined(&src, &[HostValue::Int(4)]);
        assert_eq!(clean.violation_count, 0);
        assert_eq!(clean.obligations.get(&Site::RecordField), Some(&1));
    }

    #[test]
    fn step_budget_stops_infinite_loops() {
        let OracleResult::Unsupported(why) = run("pub fn main() -> Int { while true { }\n 0 }")
        else {
            panic!("expected unsupported");
        };
        assert!(why.contains("step budget"));
    }
}
