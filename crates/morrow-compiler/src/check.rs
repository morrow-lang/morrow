//! Bidirectional local typechecker producing [`HirProgram`].
//!
//! Diagnostic codes emitted by resolution and checking:
//!
//! | Code | Meaning |
//! | --- | --- |
//! | `E0034` | Record field default is not a pure literal/constructor form, or an `expect pub const` type is not a `pub const` type. |
//! | `E0100` | Missing module (root or import). |
//! | `E0101` | Import cycle. |
//! | `E0102` | Private item accessed from another module. |
//! | `E0103` | Unresolved name, type, module, or variant. |
//! | `E0104` | Duplicate or reserved definition (including a duplicate `mock`). |
//! | `E0105` | Duplicate or empty `test` name. |
//! | `E0110` | Unproductive type or cyclic field default. |
//! | `E0111` | Type nests deeper than `CompileLimits::max_type_depth`. |
//! | `E0112` | Configuration or patch defaults exceed the expansion budget. |
//! | `E0200` | Type mismatch. |
//! | `E0201` | Type cannot be inferred; annotation required. |
//! | `E0202` | Wrong number of arguments. |
//! | `E0203` | Unknown field, method, or variant. |
//! | `E0204` | Operator or operation not defined for the operand types. |
//! | `E0205` | Map key type is not `Int` or `String`. |
//! | `E0206` | Record literal fields missing, duplicated, or unknown. |
//! | `E0207` | Expression is not callable or not a value. |
//! | `E0210` | Mutation of an immutable binding or temporary. |
//! | `E0220` | Invalid use of `?`. |
//! | `E0221` | `break` or `continue` outside a loop. |
//! | `E0225` | `let ... else` block does not diverge. |
//! | `E0230` | Unused non-`Unit` expression statement. |
//! | `E0240` | Non-exhaustive `match`. |
//! | `E0241` | Pattern does not match the scrutinee type. |
//! | `E0245` | Binding inside an or-pattern alternative. |
//! | `E0310` | Lambda outside a higher-order collection, `Option`, or `Result` method. |
//! | `E0311` | Higher-order method argument is not an inline lambda. |
//! | `E0312` | Lambda body mutates a local of an enclosing scope. |
//! | `E0313` | `break`, `continue`, `return`, or `?` escapes a lambda body. |
//! | `E0320` | Type cannot be encoded as or decoded from JSON. |
//! | `E0410` | Value does not (or cannot be proven to) satisfy a refined type. |
//! | `E0412` | Value violates a host policy (a refined `extern fn` parameter or an `else` refinement). |
//! | `E0420` | Call definitely violates the callee's `requires` clause. |
//! | `E0421` | Return value definitely violates the function's `ensures` clause. |
//! | `E0430` | `assume(...)` outside a `test` block. |
//! | `W0001` | Unreachable `match` arm. |
//!
//! Refinements and contracts: refined type aliases (`type P = Int where pred`) are erased to
//! their base type; their predicates, `requires` / `ensures` clauses, and `assume(...)` are
//! lowered here into ordinary HIR checks (see [`HirContracts`]), and [`crate::prove`] adds
//! the static diagnostics. Programs that use none of them lower exactly as before.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use morrow_bytecode::{
    BuiltinId, FORMAT_ALIGN_CENTER, FORMAT_ALIGN_DEFAULT, FORMAT_ALIGN_LEFT, FORMAT_ALIGN_RIGHT,
    FORMAT_RADIX_BIN, FORMAT_RADIX_DEC, FORMAT_RADIX_LOWER_HEX, FORMAT_RADIX_OCT,
    FORMAT_RADIX_UPPER_HEX, PackedFormatSpec,
};
use morrow_core::{
    Applicability, CompileLimits, Diagnostic, FieldDef, Fix, FnSig, MapKeyType, OPTION_TYPE_ID,
    RESULT_TYPE_ID, Severity, SourceId, SourceSet, Span, TextEdit, TypeDef, TypeId, TypeRef,
    VariantDef,
};
use morrow_syntax::{
    AssignOp, BinOp, Block, ConstLit, ContractClause, ContractKind, Expr, ExprKind, FormatAlign,
    FormatRadix, FormatSpec, Item, MatchArm, MockDecl, Module, Param, Pattern, PatternKind,
    RecordUpdateExpr, Stmt, StmtKind, StringPart, TypeExpr, TypeExprKind, UnaryOp, WhileLetStmt,
};

use crate::CompileOptions;
use crate::caps::verify_capabilities;
use crate::casing::Case;
use crate::hir::{
    HirBlock, HirClause, HirConstValue, HirContracts, HirExpr, HirExprKind, HirFieldDefault, HirFn,
    HirLValue, HirLValueStep, HirListHofKind, HirLocal, HirMatchArm, HirMutOp, HirOptionHofKind,
    HirPattern, HirPatternKind, HirProgram, HirPubConst, HirResultHofKind, HirStmt, HirStmtKind,
    HirTest, const_host_value, visit_expr,
};
use crate::prove::expr_text;
use crate::resolve::{
    DefaultState, Diags, FnEntry, FnSource, Globals, ImplMethodEntry, ItemKind, Lookup,
    RefinedShape, ResolvedCaps, SigRefine, build_module_graph_with, collect_globals, type_index,
    with_suggestion,
};

/// Maximum total generic specializations emitted per compilation.
const MAX_MONO_SPECIALIZATIONS: usize = 256;
/// Maximum generic instantiation chain depth (guards against exponential/infinite chains).
const MAX_MONO_DEPTH: usize = 32;
/// Maximum generated internal recursive refinement validators emitted per compilation.
const MAX_VALIDATOR_HELPERS: usize = 256;

/// Key identifying a generic function or generic `impl` method definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum GenericKey {
    Fn(u32),
    Method(u32),
}

/// One queued monomorphization specialization waiting to have its body checked.
#[derive(Debug, Clone)]
struct MonoJob {
    key: GenericKey,
    type_args: Vec<TypeRef>,
    func_idx: u32,
    display_name: String,
    sig: FnSig,
    /// Instantiation chain from the root call to this specialization.
    chain: Vec<(GenericKey, Vec<TypeRef>)>,
}

/// Deterministic monomorphization worklist shared across a single compilation pass.
#[derive(Debug)]
struct MonoState {
    base_fn_count: usize,
    seen: Vec<(GenericKey, Vec<TypeRef>, u32)>,
    jobs: Vec<MonoJob>,
    // Compiler helpers share the private function slots, but do not count against
    // the generic specialization limit.
    case_helpers: Vec<(Case, usize, Span)>,
    /// Generated internal recursive refinement validators: `(type_id, result_slot, request_span)`.
    validators: Vec<(TypeId, usize, Span)>,
    validator_cursor: usize,
    param_names: BTreeMap<u32, Vec<String>>,
    results: Vec<Option<HirFn>>,
    caps: Vec<Option<ResolvedCaps>>,
    cursor: usize,
}

impl MonoState {
    const fn new(base_fn_count: usize) -> Self {
        Self {
            base_fn_count,
            seen: Vec::new(),
            jobs: Vec::new(),
            case_helpers: Vec::new(),
            validators: Vec::new(),
            validator_cursor: 0,
            param_names: BTreeMap::new(),
            results: Vec::new(),
            caps: Vec::new(),
            cursor: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn request(
        &mut self,
        g: &Globals<'_>,
        key: GenericKey,
        base_name: &str,
        type_args: Vec<TypeRef>,
        sig: FnSig,
        caps: Option<ResolvedCaps>,
        call_span: Span,
        active_chain: &[(GenericKey, Vec<TypeRef>)],
        d: &mut Diags<'_>,
    ) -> Option<u32> {
        if let Some((_, _, existing)) = self
            .seen
            .iter()
            .find(|(k, args, _)| *k == key && *args == type_args)
        {
            return Some(*existing);
        }
        let display_name = format_spec_name(g, base_name, &type_args);
        if let Some((_, prev_args)) = active_chain
            .iter()
            .find(|(k, args)| *k == key && args != &type_args)
        {
            let prev_name = format_spec_name(g, base_name, prev_args);
            d.error_hint(
                "E0351",
                call_span,
                format!(
                    "polymorphic recursion detected in generic function `{base_name}`: `{prev_name}` instantiates `{display_name}`"
                ),
                "generic functions may recurse with identical type arguments, not growing or changing ones",
            );
            return None;
        }
        if active_chain.len() >= MAX_MONO_DEPTH {
            d.error(
                "E0351",
                call_span,
                format!(
                    "generic specialization depth exceeded limit of {MAX_MONO_DEPTH} while instantiating `{display_name}`"
                ),
            );
            return None;
        }
        if self.jobs.len() >= MAX_MONO_SPECIALIZATIONS {
            d.error(
                "E0351",
                call_span,
                format!(
                    "generic specialization count exceeded limit of {MAX_MONO_SPECIALIZATIONS} while instantiating `{display_name}`"
                ),
            );
            return None;
        }
        let slot = self.results.len();
        let Some(func_idx) = self
            .base_fn_count
            .checked_add(slot)
            .and_then(|n| u32::try_from(n).ok())
        else {
            d.error("E0104", call_span, "too many functions");
            return None;
        };
        let mut chain = active_chain.to_vec();
        chain.push((key, type_args.clone()));
        self.seen.push((key, type_args.clone(), func_idx));
        self.jobs.push(MonoJob {
            key,
            type_args,
            func_idx,
            display_name,
            sig,
            chain,
        });
        self.results.push(None);
        self.caps.push(caps);
        Some(func_idx)
    }

    fn next_job(&mut self) -> Option<(usize, MonoJob)> {
        let idx = self.cursor;
        let job = self.jobs.get(idx)?.clone();
        self.cursor = idx.saturating_add(1);
        let slot = usize::try_from(job.func_idx)
            .ok()?
            .checked_sub(self.base_fn_count)?;
        Some((slot, job))
    }

    // A generic body may itself request a helper. Check them after the worklist
    // drains, outside the user's expression recursion.
    fn check_case_helpers(&mut self, d: &mut Diags<'_>) {
        for &(case, slot, span) in &self.case_helpers {
            if let Some(result) = self.results.get_mut(slot) {
                *result = case.check();
                if result.is_none() {
                    d.error("E0900", span, "invalid internal Unicode case helper");
                }
            }
        }
    }

    fn case_helper(&mut self, case: Case, span: Span) -> Option<u32> {
        let slot = if let Some((_, slot, _)) = self.case_helpers.iter().find(|(k, ..)| *k == case) {
            *slot
        } else {
            let slot = self.results.len();
            self.case_helpers.push((case, slot, span));
            self.results.push(None);
            self.caps.push(None);
            slot
        };
        u32::try_from(self.base_fn_count.checked_add(slot)?).ok()
    }

    /// Reserve (or reuse) a bounded private internal validator function for cyclic nominal type `id`.
    fn validator_helper(&mut self, id: TypeId, span: Span, d: &mut Diags<'_>) -> Option<u32> {
        if let Some((_, slot, _)) = self.validators.iter().find(|(k, ..)| *k == id) {
            return self
                .base_fn_count
                .checked_add(*slot)
                .and_then(|n| u32::try_from(n).ok());
        }
        if self.validators.len() >= MAX_VALIDATOR_HELPERS {
            d.error(
                "E0413",
                span,
                format!(
                    "generated recursive refinement validator count exceeded limit of {MAX_VALIDATOR_HELPERS}"
                ),
            );
            return None;
        }
        let slot = self.results.len();
        let Some(func_idx) = self
            .base_fn_count
            .checked_add(slot)
            .and_then(|n| u32::try_from(n).ok())
        else {
            d.error("E0104", span, "too many functions");
            return None;
        };
        self.validators.push((id, slot, span));
        self.results.push(None);
        self.caps.push(None);
        Some(func_idx)
    }

    fn next_validator(&mut self) -> Option<(TypeId, usize, Span)> {
        let idx = self.validator_cursor;
        let item = *self.validators.get(idx)?;
        self.validator_cursor = idx.saturating_add(1);
        Some(item)
    }

    fn validator_func_indices(&self) -> BTreeSet<usize> {
        self.validators
            .iter()
            .map(|(_, slot, _)| self.base_fn_count.saturating_add(*slot))
            .collect()
    }

    fn record_param_names(&mut self, func_idx: u32, has_self: bool, params: &[Param]) {
        let mut names = Vec::with_capacity(params.len().saturating_add(usize::from(has_self)));
        if has_self {
            names.push(String::from("self"));
        }
        names.extend(params.iter().map(|p| p.name.clone()));
        self.param_names.insert(func_idx, names);
    }
}

fn format_spec_name(g: &Globals<'_>, base: &str, type_args: &[TypeRef]) -> String {
    let args: Vec<String> = type_args.iter().map(|t| g.display(t)).collect();
    format!("{base}<{}>", args.join(", "))
}

/// Resolve modules and bidirectionally typecheck `root_module` with explicit options.
///
/// Parses the root module and every module reachable through `import`, then delegates to
/// [`check_parsed_modules_with_options`]. Parse errors stop checking.
pub fn check_with_options(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    check_sources_impl(
        &crate::sources::Sources::new(sources),
        root_module,
        options,
        &mut MetadataMode::None,
        diags,
    )
}

/// Like [`check_with_options`], also filling every function's [`HirFn::locals`] with its
/// named local bindings and their lexical scopes (for debug sidecars).
pub fn check_with_debug_locals(
    sources: &SourceSet,
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    check_sources_impl(
        &crate::sources::Sources::new(sources),
        root_module,
        options,
        &mut MetadataMode::Debug,
        diags,
    )
}

pub(crate) enum MetadataMode {
    None,
    Debug,
    #[cfg(feature = "config")]
    Config(Box<crate::config::Metadata>),
}

pub(crate) fn check_sources_impl(
    sources: &crate::sources::Sources<'_>,
    root_module: &str,
    options: &CompileOptions,
    metadata: &mut MetadataMode,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let limits = &options.limits;
    let Some(root) = sources.get_by_name(root_module) else {
        let mut d = Diags::new(diags, limits.max_diagnostics);
        d.error(
            "E0100",
            Span::new(SourceId(0), 0, 0),
            format!("root module `{root_module}` not found"),
        );
        return None;
    };

    let mut parsed: Vec<(SourceId, &str, Module)> = Vec::new();
    let mut queue = alloc::vec![root];
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    seen.insert(root.name);
    let mut parse_diags: Vec<Diagnostic> = Vec::new();
    let mut cursor = 0usize;
    while let Some(file) = queue.get(cursor).copied() {
        cursor = cursor.saturating_add(1);
        let module = morrow_syntax::parse(file.id, file.text, limits, &mut parse_diags);
        for item in &module.items {
            if let Item::Import(decl) = item
                && let Some(dep) = sources.get_by_name(&decl.module_name())
                && seen.insert(dep.name)
            {
                queue.push(dep);
            }
        }
        parsed.push((file.id, file.name, module));
    }
    let parse_failed = parse_diags.iter().any(|d| d.severity == Severity::Error);
    for diag in parse_diags {
        if diags.len() < limits.max_diagnostics {
            diags.push(diag);
        }
    }
    if parse_failed {
        return None;
    }
    let refs: Vec<(SourceId, &str, &Module)> =
        parsed.iter().map(|(id, name, m)| (*id, *name, m)).collect();
    // Suggest any module of the source set for an unknown import, not only reachable ones.
    let candidates: Vec<&str> = sources.files.iter().map(|f| f.name).collect();
    check_modules(
        &refs,
        root_module,
        options,
        &candidates,
        Some(sources),
        metadata,
        diags,
    )
}

/// Resolve modules and bidirectionally typecheck `root_module` into `HirProgram`
/// (production mode: `test` blocks are ignored).
pub fn check(
    sources: &SourceSet,
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let options = CompileOptions {
        limits: *limits,
        include_tests: false,
    };
    check_with_options(sources, root_module, &options, diags)
}

/// Resolve and typecheck already-parsed modules starting at `root_module`
/// (production mode: `test` blocks are ignored).
pub fn check_parsed_modules(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    limits: &CompileLimits,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let options = CompileOptions {
        limits: *limits,
        include_tests: false,
    };
    check_parsed_modules_with_options(modules, root_module, &options, diags)
}

/// Resolve and typecheck already-parsed modules with explicit options.
///
/// With `options.include_tests`, every `test` block of the root module is checked into a
/// private test function (plus one private function per `mock`) appended after the regular
/// functions, and described in [`HirProgram::tests`]. Without it, `test` blocks are skipped
/// entirely, so production programs carry no test code.
pub fn check_parsed_modules_with_options(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    options: &CompileOptions,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let candidates: Vec<&str> = modules.iter().map(|(_, name, _)| *name).collect();
    check_modules(
        modules,
        root_module,
        options,
        &candidates,
        None,
        &mut MetadataMode::None,
        diags,
    )
}

fn check_modules(
    modules: &[(SourceId, &str, &Module)],
    root_module: &str,
    options: &CompileOptions,
    candidates: &[&str],
    sources: Option<&crate::sources::Sources<'_>>,
    metadata: &mut MetadataMode,
    diags: &mut Vec<Diagnostic>,
) -> Option<HirProgram> {
    let limits = &options.limits;
    let mut d = Diags::new(diags, limits.max_diagnostics);
    d.sources = sources;
    let graph = build_module_graph_with(modules, root_module, candidates, false, &mut d)?;
    let globals = collect_globals(graph, limits, &mut d);
    #[cfg(feature = "config")]
    if matches!(metadata, MetadataMode::Config(_)) {
        globals.field_defaults.expansion.set(Some(16 << 20));
    }
    let _ = lower_field_defaults(&globals, &mut d, false);
    let collect_locals = matches!(metadata, MetadataMode::Debug);
    let field_defaults = if matches!(metadata, MetadataMode::None) {
        Vec::new()
    } else {
        field_default_table(&globals, metadata)
    };
    let mono = RefCell::new(MonoState::new(globals.fns.len()));
    let table = check_contract_table(&globals, &mut d, Some(&mono));
    let mut all_funcs: Vec<Option<HirFn>> = Vec::with_capacity(globals.fns.len());
    for entry in &globals.fns {
        if !entry.sig_ok {
            all_funcs.push(None);
            continue;
        }
        let mut fcx = Fcx::new(&globals, &mut d, entry.module, entry.sig.ret.clone());
        fcx.mono = Some(&mono);
        fcx.table = Some(&table);
        if collect_locals {
            fcx.locals = Some(LocalTracker::default());
        }
        all_funcs.push(fcx.check_fn(entry));
    }
    let mut pending_tests = Vec::new();
    if options.include_tests {
        check_tests(
            &globals,
            &mut d,
            Some(&mono),
            Some(&table),
            &mut pending_tests,
        );
    }
    drain_mono(&globals, &mut d, &mono, Some(&table), collect_locals, None);
    let mono_state = mono.into_inner();
    let skip_funcs = mono_state.validator_func_indices();
    all_funcs.extend(mono_state.results);
    let all_caps: Vec<Option<&ResolvedCaps>> = globals
        .fns
        .iter()
        .map(|f| f.caps.as_ref())
        .chain(mono_state.caps.iter().map(Option::as_ref))
        .collect();
    verify_capabilities(&globals, &all_funcs, &all_caps, &mut d);
    verify_pure_contracts(&globals, &all_funcs, &table, &mut d);
    if !d.has_errors() {
        let tests: Vec<&HirFn> = pending_tests.iter().map(|t| &t.test_fn).collect();
        let prover_meta = crate::prove::ProverMeta {
            skip_funcs,
            param_names: mono_state.param_names,
        };
        crate::prove::prove_program(&globals, &table, &all_funcs, &tests, &prover_meta, &mut d);
    }
    if d.has_errors() {
        return None;
    }
    let mut funcs: Vec<HirFn> = all_funcs.into_iter().flatten().collect();
    let mut tests = Vec::with_capacity(pending_tests.len());
    for pending in pending_tests {
        let Ok(func_idx) = u32::try_from(funcs.len()) else {
            d.error("E0104", pending.test_fn.span, "too many functions");
            return None;
        };
        funcs.push(pending.test_fn);
        let mut mocks = Vec::with_capacity(pending.mocks.len());
        for (ext_idx, mock_fn) in pending.mocks {
            let Ok(mock_idx) = u32::try_from(funcs.len()) else {
                d.error("E0104", mock_fn.span, "too many functions");
                return None;
            };
            funcs.push(mock_fn);
            mocks.push((ext_idx, mock_idx));
        }
        tests.push(HirTest {
            name: pending.name,
            func_idx,
            mocks,
        });
    }
    #[cfg(feature = "config")]
    if let MetadataMode::Config(out) = metadata {
        crate::config::collect(&globals, &table, out);
    }
    Some(HirProgram {
        pub_consts: root_pub_consts(&globals),
        types: globals.table,
        externs: globals.externs,
        funcs,
        tests,
        field_defaults,
    })
}

/// Every declared record field default with its declaration span and constant value
/// (for debug sidecars or strict configuration), sorted by `(type_id, field_idx)`.
#[cfg_attr(not(feature = "config"), allow(clippy::needless_pass_by_ref_mut))]
fn field_default_table(g: &Globals<'_>, mode: &mut MetadataMode) -> Vec<HirFieldDefault> {
    let mut out = Vec::new();
    for (ty, fields) in g.field_defaults.decls.iter().enumerate() {
        let Some(type_id) = u16::try_from(ty)
            .ok()
            .and_then(|i| morrow_core::USER_TYPE_START.checked_add(i))
            .map(TypeId)
        else {
            continue;
        };
        for (field, decl) in fields.iter().enumerate() {
            let Some((_, expr)) = decl else {
                continue;
            };
            let Ok(field_idx) = u32::try_from(field) else {
                continue;
            };
            let value = match g.field_defaults.state(ty, field) {
                Some(DefaultState::Done(Some(hir))) => match mode {
                    #[cfg(feature = "config")]
                    MetadataMode::Config(meta) => {
                        if matches!(hir.kind, HirExprKind::RecordInit { .. }) {
                            meta.origins
                                .insert((type_id, field), crate::config::Origin::new(&hir));
                        }
                        crate::hir::config_default(&hir, &g.table)
                    }
                    _ => const_host_value(&hir, &g.table),
                },
                _ => None,
            };
            out.push(HirFieldDefault {
                type_id,
                field_idx,
                span: expr.span,
                value,
            });
        }
    }
    out
}

/// Drain all queued monomorphization specializations and generated recursive validators deterministically.
fn drain_mono(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: &RefCell<MonoState>,
    table: Option<&ContractTable>,
    collect_locals: bool,
    mut record_out: Option<&mut Vec<BodyFacts>>,
) {
    loop {
        let next = mono.borrow_mut().next_job();
        let Some((slot, job)) = next else {
            let next_val = mono.borrow_mut().next_validator();
            let Some((type_id, val_slot, val_span)) = next_val else {
                break;
            };
            let hir = build_validator_fn(g, d, mono, table, type_id, val_span);
            if hir.is_none() && !d.has_errors() {
                d.error(
                    "E0413",
                    val_span,
                    "cannot generate recursive refinement validator for this type",
                );
            }
            if let Some(res_slot) = mono.borrow_mut().results.get_mut(val_slot) {
                *res_slot = hir;
            }
            continue;
        };
        check_mono_job(
            g,
            d,
            mono,
            table,
            collect_locals,
            record_out.as_deref_mut(),
            slot,
            job,
        );
    }
    mono.borrow_mut().check_case_helpers(d);
}

#[allow(clippy::too_many_arguments)]
fn check_mono_job(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: &RefCell<MonoState>,
    table: Option<&ContractTable>,
    collect_locals: bool,
    record_out: Option<&mut Vec<BodyFacts>>,
    slot: usize,
    job: MonoJob,
) {
    let (
        module,
        type_param_names,
        self_param,
        self_ty,
        params,
        ret_ty_span,
        body,
        span,
        clauses,
        refine,
    ) = match job.key {
        GenericKey::Fn(idx) => {
            let Some(entry) = usize::try_from(idx).ok().and_then(|i| g.generic_fns.get(i)) else {
                return;
            };
            (
                entry.module,
                &entry.type_params,
                None,
                None,
                entry.decl.params.as_slice(),
                entry.decl.ret_ty.as_ref().map(|t| t.span),
                &entry.decl.body,
                entry.decl.span,
                entry.decl.contracts.as_slice(),
                &entry.refine,
            )
        }
        GenericKey::Method(idx) => {
            let Some(entry) = usize::try_from(idx)
                .ok()
                .and_then(|i| g.generic_methods.get(i))
            else {
                return;
            };
            (
                entry.module,
                &entry.type_params,
                entry.decl.self_param,
                entry.self_ty.as_ref(),
                entry.decl.params.as_slice(),
                entry.decl.ret_ty.as_ref().map(|t| t.span),
                &entry.decl.body,
                entry.decl.span,
                entry.decl.contracts.as_slice(),
                &entry.refine,
            )
        }
    };
    if !refine.is_empty() || !clauses.is_empty() {
        mono.borrow_mut()
            .record_param_names(job.func_idx, self_param.is_some(), params);
    }
    let env: BTreeMap<String, TypeRef> = type_param_names
        .iter()
        .cloned()
        .zip(job.type_args.iter().cloned())
        .collect();
    let mut fcx = Fcx::new(g, d, module, job.sig.ret.clone());
    fcx.mono = Some(mono);
    fcx.table = table;
    fcx.mono_chain = job.chain;
    fcx.type_params = Some(env);
    if collect_locals {
        fcx.locals = Some(LocalTracker::default());
    }
    if record_out.is_some() {
        fcx.rec = Some(Recorder::default());
    }
    let hir = fcx.check_fn_body(
        &job.display_name,
        false,
        &job.sig,
        self_param,
        self_ty,
        params,
        ret_ty_span,
        body,
        span,
        &ContractSrc {
            clauses,
            refine: (!refine.is_empty()).then_some(refine),
            export_name: None,
        },
    );
    let rec = fcx.rec.take().unwrap_or_default();
    if let Some(out) = record_out {
        out.push(BodyFacts {
            module,
            fn_index: usize::try_from(job.func_idx).ok(),
            func: hir.clone(),
            rec,
        });
    }
    if let Some(res_slot) = mono.borrow_mut().results.get_mut(slot) {
        *res_slot = hir;
    }
}

/// Build one private internal validator function `<validate.Type>(val: Type) -> Bool` for a
/// cyclic nominal record or enum carrying refined fields or nested refined elements.
fn build_validator_fn(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: &RefCell<MonoState>,
    table: Option<&ContractTable>,
    type_id: TypeId,
    span: Span,
) -> Option<HirFn> {
    let (name, ty) = match g.table.get(type_id)? {
        TypeDef::Record { name, .. } => (name.clone(), TypeRef::Record(type_id)),
        TypeDef::Enum { name, .. } => (name.clone(), TypeRef::Enum(type_id)),
    };
    let mut fcx = Fcx::new(g, d, g.graph.root, TypeRef::Bool);
    fcx.mono = Some(mono);
    fcx.table = table;
    let param_slot = fcx.fresh_slot();
    let value = HirExpr {
        kind: HirExprKind::Local(param_slot),
        ty: ty.clone(),
        span,
    };
    let cond = match g.table.get(type_id)? {
        TypeDef::Record { .. } => fcx.record_fields_check(value, type_id, 1)?,
        TypeDef::Enum { variants, .. } => {
            let cases: Vec<(u8, Vec<TypeRef>)> = variants
                .iter()
                .enumerate()
                .filter_map(|(i, v)| u8::try_from(i).ok().map(|i| (i, v.payload.clone())))
                .collect();
            fcx.variant_fields_check(value, type_id, &cases, 1)?
        }
    };
    Some(HirFn {
        name: format!("<validate.{name}>"),
        is_export: false,
        sig: FnSig {
            params: alloc::vec![ty],
            ret: TypeRef::Bool,
        },
        local_count: fcx.next_slot,
        body: HirBlock {
            stmts: Vec::new(),
            tail: Some(bx(cond)),
            ty: TypeRef::Bool,
            span,
        },
        span,
        locals: Vec::new(),
        contracts: None,
    })
}

/// Facts recorded while checking one function or test body for editor analysis.
#[derive(Debug)]
#[cfg_attr(not(feature = "analysis"), allow(dead_code))]
pub(crate) struct BodyFacts {
    /// Module (graph index) the body belongs to.
    pub module: usize,
    /// Index into [`Globals::fns`] for functions; `None` for test bodies.
    pub fn_index: Option<usize>,
    /// Checked body, when it typechecked.
    pub func: Option<HirFn>,
    pub rec: Recorder,
}

/// Check every function body (and, with `include_tests`, every root-module test body) while
/// recording types, references, and local bindings. Errors are reported but never stop the
/// walk, so partially broken modules still yield facts for the bodies that checked.
#[cfg_attr(not(feature = "analysis"), allow(dead_code))]
pub(crate) fn analyze_bodies(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    include_tests: bool,
) -> Vec<BodyFacts> {
    let mono = RefCell::new(MonoState::new(g.fns.len()));
    let table = check_contract_table(g, d, Some(&mono));
    let mut out = Vec::new();
    let mut all_funcs: Vec<Option<HirFn>> = Vec::with_capacity(g.fns.len());
    for (idx, entry) in g.fns.iter().enumerate() {
        if !entry.sig_ok {
            all_funcs.push(None);
            continue;
        }
        let mut fcx = Fcx::new(g, d, entry.module, entry.sig.ret.clone());
        fcx.mono = Some(&mono);
        fcx.table = Some(&table);
        fcx.rec = Some(Recorder::default());
        let func = fcx.check_fn(entry);
        let rec = fcx.rec.take().unwrap_or_default();
        all_funcs.push(func.clone());
        out.push(BodyFacts {
            module: entry.module,
            fn_index: Some(idx),
            func,
            rec,
        });
    }
    if include_tests {
        let root = g.graph.root;
        if let Some(entry) = g.graph.modules.get(root) {
            for item in &entry.ast.items {
                let Item::Test(test) = item else {
                    continue;
                };
                let params = test_param_types(g, d, root, &test.params);
                let mut fcx = Fcx::new(g, d, root, TypeRef::Unit);
                fcx.mono = Some(&mono);
                fcx.table = Some(&table);
                fcx.in_test = true;
                fcx.rec = Some(Recorder::default());
                fcx.scopes.push(BTreeMap::new());
                if let Some(params) = &params {
                    fcx.bind_params(&test.params, params);
                }
                let _ = fcx.block_against(&test.body, &TypeRef::Unit);
                fcx.scopes.pop();
                let rec = fcx.rec.take().unwrap_or_default();
                out.push(BodyFacts {
                    module: root,
                    fn_index: None,
                    func: None,
                    rec,
                });
            }
        }
    }
    drain_mono(g, d, &mono, Some(&table), false, Some(&mut out));
    let mono_state = mono.into_inner();
    let skip_funcs = mono_state.validator_func_indices();
    all_funcs.extend(mono_state.results);
    let all_caps: Vec<Option<&ResolvedCaps>> = g
        .fns
        .iter()
        .map(|f| f.caps.as_ref())
        .chain(mono_state.caps.iter().map(Option::as_ref))
        .collect();
    verify_capabilities(g, &all_funcs, &all_caps, d);
    verify_pure_contracts(g, &all_funcs, &table, d);
    if !d.has_errors() {
        let prover_meta = crate::prove::ProverMeta {
            skip_funcs,
            param_names: mono_state.param_names,
        };
        crate::prove::prove_program(g, &table, &all_funcs, &[], &prover_meta, d);
    }
    out
}

// The syntax pass marks the generated apply method with an empty receiver
// span. Only a declared patch can supply the empty edit for a nested field.
// Check after name resolution so this includes module-qualified fields.
fn check_patch_fields(g: &Globals<'_>, d: &mut Diags<'_>) {
    let patches: BTreeSet<_> = g.fns.iter().filter_map(|f| f.source.patch_id()).collect();
    if patches.is_empty() {
        return;
    }
    // A short tree of nested defaults can expand a shared subtree many times.
    g.field_defaults.patch_program.set(true);
    g.field_defaults.expansion.set(Some(16 << 20));
    for id in &patches {
        let Some(TypeDef::Record { fields, .. }) = g.table.get(*id) else {
            continue;
        };
        for (i, field) in fields.iter().enumerate() {
            if let TypeRef::Record(child) = field.ty
                && !patches.contains(&child)
                && let Some((_, expr)) = type_index(*id).and_then(|n| g.field_defaults.decl(n, i))
            {
                d.error(
                    "E0030",
                    expr.span,
                    "a nested edit must name a declared patch",
                );
            }
        }
    }
}

/// Validate and lower every declared record field default once, reporting its diagnostics
/// at the declaration (see [`crate::resolve::FieldDefaults`]).
///
/// With `record`, references and expression types inside each default are recorded for
/// editor analysis and returned as one [`BodyFacts`] per default.
pub(crate) fn lower_field_defaults(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    record: bool,
) -> Vec<BodyFacts> {
    check_patch_fields(g, d);
    let mut out = Vec::new();
    for (ty, fields) in g.field_defaults.decls.iter().enumerate() {
        let Some(id) = u16::try_from(ty)
            .ok()
            .and_then(|i| morrow_core::USER_TYPE_START.checked_add(i))
            .map(TypeId)
        else {
            continue;
        };
        for (field, decl) in fields.iter().enumerate() {
            let Some((module, _)) = decl else {
                continue;
            };
            let unresolved = matches!(
                g.field_defaults.state(ty, field),
                Some(DefaultState::Unresolved)
            );
            if unresolved {
                let mut fcx = Fcx::new(g, d, *module, TypeRef::Unit);
                let rec = fcx.lower_default(id, field, record);
                if let Some(rec) = rec {
                    out.push(BodyFacts {
                        module: *module,
                        fn_index: None,
                        func: None,
                        rec,
                    });
                }
            } else if record {
                // Already lowered through a nested record default: re-check only to record
                // editor facts, discarding the (already reported) diagnostics.
                let mut scratch = Vec::new();
                let mut quiet = Diags::new(&mut scratch, 0);
                let mut fcx = Fcx::new(g, &mut quiet, *module, TypeRef::Unit);
                if let Some(rec) = fcx.recheck_default(id, field) {
                    out.push(BodyFacts {
                        module: *module,
                        fn_index: None,
                        func: None,
                        rec,
                    });
                }
            }
        }
    }
    out
}

/// Why `expr` is not an allowed record field default, if it is not.
///
/// Field defaults are restricted to pure, side-effect-free literal and constructor forms so
/// they can be evaluated at every construction site without observable effects.
#[allow(clippy::too_many_lines)]
fn default_form_error(g: &Globals<'_>, module: usize, expr: &Expr) -> Option<(Span, String)> {
    let item_kind = |qualifier: Option<&str>, name: &str| -> Option<ItemKind> {
        match qualifier {
            Some(q) => {
                let target = g.imported_module(module, q)?;
                g.items.get(target)?.get(name).map(|e| e.kind)
            }
            None => g
                .items
                .get(module)
                .and_then(|ns| ns.get(name))
                .map(|e| e.kind)
                .or_else(|| {
                    g.selective_items
                        .get(module)
                        .and_then(|sel| sel.get(name))
                        .map(|s| s.entry.kind)
                }),
        }
    };
    let all = |exprs: &mut dyn Iterator<Item = &Expr>| {
        for e in exprs {
            if let Some(err) = default_form_error(g, module, e) {
                return Some(err);
            }
        }
        None
    };
    let not_allowed = |what: &str| {
        Some((
            expr.span,
            format!("{what} is not allowed in a record field default"),
        ))
    };
    match &expr.kind {
        ExprKind::Unit
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::VariantPath { .. } => None,
        ExprKind::Unary {
            op: UnaryOp::Neg,
            expr: inner,
        } if matches!(inner.kind, ExprKind::Int(_) | ExprKind::Float(_)) => None,
        ExprKind::List(items) => all(&mut items.iter()),
        ExprKind::Map(entries) => all(&mut entries.iter().flat_map(|(k, v)| [k, v])),
        ExprKind::RecordInit { fields, .. } => all(&mut fields.iter().map(|(_, v, _)| v)),
        ExprKind::Ident(name) => match (name.as_str(), item_kind(None, name)) {
            ("None", _) | (_, Some(ItemKind::Const(_))) => None,
            (_, Some(_)) => Some((
                expr.span,
                format!(
                    "`{name}` is not a constant, so it cannot be used as a record field default"
                ),
            )),
            (_, None) => Some((
                expr.span,
                format!(
                    "`{name}` is not a constant in scope, so it cannot be used as a record field default"
                ),
            )),
        },
        ExprKind::Field { target, field, .. } => match &target.kind {
            ExprKind::Ident(m) if g.imported_module(module, m).is_some() => {
                match item_kind(Some(m), field) {
                    Some(ItemKind::Const(_)) | None => None,
                    Some(_) => Some((
                        expr.span,
                        format!(
                            "`{m}.{field}` is not a constant, so it cannot be used as a record field default"
                        ),
                    )),
                }
            }
            _ => not_allowed("a field access"),
        },
        ExprKind::Call { callee, args } => {
            let ctor = match &callee.kind {
                ExprKind::Ident(name) if matches!(name.as_str(), "Some" | "Ok" | "Err") => true,
                ExprKind::VariantPath { .. } => true,
                ExprKind::Ident(name) => record_ctor(g, item_kind(None, name)) && args.is_empty(),
                ExprKind::Field { target, field, .. } => matches!(
                    &target.kind,
                    ExprKind::Ident(m) if g.imported_module(module, m).is_some()
                        && record_ctor(g, item_kind(Some(m), field))
                        && args.is_empty()
                ),
                _ => false,
            };
            if ctor {
                all(&mut args.iter())
            } else {
                not_allowed("a function call")
            }
        }
        ExprKind::Unary { .. } | ExprKind::Binary { .. } | ExprKind::Pipe { .. } => {
            not_allowed("an operator expression")
        }
        ExprKind::FString(_) => not_allowed("an interpolated string"),
        ExprKind::Lambda { .. } => not_allowed("a lambda"),
        ExprKind::MethodCall { .. } => not_allowed("a method call"),
        ExprKind::Index { .. } => not_allowed("indexing"),
        ExprKind::Try(_) => not_allowed("`?`"),
        ExprKind::RecordUpdate(_) => not_allowed("a record update"),
        ExprKind::If { .. } | ExprKind::IfLet { .. } | ExprKind::Match { .. } => {
            not_allowed("a conditional expression")
        }
        ExprKind::Block(_) => not_allowed("a block"),
    }
}

/// Whether an item names a record (directly or through a type alias).
fn record_ctor(g: &Globals<'_>, kind: Option<ItemKind>) -> bool {
    match kind {
        Some(ItemKind::Record(_)) => true,
        Some(ItemKind::TypeAlias(idx)) => matches!(g.alias_type(idx), Some(TypeRef::Record(_))),
        _ => false,
    }
}

/// Give a lowered field default (and everything nested in it) the span of the construction
/// site that omitted the field.
fn restamp(expr: &mut HirExpr, span: Span) {
    expr.span = span;
    match &mut expr.kind {
        HirExprKind::List(items)
        | HirExprKind::RecordInit { fields: items, .. }
        | HirExprKind::VariantInit { args: items, .. } => {
            for item in items {
                restamp(item, span);
            }
        }
        HirExprKind::Map(entries) => {
            for (k, v) in entries {
                restamp(k, span);
                restamp(v, span);
            }
        }
        HirExprKind::Unary { expr: inner, .. } => restamp(inner, span),
        _ => {}
    }
}

/// Checked test body plus its mock functions, awaiting final `func_idx` assignment after
/// monomorphization finishes.
struct PendingTest {
    name: String,
    test_fn: HirFn,
    mocks: Vec<(u32, HirFn)>,
}

/// Check every `test` block of the root module into [`PendingTest`] entries.
fn check_tests(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: Option<&RefCell<MonoState>>,
    table: Option<&ContractTable>,
    out: &mut Vec<PendingTest>,
) {
    let root = g.graph.root;
    let Some(entry) = g.graph.modules.get(root) else {
        return;
    };
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for item in &entry.ast.items {
        let Item::Test(test) = item else {
            continue;
        };
        if test.name.is_empty() {
            d.error("E0105", test.span, "test names must not be empty");
        } else if !names.insert(test.name.as_str()) {
            d.error(
                "E0105",
                test.span,
                format!("test `{}` is defined more than once", test.name),
            );
        }
        let Some(params) = test_param_types(g, d, root, &test.params) else {
            continue;
        };
        let mut fcx = Fcx::new(g, d, root, TypeRef::Unit);
        fcx.mono = mono;
        fcx.table = table;
        fcx.in_test = true;
        fcx.scopes.push(BTreeMap::new());
        let first_slot = fcx.next_slot;
        fcx.bind_params(&test.params, &params);
        // Generated inputs are not built by Morrow code: discard (like a failed `assume`)
        // any whose refined record fields do not hold.
        let mut input_guards = Vec::new();
        for (i, (param, ty)) in test.params.iter().zip(&params).enumerate() {
            let Some(slot) = u32::try_from(i).ok().map(|i| first_slot.saturating_add(i)) else {
                continue;
            };
            if let Some(clause) = fcx.refined_fields_clause(slot, ty, param.span) {
                input_guards.push(discard_unless(clause.cond, param.span));
            }
        }
        let body_has_guards = !input_guards.is_empty();
        let body = fcx
            .block_against(&test.body, &TypeRef::Unit)
            .map(|(mut block, div)| {
                if !input_guards.is_empty() {
                    input_guards.append(&mut block.stmts);
                    block.stmts = input_guards;
                }
                (block, div)
            });
        fcx.scopes.pop();
        let local_count = fcx.next_slot;
        let saw_assume = fcx.saw_assume || body_has_guards;
        let contracts = fcx.take_body_facts(HirContracts::default());
        let Some((body, _)) = body else {
            continue;
        };
        // A test that calls `assume(...)` returns `Bool`: `false` when an assumption did not
        // hold (the run is discarded), `true` when the body completed.
        let (body, ret) = if saw_assume {
            (assume_test_body(body), TypeRef::Bool)
        } else {
            (body, TypeRef::Unit)
        };
        let test_fn = HirFn {
            name: format!("test {}", test.name),
            is_export: false,
            sig: FnSig { params, ret },
            local_count,
            body,
            span: test.span,
            locals: Vec::new(),
            contracts,
        };
        let mut mocks: Vec<(u32, HirFn)> = Vec::with_capacity(test.mocks.len());
        for mock in &test.mocks {
            let Some((ext_idx, func)) = check_mock(g, d, mono, mock, &test.name) else {
                continue;
            };
            if mocks.iter().any(|(e, _)| *e == ext_idx) {
                d.error(
                    "E0104",
                    mock.span,
                    format!(
                        "extern `{}` is mocked more than once in test `{}`",
                        mock.name, test.name
                    ),
                );
                continue;
            }
            mocks.push((ext_idx, func));
        }
        out.push(PendingTest {
            name: test.name.clone(),
            test_fn,
            mocks,
        });
    }
}

/// Resolve the parameter types of a property test (`test "name"(x: Int) { ... }`).
///
/// Every Morrow value type can be generated, so any resolvable annotation is accepted.
fn test_param_types(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    module: usize,
    params: &[Param],
) -> Option<Vec<TypeRef>> {
    let mut out = Vec::with_capacity(params.len());
    let mut ok = true;
    for param in params {
        // Generated inputs are drawn from the base type; state the condition with `assume`.
        if g.reject_refined(
            module,
            &param.ty,
            None,
            "used as a property test parameter type",
            d,
        ) {
            ok = false;
        }
        match g.resolve_annotation(module, &param.ty, d) {
            Some(ty) => out.push(ty),
            None => ok = false,
        }
    }
    ok.then_some(out)
}

/// Check `mock [module.]ext = |params| body` against the extern's signature.
fn check_mock(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: Option<&RefCell<MonoState>>,
    mock: &MockDecl,
    test_name: &str,
) -> Option<(u32, HirFn)> {
    let root = g.graph.root;
    let label = mock
        .module
        .as_ref()
        .map_or_else(|| mock.name.clone(), |m| format!("{m}.{}", mock.name));
    let entry = match g.lookup(root, mock.module.as_deref(), &mock.name, mock.span, d) {
        Lookup::Found(entry) => entry,
        Lookup::Reported => return None,
        Lookup::Missing => {
            d.error(
                "E0103",
                mock.span,
                format!("unknown extern function `{label}`"),
            );
            return None;
        }
    };
    let ItemKind::Extern(ext_idx) = entry.kind else {
        d.error(
            "E0207",
            mock.span,
            format!("`{label}` is not an extern function and cannot be mocked"),
        );
        return None;
    };
    let i = usize::try_from(ext_idx).ok()?;
    let ext = g.externs.get(i)?;
    if !g.extern_ok.get(i).copied().unwrap_or(false) {
        return None;
    }
    // A mock may take one extra trailing `Int`: the 0-based ordinal of this call among the
    // test's calls to the extern.
    let arity = ext.sig.params.len();
    let with_ordinal = mock.params.len() == arity.saturating_add(1);
    if mock.params.len() != arity && !with_ordinal {
        d.error(
            "E0202",
            mock.span,
            format!(
                "mock of `{label}` takes {} parameter(s) but the extern has {arity}",
                mock.params.len(),
            ),
        );
        return None;
    }
    let mut params = ext.sig.params.clone();
    if with_ordinal {
        params.push(TypeRef::Int);
    }
    let ret = ext.sig.ret.clone();
    let mut fcx = Fcx::new(g, d, root, ret.clone());
    fcx.mono = mono;
    fcx.scopes.push(BTreeMap::new());
    let (_, ok) = fcx.bind_lambda_params(&mock.params, &params);
    let body = fcx.expr_against(&mock.body, &ret);
    fcx.pop_scope();
    let local_count = fcx.next_slot;
    let body = body?;
    if !ok {
        return None;
    }
    let span = mock.body.span;
    Some((
        ext_idx,
        HirFn {
            name: format!("mock {} in test {test_name}", ext.qualified_name),
            is_export: false,
            sig: FnSig {
                params,
                ret: ext.sig.ret.clone(),
            },
            local_count,
            body: HirBlock {
                stmts: Vec::new(),
                tail: Some(bx(body.e)),
                ty: ret,
                span,
            },
            span: mock.span,
            locals: Vec::new(),
            contracts: None,
        },
    ))
}

/// Where a local binding was introduced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BindSite {
    /// Function, lambda, or mock parameter (span of the parameter).
    Param(Span),
    /// Plain `let` statement (span of the whole statement, starting at `let`).
    Let(Span),
    /// Pattern, loop variable, or other binding (span of the binding site).
    Other(Span),
}

impl BindSite {
    #[cfg_attr(not(feature = "analysis"), allow(dead_code))]
    pub(crate) const fn span(self) -> Span {
        match self {
            Self::Param(s) | Self::Let(s) | Self::Other(s) => s,
        }
    }
}

/// A local binding visible in the current scope chain.
#[derive(Debug, Clone)]
struct Local {
    slot: u32,
    /// `None` when the binding's initializer failed to typecheck (suppresses cascades).
    ty: Option<TypeRef>,
    mutable: bool,
    site: BindSite,
}

/// What a recorded reference points at.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RefTarget {
    /// A local binding introduced at `site`.
    Local { name: String, site: BindSite },
    /// A top-level item of module `module`.
    Item {
        module: usize,
        name: String,
        kind: ItemKind,
    },
    /// Field `field` of record `type_id`.
    Field { type_id: TypeId, field: u32 },
    /// Variant `variant` of enum `type_id`.
    Variant { type_id: TypeId, variant: u8 },
}

/// One local binding recorded for editor analysis.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RecLocal {
    pub name: String,
    pub site: BindSite,
    pub ty: Option<TypeRef>,
}

/// Facts recorded while checking function bodies, consumed by [`crate::analysis`].
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Recorder {
    pub expr_types: Vec<(Span, TypeRef)>,
    pub refs: Vec<(Span, RefTarget)>,
    pub locals: Vec<RecLocal>,
}

/// A checked expression plus whether it unconditionally diverges.
#[derive(Debug, Clone)]
struct Ck {
    e: HirExpr,
    div: bool,
}

impl Ck {
    const fn new(kind: HirExprKind, ty: TypeRef, span: Span, div: bool) -> Self {
        Self {
            e: HirExpr { kind, ty, span },
            div,
        }
    }
}

/// One step of an assignable place path.
#[derive(Debug, Clone, Copy)]
enum PathStep<'e> {
    Field(&'e str, Span),
    Index(&'e Expr, Span),
}

/// How a dot method is lowered.
#[derive(Debug, Clone, Copy)]
enum MethodKind {
    Case(Case),
    Builtin(BuiltinId),
    ListLen,
    MapLen,
}

const MUT_METHODS: [&str; 5] = ["push", "pop", "set", "insert", "remove"];

fn bx<T>(value: T) -> Box<T> {
    Box::new(value)
}

const fn key_type(key: MapKeyType) -> TypeRef {
    match key {
        MapKeyType::Int => TypeRef::Int,
        MapKeyType::String => TypeRef::String,
    }
}

const fn is_trivial(expr: &HirExpr) -> bool {
    matches!(
        expr.kind,
        HirExprKind::Unit
            | HirExprKind::Bool(_)
            | HirExprKind::Int(_)
            | HirExprKind::Float(_)
            | HirExprKind::String(_)
            | HirExprKind::Local(_)
    )
}

/// Insert every local slot `expr` may assign or mutate in place into `out`, in one pass.
///
/// [`visit_expr`] reaches every nested expression, including those inside loop bodies, but
/// not statements; [`written_in_stmts`] adds the assignment roots of each block's statements
/// and walks loop bodies statement by statement only, so no node is visited twice.
fn written_locals(expr: &HirExpr, out: &mut BTreeSet<u32>) {
    visit_expr(expr, &mut |e| match &e.kind {
        HirExprKind::MutMethod { target, .. } => {
            out.insert(target.root_slot);
        }
        HirExprKind::Block(block)
        | HirExprKind::If {
            then_block: block, ..
        } => written_in_stmts(block, out),
        _ => {}
    });
}

/// Assignment roots of `block`'s statements and, recursively, of its loop bodies.
fn written_in_stmts(block: &HirBlock, out: &mut BTreeSet<u32>) {
    for stmt in &block.stmts {
        match &stmt.kind {
            HirStmtKind::Assign { target, .. } => {
                out.insert(target.root_slot);
            }
            HirStmtKind::ForList { body, .. }
            | HirStmtKind::ForListIndexed { body, .. }
            | HirStmtKind::ForMap { body, .. }
            | HirStmtKind::ForRange { body, .. }
            | HirStmtKind::ForRangeInclusive { body, .. }
            | HirStmtKind::While { body, .. } => written_in_stmts(body, out),
            _ => {}
        }
    }
}

/// Per-function checking context.
#[allow(clippy::struct_excessive_bools)] // independent per-body checking modes
struct Fcx<'g, 'a, 'x, 'd> {
    g: &'g Globals<'a>,
    d: &'x mut Diags<'d>,
    module: usize,
    scopes: Vec<BTreeMap<String, Local>>,
    next_slot: u32,
    ret: TypeRef,
    loop_depth: u32,
    /// Index of the first scope belonging to the innermost enclosing lambda body, if any.
    lambda_floor: Option<usize>,
    /// Span of the declared return type of the function being checked, if written.
    ret_span: Option<Span>,
    /// Editor-analysis facts, recorded only when enabled.
    rec: Option<Recorder>,
    /// Checking a pure record field default: no locals exist and nothing is hoisted.
    in_default: bool,
    default_depth: u32,
    /// Named locals and their scopes, collected only for debug sidecars.
    locals: Option<LocalTracker>,
    /// Furthest source byte checked so far: closes the scopes of collected locals.
    high_water: u32,
    /// Shared monomorphization worklist (present during function/test checking).
    mono: Option<&'x RefCell<MonoState>>,
    /// Active instantiation chain when checking a generic specialization.
    mono_chain: Vec<(GenericKey, Vec<TypeRef>)>,
    /// Concrete type-parameter bindings when checking a generic specialization body.
    type_params: Option<BTreeMap<String, TypeRef>>,
    /// Standalone-checked refinement predicates and extern contracts.
    table: Option<&'x ContractTable>,
    /// Checking a refinement predicate or contract clause (`return` and `?` are rejected).
    pred_ctx: bool,
    /// Checking a `test` body, where `assume(...)` is allowed.
    in_test: bool,
    /// Whether the test body called `assume(...)`.
    saw_assume: bool,
    /// `let` bindings with a refined annotation: `(slot, alias index, annotation span)`.
    nested_return: RefinedShape,
    nested_locals: BTreeMap<u32, (RefinedShape, Span)>,
    decode_slots: BTreeSet<u32>,
    checked_decodes: BTreeMap<u32, RefinedShape>,
    let_refines: BTreeMap<u32, (u32, Span)>,
    wildcard_refines: BTreeMap<Span, (u32, Span)>,
    /// `Type.of(x)` sites: call span to alias index.
    of_sites: BTreeMap<Span, u32>,
    /// See [`HirContracts::chain_checks`].
    chain_checks: BTreeMap<u32, BTreeMap<u32, u32>>,
}

/// Debug-local collection state of one function body.
#[derive(Debug, Default)]
struct LocalTracker {
    done: Vec<HirLocal>,
    /// Bindings whose scope is still open, with the scope depth they were bound at.
    open: Vec<(HirLocal, usize)>,
}

impl<'g, 'a, 'x, 'd> Fcx<'g, 'a, 'x, 'd> {
    const fn new(g: &'g Globals<'a>, d: &'x mut Diags<'d>, module: usize, ret: TypeRef) -> Self {
        Self {
            g,
            d,
            module,
            scopes: Vec::new(),
            next_slot: 0,
            ret,
            loop_depth: 0,
            lambda_floor: None,
            ret_span: None,
            rec: None,
            in_default: false,
            default_depth: 0,
            locals: None,
            high_water: 0,
            mono: None,
            mono_chain: Vec::new(),
            type_params: None,
            table: None,
            pred_ctx: false,
            in_test: false,
            saw_assume: false,
            nested_return: RefinedShape::Empty,
            nested_locals: BTreeMap::new(),
            decode_slots: BTreeSet::new(),
            checked_decodes: BTreeMap::new(),
            let_refines: BTreeMap::new(),
            wildcard_refines: BTreeMap::new(),
            of_sites: BTreeMap::new(),
            chain_checks: BTreeMap::new(),
        }
    }

    fn resolve_ann(&mut self, ty: &TypeExpr) -> Option<TypeRef> {
        if let Some(env) = &self.type_params {
            self.g
                .resolve_annotation_with_params(self.module, ty, env, self.d)
        } else {
            self.g.resolve_annotation(self.module, ty, self.d)
        }
    }

    /// Record that checking reached source byte `end`.
    const fn note_end(&mut self, end: u32) {
        if end > self.high_water {
            self.high_water = end;
        }
    }

    /// Pop the innermost scope, closing the scopes of the locals bound in it.
    fn pop_scope(&mut self) {
        self.scopes.pop();
        let depth = self.scopes.len();
        let end = self.high_water;
        if let Some(tracker) = &mut self.locals {
            let mut i = 0;
            while let Some((_, bound_at)) = tracker.open.get(i) {
                if *bound_at > depth {
                    let (mut local, _) = tracker.open.remove(i);
                    local.scope_end = end.max(local.scope_start);
                    tracker.done.push(local);
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
    }

    /// The innermost scope was popped and merged into its parent: re-home its locals.
    fn merge_popped_scope(&mut self) {
        let depth = self.scopes.len();
        if let Some(tracker) = &mut self.locals {
            for (_, bound_at) in &mut tracker.open {
                if *bound_at > depth {
                    *bound_at = depth;
                }
            }
        }
    }

    /// Lowered default of field `field` of record `id`, lowering it on first use.
    ///
    /// `None` when the field has no default or its default failed to check (already
    /// reported at the declaration).
    fn field_default(&mut self, id: TypeId, field: usize) -> Option<HirExpr> {
        let ty = type_index(id)?;
        // Once exhausted, avoid cloning the same large default at every
        // subsequent call site while recovering from the first error.
        if self.g.field_defaults.expansion.get() == Some(0) {
            let (_, expr) = self.g.field_defaults.decl(ty, field)?;
            self.d.error(
                "E0112",
                expr.span,
                "record defaults exceed the expansion budget",
            );
            return None;
        }
        let value = match self.g.field_defaults.state(ty, field)? {
            DefaultState::Done(hir) => hir,
            DefaultState::Lowering => {
                let (_, expr) = self.g.field_defaults.decl(ty, field)?;
                self.d.error_hint(
                    "E0110",
                    expr.span,
                    "record field default depends on itself",
                    "end the default with an explicit finite value such as `[]` or `None`",
                );
                None
            }
            DefaultState::Unresolved => {
                let (module, expr) = self.g.field_defaults.decl(ty, field)?;
                if self.default_depth >= morrow_core::limits::MAX_TYPE_DEPTH {
                    self.d.error(
                        "E0111",
                        expr.span,
                        "record field default chain exceeds the type depth limit",
                    );
                    return None;
                }
                let mut fcx = Fcx::new(self.g, self.d, module, TypeRef::Unit);
                fcx.default_depth = self.default_depth.saturating_add(1);
                let _ = fcx.lower_default(id, field, false);
                match self.g.field_defaults.state(ty, field)? {
                    DefaultState::Done(hir) => hir,
                    _ => None,
                }
            }
        }?;
        // Never assemble a single huge list of repeated constructors before
        // applying the aggregate limit to the completed declaration.
        if (self.in_default || self.g.field_defaults.patch_program.get())
            && !self.charge_default(&value)
        {
            return None;
        }
        Some(value)
    }

    fn charge_default(&mut self, value: &HirExpr) -> bool {
        let Some(left) = self.g.field_defaults.expansion.get() else {
            return true;
        };
        let mut cost = 0usize;
        crate::hir::visit_expr(value, &mut |node| {
            cost = cost.saturating_add(128);
            if let HirExprKind::String(text) = &node.kind {
                cost = cost.saturating_add(text.len());
            }
        });
        if let Some(rest) = left.checked_sub(cost) {
            self.g.field_defaults.expansion.set(Some(rest));
            true
        } else {
            self.g.field_defaults.expansion.set(Some(0));
            self.d.error(
                "E0112",
                value.span,
                "record defaults exceed the expansion budget",
            );
            false
        }
    }

    /// Validate and lower the default of field `field` of record `id` in the declaring
    /// module, memoizing the result. Returns the recorded facts when `record` is set.
    fn lower_default(&mut self, id: TypeId, field: usize, record: bool) -> Option<Recorder> {
        let ty = type_index(id)?;
        let (_, expr) = self.g.field_defaults.decl(ty, field)?;
        let want = self.record_fields(id)?.get(field)?.ty.clone();
        self.g
            .field_defaults
            .set_state(ty, field, DefaultState::Lowering);
        let hir = self.check_default(expr, &want, record);
        // Bound the expanded tree before saving it or copying it into another
        // constructor. The ordinary compiler and debug sidecars do no extra walk.
        let hir = hir.filter(|value| self.charge_default(value));
        self.g
            .field_defaults
            .set_state(ty, field, DefaultState::Done(hir));
        self.rec.take()
    }

    /// Re-check an already lowered default only to record editor facts.
    fn recheck_default(&mut self, id: TypeId, field: usize) -> Option<Recorder> {
        let ty = type_index(id)?;
        let (_, expr) = self.g.field_defaults.decl(ty, field)?;
        let want = self.record_fields(id)?.get(field)?.ty.clone();
        let _ = self.check_default(expr, &want, true);
        self.rec.take()
    }

    fn check_default(&mut self, expr: &Expr, want: &TypeRef, record: bool) -> Option<HirExpr> {
        self.in_default = true;
        if record {
            self.rec = Some(Recorder::default());
        }
        if let Some((span, message)) = default_form_error(self.g, self.module, expr) {
            self.d.error_hint(
                "E0034",
                span,
                message,
                "a record field default must be a literal (optionally negated), `None`, `Some(..)`, `Ok(..)`, `Err(..)`, an enum variant, a list or map literal, a record constructor such as `Name()` or `Name(field: ..)`, or a `const`",
            );
            return None;
        }
        self.expr_against(expr, want).map(|ck| ck.e)
    }

    /// Record a reference from `span` to `target` (analysis mode only).
    fn record_ref(&mut self, span: Span, target: RefTarget) {
        if let Some(rec) = &mut self.rec {
            rec.refs.push((span, target));
        }
    }

    /// Record a reference to a top-level item (analysis mode only).
    fn record_item(&mut self, span: Span, module: usize, name: &str, kind: ItemKind) {
        if self.rec.is_some() {
            self.record_ref(
                span,
                RefTarget::Item {
                    module,
                    name: String::from(name),
                    kind,
                },
            );
        }
    }

    /// Module that a (possibly qualified) item lookup from the current module lands in.
    fn item_module(&self, qualifier: Option<&str>) -> usize {
        qualifier
            .and_then(|q| self.g.imported_module(self.module, q))
            .unwrap_or(self.module)
    }

    /// Names of every local visible in the current scope chain.
    fn local_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .scopes
            .iter()
            .flat_map(|scope| scope.keys().cloned())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Report an unresolved name with a "did you mean" suggestion from `candidates`.
    fn unknown(
        &mut self,
        code: &'static str,
        span: Span,
        message: String,
        name: &str,
        candidates: &[impl AsRef<str>],
    ) {
        let diag = Diagnostic::error(code, span, message).with_label("not found in this scope");
        self.d.report(with_suggestion(
            diag,
            name,
            candidates.iter().map(AsRef::as_ref),
            Some(span),
        ));
    }

    // ----- scopes -------------------------------------------------------------------------

    const fn fresh_slot(&mut self) -> u32 {
        let slot = self.next_slot;
        self.next_slot = self.next_slot.saturating_add(1);
        slot
    }

    fn bind(&mut self, name: &str, ty: Option<TypeRef>, mutable: bool, site: BindSite) -> u32 {
        let slot = self.fresh_slot();
        if name != "_"
            && let Some(tracker) = &mut self.locals
        {
            // A `let` binding is assigned only once its statement completes.
            let scope_start = match site {
                BindSite::Let(span) => span.end,
                BindSite::Param(span) | BindSite::Other(span) => span.start,
            };
            tracker.open.push((
                HirLocal {
                    slot,
                    name: String::from(name),
                    scope_start,
                    scope_end: u32::MAX,
                },
                self.scopes.len(),
            ));
        }
        if name != "_" {
            if let Some(rec) = &mut self.rec {
                rec.locals.push(RecLocal {
                    name: String::from(name),
                    site,
                    ty: ty.clone(),
                });
            }
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(
                    String::from(name),
                    Local {
                        slot,
                        ty,
                        mutable,
                        site,
                    },
                );
            }
        }
        slot
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    /// Whether `name` resolves to a local declared outside the innermost lambda body.
    fn is_outer_local(&self, name: &str) -> bool {
        let Some(floor) = self.lambda_floor else {
            return false;
        };
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(depth, scope)| scope.contains_key(name).then_some(depth))
            .is_some_and(|depth| depth < floor)
    }

    /// Report `E0313` when `what` would transfer control out of a lambda body.
    fn reject_in_lambda(&mut self, what: &str, span: Span) -> bool {
        if self.lambda_floor.is_some() && self.loop_depth == 0 {
            self.d
                .error("E0313", span, format!("{what} cannot leave a lambda body"));
            return true;
        }
        false
    }

    /// Bind lambda or mock parameters with optional annotations checked against `tys`.
    ///
    /// Returns the parameter slots and whether every annotation matched.
    fn bind_lambda_params(
        &mut self,
        params: &[(String, Option<TypeExpr>, Span)],
        tys: &[TypeRef],
    ) -> (Vec<u32>, bool) {
        let mut ok = true;
        let mut seen = BTreeSet::new();
        let mut slots = Vec::with_capacity(params.len());
        for ((name, ann, span), want) in params.iter().zip(tys) {
            if let Some(ann) = ann {
                let g = self.g;
                if g.reject_refined(
                    self.module,
                    ann,
                    self.type_params.as_ref(),
                    "used as a lambda or mock parameter type",
                    self.d,
                ) {
                    ok = false;
                }
                match self.resolve_ann(ann) {
                    Some(found) if found == *want => {}
                    Some(found) => {
                        let msg = format!(
                            "parameter `{name}` is annotated `{}` but must have type `{}`",
                            self.display(&found),
                            self.display(want)
                        );
                        self.d.error("E0200", *span, msg);
                        ok = false;
                    }
                    None => ok = false,
                }
            }
            if name != "_" && !seen.insert(name.as_str()) {
                self.d.error(
                    "E0104",
                    *span,
                    format!("parameter `{name}` is declared more than once"),
                );
                ok = false;
            }
            slots.push(self.bind(name, Some(want.clone()), false, BindSite::Param(*span)));
        }
        (slots, ok)
    }

    fn is_module_ref(&self, name: &str) -> bool {
        self.local(name).is_none() && self.g.imported_module(self.module, name).is_some()
    }

    /// Whether the body being checked belongs to a bundled `std.*` module.
    fn in_std_module(&self) -> bool {
        self.g
            .graph
            .modules
            .get(self.module)
            .is_some_and(|m| m.name.starts_with("std."))
    }

    fn display(&self, ty: &TypeRef) -> String {
        self.g.display(ty)
    }

    fn mismatch(&mut self, span: Span, want: &TypeRef, found: &TypeRef) {
        let msg = format!(
            "expected `{}`, found `{}`",
            self.display(want),
            self.display(found)
        );
        let label = format!(
            "expected `{}`, found `{}`",
            self.display(want),
            self.display(found)
        );
        self.d
            .report(Diagnostic::error("E0200", span, msg).with_label(label));
    }

    fn record_fields(&self, id: TypeId) -> Option<&'g [FieldDef]> {
        match self.g.table.get(id)? {
            TypeDef::Record { fields, .. } => Some(fields),
            TypeDef::Enum { .. } => None,
        }
    }

    fn enum_variants(&self, id: TypeId) -> Option<&'g [VariantDef]> {
        match self.g.table.get(id)? {
            TypeDef::Enum { variants, .. } => Some(variants),
            TypeDef::Record { .. } => None,
        }
    }

    // ----- functions ----------------------------------------------------------------------

    /// Bind function or property-test parameters in the current scope, reporting duplicates.
    fn bind_params(&mut self, params: &[Param], tys: &[TypeRef]) {
        let mut seen: BTreeMap<&str, Span> = BTreeMap::new();
        for (param, ty) in params.iter().zip(tys.iter()) {
            if param.name != "_" {
                if let Some(prev) = seen.get(param.name.as_str()) {
                    self.d.report(
                        Diagnostic::error(
                            "E0104",
                            param.span,
                            format!("parameter `{}` is declared more than once", param.name),
                        )
                        .with_secondary_label(*prev, "first declared here"),
                    );
                } else {
                    seen.insert(param.name.as_str(), param.span);
                }
            }
            self.bind(
                &param.name,
                Some(ty.clone()),
                false,
                BindSite::Param(param.span),
            );
        }
    }

    fn check_fn(&mut self, entry: &FnEntry<'_>) -> Option<HirFn> {
        let ret_ty_span = match &entry.source {
            FnSource::Fn(decl) => decl.ret_ty.as_ref().map(|t| t.span),
            FnSource::ImplMethod { decl, .. } => decl.ret_ty.as_ref().map(|t| t.span),
        };
        let export_name = match &entry.source {
            FnSource::Fn(decl) if entry.is_export => Some(decl.name.as_str()),
            _ => None,
        };
        self.check_fn_body(
            &entry.name,
            entry.is_export,
            &entry.sig,
            entry.source.self_param(),
            entry.source.self_ty(),
            entry.source.params(),
            ret_ty_span,
            entry.source.body(),
            entry.source.span(),
            &ContractSrc {
                clauses: entry.source.contracts(),
                refine: Some(&entry.refine),
                export_name,
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn check_fn_body(
        &mut self,
        name: &str,
        is_export: bool,
        sig: &FnSig,
        self_param: Option<Span>,
        self_ty: Option<&TypeRef>,
        params: &[Param],
        ret_ty_span: Option<Span>,
        body_ast: &Block,
        span: Span,
        src: &ContractSrc<'_>,
    ) -> Option<HirFn> {
        self.scopes.push(BTreeMap::new());
        let first_slot = self.next_slot;
        if let (Some(self_span), Some(sty)) = (self_param, self_ty) {
            self.bind("self", Some(sty.clone()), false, BindSite::Param(self_span));
            let rest_tys = sig.params.get(1..).unwrap_or(&[]);
            self.bind_params(params, rest_tys);
        } else {
            self.bind_params(params, &sig.params);
        }
        let param_spans: Vec<Span> = params.iter().map(|p| p.span).collect();
        let contracts = self.fn_contracts(src, is_export, sig, first_slot, (&param_spans, span));
        self.ret_span = ret_ty_span;
        if let Some(refine) = src.refine {
            self.nested_return.clone_from(&refine.returned);
        }
        let ret = sig.ret.clone();
        let start = self.d.len();
        let body = self.block_against(body_ast, &ret);
        if let Some(ret_span) = self.ret_span {
            let msg = format!(
                "expected `{}` because of this return type",
                self.display(&ret)
            );
            let at = body_ast.tail.as_ref().map_or(body_ast.span, |t| t.span);
            self.label_mismatch(start, at, ret_span, &msg);
        }
        self.note_end(span.end);
        self.pop_scope();
        let (mut body, _) = body?;
        let contracts = contracts?;
        if let Some(tail) = body.tail.as_mut() {
            self.guard_decode(tail, &contracts.nested_return);
        }
        let contracts = self.take_body_facts(contracts);
        let locals = self.locals.take().map(|t| t.done).unwrap_or_default();
        Some(HirFn {
            name: String::from(name),
            is_export,
            sig: sig.clone(),
            local_count: self.next_slot,
            body,
            span,
            locals,
            contracts,
        })
    }

    // ----- blocks and statements ----------------------------------------------------------

    fn block(&mut self, block: &Block, exp: Option<&TypeRef>) -> Option<(HirBlock, bool)> {
        self.scopes.push(BTreeMap::new());
        let result = self.block_inner(block, exp);
        self.note_end(block.span.end);
        self.pop_scope();
        result
    }

    fn block_inner(&mut self, block: &Block, exp: Option<&TypeRef>) -> Option<(HirBlock, bool)> {
        let mut ok = true;
        let mut div = false;
        let mut stmts = Vec::with_capacity(block.stmts.len());
        for stmt in &block.stmts {
            match self.stmt(stmt) {
                Some((hir, stmt_div)) => {
                    div |= stmt_div;
                    stmts.push(hir);
                }
                None => ok = false,
            }
        }
        let (tail, ty) = match &block.tail {
            Some(tail) => {
                let checked = match exp {
                    Some(want) => self.expr_against(tail, want),
                    None => self.expr(tail, None),
                };
                let checked = checked?;
                div |= checked.div;
                let ty = checked.e.ty.clone();
                (Some(bx(checked.e)), ty)
            }
            None if div => (None, exp.cloned().unwrap_or(TypeRef::Unit)),
            None => (None, TypeRef::Unit),
        };
        if !ok {
            return None;
        }
        Some((
            HirBlock {
                stmts,
                tail,
                ty,
                span: block.span,
            },
            div,
        ))
    }

    /// Check a block whose value must have type `want`.
    fn block_against(&mut self, block: &Block, want: &TypeRef) -> Option<(HirBlock, bool)> {
        let (mut hir, div) = self.block(block, Some(want))?;
        if div {
            hir.ty = want.clone();
            return Some((hir, div));
        }
        if hir.ty != *want {
            let span = hir.tail.as_ref().map_or(block.span, |t| t.span);
            let msg = if hir.tail.is_none() {
                format!(
                    "block has no final expression but must produce `{}`",
                    self.display(want)
                )
            } else {
                format!(
                    "expected `{}`, found `{}`",
                    self.display(want),
                    self.display(&hir.ty)
                )
            };
            let label = format!(
                "expected `{}`, found `{}`",
                self.display(want),
                self.display(&hir.ty)
            );
            self.d
                .report(Diagnostic::error("E0200", span, msg).with_label(label));
            return None;
        }
        Some((hir, div))
    }

    #[allow(clippy::too_many_lines)]
    fn stmt(&mut self, stmt: &Stmt) -> Option<(HirStmt, bool)> {
        let span = stmt.span;
        let mk = |kind: HirStmtKind, div: bool| Some((HirStmt { kind, span }, div));
        match &stmt.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let mut ann_failed = false;
                let ann = ty.as_ref().and_then(|te| {
                    let resolved = self.resolve_ann(te);
                    ann_failed = resolved.is_none();
                    resolved
                });
                let start = self.d.len();
                let checked = match &ann {
                    Some(want) => self.expr_against(value, want),
                    None => self.expr(value, None),
                };
                if let (Some(te), Some(want)) = (ty, &ann) {
                    let msg = format!(
                        "expected `{}` because of this annotation",
                        self.display(want)
                    );
                    self.label_mismatch(start, value.span, te.span, &msg);
                }
                let site = BindSite::Let(span);
                let Some(checked) = checked else {
                    self.bind(name, None, *mutable, site);
                    return None;
                };
                if ann_failed {
                    self.bind(name, None, *mutable, site);
                    return None;
                }
                let bound_ty = ann.unwrap_or_else(|| checked.e.ty.clone());
                if ty.is_none() && !self.g.check_depth(&bound_ty, value.span, self.d) {
                    self.bind(name, None, *mutable, site);
                    return None;
                }
                let nested = ty
                    .as_ref()
                    .map(|te| self.g.nested(self.module, te, self.type_params.as_ref()))
                    .unwrap_or_default();
                let refine = ty.as_ref().and_then(|te| {
                    self.g
                        .refine_of_with_params(self.module, te, self.type_params.as_ref())
                });
                let slot = if name == "_" && nested.empty() {
                    None
                } else {
                    Some(self.bind(name, Some(bound_ty), *mutable, site))
                };
                if let (Some(te), Some(refine)) = (ty, refine) {
                    match slot {
                        Some(slot) => {
                            self.let_refines.insert(slot, (refine, te.span));
                        }
                        // A wildcard keeps no slot (its value is popped), but the prover still
                        // owes its annotation a proof: `let _: Pos = -5` must not compile.
                        None => {
                            self.wildcard_refines
                                .entry(span)
                                .or_insert((refine, te.span));
                        }
                    }
                }
                let mut checked = checked;
                if let (Some(te), Some(slot)) = (ty, slot)
                    && !nested.empty()
                {
                    if self.pred_ctx {
                        self.d.error(
                            "E0413",
                            te.span,
                            "move this refined binding into a pure helper function",
                        );
                        return None;
                    }
                    self.guard_decode(&mut checked.e, &nested);
                    self.nested_locals.insert(slot, (nested, te.span));
                }
                mk(
                    HirStmtKind::Let {
                        slot,
                        value: checked.e,
                    },
                    checked.div,
                )
            }
            StmtKind::LetElse {
                pattern,
                value,
                else_block,
            } => self.let_else(pattern, value, else_block, span),
            StmtKind::LetPattern { pattern, value } => self.let_pattern(pattern, value, span),
            StmtKind::Assign { target, op, value } => {
                let steps: Vec<PathStep<'_>> = target
                    .steps
                    .iter()
                    .map(|step| match step {
                        morrow_syntax::LValueStep::Field { name, span } => {
                            PathStep::Field(name.as_str(), *span)
                        }
                        morrow_syntax::LValueStep::Index { index, span } => {
                            PathStep::Index(index, *span)
                        }
                    })
                    .collect();
                let place = self.lvalue(&target.root, target.root_span, &steps, target.span);
                let Some((place, mutable)) = place else {
                    let _ = self.expr(value, None);
                    return None;
                };
                if !mutable {
                    self.immutable(
                        &target.root,
                        target.span,
                        format!("cannot assign to immutable binding `{}`", target.root),
                    );
                    let _ = self.expr(value, None);
                    return None;
                }
                if *op != AssignOp::Assign {
                    let allowed = match place.ty {
                        TypeRef::Int => true,
                        TypeRef::Float => *op != AssignOp::RemAssign,
                        TypeRef::String => *op == AssignOp::AddAssign,
                        _ => false,
                    };
                    if !allowed {
                        let msg = format!(
                            "compound assignment is not defined for `{}`",
                            self.display(&place.ty)
                        );
                        if *op == AssignOp::AddAssign && matches!(place.ty, TypeRef::List(_)) {
                            let name = &target.root;
                            self.d.report(
                                Diagnostic::error("E0204", target.span, msg).with_hint(format!(
                                    "append with `{name} = {name}.concat(more)`, or add one item with `{name}.push(item)`"
                                )),
                            );
                        } else {
                            self.d.error("E0204", target.span, msg);
                        }
                        return None;
                    }
                }
                let want = place.ty.clone();
                let value = self.expr_against(value, &want)?;
                mk(
                    HirStmtKind::Assign {
                        target: place,
                        op: *op,
                        value: value.e,
                    },
                    value.div,
                )
            }
            StmtKind::For {
                var,
                var2,
                iter,
                body,
            } => self.for_stmt(var, var2.as_deref(), iter, body, span),
            StmtKind::WhileLet(w) => self.while_let(w, span),
            StmtKind::While { cond, body } => {
                let cond = self.expr_against(cond, &TypeRef::Bool);
                self.loop_depth = self.loop_depth.saturating_add(1);
                let body = self.block_against(body, &TypeRef::Unit);
                self.loop_depth = self.loop_depth.saturating_sub(1);
                let cond = cond?;
                let (body, _) = body?;
                mk(HirStmtKind::While { cond: cond.e, body }, cond.div)
            }
            StmtKind::Break | StmtKind::Continue => {
                let is_break = matches!(stmt.kind, StmtKind::Break);
                let word = if is_break { "`break`" } else { "`continue`" };
                if self.reject_in_lambda(word, span) {
                    return None;
                }
                if self.loop_depth == 0 {
                    self.d.error(
                        "E0221",
                        span,
                        format!("{word} is only valid inside `for` or `while`"),
                    );
                    return None;
                }
                let kind = if is_break {
                    HirStmtKind::Break
                } else {
                    HirStmtKind::Continue
                };
                mk(kind, true)
            }
            StmtKind::Return(value) => {
                if self.pred_ctx {
                    self.d.error(
                        "E0313",
                        span,
                        "`return` cannot leave a refinement predicate or contract clause",
                    );
                    return None;
                }
                if self.lambda_floor.is_some() {
                    self.d
                        .error("E0313", span, "`return` cannot leave a lambda body");
                    return None;
                }
                let ret = self.ret.clone();
                if let Some(value) = value {
                    let start = self.d.len();
                    let checked = self.expr_against(value, &ret);
                    if let Some(ret_span) = self.ret_span {
                        let msg = format!(
                            "expected `{}` because of this return type",
                            self.display(&ret)
                        );
                        self.label_mismatch(start, value.span, ret_span, &msg);
                    }
                    let mut value = checked?;
                    self.guard_decode(&mut value.e, &self.nested_return.clone());
                    mk(HirStmtKind::Return(Some(value.e)), true)
                } else {
                    if ret != TypeRef::Unit {
                        let msg = format!(
                            "`return` without a value in a function returning `{}`",
                            self.display(&ret)
                        );
                        self.d.error("E0200", span, msg);
                        return None;
                    }
                    mk(HirStmtKind::Return(None), true)
                }
            }
            StmtKind::Expr(expr) => {
                let checked = self.expr(expr, None)?;
                if !checked.div && checked.e.ty != TypeRef::Unit {
                    let msg = format!("unused value of type `{}`", self.display(&checked.e.ty));
                    self.d
                        .error_hint("E0230", expr.span, msg, "use `let _ = ...` to discard it");
                    return None;
                }
                mk(HirStmtKind::Expr(checked.e), checked.div)
            }
        }
    }

    /// Add a secondary label at `label_span` to every `E0200` reported since `start` at `at`.
    fn label_mismatch(&mut self, start: usize, at: Span, label_span: Span, message: &str) {
        self.d.amend_since(start, |diag| {
            if diag.code == "E0200" && diag.span == at && diag.labels.is_empty() {
                diag.labels.push(morrow_core::DiagLabel::new(
                    label_span,
                    String::from(message),
                ));
            }
        });
    }

    /// Report `E0210` for mutating the immutable local `root`, pointing at its declaration
    /// and offering a `let` -> `let mut` fix when it is a plain `let` binding.
    fn immutable(&mut self, root: &str, span: Span, message: String) {
        let mut diag = Diagnostic::error("E0210", span, message)
            .with_label("cannot mutate an immutable binding")
            .with_hint(format!("declare it with `let mut {root}`"));
        match self.local(root).map(|l| l.site) {
            Some(BindSite::Let(stmt)) => {
                let kw = Span::new(stmt.source, stmt.start, stmt.start.saturating_add(3));
                diag = diag
                    .with_secondary_label(kw, format!("`{root}` is declared immutable here"))
                    .with_fix(Fix::single(
                        format!("make `{root}` mutable"),
                        Applicability::MachineApplicable,
                        kw,
                        "let mut",
                    ));
            }
            Some(BindSite::Param(param)) => {
                diag = diag
                    .with_secondary_label(param, "parameters are immutable")
                    .with_note(format!(
                        "copy it into a mutable local first: `let mut {root} = {root}`"
                    ));
            }
            Some(BindSite::Other(site)) => {
                diag = diag.with_secondary_label(site, format!("`{root}` is bound immutably here"));
            }
            None => {}
        }
        self.d.report(diag);
    }

    /// `while let PATTERN = value { body }`, lowered to
    /// `while true { let PATTERN = value else { break }; body }`.
    fn while_let(&mut self, w: &WhileLetStmt, span: Span) -> Option<(HirStmt, bool)> {
        let brk_span = w.value.span;
        let brk = Block {
            stmts: alloc::vec![Stmt {
                kind: StmtKind::Break,
                span: brk_span,
            }],
            tail: None,
            span: brk_span,
        };
        self.loop_depth = self.loop_depth.saturating_add(1);
        self.scopes.push(BTreeMap::new());
        let head = self.let_else(&w.pattern, &w.value, &brk, span);
        let body = self.block_against(&w.body, &TypeRef::Unit);
        self.pop_scope();
        self.loop_depth = self.loop_depth.saturating_sub(1);
        let (head, _) = head?;
        let (body, _) = body?;
        let body_span = body.span;
        let loop_body = HirBlock {
            stmts: alloc::vec![
                head,
                HirStmt {
                    kind: HirStmtKind::Expr(HirExpr {
                        kind: HirExprKind::Block(body),
                        ty: TypeRef::Unit,
                        span: body_span,
                    }),
                    span: body_span,
                },
            ],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        let cond = HirExpr {
            kind: HirExprKind::Bool(true),
            ty: TypeRef::Bool,
            span,
        };
        Some((
            HirStmt {
                kind: HirStmtKind::While {
                    cond,
                    body: loop_body,
                },
                span,
            },
            false,
        ))
    }

    /// `let PATTERN = value else { diverge }`, lowered to a two-arm `match` whose first arm
    /// binds the pattern's variables into the enclosing scope.
    fn let_else(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        else_block: &Block,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        let value = self.expr(value, None);
        let Some(value) = value else {
            let _ = self.block(else_block, None);
            return None;
        };
        let ty = value.e.ty.clone();
        self.scopes.push(BTreeMap::new());
        let mut names = BTreeSet::new();
        let pat = self.pattern(pattern, &ty, &mut names);
        let bindings = self.scopes.pop().unwrap_or_default();
        self.merge_popped_scope();
        let els = self.block(else_block, None);
        if let Some(scope) = self.scopes.last_mut() {
            scope.extend(bindings);
        }
        let pat = pat?;
        let (mut els, els_div) = els?;
        if !els_div {
            self.d.error_hint(
                "E0225",
                else_block.span,
                "the `else` block of `let ... else` must not complete normally",
                "end it with `return`, `break`, or `continue`",
            );
            return None;
        }
        els.ty = TypeRef::Unit;
        let else_span = els.span;
        let arms = alloc::vec![
            HirMatchArm {
                pattern: pat,
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Unit,
                    ty: TypeRef::Unit,
                    span,
                },
                span,
            },
            HirMatchArm {
                pattern: HirPattern {
                    kind: HirPatternKind::Wildcard,
                    ty,
                    span: else_span,
                },
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Block(els),
                    ty: TypeRef::Unit,
                    span: else_span,
                },
                span: else_span,
            },
        ];
        let div = value.div;
        let matched = HirExpr {
            kind: HirExprKind::Match {
                scrutinee: bx(value.e),
                arms,
            },
            ty: TypeRef::Unit,
            span,
        };
        Some((
            HirStmt {
                kind: HirStmtKind::Expr(matched),
                span,
            },
            div,
        ))
    }

    /// Irrefutable `let PATTERN = value` destructuring (without `else`), verified via `PatSpace`.
    fn let_pattern(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        let value_span = value.span;
        let value = self.expr(value, None)?;
        let ty = value.e.ty.clone();
        self.scopes.push(BTreeMap::new());
        let mut names = BTreeSet::new();
        let pat = self.pattern(pattern, &ty, &mut names);
        let bindings = self.scopes.pop().unwrap_or_default();
        self.merge_popped_scope();
        if let Some(scope) = self.scopes.last_mut() {
            scope.extend(bindings);
        }
        let pat = pat?;
        let space = PatSpace { g: self.g };
        let tys = core::slice::from_ref(&ty);
        let rows = alloc::vec![alloc::vec![space.pat(&pat)]];
        if space.useful(&rows, &[Pat::Wild], tys) {
            let mut missing: Vec<String> = Vec::new();
            if let Some(ctors) = space.ctors(&ty) {
                for (c, payload) in ctors.iter().enumerate() {
                    let Ok(c16) = u16::try_from(c) else {
                        continue;
                    };
                    let probe = Pat::Ctor(c16, alloc::vec![Pat::Wild; payload.len()]);
                    if space.useful(&rows, &[probe], tys) {
                        missing.push(space.ctor_name(&ty, c16, payload.len()));
                    }
                }
            }
            let msg = if missing.is_empty() {
                String::from("refutable pattern in `let` binding")
            } else {
                format!(
                    "refutable pattern in `let` binding: missing `{}`",
                    missing.join("`, `")
                )
            };
            let at = Span::new(value_span.source, value_span.end, value_span.end);
            let diag = Diagnostic::error("E0242", pattern.span, msg)
                .with_label("pattern may fail to match")
                .with_hint("add an `else { ... }` block that diverges, or use `match` / `if let`")
                .with_fix(Fix::single(
                    "add `else { ... }` for the unmatched case",
                    Applicability::HasPlaceholders,
                    at,
                    " else { return }",
                ));
            self.d.report(diag);
            return None;
        }
        let div = value.div;
        let arms = alloc::vec![HirMatchArm {
            pattern: pat,
            guard: None,
            body: HirExpr {
                kind: HirExprKind::Unit,
                ty: TypeRef::Unit,
                span,
            },
            span,
        }];
        let matched = HirExpr {
            kind: HirExprKind::Match {
                scrutinee: bx(value.e),
                arms,
            },
            ty: TypeRef::Unit,
            span,
        };
        Some((
            HirStmt {
                kind: HirStmtKind::Expr(matched),
                span,
            },
            div,
        ))
    }

    #[allow(clippy::too_many_lines)]
    fn for_stmt(
        &mut self,
        var: &str,
        var2: Option<&str>,
        iter: &Expr,
        body: &Block,
        span: Span,
    ) -> Option<(HirStmt, bool)> {
        enum Shape {
            Range(HirExpr, HirExpr, bool),
            List(HirExpr, TypeRef),
            ListIndexed(HirExpr, TypeRef),
            Map(HirExpr, TypeRef, TypeRef),
        }
        let shape = if let ExprKind::Binary {
            op: op @ (BinOp::Range | BinOp::RangeInclusive),
            left,
            right,
        } = &iter.kind
        {
            let lo = self.expr_against(left, &TypeRef::Int);
            let hi = self.expr_against(right, &TypeRef::Int);
            if var2.is_some() {
                self.d.error(
                    "E0204",
                    iter.span,
                    "range iteration binds exactly one variable",
                );
                return None;
            }
            Shape::Range(lo?.e, hi?.e, *op == BinOp::RangeInclusive)
        } else {
            let it = self.expr(iter, None)?;
            match (it.e.ty.clone(), var2) {
                (TypeRef::List(elem), None) => Shape::List(it.e, *elem),
                (TypeRef::List(elem), Some(_)) => Shape::ListIndexed(it.e, *elem),
                (TypeRef::Map(k, v), Some(_)) => Shape::Map(it.e, key_type(k), *v),
                (TypeRef::Map(..), None) => {
                    self.d.error_hint(
                        "E0204",
                        iter.span,
                        "map iteration binds a key and a value",
                        "write `for k, v in map { ... }`",
                    );
                    return None;
                }
                (other, _) => {
                    let msg = format!("cannot iterate over `{}`", self.display(&other));
                    self.d.error("E0204", iter.span, msg);
                    return None;
                }
            }
        };

        self.scopes.push(BTreeMap::new());
        let site = BindSite::Other(span);
        let kind_builder: (u32, Option<u32>) = match &shape {
            Shape::Range(..) => (self.bind(var, Some(TypeRef::Int), false, site), None),
            Shape::List(_, elem) => (self.bind(var, Some(elem.clone()), false, site), None),
            Shape::ListIndexed(_, elem) => {
                let index_slot = self.bind(var, Some(TypeRef::Int), false, site);
                let item_slot = self.bind(var2.unwrap_or("_"), Some(elem.clone()), false, site);
                (index_slot, Some(item_slot))
            }
            Shape::Map(_, k, v) => {
                let key_slot = self.bind(var, Some(k.clone()), false, site);
                let val_slot = self.bind(var2.unwrap_or("_"), Some(v.clone()), false, site);
                (key_slot, Some(val_slot))
            }
        };
        self.loop_depth = self.loop_depth.saturating_add(1);
        let body = self.block_against(body, &TypeRef::Unit);
        self.loop_depth = self.loop_depth.saturating_sub(1);
        self.pop_scope();
        let (body, _) = body?;
        let (first, second) = kind_builder;
        let kind = match shape {
            Shape::Range(start, end, false) => HirStmtKind::ForRange {
                var_slot: first,
                start,
                end,
                body,
            },
            Shape::Range(start, end, true) => HirStmtKind::ForRangeInclusive {
                var_slot: first,
                start,
                end,
                body,
            },
            Shape::List(list, _) => HirStmtKind::ForList {
                item_slot: first,
                list,
                body,
            },
            Shape::ListIndexed(list, _) => HirStmtKind::ForListIndexed {
                index_slot: first,
                item_slot: second.unwrap_or(first),
                list,
                body,
            },
            Shape::Map(map, _, _) => HirStmtKind::ForMap {
                key_slot: first,
                val_slot: second.unwrap_or(first),
                map,
                body,
            },
        };
        Some((HirStmt { kind, span }, false))
    }

    #[allow(clippy::too_many_lines)]
    /// Resolve an assignable place `root.steps...`, returning it and whether its root is mutable.
    fn lvalue(
        &mut self,
        root: &str,
        root_span: Span,
        steps: &[PathStep<'_>],
        span: Span,
    ) -> Option<(HirLValue, bool)> {
        if self.is_outer_local(root) {
            self.d.error_hint(
                "E0312",
                root_span,
                format!("a lambda body cannot mutate `{root}` from an enclosing scope"),
                "lambdas may read enclosing locals but not assign or mutate them",
            );
            return None;
        }
        if let Some(local) = self.local(root).cloned() {
            self.record_ref(
                root_span,
                RefTarget::Local {
                    name: String::from(root),
                    site: local.site,
                },
            );
        }
        let Some(local) = self.local(root).cloned() else {
            let known_item = self
                .g
                .items
                .get(self.module)
                .is_some_and(|ns| ns.contains_key(root))
                || self.g.imported_module(self.module, root).is_some();
            if known_item {
                self.d.error(
                    "E0210",
                    root_span,
                    format!("`{root}` is not a local variable and cannot be mutated"),
                );
            } else {
                let locals = self.local_names();
                self.unknown(
                    "E0103",
                    root_span,
                    format!("unknown variable `{root}`"),
                    root,
                    &locals,
                );
            }
            return None;
        };
        let mut ty = local.ty?;
        let mut hir_steps = Vec::with_capacity(steps.len());
        for step in steps {
            match *step {
                PathStep::Field(name, step_span) => {
                    let TypeRef::Record(id) = ty else {
                        let msg = format!("type `{}` has no field `{name}`", self.display(&ty));
                        self.d.error("E0203", step_span, msg);
                        return None;
                    };
                    let (idx, field_ty) = self.field_of(id, name, step_span)?;
                    if self.pred_ctx && self.g.field_shapes.contains_key(&id) {
                        self.d.error(
                            "E0413",
                            step_span,
                            "move this record mutation into a pure helper function",
                        );
                        return None;
                    }
                    hir_steps.push(HirLValueStep::Field {
                        field_idx: idx,
                        field_ty: field_ty.clone(),
                        span: step_span,
                    });
                    ty = field_ty;
                }
                PathStep::Index(index, step_span) => match ty {
                    TypeRef::List(elem) => {
                        let index = self.expr_against(index, &TypeRef::Int)?;
                        hir_steps.push(HirLValueStep::ListIndex {
                            index: index.e,
                            elem_ty: (*elem).clone(),
                            span: step_span,
                        });
                        ty = *elem;
                    }
                    TypeRef::Map(k, v) => {
                        let key = self.expr_against(index, &key_type(k))?;
                        hir_steps.push(HirLValueStep::MapIndex {
                            key: key.e,
                            val_ty: (*v).clone(),
                            span: step_span,
                        });
                        ty = *v;
                    }
                    other => {
                        let msg = format!("cannot index into `{}`", self.display(&other));
                        self.d.error("E0204", step_span, msg);
                        return None;
                    }
                },
            }
        }
        Some((
            HirLValue {
                root_slot: local.slot,
                steps: hir_steps,
                ty,
                span,
            },
            local.mutable,
        ))
    }

    fn field_of(&mut self, id: TypeId, name: &str, span: Span) -> Option<(u32, TypeRef)> {
        let fields = self.record_fields(id)?;
        let found = fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == name)
            .and_then(|(i, f)| Some((u32::try_from(i).ok()?, f.ty.clone())));
        match &found {
            None => {
                let msg = format!(
                    "record `{}` has no field `{name}`",
                    self.display(&TypeRef::Record(id))
                );
                let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
                let diag = Diagnostic::error("E0203", span, msg).with_label("unknown field");
                self.d
                    .report(with_suggestion(diag, name, names, Some(span)));
            }
            Some((idx, _)) => self.record_ref(
                span,
                RefTarget::Field {
                    type_id: id,
                    field: *idx,
                },
            ),
        }
        found
    }

    // ----- expressions --------------------------------------------------------------------

    /// Check `expr` and require its type to equal `want` (diverging expressions always fit).
    fn expr_against(&mut self, expr: &Expr, want: &TypeRef) -> Option<Ck> {
        let checked = self.expr(expr, Some(want))?;
        self.coerce(checked, want)
    }

    fn coerce(&mut self, mut checked: Ck, want: &TypeRef) -> Option<Ck> {
        if checked.div {
            checked.e.ty = want.clone();
            return Some(checked);
        }
        if checked.e.ty != *want {
            self.mismatch(checked.e.span, want, &checked.e.ty);
            return None;
        }
        Some(checked)
    }

    /// Whether `expr` needs an expected type to be inferred (`[]`, `[:]`, `None`, `Ok`, `Err`).
    fn needs_context(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::List(items) => items.is_empty(),
            ExprKind::Map(entries) => entries.is_empty(),
            ExprKind::Ident(name) => name == "None" && self.local(name).is_none(),
            ExprKind::Call { callee, .. } => matches!(
                &callee.kind,
                ExprKind::Ident(name) if (name == "Ok" || name == "Err") && self.local(name).is_none()
            ),
            _ => false,
        }
    }

    /// Check `expr` (recording its type in analysis mode).
    fn expr(&mut self, expr: &Expr, exp: Option<&TypeRef>) -> Option<Ck> {
        let checked = self.expr_kind(expr, exp);
        self.note_end(expr.span.end);
        if let (Some(rec), Some(ck)) = (&mut self.rec, &checked) {
            rec.expr_types.push((expr.span, ck.e.ty.clone()));
        }
        checked
    }

    #[allow(clippy::too_many_lines)]
    fn expr_kind(&mut self, expr: &Expr, exp: Option<&TypeRef>) -> Option<Ck> {
        let span = expr.span;
        match &expr.kind {
            ExprKind::Unit => Some(Ck::new(HirExprKind::Unit, TypeRef::Unit, span, false)),
            ExprKind::Bool(b) => Some(Ck::new(HirExprKind::Bool(*b), TypeRef::Bool, span, false)),
            ExprKind::Int(n) => Some(Ck::new(HirExprKind::Int(*n), TypeRef::Int, span, false)),
            ExprKind::Float(f) => {
                if !f.is_finite() {
                    self.d.error("E0204", span, "float literals must be finite");
                    return None;
                }
                Some(Ck::new(HirExprKind::Float(*f), TypeRef::Float, span, false))
            }
            ExprKind::String(s) => Some(Ck::new(
                HirExprKind::String(s.clone()),
                TypeRef::String,
                span,
                false,
            )),
            ExprKind::FString(parts) => self.fstring(parts, span),
            ExprKind::List(items) => self.list_lit(items, exp, span),
            ExprKind::Map(entries) => self.map_lit(entries, exp, span),
            ExprKind::Ident(name) => self.ident(name, exp, span),
            ExprKind::VariantPath {
                module,
                enum_name,
                variant_name,
            } => self.variant_ctor(module.as_deref(), enum_name, variant_name, None, span),
            ExprKind::RecordInit {
                module,
                name,
                fields,
            } => self.record_init(module.as_deref(), name, fields, span),
            ExprKind::Unary { op, expr: inner } => self.unary(*op, inner, exp, span),
            ExprKind::Binary { op, left, right } => self.binary(*op, left, right, span),
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                if let ExprKind::Ident(module) = &target.kind
                    && self.is_module_ref(module)
                {
                    return self.module_value(module, field, *field_span, span);
                }
                let target = self.expr(target, None)?;
                let TypeRef::Record(id) = target.e.ty else {
                    let msg = format!(
                        "type `{}` has no field `{field}`",
                        self.display(&target.e.ty)
                    );
                    let methods = method_names(&target.e.ty);
                    let mut diag = Diagnostic::error("E0203", *field_span, msg);
                    if methods.contains(&field.as_str()) {
                        diag =
                            diag.with_hint(format!("`{field}` is a method; call it: `.{field}()`"));
                        self.d.report(diag);
                    } else {
                        self.d.report(with_suggestion(diag, field, methods, None));
                    }
                    return None;
                };
                let (idx, ty) = self.field_of(id, field, *field_span)?;
                Some(Ck::new(
                    HirExprKind::FieldGet {
                        target: bx(target.e),
                        field_idx: idx,
                    },
                    ty,
                    span,
                    target.div,
                ))
            }
            ExprKind::Index { target, index } => {
                let target = self.expr(target, None)?;
                match target.e.ty.clone() {
                    TypeRef::List(elem) => {
                        let index = self.expr_against(index, &TypeRef::Int)?;
                        let div = target.div || index.div;
                        Some(Ck::new(
                            HirExprKind::ListGet {
                                target: bx(target.e),
                                index: bx(index.e),
                            },
                            *elem,
                            span,
                            div,
                        ))
                    }
                    TypeRef::Map(k, v) => {
                        let key = self.expr_against(index, &key_type(k))?;
                        let div = target.div || key.div;
                        Some(Ck::new(
                            HirExprKind::MapGet {
                                target: bx(target.e),
                                key: bx(key.e),
                            },
                            *v,
                            span,
                            div,
                        ))
                    }
                    other => {
                        let msg = format!("cannot index into `{}`", self.display(&other));
                        self.d.error("E0204", span, msg);
                        None
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(callee, args, exp, span),
            ExprKind::MethodCall {
                receiver,
                method,
                method_span,
                args,
            } => self.method_call(receiver, method, *method_span, args, exp, span),
            ExprKind::Try(inner) => self.try_expr(inner, exp, span),
            ExprKind::If {
                cond,
                then_block,
                else_expr,
            } => self.if_expr(cond, then_block, else_expr.as_deref(), exp, span),
            ExprKind::Match { scrutinee, arms } => self.match_expr(scrutinee, arms, exp, span),
            ExprKind::Block(block) => {
                let (hir, div) = self.block(block, exp)?;
                let ty = hir.ty.clone();
                Some(Ck::new(HirExprKind::Block(hir), ty, span, div))
            }
            ExprKind::RecordUpdate(update) => self.record_update(update, span),
            ExprKind::Lambda { .. } => {
                self.d.error_hint(
                    "E0310",
                    span,
                    "lambdas are only supported as arguments to higher-order collection/Option/Result methods in v0.2",
                    "pass it directly to a method such as `map`, `filter`, or `fold`",
                );
                None
            }
            ExprKind::Pipe { left, right } => self.pipe(left, right, exp, span),
            ExprKind::IfLet {
                pattern,
                value,
                then_block,
                else_expr,
            } => self.if_let(pattern, value, then_block, else_expr.as_deref(), exp, span),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn fstring(&mut self, parts: &[StringPart], span: Span) -> Option<Ck> {
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                StringPart::Literal(text) => {
                    if !text.is_empty() {
                        out.push(HirExpr {
                            kind: HirExprKind::String(text.clone()),
                            ty: TypeRef::String,
                            span,
                        });
                    }
                }
                StringPart::Expr(expr) => match self.expr(expr, None) {
                    Some(checked) => {
                        let printable = matches!(
                            checked.e.ty,
                            TypeRef::Int | TypeRef::Float | TypeRef::Bool | TypeRef::String
                        );
                        if !printable && !checked.div {
                            let msg = format!(
                                "cannot interpolate a value of type `{}`",
                                self.display(&checked.e.ty)
                            );
                            self.d.error_hint(
                                "E0204",
                                expr.span,
                                msg,
                                "only `Int`, `Float`, `Bool`, and `String` can be interpolated directly; use `:?` for debug formatting",
                            );
                            ok = false;
                        }
                        div |= checked.div;
                        out.push(checked.e);
                    }
                    None => ok = false,
                },
                StringPart::Formatted { expr, spec } => match self.expr(expr, None) {
                    Some(checked) => {
                        div |= checked.div;
                        match spec {
                            FormatSpec::Debug { .. } => {
                                out.push(HirExpr {
                                    kind: HirExprKind::CallBuiltin {
                                        builtin: BuiltinId::FormatDebug,
                                        args: alloc::vec![checked.e],
                                    },
                                    ty: TypeRef::String,
                                    span: expr.span,
                                });
                            }
                            FormatSpec::Scalar {
                                align,
                                zero_pad,
                                width,
                                precision,
                                radix,
                                span: spec_span,
                            } => {
                                if let Some(packed) = self.check_scalar_format(
                                    &checked.e.ty,
                                    checked.div,
                                    *align,
                                    *zero_pad,
                                    *width,
                                    *precision,
                                    *radix,
                                    *spec_span,
                                ) {
                                    let spec_arg = HirExpr {
                                        kind: HirExprKind::Int(packed.pack()),
                                        ty: TypeRef::Int,
                                        span: *spec_span,
                                    };
                                    out.push(HirExpr {
                                        kind: HirExprKind::CallBuiltin {
                                            builtin: BuiltinId::FormatSpec,
                                            args: alloc::vec![checked.e, spec_arg],
                                        },
                                        ty: TypeRef::String,
                                        span: expr.span,
                                    });
                                } else {
                                    ok = false;
                                }
                            }
                        }
                    }
                    None => ok = false,
                },
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::FString(out),
            TypeRef::String,
            span,
            div,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn check_scalar_format(
        &mut self,
        ty: &TypeRef,
        div: bool,
        align: Option<FormatAlign>,
        zero_pad: bool,
        width: Option<u16>,
        precision: Option<u16>,
        radix: Option<FormatRadix>,
        spec_span: Span,
    ) -> Option<PackedFormatSpec> {
        let is_scalar = matches!(
            ty,
            TypeRef::Int | TypeRef::Float | TypeRef::Bool | TypeRef::String
        );
        if !is_scalar && !div {
            let msg = format!(
                "scalar format specifier cannot be used with type `{}`",
                self.display(ty)
            );
            self.d.error_hint(
                "E0204",
                spec_span,
                msg,
                "use `:?` for debug formatting of arbitrary values",
            );
            return None;
        }
        if radix.is_some() && !matches!(ty, TypeRef::Int) && !div {
            let msg = format!(
                "radix format specifier (`x`, `X`, `b`, `o`) requires `Int`, found `{}`",
                self.display(ty)
            );
            self.d.error("E0204", spec_span, msg);
            return None;
        }
        if precision.is_some() && !matches!(ty, TypeRef::Float) && !div {
            let msg = format!(
                "precision format specifier (`.N`) requires `Float`, found `{}`",
                self.display(ty)
            );
            self.d.error("E0204", spec_span, msg);
            return None;
        }
        if zero_pad && !matches!(ty, TypeRef::Int | TypeRef::Float) && !div {
            let msg = format!(
                "zero-padding (`0`) requires `Int` or `Float`, found `{}`",
                self.display(ty)
            );
            self.d.error("E0204", spec_span, msg);
            return None;
        }
        let align_bits = match align {
            None => FORMAT_ALIGN_DEFAULT,
            Some(FormatAlign::Left) => FORMAT_ALIGN_LEFT,
            Some(FormatAlign::Right) => FORMAT_ALIGN_RIGHT,
            Some(FormatAlign::Center) => FORMAT_ALIGN_CENTER,
        };
        let radix_bits = match radix {
            None => FORMAT_RADIX_DEC,
            Some(FormatRadix::LowerHex) => FORMAT_RADIX_LOWER_HEX,
            Some(FormatRadix::UpperHex) => FORMAT_RADIX_UPPER_HEX,
            Some(FormatRadix::Binary) => FORMAT_RADIX_BIN,
            Some(FormatRadix::Octal) => FORMAT_RADIX_OCT,
        };
        Some(PackedFormatSpec {
            align: align_bits,
            zero_pad,
            radix: radix_bits,
            width: width.unwrap_or(0),
            precision,
        })
    }

    fn list_lit(&mut self, items: &[Expr], exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        let hint = match exp {
            Some(TypeRef::List(elem)) => Some((**elem).clone()),
            _ => None,
        };
        if items.is_empty() {
            return match (hint, exp) {
                (Some(elem), _) => Some(Ck::new(
                    HirExprKind::List(Vec::new()),
                    TypeRef::List(bx(elem)),
                    span,
                    false,
                )),
                (None, Some(other)) => {
                    let msg = format!("expected `{}`, found a list", self.display(other));
                    self.d.error("E0200", span, msg);
                    None
                }
                (None, None) => {
                    self.d.error_hint(
                        "E0201",
                        span,
                        "cannot infer the element type of an empty list",
                        "add a type annotation, e.g. `let xs: List<Int> = []`",
                    );
                    None
                }
            };
        }
        // Without an expected type, the first element whose type does not depend on context
        // fixes the element type, so `[[], [1]]` and `[None, Some(1)]` need no annotation.
        let (elem_ty, mut seed) = if let Some(elem) = hint {
            (elem, None)
        } else {
            let idx = items
                .iter()
                .position(|e| !needs_type_hint_deep(e))
                .unwrap_or(0);
            let item = items.get(idx)?;
            let checked = self.expr(item, None)?;
            (checked.e.ty.clone(), Some((idx, checked)))
        };
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(items.len());
        for (i, item) in items.iter().enumerate() {
            let checked = match seed.take() {
                Some((idx, ck)) if idx == i => Some(ck),
                other => {
                    seed = other;
                    self.expr_against(item, &elem_ty)
                }
            };
            match checked {
                Some(checked) => {
                    div |= checked.div;
                    out.push(checked.e);
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::List(out),
            TypeRef::List(bx(elem_ty)),
            span,
            div,
        ))
    }

    fn map_lit(
        &mut self,
        entries: &[(Expr, Expr)],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let hint = match exp {
            Some(TypeRef::Map(k, v)) => Some((*k, (**v).clone())),
            _ => None,
        };
        if entries.is_empty() {
            return match (hint, exp) {
                (Some((k, v)), _) => Some(Ck::new(
                    HirExprKind::Map(Vec::new()),
                    TypeRef::Map(k, bx(v)),
                    span,
                    false,
                )),
                (None, Some(other)) => {
                    let msg = format!("expected `{}`, found a map", self.display(other));
                    self.d.error("E0200", span, msg);
                    None
                }
                (None, None) => {
                    self.d.error_hint(
                        "E0201",
                        span,
                        "cannot infer the key and value types of an empty map",
                        "add a type annotation, e.g. `let m: Map<String, Int> = [:]`",
                    );
                    None
                }
            };
        }
        // Without an expected type, the first entry whose value type does not depend on
        // context fixes the key and value types (`["a": [], "b": [1]]`).
        let (key_kind, val_ty, mut seed) = if let Some((k, v)) = hint {
            (k, v, None)
        } else {
            let idx = entries
                .iter()
                .position(|(_, v)| !needs_type_hint_deep(v))
                .unwrap_or(0);
            let (seed_k, seed_v) = entries.get(idx)?;
            let key = self.expr(seed_k, None)?;
            let key_kind = match key.e.ty {
                TypeRef::Int => MapKeyType::Int,
                TypeRef::String => MapKeyType::String,
                _ => {
                    let msg = format!(
                        "map keys must be `Int` or `String`, found `{}`",
                        self.display(&key.e.ty)
                    );
                    self.d.error("E0205", seed_k.span, msg);
                    return None;
                }
            };
            let val = self.expr(seed_v, None)?;
            let val_ty = val.e.ty.clone();
            (key_kind, val_ty, Some((idx, key, val)))
        };
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(entries.len());
        let key_ty = key_type(key_kind);
        for (i, (k, v)) in entries.iter().enumerate() {
            let pair = match seed.take() {
                Some((idx, key, val)) if idx == i => Some((key, val)),
                other => {
                    seed = other;
                    let key = self.expr_against(k, &key_ty);
                    let val = self.expr_against(v, &val_ty);
                    key.zip(val)
                }
            };
            match pair {
                Some((key, val)) => {
                    div |= key.div || val.div;
                    out.push((key.e, val.e));
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        Some(Ck::new(
            HirExprKind::Map(out),
            TypeRef::Map(key_kind, bx(val_ty)),
            span,
            div,
        ))
    }

    fn const_value(&self, idx: u32, span: Span) -> Option<Ck> {
        let entry = self
            .g
            .consts
            .get(usize::try_from(idx).ok()?)
            .and_then(Option::as_ref)?;
        Some(Ck::new(
            lit_kind(entry.value, &entry.ty, span),
            entry.ty.clone(),
            span,
            false,
        ))
    }

    fn ident(&mut self, name: &str, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        if let Some(local) = self.local(name).cloned() {
            self.record_ref(
                span,
                RefTarget::Local {
                    name: String::from(name),
                    site: local.site,
                },
            );
            let ty = local.ty?;
            return Some(Ck::new(HirExprKind::Local(local.slot), ty, span, false));
        }
        match name {
            "None" => {
                return match exp {
                    Some(TypeRef::Option(inner)) => Some(Ck::new(
                        HirExprKind::VariantInit {
                            type_id: OPTION_TYPE_ID,
                            variant_idx: 0,
                            args: Vec::new(),
                        },
                        TypeRef::Option(inner.clone()),
                        span,
                        false,
                    )),
                    Some(other) => {
                        let msg = format!("expected `{}`, found `None`", self.display(other));
                        self.d.error("E0200", span, msg);
                        None
                    }
                    None => {
                        self.d.error_hint(
                            "E0201",
                            span,
                            "cannot infer the type of `None`",
                            "add a type annotation, e.g. `let x: Option<Int> = None`",
                        );
                        None
                    }
                };
            }
            "Some" | "Ok" | "Err" => {
                self.d.error(
                    "E0207",
                    span,
                    format!("`{name}` requires a payload: `{name}(value)`"),
                );
                return None;
            }
            _ => {}
        }
        match self.g.lookup_name(self.module, None, name, span, self.d) {
            crate::resolve::Lookup::Found(entry) => {
                let origin = self.g.item_origin(self.module, None, name);
                self.record_item(span, origin, name, entry.kind);
                self.item_value(entry.kind, name, span)
            }
            crate::resolve::Lookup::Reported => None,
            crate::resolve::Lookup::Missing => {
                if self.g.imported_module(self.module, name).is_some() {
                    self.d.error(
                        "E0207",
                        span,
                        format!("module `{name}` cannot be used as a value"),
                    );
                } else {
                    let mut candidates = self.local_names();
                    let items = self.g.item_names(self.module, false);
                    candidates.extend(items.into_iter().map(String::from));
                    self.unknown(
                        "E0103",
                        span,
                        format!("unknown name `{name}`"),
                        name,
                        &candidates,
                    );
                }
                None
            }
        }
    }

    fn item_value(&mut self, kind: ItemKind, name: &str, span: Span) -> Option<Ck> {
        match kind {
            ItemKind::Const(idx) => self.const_value(idx, span),
            ItemKind::Fn(_) | ItemKind::GenericFn(_) | ItemKind::Extern(_) => {
                self.d.error_hint(
                    "E0207",
                    span,
                    format!("function `{name}` is not a value"),
                    format!("call it: `{name}(...)`"),
                );
                None
            }
            ItemKind::Record(_) | ItemKind::Enum(_) | ItemKind::TypeAlias(_) => {
                self.d.error(
                    "E0207",
                    span,
                    format!("type `{name}` cannot be used as a value"),
                );
                None
            }
        }
    }

    /// `module.NAME` used as a value.
    fn module_value(
        &mut self,
        module: &str,
        name: &str,
        name_span: Span,
        span: Span,
    ) -> Option<Ck> {
        match self
            .g
            .lookup_name(self.module, Some(module), name, name_span, self.d)
        {
            Lookup::Found(entry) => {
                let target = self.item_module(Some(module));
                self.record_item(name_span, target, name, entry.kind);
                let mut checked = self.item_value(entry.kind, name, name_span)?;
                checked.e.span = span;
                Some(checked)
            }
            Lookup::Reported | Lookup::Missing => None,
        }
    }

    fn args_against(
        &mut self,
        args: &[Expr],
        params: &[TypeRef],
        what: &str,
        span: Span,
    ) -> Option<(Vec<HirExpr>, bool)> {
        if args.len() != params.len() {
            self.d.error(
                "E0202",
                span,
                format!(
                    "{what} expects {} argument(s) but {} were supplied",
                    params.len(),
                    args.len()
                ),
            );
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        }
        let mut ok = true;
        let mut div = false;
        let mut out = Vec::with_capacity(args.len());
        for (arg, param) in args.iter().zip(params) {
            match self.expr_against(arg, param) {
                Some(checked) => {
                    div |= checked.div;
                    out.push(checked.e);
                }
                None => ok = false,
            }
        }
        ok.then_some((out, div))
    }

    fn call(
        &mut self,
        callee: &Expr,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match &callee.kind {
            ExprKind::Ident(name) if self.local(name).is_none() => {
                if matches!(name.as_str(), "Some" | "Ok" | "Err" | "None") {
                    return self.prelude_call(name, args, exp, span);
                }
                if matches!(name.as_str(), "assert" | "assert_eq") && !self.is_item(name) {
                    return self.assert_call(name, args, span);
                }
                if name == "assume" && !self.is_item(name) {
                    return self.assume_call(args, span);
                }
                self.call_item(None, name, callee.span, args, exp, span)
            }
            ExprKind::Field {
                target,
                field,
                field_span,
            } if matches!(&target.kind, ExprKind::Ident(m) if self.local(m).is_none()) => {
                let ExprKind::Ident(module) = &target.kind else {
                    return None;
                };
                self.call_item(Some(module), field, *field_span, args, exp, span)
            }
            ExprKind::VariantPath {
                module,
                enum_name,
                variant_name,
            } => self.variant_ctor(module.as_deref(), enum_name, variant_name, Some(args), span),
            _ => {
                if let ExprKind::Ident(name) = &callee.kind {
                    self.d.error(
                        "E0207",
                        callee.span,
                        format!("local `{name}` is not callable"),
                    );
                } else {
                    self.d
                        .error("E0207", callee.span, "expression is not callable");
                }
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                None
            }
        }
    }

    fn prelude_call(
        &mut self,
        name: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if name == "None" {
            self.d
                .error("E0202", span, "`None` does not take arguments");
            return None;
        }
        let [arg] = args else {
            self.d.error(
                "E0202",
                span,
                format!("`{name}` expects exactly 1 argument"),
            );
            return None;
        };
        if name == "Some" {
            let hint = match exp {
                Some(TypeRef::Option(inner)) => Some((**inner).clone()),
                _ => None,
            };
            let inner = match &hint {
                Some(t) => self.expr_against(arg, t)?,
                None => self.expr(arg, None)?,
            };
            let ty = TypeRef::Option(bx(inner.e.ty.clone()));
            Some(Ck::new(
                HirExprKind::VariantInit {
                    type_id: OPTION_TYPE_ID,
                    variant_idx: 1,
                    args: alloc::vec![inner.e],
                },
                ty,
                span,
                inner.div,
            ))
        } else {
            let is_ok = name == "Ok";
            let Some(TypeRef::Result(ok_ty, err_ty)) = exp else {
                let _ = self.expr(arg, None);
                if let Some(other) = exp {
                    let msg = format!("expected `{}`, found `{name}(...)`", self.display(other));
                    self.d.error("E0200", span, msg);
                } else {
                    self.d.error_hint(
                        "E0201",
                        span,
                        format!("cannot infer the full `Result` type of `{name}(...)`"),
                        "add a type annotation, e.g. `let r: Result<Int, String> = ...`",
                    );
                }
                return None;
            };
            let payload_ty = if is_ok { &**ok_ty } else { &**err_ty };
            let inner = self.expr_against(arg, payload_ty)?;
            Some(Ck::new(
                HirExprKind::VariantInit {
                    type_id: RESULT_TYPE_ID,
                    variant_idx: u8::from(!is_ok),
                    args: alloc::vec![inner.e],
                },
                TypeRef::Result(ok_ty.clone(), err_ty.clone()),
                span,
                inner.div,
            ))
        }
    }

    #[allow(clippy::too_many_lines)]
    fn call_item(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        name_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let g = self.g;
        let entry = match g.lookup_name(self.module, qualifier, name, name_span, self.d) {
            Lookup::Found(entry) => entry,
            Lookup::Reported => {
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
            Lookup::Missing => {
                let mut candidates: Vec<&str> = g
                    .items
                    .get(self.module)
                    .map(|ns| {
                        ns.iter()
                            .filter(|(_, e)| {
                                matches!(
                                    e.kind,
                                    ItemKind::Fn(_)
                                        | ItemKind::GenericFn(_)
                                        | ItemKind::Extern(_)
                                        | ItemKind::Record(_)
                                )
                            })
                            .map(|(n, _)| *n)
                            .collect()
                    })
                    .unwrap_or_default();
                if let Some(sel) = g.selective_items.get(self.module) {
                    candidates.extend(
                        sel.iter()
                            .filter(|(_, s)| {
                                matches!(
                                    s.entry.kind,
                                    ItemKind::Fn(_) | ItemKind::GenericFn(_) | ItemKind::Record(_)
                                )
                            })
                            .map(|(n, _)| *n),
                    );
                }
                candidates.extend(["assert", "assert_eq", "Some", "Ok", "Err"]);
                self.unknown(
                    "E0103",
                    name_span,
                    format!("unknown function `{name}`"),
                    name,
                    &candidates,
                );
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
        };
        let target_module = g.item_origin(self.module, qualifier, name);
        self.record_item(name_span, target_module, name, entry.kind);
        match entry.kind {
            ItemKind::Fn(idx) => {
                let f = g.fns.get(usize::try_from(idx).ok()?)?;
                if !f.sig_ok {
                    return None;
                }
                let what = format!("function `{name}`");
                let (args, div) = self.args_against(args, &f.sig.params, &what, span)?;
                Some(Ck::new(
                    HirExprKind::CallFn {
                        func_idx: idx,
                        args,
                    },
                    f.sig.ret.clone(),
                    span,
                    div,
                ))
            }
            ItemKind::GenericFn(idx) => self.call_generic_fn(idx, name, args, exp, span),
            ItemKind::Extern(idx) => {
                let i = usize::try_from(idx).ok()?;
                let ext = g.externs.get(i)?;
                if !g.extern_ok.get(i).copied().unwrap_or(false) {
                    return None;
                }
                let what = format!("extern function `{name}`");
                let (args, div) = self.args_against(args, &ext.sig.params, &what, span)?;
                let checked = g.extern_refines.get(i).is_some_and(|r| !r.is_empty())
                    || g.extern_decls
                        .get(i)
                        .is_some_and(|decl| !decl.contracts.is_empty())
                    || ext
                        .sig
                        .params
                        .iter()
                        .chain(core::iter::once(&ext.sig.ret))
                        .any(|t| carries_refined_fields(g, t));
                if checked {
                    return self.lower_checked_extern(idx, args, &ext.sig, span, div);
                }
                Some(Ck::new(
                    HirExprKind::CallExtern {
                        extern_idx: idx,
                        args,
                    },
                    ext.sig.ret.clone(),
                    span,
                    div,
                ))
            }
            ItemKind::Record(id) => self.call_item_record(id, name, args, span),
            ItemKind::Enum(_) => {
                self.d.error_hint(
                    "E0207",
                    span,
                    format!("enum `{name}` is not callable"),
                    format!("construct a variant with `{name}::Variant(...)`"),
                );
                None
            }
            ItemKind::Const(_) => {
                self.d
                    .error("E0207", span, format!("constant `{name}` is not callable"));
                None
            }
            ItemKind::TypeAlias(idx) => {
                if let Some(TypeRef::Record(id)) = self.g.alias_type(idx) {
                    return self.call_item_record(id, name, args, span);
                }
                self.d.error(
                    "E0207",
                    span,
                    format!("type alias `{name}` is not callable"),
                );
                None
            }
        }
    }

    /// Infer type arguments and request a monomorphized specialization of a generic `fn`.
    fn call_generic_fn(
        &mut self,
        gen_idx: u32,
        call_name: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let entry = self.g.generic_fns.get(usize::try_from(gen_idx).ok()?)?;
        self.call_generic_common(
            GenericKey::Fn(gen_idx),
            entry.module,
            &entry.name,
            call_name,
            &entry.type_params,
            &entry.decl.params,
            entry.decl.ret_ty.as_ref(),
            entry.caps.clone(),
            None,
            args,
            exp,
            span,
        )
    }

    /// Shared type-argument inference and monomorphization for generic functions and generic
    /// `impl` methods.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn call_generic_common(
        &mut self,
        key: GenericKey,
        decl_module: usize,
        base_name: &str,
        call_name: &str,
        type_params: &[String],
        params: &[Param],
        ret_ty: Option<&TypeExpr>,
        caps: Option<ResolvedCaps>,
        self_recv: Option<Ck>,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("generic function `{call_name}`");
        if !self.arg_count(args, params.len(), &what, span) {
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        }
        let mut bindings: Vec<Option<TypeRef>> = alloc::vec![None; type_params.len()];

        // Step 1: seed bindings from the expected return type when available.
        if let (Some(ret_ast), Some(exp_ty)) = (ret_ty, exp) {
            unify_type_expr(ret_ast, exp_ty, type_params, &mut bindings);
        }

        // Step 2: check arguments in two passes so ambiguous literals (`[]`, `None`, `Ok`, `Err`)
        // can benefit from type parameters inferred by other arguments.
        let mut checked_args: Vec<Option<Ck>> = alloc::vec![None; args.len()];
        let mut visited: Vec<bool> = alloc::vec![false; args.len()];
        let mut ok = true;
        for pass in 0..2 {
            for (i, (param, arg)) in params.iter().zip(args.iter()).enumerate() {
                if visited.get(i).copied().unwrap_or(false) {
                    continue;
                }
                let needs_hint = expr_needs_type_hint(arg);
                let instantiated =
                    try_subst_type(self.g, decl_module, &param.ty, type_params, &bindings);
                if pass == 0 && needs_hint && instantiated.is_none() {
                    continue;
                }
                if let Some(flag) = visited.get_mut(i) {
                    *flag = true;
                }
                let ck = match &instantiated {
                    Some(want) => self.expr_against(arg, want),
                    None => self.expr(arg, None),
                };
                if let Some(ck) = ck {
                    if instantiated.is_none() {
                        unify_type_expr(&param.ty, &ck.e.ty, type_params, &mut bindings);
                    }
                    if let Some(slot) = checked_args.get_mut(i) {
                        *slot = Some(ck);
                    }
                } else {
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }

        // Step 3: ensure every type parameter was inferred.
        let mut type_args = Vec::with_capacity(type_params.len());
        let mut env = BTreeMap::new();
        let mut all_bound = true;
        for (tp, bound) in type_params.iter().zip(bindings) {
            if let Some(ty) = bound {
                env.insert(tp.clone(), ty.clone());
                type_args.push(ty);
            } else {
                self.d.error_hint(
                    "E0350",
                    span,
                    format!("cannot infer type parameter `{tp}` for call to `{call_name}`"),
                    format!("pass an argument or add a type annotation that fixes `{tp}`"),
                );
                all_bound = false;
            }
        }
        if !all_bound {
            return None;
        }

        // Step 4: resolve concrete parameter and return types under `env`.
        let mut concrete_params = Vec::with_capacity(
            params
                .len()
                .saturating_add(usize::from(self_recv.is_some())),
        );
        let mut hir_args = Vec::with_capacity(concrete_params.capacity());
        let mut div = false;
        if let Some(recv) = self_recv {
            div |= recv.div;
            concrete_params.push(recv.e.ty.clone());
            hir_args.push(recv.e);
        }
        let mut sig_ok = true;
        for (i, param) in params.iter().enumerate() {
            let Some(pty) =
                self.g
                    .resolve_annotation_with_params(decl_module, &param.ty, &env, self.d)
            else {
                sig_ok = false;
                continue;
            };
            let Some(ck) = checked_args.get(i).and_then(Option::as_ref) else {
                sig_ok = false;
                continue;
            };
            if !ck.div && ck.e.ty != pty {
                let msg = format!(
                    "expected `{}`, found `{}`",
                    self.display(&pty),
                    self.display(&ck.e.ty)
                );
                self.d.error("E0200", ck.e.span, msg);
                sig_ok = false;
                continue;
            }
            div |= ck.div;
            concrete_params.push(pty);
            hir_args.push(ck.e.clone());
        }
        let concrete_ret = ret_ty.map_or(TypeRef::Unit, |rt| {
            self.g
                .resolve_annotation_with_params(decl_module, rt, &env, self.d)
                .unwrap_or_else(|| {
                    sig_ok = false;
                    TypeRef::Unit
                })
        });
        if !sig_ok {
            return None;
        }
        let sig = FnSig {
            params: concrete_params,
            ret: concrete_ret.clone(),
        };
        let mono = self.mono?;
        let func_idx = mono.borrow_mut().request(
            self.g,
            key,
            base_name,
            type_args,
            sig,
            caps,
            span,
            &self.mono_chain,
            self.d,
        )?;
        Some(Ck::new(
            HirExprKind::CallFn {
                func_idx,
                args: hir_args,
            },
            concrete_ret,
            span,
            div,
        ))
    }

    /// `Name()`, `Name(field, ...)` field-pun construction, or error with fix-it for positional args.
    fn call_item_record(
        &mut self,
        id: TypeId,
        name: &str,
        args: &[Expr],
        span: Span,
    ) -> Option<Ck> {
        let fields = self.record_fields(id)?;
        let all_defaulted = (0..fields.len()).all(|i| self.g.has_field_default(id, i));
        if args.is_empty() && !fields.is_empty() && all_defaulted {
            return self.record_init_of(id, name, &[], span);
        }
        if args.is_empty() && fields.is_empty() {
            return Some(Ck::new(
                HirExprKind::RecordInit {
                    type_id: id,
                    fields: Vec::new(),
                    defaulted: Vec::new(),
                },
                TypeRef::Record(id),
                span,
                false,
            ));
        }
        let all_bare_fields = !args.is_empty()
            && args.iter().all(|a| {
                matches!(&a.kind, ExprKind::Ident(ident) if fields.iter().any(|f| f.name == *ident))
            });
        if all_bare_fields {
            let punned: Vec<(String, Expr, Span)> = args
                .iter()
                .filter_map(|a| match &a.kind {
                    ExprKind::Ident(ident) => Some((ident.clone(), a.clone(), a.span)),
                    _ => None,
                })
                .collect();
            return self.record_init_of(id, name, &punned, span);
        }
        let mut diag = Diagnostic::error(
            "E0206",
            span,
            format!("record `{name}` must be constructed with named fields"),
        )
        .with_hint(format!(
            "write `{name}(field: value, ...)` or use bare field-name puns"
        ));
        if !args.is_empty() && args.len() <= fields.len() {
            let mut edits = Vec::new();
            for (arg, field) in args.iter().zip(fields.iter()) {
                let is_pun = matches!(&arg.kind, ExprKind::Ident(ident) if ident == &field.name);
                if !is_pun {
                    let at = Span::new(arg.span.source, arg.span.start, arg.span.start);
                    edits.push(TextEdit::new(at, format!("{}: ", field.name)));
                }
            }
            if !edits.is_empty() {
                diag = diag.with_fix(Fix::new(
                    format!("add field names to `{name}(...)`"),
                    Applicability::MaybeIncorrect,
                    edits,
                ));
            }
        }
        self.d.report(diag);
        None
    }

    fn resolve_enum(
        &mut self,
        qualifier: Option<&str>,
        enum_name: &str,
        span: Span,
    ) -> Option<TypeId> {
        match self
            .g
            .lookup(self.module, qualifier, enum_name, span, self.d)
        {
            Lookup::Found(entry) => {
                let target = self.item_module(qualifier);
                self.record_item(span, target, enum_name, entry.kind);
                match entry.kind {
                    ItemKind::Enum(id) => Some(id),
                    ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                        Some(TypeRef::Enum(id)) => Some(id),
                        Some(_) => {
                            self.d
                                .error("E0103", span, format!("`{enum_name}` is not an enum"));
                            None
                        }
                        None => None,
                    },
                    _ => {
                        self.d
                            .error("E0103", span, format!("`{enum_name}` is not an enum"));
                        None
                    }
                }
            }
            Lookup::Reported => None,
            Lookup::Missing => {
                let names = self.type_item_names(|k| matches!(k, ItemKind::Enum(_)));
                let diag = Diagnostic::error("E0103", span, format!("unknown enum `{enum_name}`"));
                self.d.report(with_suggestion(diag, enum_name, names, None));
                None
            }
        }
    }

    fn variant_of(
        &mut self,
        id: TypeId,
        enum_name: &str,
        variant_name: &str,
        span: Span,
    ) -> Option<(u8, &'g [TypeRef])> {
        let variants = self.enum_variants(id)?;
        let found = variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant_name)
            .and_then(|(i, v)| Some((u8::try_from(i).ok()?, v.payload.as_slice())));
        match &found {
            None => {
                let names: Vec<&str> = variants.iter().map(|v| v.name.as_str()).collect();
                let diag = Diagnostic::error(
                    "E0203",
                    span,
                    format!("enum `{enum_name}` has no variant `{variant_name}`"),
                );
                self.d
                    .report(with_suggestion(diag, variant_name, names, None));
            }
            Some((idx, _)) => self.record_ref(
                span,
                RefTarget::Variant {
                    type_id: id,
                    variant: *idx,
                },
            ),
        }
        found
    }

    /// Names of items of the current module whose kind satisfies `keep`.
    fn type_item_names(&self, keep: impl Fn(ItemKind) -> bool) -> Vec<&'g str> {
        self.g
            .items
            .get(self.module)
            .map(|ns| {
                ns.iter()
                    .filter(|(_, e)| keep(e.kind) || matches!(e.kind, ItemKind::TypeAlias(_)))
                    .map(|(n, _)| *n)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn variant_ctor(
        &mut self,
        qualifier: Option<&str>,
        enum_name: &str,
        variant_name: &str,
        args: Option<&[Expr]>,
        span: Span,
    ) -> Option<Ck> {
        let id = self.resolve_enum(qualifier, enum_name, span)?;
        let (variant_idx, payload) = self.variant_of(id, enum_name, variant_name, span)?;
        let what = format!("variant `{enum_name}::{variant_name}`");
        let (args, div) = if let Some(args) = args {
            self.args_against(args, payload, &what, span)?
        } else {
            if !payload.is_empty() {
                self.d.error(
                    "E0202",
                    span,
                    format!("{what} expects {} argument(s)", payload.len()),
                );
                return None;
            }
            (Vec::new(), false)
        };
        Some(Ck::new(
            HirExprKind::VariantInit {
                type_id: id,
                variant_idx,
                args,
            },
            TypeRef::Enum(id),
            span,
            div,
        ))
    }

    fn record_init(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> Option<Ck> {
        let id = self.resolve_record(qualifier, name, span)?;
        self.record_init_of(id, name, fields, span)
    }

    /// Construct record `id` from named `fields`, filling omitted fields from defaults.
    #[allow(clippy::too_many_lines)]
    fn record_init_of(
        &mut self,
        id: TypeId,
        name: &str,
        fields: &[(String, Expr, Span)],
        span: Span,
    ) -> Option<Ck> {
        let decl_fields = self.record_fields(id)?;
        let mut values: Vec<Option<HirExpr>> = alloc::vec![None; decl_fields.len()];
        let mut source_order: Vec<usize> = Vec::with_capacity(fields.len());
        let mut ok = true;
        let mut div = false;
        for (field_name, value, field_span) in fields {
            let Some(idx) = decl_fields.iter().position(|f| f.name == *field_name) else {
                let names: Vec<&str> = decl_fields.iter().map(|f| f.name.as_str()).collect();
                let diag = Diagnostic::error(
                    "E0206",
                    *field_span,
                    format!("record `{name}` has no field `{field_name}`"),
                );
                self.d
                    .report(with_suggestion(diag, field_name, names, None));
                let _ = self.expr(value, None);
                ok = false;
                continue;
            };
            if let Ok(field) = u32::try_from(idx) {
                self.record_ref(*field_span, RefTarget::Field { type_id: id, field });
            }
            if values.get(idx).is_some_and(Option::is_some) || source_order.contains(&idx) {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("field `{field_name}` is specified more than once"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            }
            source_order.push(idx);
            let want = decl_fields.get(idx).map(|f| f.ty.clone())?;
            match self.expr_against(value, &want) {
                Some(checked) => {
                    div |= checked.div;
                    if let Some(slot) = values.get_mut(idx) {
                        *slot = Some(checked.e);
                    }
                }
                None => ok = false,
            }
        }
        let missing: Vec<&str> = decl_fields
            .iter()
            .enumerate()
            .filter(|(i, _)| !source_order.contains(i) && !self.g.has_field_default(id, *i))
            .map(|(_, f)| f.name.as_str())
            .collect();
        if !missing.is_empty() {
            let list = missing.join("`, `");
            self.d.error(
                "E0206",
                span,
                format!("record `{name}` is missing field(s) `{list}`"),
            );
            return None;
        }
        if !ok {
            return None;
        }
        // Omitted fields take their declared default, checked once in the declaring module.
        let mut first_alloc_default: Option<usize> = None;
        let mut defaulted: Vec<u32> = Vec::new();
        for idx in 0..values.len() {
            if values.get(idx).is_some_and(Option::is_some) {
                continue;
            }
            defaulted.push(u32::try_from(idx).ok()?);
            let Some(mut default) = self.field_default(id, idx) else {
                // The default failed to check; it was reported at the declaration.
                return None;
            };
            restamp(&mut default, span);
            if !is_trivial(&default) && first_alloc_default.is_none() {
                first_alloc_default = Some(idx);
            }
            if let Some(slot) = values.get_mut(idx) {
                *slot = Some(default);
            }
        }
        let mut values: Vec<HirExpr> = values.into_iter().collect::<Option<Vec<_>>>()?;

        // Fields are stored in declaration order but evaluated in source order, before any
        // default. Trivial operands (literals, and reads of locals no explicit operand
        // writes) are order-independent; if the non-trivial explicit operands appear out of
        // declaration order, or one follows an allocating default, hoist them into fresh
        // locals in source order so side effects and traps keep their written order. A read
        // of a local that another operand assigns is not trivial: `P(b: { m = -1; 0 }, a: m)`
        // must read `m` after the block. Defaults are pure, so their own order (and the
        // hoisting inside a default) never matters.
        let mut written = BTreeSet::new();
        for idx in &source_order {
            if let Some(value) = values.get(*idx) {
                written_locals(value, &mut written);
            }
        }
        let order_free = |e: &HirExpr| match e.kind {
            HirExprKind::Local(slot) => !written.contains(&slot),
            _ => is_trivial(e),
        };
        let nontrivial: Vec<usize> = source_order
            .iter()
            .copied()
            .filter(|idx| values.get(*idx).is_some_and(|e| !order_free(e)))
            .collect();
        let in_order = nontrivial.windows(2).all(|w| match w {
            [a, b] => a < b,
            _ => true,
        }) && first_alloc_default
            .is_none_or(|first| nontrivial.iter().all(|idx| *idx < first));
        let ty = TypeRef::Record(id);
        if in_order || self.in_default {
            return Some(Ck::new(
                HirExprKind::RecordInit {
                    type_id: id,
                    fields: values,
                    defaulted,
                },
                ty,
                span,
                div,
            ));
        }
        let mut stmts = Vec::with_capacity(nontrivial.len());
        for idx in nontrivial {
            let slot = self.fresh_slot();
            let Some(value) = values.get_mut(idx) else {
                continue;
            };
            let local = HirExpr {
                kind: HirExprKind::Local(slot),
                ty: value.ty.clone(),
                span: value.span,
            };
            let value = core::mem::replace(value, local);
            stmts.push(HirStmt {
                span: value.span,
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value,
                },
            });
        }
        let init = HirExpr {
            kind: HirExprKind::RecordInit {
                type_id: id,
                fields: values,
                defaulted,
            },
            ty: ty.clone(),
            span,
        };
        let block = HirBlock {
            stmts,
            tail: Some(bx(init)),
            ty: ty.clone(),
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), ty, span, div))
    }

    // ----- v0.2 expression forms ----------------------------------------------------------

    /// Whether `name` is a top-level item of the current module.
    fn is_item(&self, name: &str) -> bool {
        self.g
            .items
            .get(self.module)
            .is_some_and(|ns| ns.contains_key(name))
            || self
                .g
                .selective_items
                .get(self.module)
                .is_some_and(|sel| sel.contains_key(name))
    }

    /// Prelude `assert(cond)` and `assert_eq(a, b)`, both evaluating to `Unit`.
    fn assert_call(&mut self, name: &str, args: &[Expr], span: Span) -> Option<Ck> {
        let (kind, div) = match (name, args) {
            ("assert", [cond]) => {
                let cond = self.expr_against(cond, &TypeRef::Bool)?;
                (HirStmtKind::Assert { cond: cond.e }, cond.div)
            }
            ("assert_eq", [left, right]) => {
                let (l, r) = self.same_operands(left, right)?;
                let div = l.div || r.div;
                (
                    HirStmtKind::AssertEq {
                        left: l.e,
                        right: r.e,
                    },
                    div,
                )
            }
            _ => {
                let want = if name == "assert" { 1 } else { 2 };
                self.d.error(
                    "E0202",
                    span,
                    format!("`{name}` expects exactly {want} argument(s)"),
                );
                for arg in args {
                    let _ = self.expr(arg, None);
                }
                return None;
            }
        };
        let block = HirBlock {
            stmts: alloc::vec![HirStmt { kind, span }],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), TypeRef::Unit, span, div))
    }

    fn resolve_record(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        span: Span,
    ) -> Option<TypeId> {
        match self.g.lookup(self.module, qualifier, name, span, self.d) {
            Lookup::Found(entry) => {
                let target = self.item_module(qualifier);
                self.record_item(span, target, name, entry.kind);
                match entry.kind {
                    ItemKind::Record(id) => Some(id),
                    ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                        Some(TypeRef::Record(id)) => Some(id),
                        Some(_) => {
                            self.d
                                .error("E0103", span, format!("`{name}` is not a record"));
                            None
                        }
                        None => None,
                    },
                    _ => {
                        self.d
                            .error("E0103", span, format!("`{name}` is not a record"));
                        None
                    }
                }
            }
            Lookup::Reported => None,
            Lookup::Missing => {
                let names = self.type_item_names(|k| matches!(k, ItemKind::Record(_)));
                let diag = Diagnostic::error("E0103", span, format!("unknown record `{name}`"));
                self.d.report(with_suggestion(diag, name, names, None));
                None
            }
        }
    }

    /// `Record(..base, field: value, ...)`: copy `base` with the listed fields replaced.
    fn record_update(&mut self, update: &RecordUpdateExpr, span: Span) -> Option<Ck> {
        let name = update.name.as_str();
        let Some(id) = self.resolve_record(update.module.as_deref(), name, span) else {
            let _ = self.expr(&update.base, None);
            return None;
        };
        let ty = TypeRef::Record(id);
        let base = self.expr_against(&update.base, &ty);
        let decl_fields = self.record_fields(id)?;
        if update.fields.is_empty() {
            self.d.error_hint(
                "E0206",
                span,
                format!("record update `{name}(..base)` must override at least one field"),
                "use the base value directly when nothing changes",
            );
            return None;
        }
        let mut ok = base.is_some();
        let mut div = base.as_ref().is_some_and(|b| b.div);
        let mut overrides: Vec<(u32, HirExpr)> = Vec::with_capacity(update.fields.len());
        for (field_name, value, field_span) in &update.fields {
            let Some(idx) = decl_fields.iter().position(|f| f.name == *field_name) else {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("record `{name}` has no field `{field_name}`"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            };
            let idx32 = u32::try_from(idx).ok()?;
            if overrides.iter().any(|(i, _)| *i == idx32) {
                self.d.error(
                    "E0206",
                    *field_span,
                    format!("field `{field_name}` is specified more than once"),
                );
                let _ = self.expr(value, None);
                ok = false;
                continue;
            }
            let want = decl_fields.get(idx).map(|f| f.ty.clone())?;
            match self.expr_against(value, &want) {
                Some(checked) => {
                    div |= checked.div;
                    overrides.push((idx32, checked.e));
                }
                None => ok = false,
            }
        }
        if !ok {
            return None;
        }
        let base = base?;
        Some(Ck::new(
            HirExprKind::RecordUpdate {
                type_id: id,
                base: bx(base.e),
                overrides,
            },
            ty,
            span,
            div,
        ))
    }

    /// `left |> right`: desugar into a call with `left` as the first argument,
    /// or into a built-in/combinator method call when `right` names a known method
    /// not shadowed by a top-level item in the current module.
    fn pipe(&mut self, left: &Expr, right: &Expr, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        let with_left = |args: &[Expr]| {
            let mut all = Vec::with_capacity(args.len().saturating_add(1));
            all.push(left.clone());
            all.extend(args.iter().cloned());
            all
        };
        let kind = match &right.kind {
            ExprKind::Call { callee, args } => {
                if let ExprKind::Ident(name) = &callee.kind
                    && Self::is_pipe_method(name)
                    && matches!(
                        self.g.lookup(self.module, None, name, callee.span, self.d),
                        Lookup::Missing
                    )
                {
                    ExprKind::MethodCall {
                        receiver: bx(left.clone()),
                        method: name.clone(),
                        method_span: callee.span,
                        args: args.clone(),
                    }
                } else {
                    ExprKind::Call {
                        callee: callee.clone(),
                        args: with_left(args),
                    }
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                method_span,
                args,
            } if matches!(&receiver.kind, ExprKind::Ident(m) if self.is_module_ref(m)) => {
                ExprKind::MethodCall {
                    receiver: receiver.clone(),
                    method: method.clone(),
                    method_span: *method_span,
                    args: with_left(args),
                }
            }
            ExprKind::Ident(name)
                if Self::is_pipe_method(name)
                    && matches!(
                        self.g.lookup(self.module, None, name, right.span, self.d),
                        Lookup::Missing
                    ) =>
            {
                ExprKind::MethodCall {
                    receiver: bx(left.clone()),
                    method: name.clone(),
                    method_span: right.span,
                    args: Vec::new(),
                }
            }
            ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::VariantPath { .. } => {
                ExprKind::Call {
                    callee: bx(right.clone()),
                    args: alloc::vec![left.clone()],
                }
            }
            _ => {
                self.d.error_hint(
                    "E0207",
                    right.span,
                    "right-hand side of `|>` must be a function call or function name",
                    "write `value |> f(args)` or `value |> f`",
                );
                let _ = self.expr(left, None);
                return None;
            }
        };
        self.expr(&Expr { kind, span }, exp)
    }

    fn is_pipe_method(name: &str) -> bool {
        matches!(
            name,
            "map"
                | "filter"
                | "fold"
                | "any"
                | "all"
                | "find"
                | "flat_map"
                | "sort_by_key"
                | "group_by"
                | "and_then"
                | "ok_or"
                | "map_err"
                | "sort"
                | "reverse"
                | "first"
                | "last"
                | "len"
                | "join"
                | "trim"
                | "lines"
                | "to_json"
                | "parse_json"
                | "digest"
                | "sha256"
                | "matches_glob"
                | "to_string"
                | "split"
                | "replace"
                | "starts_with"
                | "ends_with"
                | "contains"
                | "strip_prefix"
                | "strip_suffix"
                | "keys"
                | "values"
        )
    }

    /// `if let PATTERN = value { ... } else ...`, lowered to a two-arm `match`.
    #[allow(clippy::too_many_arguments, clippy::option_if_let_else)]
    fn if_let(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        then_block: &Block,
        else_expr: Option<&Expr>,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let value = self.expr(value, None)?;
        let scrut_ty = value.e.ty.clone();
        self.scopes.push(BTreeMap::new());
        let mut names = BTreeSet::new();
        let pat = self.pattern(pattern, &scrut_ty, &mut names);
        let want_then = if else_expr.is_none() {
            Some(TypeRef::Unit)
        } else {
            exp.cloned()
        };
        let then = match &want_then {
            Some(want) => self.block_against(then_block, want),
            None => self.block(then_block, None),
        };
        self.pop_scope();
        let (els, ty) = match else_expr {
            None => (
                Some(Ck::new(HirExprKind::Unit, TypeRef::Unit, span, false)),
                TypeRef::Unit,
            ),
            Some(else_expr) => match (&want_then, &then) {
                (Some(want), _) => (self.expr_against(else_expr, want), want.clone()),
                (None, Some((then_hir, false))) => {
                    let ty = then_hir.ty.clone();
                    (self.expr_against(else_expr, &ty), ty)
                }
                (None, _) => {
                    let els = self.expr(else_expr, None);
                    let ty = els.as_ref().map_or(TypeRef::Unit, |e| e.e.ty.clone());
                    (els, ty)
                }
            },
        };
        let pat = pat?;
        let (mut then, then_div) = then?;
        let mut els = els?;
        if then_div {
            then.ty = ty.clone();
        }
        if els.div {
            els.e.ty = ty.clone();
        }
        let div = value.div || (then_div && els.div);
        let then_span = then.span;
        let else_span = els.e.span;
        let arms = alloc::vec![
            HirMatchArm {
                pattern: pat,
                guard: None,
                body: HirExpr {
                    kind: HirExprKind::Block(then),
                    ty: ty.clone(),
                    span: then_span,
                },
                span: then_span,
            },
            HirMatchArm {
                pattern: HirPattern {
                    kind: HirPatternKind::Wildcard,
                    ty: scrut_ty,
                    span: else_span,
                },
                guard: None,
                body: els.e,
                span: else_span,
            },
        ];
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(value.e),
                arms,
            },
            ty,
            span,
            div,
        ))
    }

    // ----- inline lambdas and combinators -------------------------------------------------

    /// Check an inline lambda argument whose parameters have types `params`.
    ///
    /// The body is checked against `want` when given, otherwise with the optional `hint`.
    /// Returns the parameter slots and the checked body.
    fn lambda(
        &mut self,
        arg: &Expr,
        params: &[TypeRef],
        want: Option<&TypeRef>,
        hint: Option<&TypeRef>,
        what: &str,
    ) -> Option<(Vec<u32>, Ck)> {
        let (lparams, body, synth_body);
        if let ExprKind::Lambda {
            params: lp,
            body: lb,
        } = &arg.kind
        {
            lparams = lp.clone();
            body = lb.as_ref();
        } else if let Some((sp, sb)) = self.desugar_fn_ref_lambda(arg, params) {
            lparams = sp;
            synth_body = sb;
            body = &synth_body;
        } else {
            let shape = match params.len() {
                0 => "|| ...",
                2 => "|acc, x| ...",
                _ => "|x| ...",
            };
            self.d.error_hint(
                "E0311",
                arg.span,
                format!("{what} expects an inline lambda or function name"),
                format!("write a lambda `{shape}` or pass a function name"),
            );
            return None;
        }
        if lparams.len() != params.len() {
            self.d.error(
                "E0202",
                arg.span,
                format!(
                    "{what} expects a lambda with {} parameter(s) but it has {}",
                    params.len(),
                    lparams.len()
                ),
            );
            return None;
        }
        let saved_floor = self.lambda_floor;
        let saved_loops = self.loop_depth;
        self.scopes.push(BTreeMap::new());
        self.lambda_floor = Some(self.scopes.len().saturating_sub(1));
        self.loop_depth = 0;
        let (slots, ok) = self.bind_lambda_params(&lparams, params);
        let body = match want {
            Some(want) => self.expr_against(body, want),
            None => self.expr(body, hint),
        };
        self.pop_scope();
        self.lambda_floor = saved_floor;
        self.loop_depth = saved_loops;
        let body = body?;
        ok.then_some((slots, body))
    }

    /// Desugar a named function reference (`double`, `mod.helper`, `Type.from_int`) passed to a
    /// higher-order combinator into an inline synthetic lambda `|__a0, ...| f(__a0, ...)`.
    #[allow(clippy::type_complexity)]
    fn desugar_fn_ref_lambda(
        &self,
        arg: &Expr,
        params: &[TypeRef],
    ) -> Option<(Vec<(String, Option<TypeExpr>, Span)>, Expr)> {
        let is_callable_ref = match &arg.kind {
            ExprKind::Ident(name) if self.local(name).is_none() => {
                matches!(name.as_str(), "Some" | "Ok" | "Err") || self.is_callable_item(None, name)
            }
            ExprKind::Field { target, field, .. } => match &target.kind {
                ExprKind::Ident(m) if self.is_module_ref(m) => {
                    self.is_callable_item(Some(m), field)
                }
                ExprKind::Ident(tname) if self.local(tname).is_none() => self
                    .resolve_type_target_silent(None, tname)
                    .and_then(|id| self.g.find_method(id, field))
                    .is_some_and(|m| !m.has_self && (m.module == self.module || m.is_pub)),
                ExprKind::Field {
                    target: inner,
                    field: tname,
                    ..
                } => match &inner.kind {
                    ExprKind::Ident(m) if self.is_module_ref(m) => self
                        .resolve_type_target_silent(Some(m), tname)
                        .and_then(|id| self.g.find_method(id, field))
                        .is_some_and(|m| !m.has_self && (m.module == self.module || m.is_pub)),
                    _ => false,
                },
                _ => false,
            },
            ExprKind::VariantPath { .. } => true,
            _ => false,
        };
        if !is_callable_ref {
            return None;
        }
        let span = arg.span;
        let mut synth_params = Vec::with_capacity(params.len());
        let mut call_args = Vec::with_capacity(params.len());
        for i in 0..params.len() {
            let pname = format!("__fn_ref_{i}");
            synth_params.push((pname.clone(), None, span));
            call_args.push(Expr {
                kind: ExprKind::Ident(pname),
                span,
            });
        }
        let body = match &arg.kind {
            ExprKind::Field {
                target,
                field,
                field_span,
            } if !matches!(&target.kind, ExprKind::Ident(m) if self.is_module_ref(m)) => Expr {
                kind: ExprKind::MethodCall {
                    receiver: target.clone(),
                    method: field.clone(),
                    method_span: *field_span,
                    args: call_args,
                },
                span,
            },
            _ => Expr {
                kind: ExprKind::Call {
                    callee: bx(arg.clone()),
                    args: call_args,
                },
                span,
            },
        };
        Some((synth_params, body))
    }

    /// Whether `(qualifier, name)` names a callable function or extern (without reporting errors).
    fn is_callable_item(&self, qualifier: Option<&str>, name: &str) -> bool {
        let entry = qualifier.map_or_else(
            || {
                self.g
                    .items
                    .get(self.module)
                    .and_then(|ns| ns.get(name))
                    .copied()
                    .or_else(|| {
                        self.g
                            .selective_items
                            .get(self.module)
                            .and_then(|sel| sel.get(name))
                            .map(|s| s.entry)
                    })
            },
            |m| {
                self.g
                    .imported_module(self.module, m)
                    .and_then(|target| self.g.items.get(target))
                    .and_then(|ns| ns.get(name))
                    .copied()
                    .filter(|e| e.is_pub)
            },
        );
        matches!(
            entry.map(|e| e.kind),
            Some(ItemKind::Fn(_) | ItemKind::GenericFn(_) | ItemKind::Extern(_))
        )
    }

    /// Resolve a `record` or `enum` `TypeId` silently (for associated function dispatch).
    fn resolve_type_target_silent(&self, qualifier: Option<&str>, name: &str) -> Option<TypeId> {
        let entry = qualifier.map_or_else(
            || {
                self.g
                    .items
                    .get(self.module)
                    .and_then(|ns| ns.get(name))
                    .copied()
                    .or_else(|| {
                        self.g
                            .selective_items
                            .get(self.module)
                            .and_then(|sel| sel.get(name))
                            .map(|s| s.entry)
                    })
            },
            |m| {
                self.g
                    .imported_module(self.module, m)
                    .and_then(|target| self.g.items.get(target))
                    .and_then(|ns| ns.get(name))
                    .copied()
            },
        )?;
        match entry.kind {
            ItemKind::Record(id) | ItemKind::Enum(id) => Some(id),
            ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                Some(TypeRef::Record(id) | TypeRef::Enum(id)) => Some(id),
                _ => None,
            },
            _ => None,
        }
    }

    fn arg_count(&mut self, args: &[Expr], want: usize, what: &str, span: Span) -> bool {
        if args.len() == want {
            return true;
        }
        self.d.error(
            "E0202",
            span,
            format!(
                "{what} expects {want} argument(s) but {} were supplied",
                args.len()
            ),
        );
        false
    }

    /// Lambda combinators on `List`/`Option`/`Result`, `ok_or`, and the JSON methods.
    fn special_method(
        &mut self,
        recv: Ck,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match recv.e.ty.clone() {
            TypeRef::List(elem) if method == "try_map" => {
                self.try_map(recv, &elem, args, exp, span)
            }
            TypeRef::List(elem) if LIST_HOFS.contains(&method) => {
                self.list_hof(recv, &elem, method, args, exp, span)
            }
            TypeRef::Option(inner) if OPTION_LAZY.contains(&method) => {
                self.option_lazy(recv, &inner, method, args, exp, span)
            }
            TypeRef::Result(ok, err) if RESULT_LAZY.contains(&method) => {
                self.result_lazy(recv, (*ok, *err), method, args, exp, span)
            }
            TypeRef::Option(inner) if method != "to_json" && method != "digest" => {
                self.option_hof(recv, *inner, method, args, exp, span)
            }
            TypeRef::Result(ok, err) if method != "to_json" && method != "digest" => {
                self.result_hof(recv, (*ok, *err), method, args, exp, span)
            }
            TypeRef::String if method == "parse_json" => self.parse_json(recv, args, exp, span),
            _ => self.json_encode(recv, method, args, span),
        }
    }

    #[allow(clippy::too_many_lines)]
    fn list_hof(
        &mut self,
        recv: Ck,
        elem: &TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`List.{method}`");
        let is_fold = method == "fold";
        if !self.arg_count(args, if is_fold { 2 } else { 1 }, &what, span) {
            return None;
        }
        let mut div = recv.div;
        let item = core::slice::from_ref(elem);
        let list_of = |t: TypeRef| TypeRef::List(bx(t));
        let (kind, ty) = match (method, args) {
            ("fold", [init, lambda]) => {
                let init = match exp {
                    Some(want) => self.expr_against(init, want),
                    None => self.expr(init, None),
                }?;
                div |= init.div;
                let acc_ty = init.e.ty.clone();
                let params = [acc_ty.clone(), elem.clone()];
                let (slots, body) = self.lambda(lambda, &params, Some(&acc_ty), None, &what)?;
                let [acc_slot, item_slot] = slots.as_slice() else {
                    return None;
                };
                (
                    HirListHofKind::Fold {
                        init: bx(init.e),
                        acc_slot: *acc_slot,
                        item_slot: *item_slot,
                        body: bx(body.e),
                    },
                    acc_ty,
                )
            }
            (_, [lambda]) => {
                let (want, hint): (Option<TypeRef>, Option<TypeRef>) = match method {
                    "filter" | "any" | "all" | "find" => (Some(TypeRef::Bool), None),
                    "map" => (
                        None,
                        match exp {
                            Some(TypeRef::List(u)) => Some((**u).clone()),
                            _ => None,
                        },
                    ),
                    "flat_map" => (None, exp.filter(|t| matches!(t, TypeRef::List(_))).cloned()),
                    _ => (None, None),
                };
                let (slots, body) =
                    self.lambda(lambda, item, want.as_ref(), hint.as_ref(), &what)?;
                let [item_slot] = slots.as_slice() else {
                    return None;
                };
                let item_slot = *item_slot;
                let body_ty = body.e.ty.clone();
                let body = bx(body.e);
                match method {
                    "map" => (HirListHofKind::Map { item_slot, body }, list_of(body_ty)),
                    "filter" => (
                        HirListHofKind::Filter { item_slot, body },
                        list_of(elem.clone()),
                    ),
                    "any" => (HirListHofKind::Any { item_slot, body }, TypeRef::Bool),
                    "all" => (HirListHofKind::All { item_slot, body }, TypeRef::Bool),
                    "find" => (
                        HirListHofKind::Find { item_slot, body },
                        TypeRef::Option(bx(elem.clone())),
                    ),
                    "flat_map" => {
                        if !matches!(body_ty, TypeRef::List(_)) {
                            let msg = format!(
                                "`flat_map` lambda must return a `List`, found `{}`",
                                self.display(&body_ty)
                            );
                            self.d.error("E0200", body.span, msg);
                            return None;
                        }
                        (HirListHofKind::FlatMap { item_slot, body }, body_ty)
                    }
                    "sort_by_key" => {
                        if !matches!(body_ty, TypeRef::Int | TypeRef::Float | TypeRef::String) {
                            let msg = format!(
                                "`sort_by_key` keys must be `Int`, `Float`, or `String`, found `{}`",
                                self.display(&body_ty)
                            );
                            self.d.error("E0204", body.span, msg);
                            return None;
                        }
                        (
                            HirListHofKind::SortByKey { item_slot, body },
                            list_of(elem.clone()),
                        )
                    }
                    _ => {
                        let key = match body_ty {
                            TypeRef::Int => MapKeyType::Int,
                            TypeRef::String => MapKeyType::String,
                            other => {
                                let msg = format!(
                                    "`group_by` keys must be `Int` or `String`, found `{}`",
                                    self.display(&other)
                                );
                                self.d.error("E0205", body.span, msg);
                                return None;
                            }
                        };
                        (
                            HirListHofKind::GroupBy { item_slot, body },
                            TypeRef::Map(key, bx(list_of(elem.clone()))),
                        )
                    }
                }
            }
            _ => return None,
        };
        Some(Ck::new(
            HirExprKind::ListHof {
                list: bx(recv.e),
                kind,
            },
            ty,
            span,
            div,
        ))
    }

    fn option_hof(
        &mut self,
        recv: Ck,
        inner: TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Option.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let mut div = recv.div;
        let (kind, ty) = if method == "ok_or" {
            let err = match exp {
                Some(TypeRef::Result(_, err_ty)) => self.expr_against(arg, err_ty),
                _ => self.expr(arg, None),
            }?;
            div |= err.div;
            let ty = TypeRef::Result(bx(inner), bx(err.e.ty.clone()));
            (HirOptionHofKind::OkOr { err: bx(err.e) }, ty)
        } else {
            let hint = match (method, exp) {
                ("map", Some(TypeRef::Option(u))) => Some((**u).clone()),
                ("and_then", Some(t @ TypeRef::Option(_))) => Some(t.clone()),
                _ => None,
            };
            let item = core::slice::from_ref(&inner);
            let (slots, body) = self.lambda(arg, item, None, hint.as_ref(), &what)?;
            let [val_slot] = slots.as_slice() else {
                return None;
            };
            let val_slot = *val_slot;
            let body_ty = body.e.ty.clone();
            let body = bx(body.e);
            if method == "map" {
                (
                    HirOptionHofKind::Map { val_slot, body },
                    TypeRef::Option(bx(body_ty)),
                )
            } else {
                if !matches!(body_ty, TypeRef::Option(_)) {
                    let msg = format!(
                        "`and_then` lambda must return an `Option`, found `{}`",
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.span, msg);
                    return None;
                }
                (HirOptionHofKind::AndThen { val_slot, body }, body_ty)
            }
        };
        Some(Ck::new(
            HirExprKind::OptionHof {
                opt: bx(recv.e),
                kind,
            },
            ty,
            span,
            div,
        ))
    }

    fn result_hof(
        &mut self,
        recv: Ck,
        (ok_ty, err_ty): (TypeRef, TypeRef),
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Result.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let (param, hint) = match (method, exp) {
            ("map", Some(TypeRef::Result(u, _))) => (&ok_ty, Some((**u).clone())),
            ("map_err", Some(TypeRef::Result(_, f))) => (&err_ty, Some((**f).clone())),
            ("map_err", _) => (&err_ty, None),
            ("and_then", Some(t @ TypeRef::Result(..))) => (&ok_ty, Some(t.clone())),
            _ => (&ok_ty, None),
        };
        let params = [param.clone()];
        let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
        let [slot] = slots.as_slice() else {
            return None;
        };
        let slot = *slot;
        let body_ty = body.e.ty.clone();
        let body = bx(body.e);
        let (kind, ty) = match method {
            "map" => (
                HirResultHofKind::Map {
                    val_slot: slot,
                    body,
                },
                TypeRef::Result(bx(body_ty), bx(err_ty)),
            ),
            "map_err" => (
                HirResultHofKind::MapErr {
                    err_slot: slot,
                    body,
                },
                TypeRef::Result(bx(ok_ty), bx(body_ty)),
            ),
            _ => {
                let fits = matches!(&body_ty, TypeRef::Result(_, e) if **e == err_ty);
                if !fits {
                    let msg = format!(
                        "`and_then` lambda must return `Result<_, {}>`, found `{}`",
                        self.display(&err_ty),
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.span, msg);
                    return None;
                }
                (
                    HirResultHofKind::AndThen {
                        val_slot: slot,
                        body,
                    },
                    body_ty,
                )
            }
        };
        Some(Ck::new(
            HirExprKind::ResultHof {
                res: bx(recv.e),
                kind,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// Lazy `Option` combinators lowered to a two-arm `match` (no closures; the fallback is
    /// evaluated only on the `None` branch).
    #[allow(clippy::too_many_lines)]
    fn option_lazy(
        &mut self,
        recv: Ck,
        inner: &TypeRef,
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Option.{method}`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let inner = inner.clone();
        let opt_ty = recv.e.ty.clone();
        let some = |slot: u32| {
            pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(slot, inner.clone(), span)],
                opt_ty.clone(),
                span,
            )
        };
        let (arms, ty) = match method {
            "unwrap_or_else" => {
                let (_, body) = self.lambda(arg, &[], Some(&inner), None, &what)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(some(v), None, local(v, inner.clone(), span)),
                        arm(pat_wild(opt_ty.clone(), span), None, body.e),
                    ],
                    inner.clone(),
                )
            }
            "ok_or_else" => {
                let hint = match exp {
                    Some(TypeRef::Result(_, err)) => Some((**err).clone()),
                    _ => None,
                };
                let (_, body) = self.lambda(arg, &[], None, hint.as_ref(), &what)?;
                let v = self.fresh_slot();
                let ty = TypeRef::Result(bx(inner.clone()), bx(body.e.ty.clone()));
                let ok = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, inner.clone(), span)],
                    ty.clone(),
                    span,
                );
                let err = variant(RESULT_TYPE_ID, 1, alloc::vec![body.e], ty.clone(), span);
                (
                    alloc::vec![
                        arm(some(v), None, ok),
                        arm(pat_wild(opt_ty.clone(), span), None, err),
                    ],
                    ty,
                )
            }
            "or_else" => {
                let (_, body) = self.lambda(arg, &[], Some(&opt_ty), None, &what)?;
                let v = self.fresh_slot();
                let again = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(v, inner.clone(), span)],
                    opt_ty.clone(),
                    span,
                );
                (
                    alloc::vec![
                        arm(some(v), None, again),
                        arm(pat_wild(opt_ty.clone(), span), None, body.e),
                    ],
                    opt_ty.clone(),
                )
            }
            "filter" => {
                let params = [inner.clone()];
                let (slots, body) = self.lambda(arg, &params, Some(&TypeRef::Bool), None, &what)?;
                let [v] = slots.as_slice() else {
                    return None;
                };
                let kept = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(*v, inner.clone(), span)],
                    opt_ty.clone(),
                    span,
                );
                let none = variant(OPTION_TYPE_ID, 0, Vec::new(), opt_ty.clone(), span);
                (
                    alloc::vec![
                        arm(some(*v), Some(body.e), kept),
                        arm(pat_wild(opt_ty.clone(), span), None, none),
                    ],
                    opt_ty.clone(),
                )
            }
            _ => {
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(some(v), None, local(v, inner.clone(), span)),
                        arm(
                            pat_wild(opt_ty.clone(), span),
                            None,
                            fail(message.e, inner.clone(), span),
                        ),
                    ],
                    inner.clone(),
                )
            }
        };
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(recv.e),
                arms,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// Lazy `Result` combinators and conversions lowered to a two-arm `match`.
    #[allow(clippy::too_many_lines)]
    fn result_lazy(
        &mut self,
        recv: Ck,
        (ok_ty, err_ty): (TypeRef, TypeRef),
        method: &str,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = format!("`Result.{method}`");
        let want_args = usize::from(!matches!(method, "ok" | "err"));
        if !self.arg_count(args, want_args, &what, span) {
            return None;
        }
        let res_ty = recv.e.ty.clone();
        let pat = |variant_idx: u8, slot: u32, ty: &TypeRef| {
            pat_variant(
                RESULT_TYPE_ID,
                variant_idx,
                alloc::vec![pat_bind(slot, ty.clone(), span)],
                res_ty.clone(),
                span,
            )
        };
        let wild = pat_wild(res_ty.clone(), span);
        let (arms, ty) = match (method, args) {
            ("unwrap_or_else", [arg]) => {
                let params = [err_ty.clone()];
                let (slots, body) = self.lambda(arg, &params, Some(&ok_ty), None, &what)?;
                let [e] = slots.as_slice() else {
                    return None;
                };
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, local(v, ok_ty.clone(), span)),
                        arm(pat(1, *e, &err_ty), None, body.e),
                    ],
                    ok_ty.clone(),
                )
            }
            ("or_else", [arg]) => {
                let hint = exp.filter(|t| matches!(t, TypeRef::Result(..))).cloned();
                let params = [err_ty.clone()];
                let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
                let [e] = slots.as_slice() else {
                    return None;
                };
                let body_ty = body.e.ty.clone();
                let fits = matches!(&body_ty, TypeRef::Result(o, _) if **o == ok_ty);
                if !fits && !body.div {
                    let msg = format!(
                        "`or_else` lambda must return `Result<{}, _>`, found `{}`",
                        self.display(&ok_ty),
                        self.display(&body_ty)
                    );
                    self.d.error("E0200", body.e.span, msg);
                    return None;
                }
                let v = self.fresh_slot();
                let again = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, ok_ty.clone(), span)],
                    body_ty.clone(),
                    span,
                );
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, again),
                        arm(pat(1, *e, &err_ty), None, body.e),
                    ],
                    body_ty,
                )
            }
            ("ok" | "err", []) => {
                let (idx, payload) = if method == "ok" {
                    (0, &ok_ty)
                } else {
                    (1, &err_ty)
                };
                let ty = TypeRef::Option(bx(payload.clone()));
                let v = self.fresh_slot();
                let some = variant(
                    OPTION_TYPE_ID,
                    1,
                    alloc::vec![local(v, payload.clone(), span)],
                    ty.clone(),
                    span,
                );
                let none = variant(OPTION_TYPE_ID, 0, Vec::new(), ty.clone(), span);
                (
                    alloc::vec![arm(pat(idx, v, payload), None, some), arm(wild, None, none)],
                    ty,
                )
            }
            ("context", [arg]) => {
                if err_ty != TypeRef::String {
                    let msg = format!(
                        "`context` requires `Result<_, String>`, found `{}`",
                        self.display(&res_ty)
                    );
                    self.d.error_hint(
                        "E0203",
                        span,
                        msg,
                        "convert the error first: `.map_err(|e| ...)`",
                    );
                    let _ = self.expr(arg, None);
                    return None;
                }
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                let e = self.fresh_slot();
                let ty = TypeRef::Result(bx(ok_ty.clone()), bx(TypeRef::String));
                let again = variant(
                    RESULT_TYPE_ID,
                    0,
                    alloc::vec![local(v, ok_ty.clone(), span)],
                    ty.clone(),
                    span,
                );
                let joined = HirExpr {
                    kind: HirExprKind::FString(alloc::vec![
                        message.e,
                        HirExpr {
                            kind: HirExprKind::String(String::from(": ")),
                            ty: TypeRef::String,
                            span,
                        },
                        local(e, TypeRef::String, span),
                    ]),
                    ty: TypeRef::String,
                    span,
                };
                let wrapped = variant(RESULT_TYPE_ID, 1, alloc::vec![joined], ty.clone(), span);
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, again),
                        arm(pat(1, e, &TypeRef::String), None, wrapped),
                    ],
                    ty,
                )
            }
            (_, [arg]) => {
                let message = self.expr_against(arg, &TypeRef::String)?;
                let v = self.fresh_slot();
                (
                    alloc::vec![
                        arm(pat(0, v, &ok_ty), None, local(v, ok_ty.clone(), span)),
                        arm(wild, None, fail(message.e, ok_ty.clone(), span)),
                    ],
                    ok_ty.clone(),
                )
            }
            _ => return None,
        };
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(recv.e),
                arms,
            },
            ty,
            span,
            recv.div,
        ))
    }

    /// `xs.try_map(|x| ...)` whose lambda returns `Result<U, E>` or `Option<U>`, lowered to a
    /// loop that stops at the first `Err`/`None`.
    #[allow(clippy::too_many_lines)]
    fn try_map(
        &mut self,
        recv: Ck,
        elem: &TypeRef,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let what = String::from("`List.try_map`");
        let [arg] = args else {
            self.arg_count(args, 1, &what, span);
            return None;
        };
        let hint = match exp {
            Some(TypeRef::Result(list, err)) => match &**list {
                TypeRef::List(u) => Some(TypeRef::Result(u.clone(), err.clone())),
                _ => None,
            },
            Some(TypeRef::Option(list)) => match &**list {
                TypeRef::List(u) => Some(TypeRef::Option(u.clone())),
                _ => None,
            },
            _ => None,
        };
        let params = [elem.clone()];
        let (slots, body) = self.lambda(arg, &params, None, hint.as_ref(), &what)?;
        let [item_slot] = slots.as_slice() else {
            return None;
        };
        let body_ty = body.e.ty.clone();
        let (value_ty, err_ty) = match &body_ty {
            TypeRef::Result(u, e) => ((**u).clone(), Some((**e).clone())),
            TypeRef::Option(u) => ((**u).clone(), None),
            other => {
                let msg = format!(
                    "`try_map` lambda must return a `Result` or `Option`, found `{}`",
                    self.display(other)
                );
                self.d.error("E0200", body.e.span, msg);
                return None;
            }
        };
        let list_ty = TypeRef::List(bx(value_ty.clone()));
        let out = self.fresh_slot();
        let failed = self.fresh_slot();
        let v = self.fresh_slot();
        let unit = |kind: HirExprKind| HirExpr {
            kind,
            ty: TypeRef::Unit,
            span,
        };
        let stmt = |kind: HirStmtKind| HirStmt { kind, span };
        let place = |slot: u32, ty: TypeRef| HirLValue {
            root_slot: slot,
            steps: Vec::new(),
            ty,
            span,
        };
        let push = unit(HirExprKind::MutMethod {
            target: place(out, list_ty.clone()),
            op: bx(HirMutOp::ListPush(local(v, value_ty.clone(), span))),
        });
        let (failed_ty, failed_init, ok_pat, fail_arm, ty, tail) = if let Some(err_ty) = &err_ty {
            let failed_ty = TypeRef::Option(bx(err_ty.clone()));
            let e = self.fresh_slot();
            let e2 = self.fresh_slot();
            let ok_pat = pat_variant(
                RESULT_TYPE_ID,
                0,
                alloc::vec![pat_bind(v, value_ty, span)],
                body_ty.clone(),
                span,
            );
            let err_pat = pat_variant(
                RESULT_TYPE_ID,
                1,
                alloc::vec![pat_bind(e, err_ty.clone(), span)],
                body_ty,
                span,
            );
            let record = variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![local(e, err_ty.clone(), span)],
                failed_ty.clone(),
                span,
            );
            let fail_body = unit(HirExprKind::Block(HirBlock {
                stmts: alloc::vec![
                    stmt(HirStmtKind::Assign {
                        target: place(failed, failed_ty.clone()),
                        op: AssignOp::Assign,
                        value: record,
                    }),
                    stmt(HirStmtKind::Break),
                ],
                tail: None,
                ty: TypeRef::Unit,
                span,
            }));
            let ty = TypeRef::Result(bx(list_ty.clone()), bx(err_ty.clone()));
            let some_e2 = pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(e2, err_ty.clone(), span)],
                failed_ty.clone(),
                span,
            );
            let tail = HirExpr {
                kind: HirExprKind::Match {
                    scrutinee: bx(local(failed, failed_ty.clone(), span)),
                    arms: alloc::vec![
                        arm(
                            some_e2,
                            None,
                            variant(
                                RESULT_TYPE_ID,
                                1,
                                alloc::vec![local(e2, err_ty.clone(), span)],
                                ty.clone(),
                                span,
                            ),
                        ),
                        arm(
                            pat_wild(failed_ty.clone(), span),
                            None,
                            variant(
                                RESULT_TYPE_ID,
                                0,
                                alloc::vec![local(out, list_ty.clone(), span)],
                                ty.clone(),
                                span,
                            ),
                        ),
                    ],
                },
                ty: ty.clone(),
                span,
            };
            let init = variant(OPTION_TYPE_ID, 0, Vec::new(), failed_ty.clone(), span);
            (
                failed_ty,
                init,
                ok_pat,
                arm(err_pat, None, fail_body),
                ty,
                tail,
            )
        } else {
            let ok_pat = pat_variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![pat_bind(v, value_ty, span)],
                body_ty.clone(),
                span,
            );
            let set = HirExpr {
                kind: HirExprKind::Bool(true),
                ty: TypeRef::Bool,
                span,
            };
            let fail_body = unit(HirExprKind::Block(HirBlock {
                stmts: alloc::vec![
                    stmt(HirStmtKind::Assign {
                        target: place(failed, TypeRef::Bool),
                        op: AssignOp::Assign,
                        value: set,
                    }),
                    stmt(HirStmtKind::Break),
                ],
                tail: None,
                ty: TypeRef::Unit,
                span,
            }));
            let ty = TypeRef::Option(bx(list_ty.clone()));
            let none = variant(OPTION_TYPE_ID, 0, Vec::new(), ty.clone(), span);
            let some = variant(
                OPTION_TYPE_ID,
                1,
                alloc::vec![local(out, list_ty.clone(), span)],
                ty.clone(),
                span,
            );
            let tail = HirExpr {
                kind: HirExprKind::If {
                    cond: bx(local(failed, TypeRef::Bool, span)),
                    then_block: HirBlock {
                        stmts: Vec::new(),
                        tail: Some(bx(none)),
                        ty: ty.clone(),
                        span,
                    },
                    else_expr: Some(bx(some)),
                },
                ty: ty.clone(),
                span,
            };
            let init = HirExpr {
                kind: HirExprKind::Bool(false),
                ty: TypeRef::Bool,
                span,
            };
            (
                TypeRef::Bool,
                init,
                ok_pat,
                arm(pat_wild(body_ty, span), None, fail_body),
                ty,
                tail,
            )
        };
        let _ = failed_ty;
        let step = unit(HirExprKind::Match {
            scrutinee: bx(body.e),
            arms: alloc::vec![arm(ok_pat, None, push), fail_arm],
        });
        let empty = HirExpr {
            kind: HirExprKind::List(Vec::new()),
            ty: list_ty,
            span,
        };
        let block = HirBlock {
            stmts: alloc::vec![
                stmt(HirStmtKind::Let {
                    slot: Some(out),
                    value: empty,
                }),
                stmt(HirStmtKind::Let {
                    slot: Some(failed),
                    value: failed_init,
                }),
                stmt(HirStmtKind::ForList {
                    item_slot: *item_slot,
                    list: recv.e,
                    body: HirBlock {
                        stmts: alloc::vec![stmt(HirStmtKind::Expr(step))],
                        tail: None,
                        ty: TypeRef::Unit,
                        span,
                    },
                }),
            ],
            tail: Some(bx(tail)),
            ty: ty.clone(),
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), ty, span, recv.div))
    }

    // ----- typed JSON ---------------------------------------------------------------------

    /// Why `ty` cannot round-trip through canonical JSON, if it cannot.
    fn json_problem(&self, ty: &TypeRef) -> Option<String> {
        find_in_type(self.g, ty, |node| match node {
            TypeRef::Map(MapKeyType::Int, _) => Some(String::from(
                "maps with `Int` keys have no JSON object form",
            )),
            TypeRef::Option(inner) => match &**inner {
                TypeRef::Unit => Some(String::from(
                    "`Option<Unit>` is ambiguous in JSON (`None` and `Some(())` are both `null`)",
                )),
                TypeRef::Option(_) => Some(String::from(
                    "nested `Option<Option<_>>` is ambiguous in JSON",
                )),
                _ => None,
            },
            _ => None,
        })
    }

    /// Report `E0320` unless `ty` is JSON-encodable.
    fn require_json(&mut self, ty: &TypeRef, span: Span) -> bool {
        let Some(reason) = self.json_problem(ty) else {
            return true;
        };
        let msg = format!(
            "type `{}` cannot be converted to or from JSON: {reason}",
            self.display(ty)
        );
        self.d.error("E0320", span, msg);
        false
    }

    /// `text.parse_json()`: decode into the `T` of the expected `Result<T, String>`.
    fn parse_json(
        &mut self,
        recv: Ck,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if !self.arg_count(args, 0, "method `parse_json`", span) {
            return None;
        }
        let target = match exp {
            Some(TypeRef::Result(t, e)) if **e == TypeRef::String => (**t).clone(),
            Some(other) => {
                let msg = format!(
                    "`parse_json()` produces `Result<T, String>`, but `{}` is expected",
                    self.display(other)
                );
                self.d.error("E0200", span, msg);
                return None;
            }
            None => {
                self.d.error_hint(
                    "E0201",
                    span,
                    "cannot infer the target type of `parse_json()`",
                    "annotate it, e.g. `let p: Result<Point, String> = s.parse_json()` or `let p: Point = s.parse_json()?`",
                );
                return None;
            }
        };
        if !self.require_json(&target, span) {
            return None;
        }
        let ty = TypeRef::Result(bx(target.clone()), bx(TypeRef::String));
        let decode = HirExpr {
            kind: HirExprKind::JsonDecode {
                target_ty: target.clone(),
                input: bx(recv.e),
            },
            ty: ty.clone(),
            span,
        };
        if !carries_refined_fields(self.g, &target) {
            return Some(Ck::new(decode.kind, ty, span, recv.div));
        }
        // Decoded data never went through a construction: reject it (as an `Err`) unless
        // every refined record field inside it holds.
        let slot = self.fresh_slot();
        let Some(clause) = self.refined_fields_clause(slot, &ty, span) else {
            return Some(Ck::new(decode.kind, ty, span, recv.div));
        };
        self.decode_slots.insert(slot);
        let message = format!(
            "JSON value does not satisfy the refined fields of `{}`",
            self.display(&target)
        );
        let rejected = HirExpr {
            kind: HirExprKind::VariantInit {
                type_id: RESULT_TYPE_ID,
                variant_idx: 1,
                args: alloc::vec![HirExpr {
                    kind: HirExprKind::String(message),
                    ty: TypeRef::String,
                    span,
                }],
            },
            ty: ty.clone(),
            span,
        };
        let pick = HirExpr {
            kind: HirExprKind::If {
                cond: bx(clause.cond),
                then_block: HirBlock {
                    stmts: Vec::new(),
                    tail: Some(bx(HirExpr {
                        kind: HirExprKind::Local(slot),
                        ty: ty.clone(),
                        span,
                    })),
                    ty: ty.clone(),
                    span,
                },
                else_expr: Some(bx(rejected)),
            },
            ty: ty.clone(),
            span,
        };
        let block = HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value: decode,
                },
                span,
            }],
            tail: Some(bx(pick)),
            ty: ty.clone(),
            span,
        };
        Some(Ck::new(HirExprKind::Block(block), ty, span, recv.div))
    }

    /// `value.to_json()` and `value.digest()`.
    fn json_encode(&mut self, recv: Ck, method: &str, args: &[Expr], span: Span) -> Option<Ck> {
        let what = format!("method `{method}`");
        if !self.arg_count(args, 0, &what, span) {
            return None;
        }
        let value_ty = recv.e.ty.clone();
        if !self.require_json(&value_ty, span) {
            return None;
        }
        let value = bx(recv.e);
        let kind = if method == "digest" {
            HirExprKind::Digest { value_ty, value }
        } else {
            HirExprKind::JsonEncode { value_ty, value }
        };
        Some(Ck::new(kind, TypeRef::String, span, recv.div))
    }

    fn unary(
        &mut self,
        op: UnaryOp,
        inner: &Expr,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        match op {
            UnaryOp::Neg => {
                match inner.kind {
                    ExprKind::Int(n) => {
                        if let Some(value) = n.checked_neg() {
                            return Some(Ck::new(
                                HirExprKind::Int(value),
                                TypeRef::Int,
                                span,
                                false,
                            ));
                        }
                    }
                    ExprKind::Float(f) if f.is_finite() => {
                        return Some(Ck::new(HirExprKind::Float(-f), TypeRef::Float, span, false));
                    }
                    _ => {}
                }
                let hint = exp.filter(|t| matches!(t, TypeRef::Int | TypeRef::Float));
                let checked = self.expr(inner, hint)?;
                if !matches!(checked.e.ty, TypeRef::Int | TypeRef::Float) && !checked.div {
                    let msg = format!("cannot negate `{}`", self.display(&checked.e.ty));
                    self.d.error("E0204", span, msg);
                    return None;
                }
                let ty = checked.e.ty.clone();
                Some(Ck::new(
                    HirExprKind::Unary {
                        op,
                        expr: bx(checked.e),
                    },
                    ty,
                    span,
                    checked.div,
                ))
            }
            UnaryOp::Not => {
                let checked = self.expr_against(inner, &TypeRef::Bool)?;
                Some(Ck::new(
                    HirExprKind::Unary {
                        op,
                        expr: bx(checked.e),
                    },
                    TypeRef::Bool,
                    span,
                    checked.div,
                ))
            }
        }
    }

    /// Check two operands that must share one type; returns them in source order.
    fn same_operands(&mut self, left: &Expr, right: &Expr) -> Option<(Ck, Ck)> {
        if self.needs_context(left) && !self.needs_context(right) {
            let r = self.expr(right, None);
            let l = match &r {
                Some(r) if !r.div => self.expr_against(left, &r.e.ty),
                _ => self.expr(left, None),
            };
            return l.zip(r);
        }
        let l = self.expr(left, None);
        let r = match &l {
            Some(l) if !l.div => self.expr_against(right, &l.e.ty),
            _ => self.expr(right, None),
        };
        l.zip(r)
    }

    fn binary(&mut self, op: BinOp, left: &Expr, right: &Expr, span: Span) -> Option<Ck> {
        let mk = |l: Ck, r: Ck, ty: TypeRef, div: bool| {
            Some(Ck::new(
                HirExprKind::Binary {
                    op,
                    left: bx(l.e),
                    right: bx(r.e),
                },
                ty,
                span,
                div,
            ))
        };
        match op {
            BinOp::And | BinOp::Or => {
                let l = self.expr_against(left, &TypeRef::Bool);
                let r = self.expr_against(right, &TypeRef::Bool);
                let (l, r) = l.zip(r)?;
                let div = l.div;
                mk(l, r, TypeRef::Bool, div)
            }
            BinOp::Range | BinOp::RangeInclusive => {
                self.d.error(
                    "E0204",
                    span,
                    "range expressions are only valid in a `for` loop header",
                );
                None
            }
            _ => {
                let (l, r) = self.same_operands(left, right)?;
                let div = l.div || r.div;
                let operand_ty = if l.div {
                    r.e.ty.clone()
                } else {
                    l.e.ty.clone()
                };
                let allowed = match op {
                    BinOp::Eq | BinOp::NotEq => true,
                    BinOp::Lt | BinOp::LtEq | BinOp::Gt | BinOp::GtEq | BinOp::Add => {
                        matches!(operand_ty, TypeRef::Int | TypeRef::Float | TypeRef::String)
                    }
                    BinOp::Sub | BinOp::Mul | BinOp::Div => {
                        matches!(operand_ty, TypeRef::Int | TypeRef::Float)
                    }
                    BinOp::Rem => operand_ty == TypeRef::Int,
                    BinOp::And | BinOp::Or | BinOp::Range | BinOp::RangeInclusive => false,
                };
                if !allowed && !div {
                    let msg = format!(
                        "operator `{}` is not defined for `{}`",
                        binop_str(op),
                        self.display(&operand_ty)
                    );
                    if op == BinOp::Add && matches!(operand_ty, TypeRef::List(_)) {
                        self.d.report(list_concat_diag(
                            self.d.sources,
                            msg,
                            span,
                            left.span,
                            right.span,
                        ));
                    } else {
                        self.d.error("E0204", span, msg);
                    }
                    return None;
                }
                let ty = match op {
                    BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => operand_ty,
                    _ => TypeRef::Bool,
                };
                mk(l, r, ty, div)
            }
        }
    }

    fn method_call(
        &mut self,
        receiver: &Expr,
        method: &str,
        method_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if let ExprKind::Ident(module) = &receiver.kind
            && self.is_module_ref(module)
        {
            return self.call_item(Some(module), method, method_span, args, exp, span);
        }
        // Smart constructor of a refined type: `Percent.of(x)` / `mod.Percent.of(x)`.
        if method == "of"
            && let Some(refine) = self.refined_receiver(receiver)
        {
            return self.refined_of(refine, args, span);
        }
        // Associated function call: `TypeName.method(...)` or `mod.TypeName.method(...)`.
        if let Some((type_id, type_label)) = self.try_associated_type_receiver(receiver) {
            return self.call_associated_method(
                type_id,
                &type_label,
                method,
                method_span,
                args,
                exp,
                span,
            );
        }
        if MUT_METHODS.contains(&method) && !self.receiver_has_user_method(receiver, method) {
            return self.mut_method(receiver, method, method_span, args, exp, span);
        }
        let recv = self.expr(receiver, None)?;
        if let TypeRef::Record(id) | TypeRef::Enum(id) = recv.e.ty
            && self.g.find_method(id, method).is_some()
        {
            return self.call_instance_method(recv, id, method, method_span, args, exp, span);
        }
        if is_special_method(&recv.e.ty, method) {
            return self.special_method(recv, method, args, exp, span);
        }
        let sig = method_sig(&recv.e.ty, method).or_else(|| {
            self.in_std_module()
                .then(|| std_intrinsic_sig(&recv.e.ty, method))
                .flatten()
        });
        let Some((kind, params, ret)) = sig else {
            let msg = format!(
                "type `{}` has no method `{method}`",
                self.display(&recv.e.ty)
            );
            if method == "join" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d
                    .error_hint("E0203", method_span, msg, "`join` requires `List<String>`");
            } else if method == "sort" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d.error_hint(
                    "E0203",
                    method_span,
                    msg,
                    "`sort` requires `List<Int>`, `List<Float>`, or `List<String>`; use `sort_by_key`",
                );
            } else if method == "to_utf8" && matches!(recv.e.ty, TypeRef::List(_)) {
                self.d
                    .error_hint("E0203", method_span, msg, "`to_utf8` requires `List<Int>`");
            } else {
                let mut names: Vec<&str> = method_names(&recv.e.ty);
                if let TypeRef::Record(id) | TypeRef::Enum(id) = recv.e.ty {
                    names.extend(self.g.visible_method_names(self.module, id));
                }
                let diag =
                    Diagnostic::error("E0203", method_span, msg).with_label("unknown method");
                self.d
                    .report(with_suggestion(diag, method, names, Some(method_span)));
            }
            return None;
        };
        let what = format!("method `{method}`");
        let (mut hir_args, args_div) = self.args_against(args, &params, &what, span)?;
        let div = recv.div || args_div;
        let kind = match kind {
            MethodKind::Case(case) => HirExprKind::CallFn {
                func_idx: self.mono?.borrow_mut().case_helper(case, span)?,
                args: alloc::vec![recv.e],
            },
            MethodKind::ListLen => HirExprKind::ListLen(bx(recv.e)),
            MethodKind::MapLen => HirExprKind::MapLen(bx(recv.e)),
            MethodKind::Builtin(builtin) => {
                hir_args.insert(0, recv.e);
                HirExprKind::CallBuiltin {
                    builtin,
                    args: hir_args,
                }
            }
        };
        Some(Ck::new(kind, ret, span, div))
    }

    /// Check whether `receiver` is a type name (`TypeName` or `mod.TypeName`) for an associated
    /// function call (`TypeName.method(...)` / `mod.TypeName.method(...)`).
    fn try_associated_type_receiver(&mut self, receiver: &Expr) -> Option<(TypeId, String)> {
        match &receiver.kind {
            ExprKind::Ident(tname) if self.local(tname).is_none() => {
                let id = self.resolve_type_target_silent(None, tname)?;
                let origin = self.g.item_origin(self.module, None, tname);
                let kind = self
                    .g
                    .items
                    .get(origin)
                    .and_then(|ns| ns.get(tname.as_str()))
                    .map(|e| e.kind);
                if let Some(k) = kind {
                    self.record_item(receiver.span, origin, tname, k);
                }
                Some((id, tname.clone()))
            }
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                let ExprKind::Ident(m) = &target.kind else {
                    return None;
                };
                if !self.is_module_ref(m) {
                    return None;
                }
                let target_mod = self.g.imported_module(self.module, m)?;
                let entry = self.g.items.get(target_mod)?.get(field.as_str()).copied()?;
                let id = match entry.kind {
                    ItemKind::Record(id) | ItemKind::Enum(id) => id,
                    ItemKind::TypeAlias(idx) => match self.g.alias_type(idx) {
                        Some(TypeRef::Record(id) | TypeRef::Enum(id)) => id,
                        _ => return None,
                    },
                    _ => return None,
                };
                if !entry.is_pub {
                    self.d.error_hint(
                        "E0102",
                        *field_span,
                        format!("type `{m}.{field}` is private"),
                        format!("mark `{field}` as `pub` in module `{m}`"),
                    );
                    return None;
                }
                self.record_item(*field_span, target_mod, field, entry.kind);
                Some((id, format!("{m}.{field}")))
            }
            _ => None,
        }
    }

    /// Check whether `receiver` is a local or expression of a user `record`/`enum` type that
    /// declares its own method named `method` (so user `impl` methods named `push`/`insert`
    /// are not hijacked by `List`/`Map` COW mutation dispatch).
    fn receiver_has_user_method(&self, receiver: &Expr, method: &str) -> bool {
        if let ExprKind::Ident(root) = &receiver.kind
            && let Some(local) = self.local(root)
            && let Some(TypeRef::Record(id) | TypeRef::Enum(id)) = &local.ty
        {
            return self.g.find_method(*id, method).is_some();
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn call_associated_method(
        &mut self,
        type_id: TypeId,
        type_label: &str,
        method: &str,
        method_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let Some(entry) = self.g.find_method(type_id, method).cloned() else {
            let names = self.g.visible_method_names(self.module, type_id);
            let diag = Diagnostic::error(
                "E0203",
                method_span,
                format!("type `{type_label}` has no associated function `{method}`"),
            )
            .with_label("unknown associated function");
            self.d
                .report(with_suggestion(diag, method, names, Some(method_span)));
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        };
        if entry.module != self.module && !entry.is_pub {
            self.d.error_hint(
                "E0102",
                method_span,
                format!("method `{type_label}.{method}` is private"),
                format!("mark `fn {method}` as `pub` in its `impl` block"),
            );
            return None;
        }
        if entry.has_self {
            self.d.error_hint(
                "E0204",
                method_span,
                format!(
                    "method `{type_label}.{method}` takes `self` and cannot be called on the type"
                ),
                format!("call it on a value instead: `value.{method}(...)`"),
            );
            return None;
        }
        self.dispatch_impl_method(&entry, None, args, exp, span)
    }

    #[allow(clippy::too_many_arguments)]
    fn call_instance_method(
        &mut self,
        recv: Ck,
        type_id: TypeId,
        method: &str,
        method_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let entry = self.g.find_method(type_id, method)?.clone();
        let type_label = self.display(&recv.e.ty);
        if entry.module != self.module && !entry.is_pub {
            self.d.error_hint(
                "E0102",
                method_span,
                format!("method `{type_label}.{method}` is private"),
                format!("mark `fn {method}` as `pub` in its `impl` block"),
            );
            return None;
        }
        if !entry.has_self {
            self.d.error_hint(
                "E0204",
                method_span,
                format!("`{type_label}.{method}` is an associated function without `self`"),
                format!("call it on the type instead: `{type_label}.{method}(...)`"),
            );
            return None;
        }
        self.dispatch_impl_method(&entry, Some(recv), args, exp, span)
    }

    fn dispatch_impl_method(
        &mut self,
        entry: &ImplMethodEntry<'_>,
        self_recv: Option<Ck>,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        if let Some(fn_idx) = entry.fn_idx {
            let f = self.g.fns.get(usize::try_from(fn_idx).ok()?)?;
            if !f.sig_ok {
                return None;
            }
            let what = format!("method `{}`", entry.name);
            let param_slice = if self_recv.is_some() {
                f.sig.params.get(1..).unwrap_or(&[])
            } else {
                f.sig.params.as_slice()
            };
            let (mut hir_args, args_div) = self.args_against(args, param_slice, &what, span)?;
            let mut div = args_div;
            if let Some(recv) = self_recv {
                div |= recv.div;
                hir_args.insert(0, recv.e);
            }
            return Some(Ck::new(
                HirExprKind::CallFn {
                    func_idx: fn_idx,
                    args: hir_args,
                },
                f.sig.ret.clone(),
                span,
                div,
            ));
        }
        if let Some(gen_idx) = entry.generic_idx {
            let gen_entry = self.g.generic_methods.get(usize::try_from(gen_idx).ok()?)?;
            return self.call_generic_common(
                GenericKey::Method(gen_idx),
                gen_entry.module,
                &gen_entry.qualified_name,
                &gen_entry.name,
                &gen_entry.type_params,
                &gen_entry.decl.params,
                gen_entry.decl.ret_ty.as_ref(),
                gen_entry.caps.clone(),
                self_recv,
                args,
                exp,
                span,
            );
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn mut_method(
        &mut self,
        receiver: &Expr,
        method: &str,
        method_span: Span,
        args: &[Expr],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let Some((root, root_span, steps)) = expr_path(receiver) else {
            let recv = self.expr(receiver, None)?;
            if let TypeRef::Record(id) | TypeRef::Enum(id) = recv.e.ty
                && self.g.find_method(id, method).is_some()
            {
                return self.call_instance_method(recv, id, method, method_span, args, exp, span);
            }
            if mut_method_sig(&recv.e.ty, method).is_some() {
                self.d.error_hint(
                    "E0210",
                    receiver.span,
                    format!("cannot call mutating method `{method}` on a temporary value"),
                    "bind it with `let mut` first",
                );
            } else {
                let msg = format!(
                    "type `{}` has no method `{method}`",
                    self.display(&recv.e.ty)
                );
                self.d.error("E0203", method_span, msg);
            }
            return None;
        };
        let (place, mutable) = self.lvalue(root, root_span, &steps, receiver.span)?;
        let Some((params, ret)) = mut_method_sig(&place.ty, method) else {
            if let TypeRef::Record(id) | TypeRef::Enum(id) = place.ty
                && self.g.find_method(id, method).is_some()
            {
                let recv = self.expr(receiver, None)?;
                return self.call_instance_method(recv, id, method, method_span, args, exp, span);
            }
            let msg = format!(
                "type `{}` has no method `{method}`",
                self.display(&place.ty)
            );
            self.d.error("E0203", method_span, msg);
            return None;
        };
        if !mutable {
            self.d.error_hint(
                "E0210",
                receiver.span,
                format!("cannot mutate immutable binding `{root}` with `{method}`"),
                format!("declare it with `let mut {root}`"),
            );
            return None;
        }
        let what = format!("method `{method}`");
        let (hir_args, div) = self.args_against(args, &params, &what, span)?;
        let mut it = hir_args.into_iter();
        let op = match method {
            "push" => HirMutOp::ListPush(it.next()?),
            "pop" => HirMutOp::ListPop,
            "set" => HirMutOp::ListSet {
                index: it.next()?,
                value: it.next()?,
            },
            "insert" => HirMutOp::MapInsert {
                key: it.next()?,
                value: it.next()?,
            },
            _ => HirMutOp::MapRemove { key: it.next()? },
        };
        Some(Ck::new(
            HirExprKind::MutMethod {
                target: place,
                op: bx(op),
            },
            ret,
            span,
            div,
        ))
    }

    fn try_expr(&mut self, inner: &Expr, exp: Option<&TypeRef>, span: Span) -> Option<Ck> {
        if self.pred_ctx {
            self.d.error(
                "E0313",
                span,
                "`?` cannot leave a refinement predicate or contract clause",
            );
            let _ = self.expr(inner, None);
            return None;
        }
        if self.lambda_floor.is_some() {
            self.d
                .error("E0313", span, "`?` cannot leave a lambda body");
            let _ = self.expr(inner, None);
            return None;
        }
        // `let p: T = e?` gives `e` the context `Result<T, E>` (or `Option<T>`) of the
        // enclosing function, so context-typed forms such as `parse_json()` infer `T`.
        let hint = match (exp, &self.ret) {
            (Some(t), TypeRef::Result(_, err)) => Some(TypeRef::Result(bx(t.clone()), err.clone())),
            (Some(t), TypeRef::Option(_)) => Some(TypeRef::Option(bx(t.clone()))),
            _ => None,
        };
        let checked = self.expr(inner, hint.as_ref())?;
        match (checked.e.ty.clone(), self.ret.clone()) {
            (TypeRef::Option(value), TypeRef::Option(_)) => Some(Ck::new(
                HirExprKind::TryOption(bx(checked.e)),
                *value,
                span,
                checked.div,
            )),
            (TypeRef::Result(value, err), TypeRef::Result(_, ret_err)) => {
                if err != ret_err {
                    let msg = format!(
                        "`?` error type `{}` does not match the function's error type `{}`",
                        self.display(&err),
                        self.display(&ret_err)
                    );
                    let mut diag = Diagnostic::error("E0220", span, msg)
                        .with_label(format!("this has error type `{}`", self.display(&err)))
                        .with_hint(format!(
                            "convert the error before `?`: `.map_err(|e| ...)?` producing `{}`",
                            self.display(&ret_err)
                        ));
                    if let Some(ret_span) = self.ret_span {
                        diag = diag.with_secondary_label(
                            ret_span,
                            format!("function returns error type `{}`", self.display(&ret_err)),
                        );
                    }
                    self.d.report(diag);
                    return None;
                }
                Some(Ck::new(
                    HirExprKind::TryResult(bx(checked.e)),
                    *value,
                    span,
                    checked.div,
                ))
            }
            (TypeRef::Option(_), ret) => {
                let msg = format!(
                    "`?` on an `Option` requires the function to return `Option`, but it returns `{}`",
                    self.display(&ret)
                );
                self.d.error("E0220", span, msg);
                None
            }
            (TypeRef::Result(..), ret) => {
                let msg = format!(
                    "`?` on a `Result` requires the function to return `Result`, but it returns `{}`",
                    self.display(&ret)
                );
                self.d.error("E0220", span, msg);
                None
            }
            (other, _) => {
                let msg = format!(
                    "`?` requires an `Option` or `Result`, found `{}`",
                    self.display(&other)
                );
                self.d.error("E0220", span, msg);
                None
            }
        }
    }

    fn if_expr(
        &mut self,
        cond: &Expr,
        then_block: &Block,
        else_expr: Option<&Expr>,
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let cond = self.expr_against(cond, &TypeRef::Bool);
        let Some(else_expr) = else_expr else {
            let then = self.block_against(then_block, &TypeRef::Unit);
            let cond = cond?;
            let (then, _) = then?;
            return Some(Ck::new(
                HirExprKind::If {
                    cond: bx(cond.e),
                    then_block: then,
                    else_expr: None,
                },
                TypeRef::Unit,
                span,
                cond.div,
            ));
        };
        let (then, els, ty) = if let Some(want) = exp {
            let then = self.block_against(then_block, want);
            let els = self.expr_against(else_expr, want);
            (then, els, want.clone())
        } else if then_block.tail.as_deref().is_some_and(needs_type_hint_deep)
            && !needs_type_hint_deep(else_expr)
        {
            // `if c { [] } else { xs }`: the else branch fixes the type.
            let els = self.expr(else_expr, None);
            let ty = els.as_ref().map_or(TypeRef::Unit, |e| e.e.ty.clone());
            let then = self.block_against(then_block, &ty);
            (then, els, ty)
        } else {
            let then = self.block(then_block, None);
            if let Some((then_hir, false)) = &then {
                let ty = then_hir.ty.clone();
                let els = self.expr_against(else_expr, &ty);
                (then, els, ty)
            } else {
                let els = self.expr(else_expr, None);
                let ty = els.as_ref().map_or(TypeRef::Unit, |e| e.e.ty.clone());
                (then, els, ty)
            }
        };
        let cond = cond?;
        let (mut then, then_div) = then?;
        let mut els = els?;
        if then_div {
            then.ty = ty.clone();
        }
        if els.div {
            els.e.ty = ty.clone();
        }
        let div = cond.div || (then_div && els.div);
        Some(Ck::new(
            HirExprKind::If {
                cond: bx(cond.e),
                then_block: then,
                else_expr: Some(bx(els.e)),
            },
            ty,
            span,
            div,
        ))
    }

    fn match_expr(
        &mut self,
        scrutinee: &Expr,
        arms: &[MatchArm],
        exp: Option<&TypeRef>,
        span: Span,
    ) -> Option<Ck> {
        let scrut = self.expr(scrutinee, None)?;
        let scrut_ty = scrut.e.ty.clone();
        let mut result_ty: Option<TypeRef> = exp.cloned();
        let mut ok = true;
        let mut all_div = true;
        let mut hir_arms = Vec::with_capacity(arms.len());
        // A later arm can supply the type of an earlier empty literal.
        let seed = result_ty
            .is_none()
            .then(|| arms.iter().position(|arm| !needs_type_hint_deep(&arm.body)))
            .flatten()
            .unwrap_or(0);
        let first = arms.get(seed);
        for arm in first.into_iter().chain(
            arms.iter()
                .enumerate()
                .filter_map(|(i, arm)| (i != seed).then_some(arm)),
        ) {
            self.scopes.push(BTreeMap::new());
            let mut names = BTreeSet::new();
            let pattern = self.pattern(&arm.pattern, &scrut_ty, &mut names);
            let guard = arm
                .guard
                .as_ref()
                .map(|guard| self.expr_against(guard, &TypeRef::Bool));
            let guard_ok = !matches!(guard, Some(None));
            let guard = guard.flatten().map(|g| g.e);
            let body = match &result_ty {
                Some(want) => self.expr_against(&arm.body, want),
                None => self.expr(&arm.body, None),
            };
            self.pop_scope();
            match (pattern, body) {
                (Some(pattern), Some(mut body)) if guard_ok => {
                    if body.div {
                        if let Some(want) = &result_ty {
                            body.e.ty = want.clone();
                        }
                    } else {
                        all_div = false;
                        if result_ty.is_none() {
                            result_ty = Some(body.e.ty.clone());
                        }
                    }
                    hir_arms.push(HirMatchArm {
                        pattern,
                        guard,
                        body: body.e,
                        span: arm.span,
                    });
                }
                (_, body) => {
                    if body.is_some_and(|b| !b.div) {
                        all_div = false;
                    }
                    ok = false;
                }
            }
        }
        if !ok {
            return None;
        }
        // Match priority and runtime evaluation follow source order.
        if let Some(prefix) = hir_arms.get_mut(..=seed) {
            prefix.rotate_left(1);
        }
        let ty = result_ty.unwrap_or(TypeRef::Unit);
        for arm in &mut hir_arms {
            if arm.body.ty != ty {
                // Only diverging arms checked before the result type was known can differ.
                arm.body.ty = ty.clone();
            }
        }
        let exhaustive = self.check_exhaustive(&scrut_ty, &hir_arms, span);
        if !exhaustive {
            return None;
        }
        let div = scrut.div || all_div;
        Some(Ck::new(
            HirExprKind::Match {
                scrutinee: bx(scrut.e),
                arms: hir_arms,
            },
            ty,
            span,
            div,
        ))
    }

    // ----- patterns -----------------------------------------------------------------------

    fn pattern_mismatch(&mut self, span: Span, what: &str, ty: &TypeRef) {
        let msg = format!(
            "{what} pattern cannot match a value of type `{}`",
            self.display(ty)
        );
        self.d.error("E0241", span, msg);
    }

    #[allow(clippy::too_many_lines)]
    fn pattern<'p>(
        &mut self,
        pattern: &'p Pattern,
        ty: &TypeRef,
        names: &mut BTreeSet<&'p str>,
    ) -> Option<HirPattern> {
        let span = pattern.span;
        let mk = |kind: HirPatternKind| {
            Some(HirPattern {
                kind,
                ty: ty.clone(),
                span,
            })
        };
        match &pattern.kind {
            PatternKind::Wildcard => mk(HirPatternKind::Wildcard),
            PatternKind::Or(alts) => {
                if let Some(name) = alts.iter().find_map(first_binding) {
                    self.d.error_hint(
                        "E0245",
                        span,
                        format!("or-pattern alternatives cannot bind variables (found `{name}`)"),
                        "match the alternatives in separate arms to bind values",
                    );
                    return None;
                }
                let mut ok = true;
                let mut out = Vec::with_capacity(alts.len());
                for alt in alts {
                    match self.pattern(alt, ty, names) {
                        Some(p) => out.push(p),
                        None => ok = false,
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Or(out))
            }
            PatternKind::Record {
                module,
                name,
                fields,
                has_rest,
            } => {
                let id = self.resolve_record(module.as_deref(), name, span)?;
                if *ty != TypeRef::Record(id) {
                    self.pattern_mismatch(span, &format!("`{name}`"), ty);
                    return None;
                }
                let decl = self.record_fields(id)?;
                let mut ok = true;
                let mut out: Vec<(u32, HirPattern)> = Vec::with_capacity(fields.len());
                for (field_name, sub, field_span) in fields {
                    let Some(idx) = decl.iter().position(|f| f.name == *field_name) else {
                        self.d.error(
                            "E0206",
                            *field_span,
                            format!("record `{name}` has no field `{field_name}`"),
                        );
                        ok = false;
                        continue;
                    };
                    let idx32 = u32::try_from(idx).ok()?;
                    if out.iter().any(|(i, _)| *i == idx32) {
                        self.d.error(
                            "E0206",
                            *field_span,
                            format!("field `{field_name}` appears more than once in this pattern"),
                        );
                        ok = false;
                        continue;
                    }
                    let field_ty = decl.get(idx).map(|f| f.ty.clone())?;
                    match self.pattern(sub, &field_ty, names) {
                        Some(p) => out.push((idx32, p)),
                        None => ok = false,
                    }
                }
                if !*has_rest {
                    let missing: Vec<&str> = decl
                        .iter()
                        .enumerate()
                        .filter(|(i, _)| {
                            u32::try_from(*i).is_ok_and(|i| !out.iter().any(|(j, _)| *j == i))
                        })
                        .map(|(_, f)| f.name.as_str())
                        .collect();
                    if ok && !missing.is_empty() {
                        self.d.error_hint(
                            "E0206",
                            span,
                            format!(
                                "pattern for record `{name}` is missing field(s) `{}`",
                                missing.join("`, `")
                            ),
                            "list the fields or add `..` to ignore the rest",
                        );
                        ok = false;
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Record {
                    type_id: id,
                    fields: out,
                })
            }
            PatternKind::Binding(name) => {
                if name == "None" {
                    if matches!(ty, TypeRef::Option(_)) {
                        return mk(HirPatternKind::Variant {
                            type_id: OPTION_TYPE_ID,
                            variant_idx: 0,
                            args: Vec::new(),
                        });
                    }
                    self.pattern_mismatch(span, "`None`", ty);
                    return None;
                }
                if !names.insert(name.as_str()) {
                    self.d.error(
                        "E0104",
                        span,
                        format!("binding `{name}` appears more than once in this pattern"),
                    );
                    return None;
                }
                let slot = self.bind(name, Some(ty.clone()), false, BindSite::Other(span));
                mk(HirPatternKind::Binding(slot))
            }
            PatternKind::Bool(b) => {
                if *ty != TypeRef::Bool {
                    self.pattern_mismatch(span, "`Bool`", ty);
                    return None;
                }
                mk(HirPatternKind::Bool(*b))
            }
            PatternKind::Int(n) => {
                if *ty != TypeRef::Int {
                    self.pattern_mismatch(span, "`Int`", ty);
                    return None;
                }
                mk(HirPatternKind::Int(*n))
            }
            PatternKind::IntRange {
                start,
                end,
                inclusive,
            } => {
                if *ty != TypeRef::Int {
                    self.pattern_mismatch(span, "`Int`", ty);
                    return None;
                }
                mk(HirPatternKind::IntRange {
                    start: *start,
                    end: *end,
                    inclusive: *inclusive,
                })
            }
            PatternKind::String(s) => {
                if *ty != TypeRef::String {
                    self.pattern_mismatch(span, "`String`", ty);
                    return None;
                }
                mk(HirPatternKind::String(s.clone()))
            }
            PatternKind::Variant {
                module,
                enum_name,
                variant_name,
                args,
            } => {
                let (type_id, variant_idx, payload, label): (TypeId, u8, Vec<TypeRef>, String) =
                    match enum_name {
                        None => {
                            let resolved = match (variant_name.as_str(), ty) {
                                ("None", TypeRef::Option(_)) => {
                                    Some((OPTION_TYPE_ID, 0, Vec::new()))
                                }
                                ("Some", TypeRef::Option(inner)) => {
                                    Some((OPTION_TYPE_ID, 1, alloc::vec![(**inner).clone()]))
                                }
                                ("Ok", TypeRef::Result(ok, _)) => {
                                    Some((RESULT_TYPE_ID, 0, alloc::vec![(**ok).clone()]))
                                }
                                ("Err", TypeRef::Result(_, err)) => {
                                    Some((RESULT_TYPE_ID, 1, alloc::vec![(**err).clone()]))
                                }
                                ("None" | "Some" | "Ok" | "Err", _) => None,
                                (other, _) => {
                                    self.d.error(
                                        "E0103",
                                        span,
                                        format!("unknown variant `{other}`"),
                                    );
                                    return None;
                                }
                            };
                            let Some((id, idx, payload)) = resolved else {
                                self.pattern_mismatch(span, &format!("`{variant_name}`"), ty);
                                return None;
                            };
                            (id, idx, payload, variant_name.clone())
                        }
                        Some(enum_name) => {
                            let id = self.resolve_enum(module.as_deref(), enum_name, span)?;
                            if *ty != TypeRef::Enum(id) {
                                let label = format!("`{enum_name}::{variant_name}`");
                                self.pattern_mismatch(span, &label, ty);
                                return None;
                            }
                            let (idx, payload) =
                                self.variant_of(id, enum_name, variant_name, span)?;
                            (
                                id,
                                idx,
                                payload.to_vec(),
                                format!("{enum_name}::{variant_name}"),
                            )
                        }
                    };
                if args.len() != payload.len() {
                    self.d.error(
                        "E0241",
                        span,
                        format!(
                            "variant `{label}` has {} field(s) but the pattern has {}",
                            payload.len(),
                            args.len()
                        ),
                    );
                    return None;
                }
                let mut ok = true;
                let mut sub = Vec::with_capacity(args.len());
                for (arg, arg_ty) in args.iter().zip(payload.iter()) {
                    match self.pattern(arg, arg_ty, names) {
                        Some(p) => sub.push(p),
                        None => ok = false,
                    }
                }
                if !ok {
                    return None;
                }
                mk(HirPatternKind::Variant {
                    type_id,
                    variant_idx,
                    args: sub,
                })
            }
        }
    }

    // ----- exhaustiveness -----------------------------------------------------------------

    fn check_exhaustive(&mut self, ty: &TypeRef, arms: &[HirMatchArm], span: Span) -> bool {
        let space = PatSpace { g: self.g };
        let tys = core::slice::from_ref(ty);
        // Guarded arms may fall through, so they never count toward coverage.
        let mut rows: Vec<Vec<Pat>> = Vec::with_capacity(arms.len());
        for arm in arms {
            let row = alloc::vec![space.pat(&arm.pattern)];
            if !space.useful(&rows, &row, tys) {
                self.d.warning(
                    "W0001",
                    arm.pattern.span,
                    "unreachable match arm: earlier arms already cover it",
                );
            }
            if arm.guard.is_none() {
                rows.push(row);
            }
        }
        if !space.useful(&rows, &[Pat::Wild], tys) {
            return true;
        }
        let mut missing: Vec<String> = Vec::new();
        if let Some(ctors) = space.ctors(ty) {
            for (c, payload) in ctors.iter().enumerate() {
                let Ok(c16) = u16::try_from(c) else {
                    continue;
                };
                let probe = Pat::Ctor(c16, alloc::vec![Pat::Wild; payload.len()]);
                if space.useful(&rows, &[probe], tys) {
                    missing.push(space.ctor_name(ty, c16, payload.len()));
                }
            }
        }
        let msg = if missing.is_empty() {
            String::from("non-exhaustive match: not all values are covered")
        } else {
            format!("non-exhaustive match: missing `{}`", missing.join("`, `"))
        };
        let hint = if missing.is_empty() {
            String::from("add the missing arms or a wildcard `_` arm")
        } else {
            format!(
                "add the missing arms or a wildcard `_` arm: `{}`",
                missing.join("`, `")
            )
        };
        let mut diag = Diagnostic::error("E0240", span, msg)
            .with_label("patterns not covered")
            .with_hint(hint);
        // Insert placeholder arms just before the closing `}` of the `match`.
        let insertable = missing.iter().all(|m| !m.contains('.') && !m.contains('{'));
        if insertable && let Some(close) = span.end.checked_sub(1) {
            let text: String = if missing.is_empty() {
                String::from("_ => (),\n")
            } else {
                missing.iter().fold(String::new(), |mut acc, m| {
                    acc.push_str(m);
                    acc.push_str(" => (),\n");
                    acc
                })
            };
            let at = Span::new(span.source, close, close);
            diag = diag.with_fix(Fix::single(
                "add the missing match arms",
                Applicability::HasPlaceholders,
                at,
                text,
            ));
        }
        self.d.report(diag);
        false
    }
}

/// Lazy `Option` methods lowered to a `match` by [`Fcx::option_lazy`].
const OPTION_LAZY: [&str; 5] = [
    "unwrap_or_else",
    "ok_or_else",
    "or_else",
    "filter",
    "expect",
];

/// Lazy `Result` methods lowered to a `match` by [`Fcx::result_lazy`].
const RESULT_LAZY: [&str; 6] = [
    "unwrap_or_else",
    "or_else",
    "ok",
    "err",
    "context",
    "expect",
];

/// Every dot method name, used to suggest corrections for unknown methods.
const ALL_METHODS: [&str; 79] = [
    "to_string",
    "to_float",
    "abs",
    "min",
    "max",
    "to_int",
    "floor",
    "ceil",
    "round",
    "trunc",
    "sqrt",
    "byte_len",
    "char_len",
    "is_empty",
    "starts_with",
    "ends_with",
    "contains",
    "slice",
    "split",
    "trim",
    "to_ascii_lower",
    "to_ascii_upper",
    "to_lowercase",
    "to_uppercase",
    "toggle_case",
    "replace",
    "parse_int",
    "parse_float",
    "strip_prefix",
    "strip_suffix",
    "find",
    "lines",
    "matches_glob",
    "sha256",
    "bytes",
    "chars",
    "to_utf8",
    "len",
    "get",
    "concat",
    "reverse",
    "sort",
    "first",
    "last",
    "join",
    "contains_key",
    "keys",
    "values",
    "is_some",
    "is_none",
    "unwrap_or",
    "is_ok",
    "is_err",
    "map",
    "filter",
    "fold",
    "any",
    "all",
    "flat_map",
    "sort_by_key",
    "group_by",
    "try_map",
    "and_then",
    "ok_or",
    "map_err",
    "unwrap_or_else",
    "ok_or_else",
    "or_else",
    "expect",
    "ok",
    "err",
    "context",
    "push",
    "pop",
    "set",
    "insert",
    "remove",
    "to_json",
    "digest",
];

/// Method names available on a receiver of type `ty`.
fn method_names(ty: &TypeRef) -> Vec<&'static str> {
    ALL_METHODS
        .iter()
        .copied()
        .chain(core::iter::once("parse_json"))
        .filter(|m| {
            method_sig(ty, m).is_some()
                || is_special_method(ty, m)
                || mut_method_sig(ty, m).is_some()
        })
        .collect()
}

const fn local(slot: u32, ty: TypeRef, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Local(slot),
        ty,
        span,
    }
}

const fn variant(
    type_id: TypeId,
    variant_idx: u8,
    args: Vec<HirExpr>,
    ty: TypeRef,
    span: Span,
) -> HirExpr {
    HirExpr {
        kind: HirExprKind::VariantInit {
            type_id,
            variant_idx,
            args,
        },
        ty,
        span,
    }
}

const fn pat_variant(
    type_id: TypeId,
    variant_idx: u8,
    args: Vec<HirPattern>,
    ty: TypeRef,
    span: Span,
) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Variant {
            type_id,
            variant_idx,
            args,
        },
        ty,
        span,
    }
}

const fn pat_bind(slot: u32, ty: TypeRef, span: Span) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Binding(slot),
        ty,
        span,
    }
}

const fn pat_wild(ty: TypeRef, span: Span) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Wildcard,
        ty,
        span,
    }
}

const fn arm(pattern: HirPattern, guard: Option<HirExpr>, body: HirExpr) -> HirMatchArm {
    let span = body.span;
    HirMatchArm {
        pattern,
        guard,
        body,
        span,
    }
}

/// A diverging block of type `ty` that evaluates `message` and traps (`expect` failure).
fn fail(message: HirExpr, ty: TypeRef, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Block(HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Fail { message },
                span,
            }],
            tail: None,
            ty: ty.clone(),
            span,
        }),
        ty,
        span,
    }
}

/// HIR literal for a checked constant of type `ty`; a collection constant becomes a fresh
/// literal at every use, so each reference gets its own list or map.
fn lit_kind(lit: &ConstLit, ty: &TypeRef, span: Span) -> HirExprKind {
    let elem_ty = match ty {
        TypeRef::List(elem) => (**elem).clone(),
        _ => TypeRef::String,
    };
    let item = |value: &ConstLit, ty: &TypeRef| HirExpr {
        kind: lit_kind(value, ty, span),
        ty: ty.clone(),
        span,
    };
    match lit {
        ConstLit::Unit => HirExprKind::Unit,
        ConstLit::Bool(b) => HirExprKind::Bool(*b),
        ConstLit::Int(n) => HirExprKind::Int(*n),
        ConstLit::Float(f) => HirExprKind::Float(*f),
        ConstLit::String(s) => HirExprKind::String(s.clone()),
        ConstLit::StringList(items) => HirExprKind::List(
            items
                .iter()
                .map(|i| HirExpr {
                    kind: HirExprKind::String(i.value.clone()),
                    ty: TypeRef::String,
                    span,
                })
                .collect(),
        ),
        ConstLit::List(items) => {
            HirExprKind::List(items.iter().map(|i| item(&i.value, &elem_ty)).collect())
        }
        ConstLit::Map(entries) => {
            let (key_ty, value_ty) = match ty {
                TypeRef::Map(MapKeyType::Int, v) => (TypeRef::Int, (**v).clone()),
                TypeRef::Map(MapKeyType::String, v) => (TypeRef::String, (**v).clone()),
                _ => (TypeRef::String, TypeRef::Unit),
            };
            HirExprKind::Map(
                entries
                    .iter()
                    .map(|(k, v)| (item(&k.value, &key_ty), item(&v.value, &value_ty)))
                    .collect(),
            )
        }
    }
}

/// Static metadata for a checked constant.
fn const_value(lit: &ConstLit) -> Option<HirConstValue> {
    Some(match lit {
        ConstLit::Unit => HirConstValue::Unit,
        ConstLit::Bool(b) => HirConstValue::Bool(*b),
        ConstLit::Int(n) => HirConstValue::Int(*n),
        ConstLit::Float(f) => HirConstValue::Float(*f),
        ConstLit::String(s) => HirConstValue::String(s.clone()),
        ConstLit::StringList(items) => {
            HirConstValue::StringList(items.iter().map(|item| item.value.clone()).collect())
        }
        // `resolve_const` rejects every other root `pub const` collection (`E0034`).
        ConstLit::List(_) | ConstLit::Map(_) => return None,
    })
}

/// Every successfully checked `pub const` of the root module, sorted by name.
fn root_pub_consts(globals: &Globals<'_>) -> Vec<HirPubConst> {
    let root = globals.graph.root;
    let (Some(module), Some(names)) = (globals.graph.modules.get(root), globals.items.get(root))
    else {
        return Vec::new();
    };
    let mut out: Vec<HirPubConst> = module
        .ast
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Const(decl) if decl.is_pub => Some(decl),
            _ => None,
        })
        .filter_map(|decl| {
            let ItemKind::Const(idx) = names.get(decl.name.as_str())?.kind else {
                return None;
            };
            let entry = globals.consts.get(usize::try_from(idx).ok()?)?.as_ref()?;
            Some(HirPubConst {
                name: decl.name.clone(),
                value: const_value(entry.value)?,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Higher-order `List` methods taking an inline lambda.
const LIST_HOFS: [&str; 9] = [
    "map",
    "filter",
    "fold",
    "any",
    "all",
    "find",
    "flat_map",
    "sort_by_key",
    "group_by",
];

/// Whether `ty.method(...)` is a lambda combinator or JSON method rather than a builtin.
fn is_special_method(ty: &TypeRef, method: &str) -> bool {
    let typed = match ty {
        TypeRef::List(_) => LIST_HOFS.contains(&method) || method == "try_map",
        TypeRef::Option(_) => {
            matches!(method, "map" | "and_then" | "ok_or") || OPTION_LAZY.contains(&method)
        }
        TypeRef::Result(..) => {
            matches!(method, "map" | "map_err" | "and_then") || RESULT_LAZY.contains(&method)
        }
        TypeRef::String => method == "parse_json",
        _ => false,
    };
    typed || matches!(method, "to_json" | "digest")
}

/// First variable bound anywhere inside `pattern` (`None` is a variant, not a binding).
fn first_binding(pattern: &Pattern) -> Option<&str> {
    match &pattern.kind {
        PatternKind::Binding(name) if name != "None" => Some(name.as_str()),
        PatternKind::Variant { args, .. } => args.iter().find_map(first_binding),
        PatternKind::Record { fields, .. } => fields.iter().find_map(|(_, p, _)| first_binding(p)),
        PatternKind::Or(alts) => alts.iter().find_map(first_binding),
        PatternKind::Wildcard
        | PatternKind::Binding(_)
        | PatternKind::Bool(_)
        | PatternKind::Int(_)
        | PatternKind::IntRange { .. }
        | PatternKind::String(_) => None,
    }
}

const fn binop_str(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::LtEq => "<=",
        BinOp::Gt => ">",
        BinOp::GtEq => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Range => "..",
        BinOp::RangeInclusive => "..=",
    }
}

/// Decompose `root.f[i].g` into its root name and path steps.
fn expr_path(expr: &Expr) -> Option<(&str, Span, Vec<PathStep<'_>>)> {
    let mut steps = Vec::new();
    let mut cur = expr;
    loop {
        match &cur.kind {
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                steps.push(PathStep::Field(field.as_str(), *field_span));
                cur = target;
            }
            ExprKind::Index { target, index } => {
                steps.push(PathStep::Index(index, index.span));
                cur = target;
            }
            ExprKind::Ident(name) => {
                steps.reverse();
                return Some((name.as_str(), cur.span, steps));
            }
            _ => return None,
        }
    }
}

/// Internal `String` methods callable only from bundled `std.*` modules, which wrap them in
/// a public API (`std.regex`). Elsewhere they are unknown methods.
fn std_intrinsic_sig(recv: &TypeRef, method: &str) -> Option<(MethodKind, Vec<TypeRef>, TypeRef)> {
    use TypeRef as T;
    let result = |ok: TypeRef| T::Result(bx(ok), bx(T::String));
    match (recv, method) {
        (T::String, "__regex_is_match") => Some((
            MethodKind::Builtin(BuiltinId::RegexIsMatch),
            alloc::vec![T::String],
            result(T::Bool),
        )),
        (T::String, "__regex_find") => Some((
            MethodKind::Builtin(BuiltinId::RegexFind),
            alloc::vec![T::String, T::Int],
            result(T::List(bx(T::Int))),
        )),
        _ => None,
    }
}

/// Signature of a non-mutating dot method: lowering, argument types, and result type.
fn method_sig(recv: &TypeRef, method: &str) -> Option<(MethodKind, Vec<TypeRef>, TypeRef)> {
    use BuiltinId as B;
    use TypeRef as T;
    let b =
        |id: B, params: Vec<TypeRef>, ret: TypeRef| Some((MethodKind::Builtin(id), params, ret));
    let opt = |t: TypeRef| T::Option(bx(t));
    let list = |t: TypeRef| T::List(bx(t));
    match (recv, method) {
        (T::Int, "to_string") => b(B::IntToString, Vec::new(), T::String),
        (T::Int, "to_float") => b(B::IntToFloat, Vec::new(), T::Float),
        (T::Int, "abs") => b(B::IntAbs, Vec::new(), T::Int),
        (T::Int, "min") => b(B::IntMin, alloc::vec![T::Int], T::Int),
        (T::Int, "max") => b(B::IntMax, alloc::vec![T::Int], T::Int),
        (T::Float, "to_string") => b(B::FloatToString, Vec::new(), T::String),
        (T::Float, "to_int") => b(B::FloatToInt, Vec::new(), T::Int),
        (T::Float, "abs") => b(B::FloatAbs, Vec::new(), T::Float),
        (T::Float, "floor") => b(B::FloatFloor, Vec::new(), T::Float),
        (T::Float, "ceil") => b(B::FloatCeil, Vec::new(), T::Float),
        (T::Float, "round") => b(B::FloatRound, Vec::new(), T::Float),
        (T::Float, "trunc") => b(B::FloatTrunc, Vec::new(), T::Float),
        (T::Float, "sqrt") => b(B::FloatSqrt, Vec::new(), T::Float),
        (T::Bool, "to_string") => b(B::BoolToString, Vec::new(), T::String),
        (T::String, "byte_len") => b(B::StringByteLen, Vec::new(), T::Int),
        (T::String, "char_len") => b(B::StringCharLen, Vec::new(), T::Int),
        (T::String, "is_empty") => b(B::StringIsEmpty, Vec::new(), T::Bool),
        (T::String, "starts_with") => b(B::StringStartsWith, alloc::vec![T::String], T::Bool),
        (T::String, "ends_with") => b(B::StringEndsWith, alloc::vec![T::String], T::Bool),
        (T::String, "contains") => b(B::StringContains, alloc::vec![T::String], T::Bool),
        (T::String, "slice") => b(B::StringSlice, alloc::vec![T::Int, T::Int], opt(T::String)),
        (T::String, "split") => b(B::StringSplit, alloc::vec![T::String], list(T::String)),
        (T::String, "trim") => b(B::StringTrim, Vec::new(), T::String),
        (T::String, "to_lowercase") => Some((MethodKind::Case(Case::Lower), Vec::new(), T::String)),
        (T::String, "toggle_case") => Some((MethodKind::Case(Case::Toggle), Vec::new(), T::String)),
        (T::String, "to_uppercase") => Some((MethodKind::Case(Case::Upper), Vec::new(), T::String)),
        (T::String, "to_ascii_lower") => b(B::StringToAsciiLower, Vec::new(), T::String),
        (T::String, "to_ascii_upper") => b(B::StringToAsciiUpper, Vec::new(), T::String),
        (T::String, "replace") => b(
            B::StringReplace,
            alloc::vec![T::String, T::String],
            T::String,
        ),
        (T::String, "parse_int") => b(B::StringParseInt, Vec::new(), opt(T::Int)),
        (T::String, "parse_float") => b(B::StringParseFloat, Vec::new(), opt(T::Float)),
        (T::String, "strip_prefix") => {
            b(B::StringStripPrefix, alloc::vec![T::String], opt(T::String))
        }
        (T::String, "strip_suffix") => {
            b(B::StringStripSuffix, alloc::vec![T::String], opt(T::String))
        }
        (T::String, "find") => b(B::StringFind, alloc::vec![T::String], opt(T::Int)),
        (T::String, "lines") => b(B::StringLines, Vec::new(), list(T::String)),
        (T::String, "matches_glob") => b(B::StringMatchesGlob, alloc::vec![T::String], T::Bool),
        (T::String, "sha256") => b(B::StringSha256, Vec::new(), T::String),
        (T::String, "bytes") => b(B::StringBytes, Vec::new(), list(T::Int)),
        (T::String, "chars") => b(B::StringChars, Vec::new(), list(T::String)),
        (T::List(e), "to_utf8") if **e == T::Int => b(B::ListToUtf8, Vec::new(), opt(T::String)),
        (T::List(e), "sha256") if **e == T::Int => b(B::ListSha256, Vec::new(), opt(T::String)),
        (T::List(_), "unique") => b(B::ListUnique, Vec::new(), recv.clone()),
        (T::List(_), "chunk") => b(B::ListChunk, alloc::vec![T::Int], list(recv.clone())),
        (T::List(_), "len") => Some((MethodKind::ListLen, Vec::new(), T::Int)),
        (T::List(_), "is_empty") => b(B::ListIsEmpty, Vec::new(), T::Bool),
        (T::List(e), "get") => b(B::ListGetOpt, alloc::vec![T::Int], opt((**e).clone())),
        (T::List(_), "slice") => b(B::ListSlice, alloc::vec![T::Int, T::Int], recv.clone()),
        (T::List(_), "concat") => b(B::ListConcat, alloc::vec![recv.clone()], recv.clone()),
        (T::List(e), "contains") => b(B::ListContains, alloc::vec![(**e).clone()], T::Bool),
        (T::List(_), "reverse") => b(B::ListReverse, Vec::new(), recv.clone()),
        (T::List(e), "sort") if matches!(**e, T::Int | T::Float | T::String) => {
            b(B::ListSort, Vec::new(), recv.clone())
        }
        (T::List(e), "first") => b(B::ListFirst, Vec::new(), opt((**e).clone())),
        (T::List(e), "last") => b(B::ListLast, Vec::new(), opt((**e).clone())),
        (T::List(e), "join") if **e == T::String => {
            b(B::ListJoin, alloc::vec![T::String], T::String)
        }
        (T::Map(..), "len") => Some((MethodKind::MapLen, Vec::new(), T::Int)),
        (T::Map(..), "is_empty") => b(B::MapIsEmpty, Vec::new(), T::Bool),
        (T::Map(k, v), "get") => b(B::MapGetOpt, alloc::vec![key_type(*k)], opt((**v).clone())),
        (T::Map(k, _), "contains_key") => b(B::MapContainsKey, alloc::vec![key_type(*k)], T::Bool),
        (T::Map(k, _), "keys") => b(B::MapKeys, Vec::new(), list(key_type(*k))),
        (T::Map(_, v), "values") => b(B::MapValues, Vec::new(), list((**v).clone())),
        (T::Map(..), "merge") => b(B::MapMerge, alloc::vec![recv.clone()], recv.clone()),
        (T::Option(_), "is_some") => b(B::OptionIsSome, Vec::new(), T::Bool),
        (T::Option(_), "is_none") => b(B::OptionIsNone, Vec::new(), T::Bool),
        (T::Option(t), "unwrap_or") => {
            b(B::OptionUnwrapOr, alloc::vec![(**t).clone()], (**t).clone())
        }
        (T::Result(..), "is_ok") => b(B::ResultIsOk, Vec::new(), T::Bool),
        (T::Result(..), "is_err") => b(B::ResultIsErr, Vec::new(), T::Bool),
        (T::Result(t, _), "unwrap_or") => {
            b(B::ResultUnwrapOr, alloc::vec![(**t).clone()], (**t).clone())
        }
        _ => None,
    }
}

/// Signature of a mutating collection method: argument types and result type.
fn mut_method_sig(recv: &TypeRef, method: &str) -> Option<(Vec<TypeRef>, TypeRef)> {
    match (recv, method) {
        (TypeRef::List(e), "push") => Some((alloc::vec![(**e).clone()], TypeRef::Unit)),
        (TypeRef::List(e), "pop") => Some((Vec::new(), TypeRef::Option(e.clone()))),
        (TypeRef::List(e), "set") => {
            Some((alloc::vec![TypeRef::Int, (**e).clone()], TypeRef::Unit))
        }
        (TypeRef::Map(k, v), "insert") => {
            Some((alloc::vec![key_type(*k), (**v).clone()], TypeRef::Unit))
        }
        (TypeRef::Map(k, v), "remove") => {
            Some((alloc::vec![key_type(*k)], TypeRef::Option(v.clone())))
        }
        _ => None,
    }
}

/// Simplified pattern used by the usefulness-based exhaustiveness algorithm.
#[derive(Debug, Clone, PartialEq)]
enum Pat {
    Wild,
    /// Constructor of a finite type (`false`/`true`, or a variant index) with sub-patterns.
    Ctor(u16, Vec<Self>),
    /// Literal of an infinite type (`Int`, `String`).
    Lit(LitKey),
    /// Or-pattern: matches when any alternative matches.
    Or(Vec<Self>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LitKey {
    Int(i64),
    IntRange(i64, i64, bool),
    Str(String),
}

struct PatSpace<'g, 'a> {
    g: &'g Globals<'a>,
}

/// Replace every row whose head is an or-pattern with one row per alternative.
fn expand_or_rows(rows: &[Vec<Pat>]) -> Vec<Vec<Pat>> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match row.split_first() {
            Some((Pat::Or(alts), tail)) => {
                for alt in alts {
                    let mut expanded = alloc::vec![alt.clone()];
                    expanded.extend_from_slice(tail);
                    out.push(expanded);
                }
            }
            _ => out.push(row.clone()),
        }
    }
    out
}

impl PatSpace<'_, '_> {
    /// Simplify a checked pattern; records become their single product constructor.
    fn pat(&self, pattern: &HirPattern) -> Pat {
        match &pattern.kind {
            HirPatternKind::Wildcard | HirPatternKind::Binding(_) => Pat::Wild,
            HirPatternKind::Bool(b) => Pat::Ctor(u16::from(*b), Vec::new()),
            HirPatternKind::Int(n) => Pat::Lit(LitKey::Int(*n)),
            HirPatternKind::IntRange {
                start,
                end,
                inclusive,
            } => Pat::Lit(LitKey::IntRange(*start, *end, *inclusive)),
            HirPatternKind::String(s) => Pat::Lit(LitKey::Str(s.clone())),
            HirPatternKind::Variant {
                variant_idx, args, ..
            } => Pat::Ctor(
                u16::from(*variant_idx),
                args.iter().map(|a| self.pat(a)).collect(),
            ),
            HirPatternKind::Record { type_id, fields } => {
                let arity = self.ctor_tys(&TypeRef::Record(*type_id), 0).len();
                let mut sub = alloc::vec![Pat::Wild; arity];
                for (idx, field) in fields {
                    if let Some(slot) = usize::try_from(*idx).ok().and_then(|i| sub.get_mut(i)) {
                        *slot = self.pat(field);
                    }
                }
                Pat::Ctor(0, sub)
            }
            HirPatternKind::Or(alts) => Pat::Or(alts.iter().map(|a| self.pat(a)).collect()),
        }
    }

    /// Payload types of every constructor of a finite type, or `None` for infinite types.
    fn ctors(&self, ty: &TypeRef) -> Option<Vec<Vec<TypeRef>>> {
        match ty {
            TypeRef::Bool => Some(alloc::vec![Vec::new(), Vec::new()]),
            TypeRef::Option(inner) => Some(alloc::vec![Vec::new(), alloc::vec![(**inner).clone()]]),
            TypeRef::Result(ok, err) => Some(alloc::vec![
                alloc::vec![(**ok).clone()],
                alloc::vec![(**err).clone()]
            ]),
            TypeRef::Enum(id) | TypeRef::Record(id) => match self.g.table.get(*id)? {
                TypeDef::Enum { variants, .. } => {
                    Some(variants.iter().map(|v| v.payload.clone()).collect())
                }
                TypeDef::Record { fields, .. } => {
                    Some(alloc::vec![fields.iter().map(|f| f.ty.clone()).collect()])
                }
            },
            _ => None,
        }
    }

    fn ctor_tys(&self, ty: &TypeRef, ctor: u16) -> Vec<TypeRef> {
        self.ctors(ty)
            .and_then(|all| all.into_iter().nth(usize::from(ctor)))
            .unwrap_or_default()
    }

    fn ctor_name(&self, ty: &TypeRef, ctor: u16, arity: usize) -> String {
        let base = match ty {
            TypeRef::Bool => String::from(if ctor == 0 { "false" } else { "true" }),
            TypeRef::Option(_) => String::from(if ctor == 0 { "None" } else { "Some" }),
            TypeRef::Result(..) => String::from(if ctor == 0 { "Ok" } else { "Err" }),
            TypeRef::Enum(id) => match self.g.table.get(*id) {
                Some(TypeDef::Enum { name, variants }) => {
                    let variant = variants
                        .get(usize::from(ctor))
                        .map_or("?", |v| v.name.as_str());
                    format!("{name}::{variant}")
                }
                _ => String::from("?"),
            },
            TypeRef::Record(id) => {
                let name = self.g.table.get(*id).map_or("?", TypeDef::name);
                return format!("{name} {{ .. }}");
            }
            _ => String::from("_"),
        };
        if arity == 0 {
            base
        } else {
            let wild: Vec<&str> = alloc::vec!["_"; arity];
            format!("{base}({})", wild.join(", "))
        }
    }

    /// Classic usefulness check: is there a value matched by `q` that no row in `rows` matches?
    fn useful(&self, rows: &[Vec<Pat>], q: &[Pat], tys: &[TypeRef]) -> bool {
        if rows
            .iter()
            .any(|row| matches!(row.first(), Some(Pat::Or(_))))
        {
            return self.useful(&expand_or_rows(rows), q, tys);
        }
        if let Some((Pat::Or(alts), rest)) = q.split_first() {
            return alts.iter().any(|alt| {
                let mut nq = alloc::vec![alt.clone()];
                nq.extend_from_slice(rest);
                self.useful(rows, &nq, tys)
            });
        }
        let Some((head, rest)) = q.split_first() else {
            return rows.is_empty();
        };
        let Some((ty0, tys_rest)) = tys.split_first() else {
            return rows.is_empty();
        };
        match head {
            Pat::Ctor(c, args) => {
                let sub = self.ctor_tys(ty0, *c);
                let srows = specialize(rows, *c, sub.len());
                let mut nq = args.clone();
                nq.extend_from_slice(rest);
                let mut nt = sub;
                nt.extend_from_slice(tys_rest);
                self.useful(&srows, &nq, &nt)
            }
            Pat::Lit(lit) => {
                let srows: Vec<Vec<Pat>> = rows
                    .iter()
                    .filter_map(|row| {
                        let (h, t) = row.split_first()?;
                        match h {
                            Pat::Wild => Some(t.to_vec()),
                            Pat::Lit(other) if other == lit => Some(t.to_vec()),
                            _ => None,
                        }
                    })
                    .collect();
                self.useful(&srows, rest, tys_rest)
            }
            Pat::Wild => {
                if let Some(all) = self.ctors(ty0) {
                    let present: BTreeSet<u16> = rows
                        .iter()
                        .filter_map(|row| match row.first() {
                            Some(Pat::Ctor(c, _)) => Some(*c),
                            _ => None,
                        })
                        .collect();
                    let complete = (0..all.len())
                        .all(|c| u16::try_from(c).is_ok_and(|c| present.contains(&c)));
                    if complete {
                        return all.iter().enumerate().any(|(c, sub)| {
                            let Ok(c) = u16::try_from(c) else {
                                return false;
                            };
                            let srows = specialize(rows, c, sub.len());
                            let mut nq = alloc::vec![Pat::Wild; sub.len()];
                            nq.extend_from_slice(rest);
                            let mut nt = sub.clone();
                            nt.extend_from_slice(tys_rest);
                            self.useful(&srows, &nq, &nt)
                        });
                    }
                }
                let drows: Vec<Vec<Pat>> = rows
                    .iter()
                    .filter_map(|row| {
                        let (h, t) = row.split_first()?;
                        matches!(h, Pat::Wild).then(|| t.to_vec())
                    })
                    .collect();
                self.useful(&drows, rest, tys_rest)
            }
            Pat::Or(_) => false,
        }
    }
}

fn specialize(rows: &[Vec<Pat>], ctor: u16, arity: usize) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|row| {
            let (h, t) = row.split_first()?;
            match h {
                Pat::Ctor(c, args) if *c == ctor => {
                    let mut out = args.clone();
                    out.extend_from_slice(t);
                    Some(out)
                }
                Pat::Wild => {
                    let mut out = alloc::vec![Pat::Wild; arity];
                    out.extend_from_slice(t);
                    Some(out)
                }
                _ => None,
            }
        })
        .collect()
}

/// `E0204` for `a + b` on lists, with a fix rewriting it to `a.concat(b)`.
fn list_concat_diag(
    sources: Option<&crate::sources::Sources<'_>>,
    msg: String,
    span: Span,
    left: Span,
    right: Span,
) -> Diagnostic {
    let op = Span::new(span.source, left.end, right.start);
    let close = Span::new(span.source, right.end, right.end);
    let diag = Diagnostic::error("E0204", span, msg)
        .with_label("lists do not support `+`")
        .with_hint(
            "join lists with `a.concat(b)` to return a new list without changing either input",
        );
    // Parentheses are absent from expression spans. Never delete them or comments.
    let gap = sources
        .and_then(|set| set.get_by_id(op.source))
        .and_then(|file| {
            file.text
                .get(usize::try_from(op.start).ok()?..usize::try_from(op.end).ok()?)
        });
    if gap.map(str::trim) != Some("+") {
        return diag;
    }
    diag.with_fix(Fix::new(
        "use `.concat(...)`",
        Applicability::MachineApplicable,
        alloc::vec![TextEdit::new(op, ".concat("), TextEdit::new(close, ")"),],
    ))
}

/// Whether `expr`'s type depends on context: `[]`, `[:]`, `None`, `Ok(..)`, `Err(..)`, and
/// `Some`, list, and map literals built only from such expressions.
fn needs_type_hint_deep(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Block(b) => b.tail.as_deref().is_some_and(needs_type_hint_deep),
        ExprKind::List(items) => items.iter().all(needs_type_hint_deep),
        ExprKind::Map(entries) => entries.iter().all(|(_, v)| needs_type_hint_deep(v)),
        ExprKind::Call { callee, args } if matches!(&callee.kind, ExprKind::Ident(name) if name == "Some") => {
            args.iter().all(needs_type_hint_deep)
        }
        _ => expr_needs_type_hint(expr),
    }
}

/// Whether `expr` needs an expected type hint to avoid `E0201` (`[]`, `[:]`, `None`, `Ok`, `Err`).
fn expr_needs_type_hint(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::List(items) => items.is_empty(),
        ExprKind::Map(entries) => entries.is_empty(),
        ExprKind::Ident(name) => name == "None",
        ExprKind::Call { callee, .. } => {
            matches!(&callee.kind, ExprKind::Ident(name) if matches!(name.as_str(), "Ok" | "Err"))
        }
        _ => false,
    }
}

/// Attempt to instantiate `ty` using currently-known `bindings` for `type_params`.
/// Returns `None` if any referenced type parameter is still unbound.
fn try_subst_type(
    g: &Globals<'_>,
    decl_module: usize,
    ty: &TypeExpr,
    type_params: &[String],
    bindings: &[Option<TypeRef>],
) -> Option<TypeRef> {
    if !all_params_bound(ty, type_params, bindings) {
        return None;
    }
    let env: BTreeMap<String, TypeRef> = type_params
        .iter()
        .zip(bindings.iter())
        .filter_map(|(k, v)| v.as_ref().map(|t| (k.clone(), t.clone())))
        .collect();
    let mut scratch = Vec::new();
    let mut quiet = Diags::new(&mut scratch, 0);
    g.resolve_type_with_params(decl_module, ty, &env, &mut quiet)
}

fn all_params_bound(ty: &TypeExpr, type_params: &[String], bindings: &[Option<TypeRef>]) -> bool {
    match &ty.kind {
        TypeExprKind::Named { module: None, name } => type_params
            .iter()
            .position(|tp| tp == name)
            .is_none_or(|idx| bindings.get(idx).and_then(Option::as_ref).is_some()),
        TypeExprKind::Named {
            module: Some(_), ..
        } => true,
        TypeExprKind::List(inner) | TypeExprKind::Option(inner) => {
            all_params_bound(inner, type_params, bindings)
        }
        TypeExprKind::Map(k, v) | TypeExprKind::Result(k, v) => {
            all_params_bound(k, type_params, bindings) && all_params_bound(v, type_params, bindings)
        }
    }
}

/// Match syntactic `pattern` (which may mention `type_params`) against concrete `actual`,
/// filling unbound entries in `bindings`.
fn unify_type_expr(
    pattern: &TypeExpr,
    actual: &TypeRef,
    type_params: &[String],
    bindings: &mut [Option<TypeRef>],
) {
    match &pattern.kind {
        TypeExprKind::Named { module: None, name } => {
            if let Some(idx) = type_params.iter().position(|tp| tp == name)
                && let Some(slot) = bindings.get_mut(idx)
                && slot.is_none()
            {
                *slot = Some(actual.clone());
            }
        }
        TypeExprKind::Named { .. } => {}
        TypeExprKind::List(inner) => {
            if let TypeRef::List(a_inner) = actual {
                unify_type_expr(inner, a_inner, type_params, bindings);
            }
        }
        TypeExprKind::Option(inner) => {
            if let TypeRef::Option(a_inner) = actual {
                unify_type_expr(inner, a_inner, type_params, bindings);
            }
        }
        TypeExprKind::Map(k, v) => {
            if let TypeRef::Map(a_key, a_val) = actual {
                let key_ref = key_type(*a_key);
                unify_type_expr(k, &key_ref, type_params, bindings);
                unify_type_expr(v, a_val, type_params, bindings);
            }
        }
        TypeExprKind::Result(ok, err) => {
            if let TypeRef::Result(a_ok, a_err) = actual {
                unify_type_expr(ok, a_ok, type_params, bindings);
                unify_type_expr(err, a_err, type_params, bindings);
            }
        }
    }
}

mod nested;

// ----- refinements, contracts, and `assume` -----------------------------------------------

/// Refinement predicates and extern / `expect` contracts, each checked once on its own.
#[derive(Debug, Default)]
pub(crate) struct ContractTable {
    /// Refinement predicate of each refined alias (`self` in slot 0); `None` when it failed
    /// to check (already reported).
    pub preds: BTreeMap<u32, Option<HirExpr>>,
    /// Prover facts (annotated `let` bindings, `Type.of` sites) of each predicate in
    /// [`Self::preds`] that has any.
    pub pred_facts: BTreeMap<u32, HirContracts>,
    /// Contracts of each extern that has clauses.
    pub externs: BTreeMap<u32, ExternContracts>,
    /// Whether the clauses of each `expect pub fn` (by index) checked.
    pub expects_ok: BTreeMap<usize, bool>,
}

/// Checked `requires` / `ensures` clauses of one extern (parameters in slots `0..n`), used
/// for purity verification and by the prover. Call sites re-check the clauses inline.
#[derive(Debug, Default)]
pub(crate) struct ExternContracts {
    pub requires: Vec<HirClause>,
    pub ensures: Vec<HirClause>,
    pub ok: bool,
    /// Prover facts (annotated `let` bindings) of the clauses, in the same slots.
    pub facts: Option<Box<HirContracts>>,
}

/// Where a function's contracts come from.
pub(crate) struct ContractSrc<'s> {
    pub clauses: &'s [ContractClause],
    pub refine: Option<&'s SigRefine>,
    /// Source name of a root `pub fn`, which inherits a matching `expect pub fn`'s clauses.
    pub export_name: Option<&'s str>,
}

/// Checked `requires` and `ensures` clauses of one signature.
#[derive(Debug, Default)]
struct ClauseParts {
    requires: Vec<HirClause>,
    ensures: Vec<HirClause>,
    result_slot: Option<u32>,
    ok: bool,
}

fn clause_message(clause: &ContractClause) -> Option<String> {
    clause.message.as_ref().map(|m| m.text.clone())
}

fn assert_stmt(clause: HirClause) -> HirStmt {
    HirStmt {
        kind: HirStmtKind::Assert { cond: clause.cond },
        span: clause.span,
    }
}

/// Check every refinement predicate and every extern / `expect pub fn` contract clause once,
/// reporting their errors at the declaration.
fn check_contract_table(
    g: &Globals<'_>,
    d: &mut Diags<'_>,
    mono: Option<&RefCell<MonoState>>,
) -> ContractTable {
    let mut table = ContractTable::default();
    for (idx, entry) in &g.refines {
        let Some(base) = g.alias_type(*idx) else {
            table.preds.insert(*idx, None);
            continue;
        };
        let mut fcx = Fcx::new(g, d, entry.module, TypeRef::Bool);
        fcx.mono = mono;
        fcx.pred_ctx = true;
        fcx.scopes.push(BTreeMap::new());
        fcx.bind(
            "self",
            Some(base),
            false,
            BindSite::Param(entry.refinement.span),
        );
        let hir = fcx
            .expr_against(&entry.refinement.pred, &TypeRef::Bool)
            .map(|c| c.e);
        if hir.is_some()
            && let Some(facts) = fcx.take_body_facts(HirContracts::default())
        {
            table.pred_facts.insert(*idx, *facts);
        }
        table.preds.insert(*idx, hir);
    }
    for (i, decl) in g.extern_decls.iter().enumerate() {
        if decl.contracts.is_empty() || !g.extern_ok.get(i).copied().unwrap_or(false) {
            continue;
        }
        let (Ok(idx), Some(ext)) = (u32::try_from(i), g.externs.get(i)) else {
            continue;
        };
        let module = g.extern_origins.get(i).map_or(g.graph.root, |(m, _)| *m);
        let mut fcx = Fcx::new(g, d, module, ext.sig.ret.clone());
        fcx.mono = mono;
        fcx.scopes.push(BTreeMap::new());
        fcx.bind_params(&decl.params, &ext.sig.params);
        let parts = fcx.contract_clauses(&decl.contracts, &ext.sig.ret);
        let facts = fcx.take_body_facts(HirContracts::default());
        table.externs.insert(
            idx,
            ExternContracts {
                requires: parts.requires,
                ensures: parts.ensures,
                ok: parts.ok,
                facts,
            },
        );
    }
    for (i, exp) in g.expect_fns.iter().enumerate() {
        if exp.decl.contracts.is_empty() || !exp.sig_ok {
            continue;
        }
        let mut fcx = Fcx::new(g, d, exp.module, exp.sig.ret.clone());
        fcx.mono = mono;
        fcx.scopes.push(BTreeMap::new());
        fcx.bind_params(&exp.decl.params, &exp.sig.params);
        let parts = fcx.contract_clauses(&exp.decl.contracts, &exp.sig.ret);
        table.expects_ok.insert(i, parts.ok);
    }
    table
}

/// Verify that refinement predicates and contract clauses cannot reach a host extern.
fn verify_pure_contracts(
    g: &Globals<'_>,
    all_funcs: &[Option<HirFn>],
    table: &ContractTable,
    d: &mut Diags<'_>,
) {
    let mut items: Vec<(String, Span, Vec<&HirExpr>)> = Vec::new();
    for (idx, pred) in &table.preds {
        let (Some(pred), Some(entry)) = (pred, g.refines.get(idx)) else {
            continue;
        };
        items.push((
            format!("refinement predicate of `{}`", entry.name),
            entry.refinement.span,
            alloc::vec![pred],
        ));
    }
    for (idx, ext) in &table.externs {
        let name = usize::try_from(*idx)
            .ok()
            .and_then(|i| g.externs.get(i))
            .map_or("<extern>", |e| e.qualified_name.as_str());
        for clause in ext.requires.iter().chain(&ext.ensures) {
            items.push((
                format!("contract clause of `{name}`"),
                clause.span,
                alloc::vec![&clause.cond],
            ));
        }
    }
    for func in all_funcs.iter().flatten() {
        let Some(contracts) = &func.contracts else {
            continue;
        };
        for clause in contracts.requires.iter().chain(&contracts.ensures) {
            items.push((
                format!("contract clause of `{}`", func.name),
                clause.span,
                alloc::vec![&clause.cond],
            ));
        }
    }
    if items.is_empty() {
        return;
    }
    // The prover proves scalar obligations inside predicates and clauses (annotated
    // `let` bindings, call arguments) but not nested element introductions. Keep those in
    // ordinary function bodies, where it does check them.
    for expr in items.iter().flat_map(|(_, _, exprs)| exprs) {
        crate::hir::visit_expr(expr, &mut |node| {
            let unchecked = match &node.kind {
                HirExprKind::RecordInit { type_id, .. }
                | HirExprKind::RecordUpdate { type_id, .. } => g.field_shapes.contains_key(type_id),
                HirExprKind::VariantInit { type_id, .. } => g.payload_shapes.contains_key(type_id),
                HirExprKind::CallFn { func_idx, .. } => usize::try_from(*func_idx)
                    .ok()
                    .and_then(|i| all_funcs.get(i)?.as_ref()?.contracts.as_deref())
                    .is_some_and(|c| !c.nested_params.is_empty()),
                _ => false,
            };
            if unchecked {
                d.error("E0413", node.span, "move construction or calls with refined elements out of the predicate into a pure helper function");
            }
        });
    }
    crate::caps::verify_pure_exprs(g, all_funcs, &items, d);
}

/// Body of a test that calls `assume(...)`: its statements and final expression, then `true`.
fn assume_test_body(mut body: HirBlock) -> HirBlock {
    let span = body.span;
    if let Some(tail) = body.tail.take() {
        let tail_span = tail.span;
        body.stmts.push(HirStmt {
            kind: HirStmtKind::Expr(*tail),
            span: tail_span,
        });
    }
    body.tail = Some(bx(HirExpr {
        kind: HirExprKind::Bool(true),
        ty: TypeRef::Bool,
        span,
    }));
    body.ty = TypeRef::Bool;
    body
}

/// Visit a nominal definition once, even in a diamond or a recursive graph.
/// Push in reverse order to keep diagnostics in declaration order.
fn find_in_type<'a, T>(
    g: &'a Globals<'_>,
    ty: &'a TypeRef,
    visit: impl Fn(&TypeRef) -> Option<T>,
) -> Option<T> {
    let mut seen = BTreeSet::new();
    let mut work = alloc::vec![ty];
    while let Some(node) = work.pop() {
        if let Some(hit) = visit(node) {
            return Some(hit);
        }
        match node {
            TypeRef::List(t) | TypeRef::Option(t) | TypeRef::Map(_, t) => work.push(t),
            TypeRef::Result(a, b) => {
                work.push(b);
                work.push(a);
            }
            TypeRef::Record(id) | TypeRef::Enum(id) if seen.insert(*id) => match g.table.get(*id) {
                Some(TypeDef::Record { fields, .. }) => {
                    work.extend(fields.iter().rev().map(|f| &f.ty));
                }
                Some(TypeDef::Enum { variants, .. }) => {
                    work.extend(variants.iter().flat_map(|v| &v.payload).rev());
                }
                None => {}
            },
            _ => {}
        }
    }
    None
}

/// External values containing a refined field require a generated runtime check.
pub(crate) fn carries_refined_fields(g: &Globals<'_>, ty: &TypeRef) -> bool {
    !(g.field_refines.is_empty() && g.field_shapes.is_empty() && g.payload_shapes.is_empty())
        && find_in_type(g, ty, |node| match node {
            TypeRef::Record(id)
                if g.field_refines.contains_key(id) || g.field_shapes.contains_key(id) =>
            {
                Some(())
            }
            TypeRef::Enum(id) if g.payload_shapes.contains_key(id) => Some(()),
            _ => None,
        })
        .is_some()
}

/// `left && right`.
fn and_expr(left: HirExpr, right: HirExpr, span: Span) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Binary {
            op: BinOp::And,
            left: bx(left),
            right: bx(right),
        },
        ty: TypeRef::Bool,
        span,
    }
}

/// The conjunction of `conds`, or `None` when there are none.
fn and_all(conds: Vec<HirExpr>, span: Span) -> Option<HirExpr> {
    conds
        .into_iter()
        .reduce(|acc, cond| and_expr(acc, cond, span))
}

/// `if !cond { return false }`: discard a property-test run whose input fails `cond`.
fn discard_unless(cond: HirExpr, span: Span) -> HirStmt {
    let not = HirExpr {
        kind: HirExprKind::Unary {
            op: UnaryOp::Not,
            expr: bx(cond),
        },
        ty: TypeRef::Bool,
        span,
    };
    let discard = HirBlock {
        stmts: alloc::vec![HirStmt {
            kind: HirStmtKind::Return(Some(HirExpr {
                kind: HirExprKind::Bool(false),
                ty: TypeRef::Bool,
                span,
            })),
            span,
        }],
        tail: None,
        ty: TypeRef::Unit,
        span,
    };
    HirStmt {
        kind: HirStmtKind::Expr(HirExpr {
            kind: HirExprKind::If {
                cond: bx(not),
                then_block: discard,
                else_expr: None,
            },
            ty: TypeRef::Unit,
            span,
        }),
        span,
    }
}

impl Fcx<'_, '_, '_, '_> {
    /// A `Bool` expression that is `true` exactly when every refined record field inside
    /// `value` satisfies its refinement, walking records, enum payloads, `Option`, `Result`,
    /// `List` elements, and `Map` values. `None` when the type holds no refined field.
    fn refined_fields_check(&mut self, value: HirExpr, depth: u32) -> Option<HirExpr> {
        let g = self.g;
        if !carries_refined_fields(g, &value.ty) {
            return None;
        }
        let span = value.span;
        let ty = value.ty.clone();
        let next = depth.saturating_add(1);
        let nominal = match &ty {
            TypeRef::Record(id) | TypeRef::Enum(id) => Some(*id),
            _ => None,
        };
        if self.next_slot >= morrow_core::limits::MAX_FRAME_SLOTS {
            self.d.error(
                "E0413",
                span,
                "refinement checks exceed the function slot limit",
            );
            return None;
        }
        if depth > morrow_core::limits::MAX_TYPE_DEPTH {
            self.d.error_hint(
                "E0413",
                span,
                "cannot check refined fields beyond the maximum nesting depth at this boundary",
                "use the base field type and validate the value explicitly",
            );
            return None;
        }
        if let Some(id) = nominal
            && g.type_graph.is_cyclic(id)
        {
            let Some(mono) = self.mono else {
                self.d.error_hint(
                    "E0413",
                    span,
                    "cannot check refined fields through a recursive type at this boundary",
                    "use the base field type and validate the tree explicitly",
                );
                return None;
            };
            let func_idx = mono.borrow_mut().validator_helper(id, span, self.d)?;
            return Some(HirExpr {
                kind: HirExprKind::CallFn {
                    func_idx,
                    args: alloc::vec![value],
                },
                ty: TypeRef::Bool,
                span,
            });
        }
        match &ty {
            TypeRef::Record(id) => self.record_fields_check(value, *id, next),
            TypeRef::Enum(id) => {
                let Some(TypeDef::Enum { variants, .. }) = g.table.get(*id) else {
                    return None;
                };
                let cases: Vec<(u8, Vec<TypeRef>)> = variants
                    .iter()
                    .enumerate()
                    .filter_map(|(i, v)| u8::try_from(i).ok().map(|i| (i, v.payload.clone())))
                    .collect();
                self.variant_fields_check(value, *id, &cases, next)
            }
            TypeRef::Option(t) => self.variant_fields_check(
                value,
                OPTION_TYPE_ID,
                &[(1, alloc::vec![(**t).clone()])],
                next,
            ),
            TypeRef::Result(ok, err) => self.variant_fields_check(
                value,
                RESULT_TYPE_ID,
                &[
                    (0, alloc::vec![(**ok).clone()]),
                    (1, alloc::vec![(**err).clone()]),
                ],
                next,
            ),
            TypeRef::List(elem) => self.list_fields_check(value, elem, next),
            TypeRef::Map(_, val) => {
                let values = HirExpr {
                    kind: HirExprKind::CallBuiltin {
                        builtin: BuiltinId::MapValues,
                        args: alloc::vec![value],
                    },
                    ty: TypeRef::List(val.clone()),
                    span,
                };
                self.list_fields_check(values, val, next)
            }
            _ => None,
        }
    }

    /// [`Self::refined_fields_check`] for a record value, inside out: for each field, the
    /// refined fields nested inside it, then its refined elements, then its own refinement.
    /// A predicate therefore only ever sees a value whose inner refinements hold.
    fn record_fields_check(&mut self, value: HirExpr, id: TypeId, next: u32) -> Option<HirExpr> {
        let g = self.g;
        let span = value.span;
        let ty = value.ty.clone();
        let local = |slot: u32, ty: TypeRef| HirExpr {
            kind: HirExprKind::Local(slot),
            ty,
            span,
        };
        let Some(TypeDef::Record { fields, .. }) = g.table.get(id) else {
            return None;
        };
        let refines = g.field_refines.get(&id).cloned().unwrap_or_default();
        let slot = self.fresh_slot();
        let mut stmts = alloc::vec![HirStmt {
            kind: HirStmtKind::Let {
                slot: Some(slot),
                value,
            },
            span,
        }];
        let mut conds = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let refine = refines.get(i).copied().flatten();
            let Ok(idx) = u32::try_from(i) else {
                continue;
            };
            let shape = g.field_shapes.get(&id).and_then(|checks| checks.get(&i));
            if refine.is_none() && shape.is_none() && !carries_refined_fields(g, &field.ty) {
                continue;
            }
            let field_slot = self.fresh_slot();
            stmts.push(HirStmt {
                kind: HirStmtKind::Let {
                    slot: Some(field_slot),
                    value: HirExpr {
                        kind: HirExprKind::FieldGet {
                            target: bx(local(slot, ty.clone())),
                            field_idx: idx,
                        },
                        ty: field.ty.clone(),
                        span,
                    },
                },
                span,
            });
            if let Some(nested) =
                self.refined_fields_check(local(field_slot, field.ty.clone()), next)
            {
                conds.push(nested);
            }
            if let Some(shape) = shape
                && let Some(cond) = self.nested_condition(shape, field_slot, &field.ty, span)
            {
                conds.push(cond);
            }
            if let Some(refine) = refine {
                conds.extend(
                    self.refine_checks(refine, field_slot, &field.ty)
                        .into_iter()
                        .map(|c| c.cond),
                );
            }
        }
        let cond = and_all(conds, span)?;
        Some(HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts,
                tail: Some(bx(cond)),
                ty: TypeRef::Bool,
                span,
            }),
            ty: TypeRef::Bool,
            span,
        })
    }

    /// `list.all(|item| <refined fields of item hold>)`.
    fn list_fields_check(&mut self, list: HirExpr, elem: &TypeRef, depth: u32) -> Option<HirExpr> {
        let span = list.span;
        let item = self.fresh_slot();
        let body = self.refined_fields_check(
            HirExpr {
                kind: HirExprKind::Local(item),
                ty: elem.clone(),
                span,
            },
            depth,
        )?;
        Some(HirExpr {
            kind: HirExprKind::ListHof {
                list: bx(list),
                kind: HirListHofKind::All {
                    item_slot: item,
                    body: bx(body),
                },
            },
            ty: TypeRef::Bool,
            span,
        })
    }

    /// `match value { Variant(p, ...) => <refined fields of p hold>, ..., _ => true }`. Each
    /// payload's inner refined fields are checked before its own refinement.
    fn variant_fields_check(
        &mut self,
        value: HirExpr,
        type_id: TypeId,
        cases: &[(u8, Vec<TypeRef>)],
        depth: u32,
    ) -> Option<HirExpr> {
        let g = self.g;
        let span = value.span;
        let ty = value.ty.clone();
        let mut arms = Vec::new();
        for (variant_idx, payload) in cases {
            let checks = g.payload_shapes.get(&type_id);
            if checks.is_none() && !payload.iter().any(|t| carries_refined_fields(g, t)) {
                continue;
            }
            let mut args = Vec::with_capacity(payload.len());
            let mut conds = Vec::new();
            for (i, pty) in payload.iter().enumerate() {
                let shape = checks.and_then(|m| m.get(&(*variant_idx, i)));
                if shape.is_none() && !carries_refined_fields(g, pty) {
                    args.push(HirPattern {
                        kind: HirPatternKind::Wildcard,
                        ty: pty.clone(),
                        span,
                    });
                    continue;
                }
                let slot = self.fresh_slot();
                args.push(HirPattern {
                    kind: HirPatternKind::Binding(slot),
                    ty: pty.clone(),
                    span,
                });
                if let Some(cond) = self.refined_fields_check(
                    HirExpr {
                        kind: HirExprKind::Local(slot),
                        ty: pty.clone(),
                        span,
                    },
                    depth,
                ) {
                    conds.push(cond);
                }
                if let Some(shape) = shape
                    && let Some(cond) = self.nested_condition(shape, slot, pty, span)
                {
                    conds.push(cond);
                }
            }
            let Some(body) = and_all(conds, span) else {
                continue;
            };
            arms.push(HirMatchArm {
                pattern: HirPattern {
                    kind: HirPatternKind::Variant {
                        type_id,
                        variant_idx: *variant_idx,
                        args,
                    },
                    ty: ty.clone(),
                    span,
                },
                guard: None,
                body,
                span,
            });
        }
        if arms.is_empty() {
            return None;
        }
        arms.push(HirMatchArm {
            pattern: HirPattern {
                kind: HirPatternKind::Wildcard,
                ty,
                span,
            },
            guard: None,
            body: HirExpr {
                kind: HirExprKind::Bool(true),
                ty: TypeRef::Bool,
                span,
            },
            span,
        });
        Some(HirExpr {
            kind: HirExprKind::Match {
                scrutinee: bx(value),
                arms,
            },
            ty: TypeRef::Bool,
            span,
        })
    }

    /// Runtime check that the refined record fields inside the value in `slot` hold.
    fn refined_fields_clause(&mut self, slot: u32, ty: &TypeRef, span: Span) -> Option<HirClause> {
        let cond = self.refined_fields_check(
            HirExpr {
                kind: HirExprKind::Local(slot),
                ty: ty.clone(),
                span,
            },
            0,
        )?;
        Some(HirClause {
            cond,
            span,
            message: None,
            text: format!("refined fields of `{}`", self.display(ty)),
        })
    }

    /// Assertions for a value crossing the host boundary in `slot`, inside out: the refined
    /// record fields inside it, then its own refinement (if any).
    fn boundary_checks(
        &mut self,
        refine: Option<u32>,
        slot: u32,
        ty: &TypeRef,
        span: Span,
    ) -> Vec<HirStmt> {
        let mut out: Vec<HirStmt> = self
            .refined_fields_clause(slot, ty, span)
            .map(assert_stmt)
            .into_iter()
            .collect();
        out.extend(
            refine
                .map(|r| self.refine_checks(r, slot, ty))
                .unwrap_or_default()
                .into_iter()
                .map(assert_stmt),
        );
        out
    }

    /// Check `requires` clauses against the current scope and `ensures` clauses with
    /// `result` bound to a fresh slot of type `ret`.
    fn contract_clauses(&mut self, clauses: &[ContractClause], ret: &TypeRef) -> ClauseParts {
        let saved = core::mem::replace(&mut self.pred_ctx, true);
        let mut parts = ClauseParts {
            ok: true,
            ..ClauseParts::default()
        };
        for clause in clauses.iter().filter(|c| c.kind == ContractKind::Requires) {
            match self.expr_against(&clause.pred, &TypeRef::Bool) {
                Some(ck) => parts.requires.push(HirClause {
                    cond: ck.e,
                    span: clause.span,
                    message: clause_message(clause),
                    text: expr_text(&clause.pred),
                }),
                None => parts.ok = false,
            }
        }
        let mut ensures = clauses
            .iter()
            .filter(|c| c.kind == ContractKind::Ensures)
            .peekable();
        if let Some(first) = ensures.peek() {
            self.scopes.push(BTreeMap::new());
            let slot = self.bind(
                "result",
                Some(ret.clone()),
                false,
                BindSite::Other(first.span),
            );
            parts.result_slot = Some(slot);
            for clause in ensures {
                match self.expr_against(&clause.pred, &TypeRef::Bool) {
                    Some(ck) => parts.ensures.push(HirClause {
                        cond: ck.e,
                        span: clause.span,
                        message: clause_message(clause),
                        text: expr_text(&clause.pred),
                    }),
                    None => parts.ok = false,
                }
            }
            self.pop_scope();
        }
        self.pred_ctx = saved;
        parts
    }

    /// Contracts of the function whose parameters were just bound starting at `first_slot`.
    ///
    /// `None` when a clause failed to check (already reported).
    fn fn_contracts(
        &mut self,
        src: &ContractSrc<'_>,
        is_export: bool,
        sig: &FnSig,
        first_slot: u32,
        (param_spans, fn_span): (&[Span], Span),
    ) -> Option<HirContracts> {
        let mut out = HirContracts::default();
        if let Some(refine) = src.refine {
            out.param_refines.clone_from(&refine.params);
            out.ret_refine = refine.ret;
            out.nested_params.clone_from(&refine.nested_shapes);
            out.nested_return.clone_from(&refine.returned);
        }
        let param_slot = |i: usize| u32::try_from(i).ok().map(|i| first_slot.saturating_add(i));
        if is_export {
            // Host-supplied arguments, each inside out: every refined record field inside
            // it, its refined elements, then the parameter's own refinement. A predicate
            // never sees a value whose inner refinements were not checked.
            for (i, ty) in sig.params.iter().enumerate() {
                let Some(slot) = param_slot(i) else {
                    continue;
                };
                let at = param_spans.get(i).copied().unwrap_or(fn_span);
                if let Some(clause) = self.refined_fields_clause(slot, ty, at) {
                    out.prologue.push(clause);
                }
                if let Some(shape) = out.nested_params.get(&i)
                    && let Some(clause) = self.nested_clause(shape, slot, ty, at)
                {
                    out.prologue.push(clause);
                }
                if let Some(Some(refine)) = out.param_refines.get(i).copied() {
                    let checks = self.refine_checks(refine, slot, ty);
                    out.prologue.extend(checks);
                }
            }
        }
        let parts = self.contract_clauses(src.clauses, &sig.ret);
        let mut ok = parts.ok;
        out.requires = parts.requires;
        out.ensures = parts.ensures;
        let mut result_slot = parts.result_slot;
        if let Some(name) = src.export_name {
            let g = self.g;
            let table = self.table;
            for (i, exp) in g.expect_fns.iter().enumerate() {
                let inherits = exp.module != g.graph.root
                    && exp.decl.name == name
                    && exp.decl.params.len() == sig.params.len()
                    && table.is_some_and(|t| t.expects_ok.get(&i).copied().unwrap_or(false));
                if !inherits {
                    continue;
                }
                let mut binds: Vec<(String, u32, TypeRef)> = Vec::new();
                for (k, (param, ty)) in exp.decl.params.iter().zip(&sig.params).enumerate() {
                    if let Some(slot) = param_slot(k) {
                        binds.push((param.name.clone(), slot, ty.clone()));
                    }
                }
                for clause in &exp.decl.contracts {
                    let mut binds = binds.clone();
                    if clause.kind == ContractKind::Ensures {
                        let slot = *result_slot.get_or_insert_with(|| self.fresh_slot());
                        binds.push((String::from("result"), slot, sig.ret.clone()));
                    }
                    let Some(cond) = self.inline_check(exp.module, &binds, &clause.pred) else {
                        ok = false;
                        continue;
                    };
                    let hir = HirClause {
                        cond,
                        span: clause.span,
                        message: clause_message(clause),
                        text: expr_text(&clause.pred),
                    };
                    match clause.kind {
                        ContractKind::Requires => out.requires.push(hir),
                        ContractKind::Ensures => out.ensures.push(hir),
                    }
                }
            }
        }
        out.result_slot = result_slot.unwrap_or(0);
        out.prologue.extend(out.requires.iter().cloned());
        ok.then_some(out)
    }

    /// Final contracts of a checked body: `base` plus the `let` refinements and `Type.of`
    /// sites recorded while checking it; `None` when there is nothing to keep.
    fn take_body_facts(&mut self, mut base: HirContracts) -> Option<Box<HirContracts>> {
        base.nested_locals = core::mem::take(&mut self.nested_locals);
        base.checked_decodes = core::mem::take(&mut self.checked_decodes);
        base.let_refines = core::mem::take(&mut self.let_refines);
        base.wildcard_refines = core::mem::take(&mut self.wildcard_refines);
        base.of_sites = core::mem::take(&mut self.of_sites);
        base.chain_checks = core::mem::take(&mut self.chain_checks);
        (!base.is_empty()).then(|| bx(base))
    }

    /// Runtime checks that the value in `slot` (of erased type `ty`) satisfies refinement
    /// `refine`, outermost declared alias last.
    ///
    /// Callers run the checks in order and each only once the earlier ones held, so each
    /// predicate after the first sees a `self` whose inner chain holds; that is recorded in
    /// `chain_checks` up to the first alias whose check is missing.
    fn refine_checks(&mut self, refine: u32, slot: u32, ty: &TypeRef) -> Vec<HirClause> {
        let g = self.g;
        let mut out = Vec::new();
        // The last alias checked so far, while every alias before it was checked.
        let mut checked: Option<Option<u32>> = Some(None);
        for alias in g.refine_chain(refine).into_iter().rev() {
            let Some(entry) = g.refines.get(&alias) else {
                checked = None;
                continue;
            };
            let Some(cond) = self.inline_pred(alias, slot, ty) else {
                checked = None;
                continue;
            };
            out.push(HirClause {
                cond,
                span: entry.refinement.span,
                message: entry.refinement.message.as_ref().map(|m| m.text.clone()),
                text: expr_text(&entry.refinement.pred),
            });
            if let Some(prev) = checked {
                if let Some(prev) = prev {
                    self.chain_checks
                        .entry(slot)
                        .or_default()
                        .insert(alias, prev);
                }
                checked = Some(Some(alias));
            }
        }
        out
    }

    /// The predicate of refined alias `alias` with `self` bound to `slot`, checked in place.
    fn inline_pred(&mut self, alias: u32, slot: u32, ty: &TypeRef) -> Option<HirExpr> {
        let entry = self.g.refines.get(&alias)?;
        let checked = self
            .table
            .and_then(|t| t.preds.get(&alias))
            .is_some_and(Option::is_some);
        if !checked {
            return None;
        }
        let binds = [(String::from("self"), slot, ty.clone())];
        self.inline_check(entry.module, &binds, &entry.refinement.pred)
    }

    /// Re-check `pred` (already checked and reported once) in module `module` with only
    /// `binds` in scope, allocating its locals in the current function.
    fn inline_check(
        &mut self,
        module: usize,
        binds: &[(String, u32, TypeRef)],
        pred: &Expr,
    ) -> Option<HirExpr> {
        let saved_scopes = core::mem::take(&mut self.scopes);
        let saved_module = core::mem::replace(&mut self.module, module);
        let saved_floor = self.lambda_floor.take();
        let saved_loops = core::mem::replace(&mut self.loop_depth, 0);
        let saved_params = self.type_params.take();
        let saved_rec = self.rec.take();
        let saved_locals = self.locals.take();
        let saved_high = self.high_water;
        let saved_ctx = core::mem::replace(&mut self.pred_ctx, true);
        let saved_test = core::mem::replace(&mut self.in_test, false);
        let muted = self.d.set_muted(true);
        let mut scope = BTreeMap::new();
        for (name, slot, ty) in binds {
            scope.insert(
                name.clone(),
                Local {
                    slot: *slot,
                    ty: Some(ty.clone()),
                    mutable: false,
                    site: BindSite::Other(pred.span),
                },
            );
        }
        self.scopes.push(scope);
        let checked = self.expr_against(pred, &TypeRef::Bool).map(|c| c.e);
        self.d.set_muted(muted);
        self.scopes = saved_scopes;
        self.module = saved_module;
        self.lambda_floor = saved_floor;
        self.loop_depth = saved_loops;
        self.type_params = saved_params;
        self.rec = saved_rec;
        self.locals = saved_locals;
        self.high_water = saved_high;
        self.pred_ctx = saved_ctx;
        self.in_test = saved_test;
        if checked.is_none() {
            self.d.error(
                "E0410",
                pred.span,
                "this predicate could not be lowered at a use site (internal error)",
            );
        }
        checked
    }

    /// Lower a call to an extern with refined parameters, a refined result, or contract
    /// clauses: arguments go to temporaries, every check runs before the host call (and the
    /// result checks right after it), and the result is the block's value.
    fn lower_checked_extern(
        &mut self,
        idx: u32,
        args: Vec<HirExpr>,
        sig: &FnSig,
        span: Span,
        div: bool,
    ) -> Option<Ck> {
        let g = self.g;
        let i = usize::try_from(idx).ok()?;
        let refine = g.extern_refines.get(i).cloned().unwrap_or_default();
        let decl = g.extern_decls.get(i).copied();
        let module = g.extern_origins.get(i).map_or(self.module, |(m, _)| *m);
        let clauses_ok = self
            .table
            .and_then(|t| t.externs.get(&idx))
            .is_some_and(|c| c.ok);
        let mut stmts = Vec::with_capacity(args.len().saturating_mul(2).saturating_add(2));
        let mut locals = Vec::with_capacity(args.len());
        let mut binds: Vec<(String, u32, TypeRef)> = Vec::new();
        for (k, arg) in args.into_iter().enumerate() {
            let slot = self.fresh_slot();
            let (arg_span, arg_ty) = (arg.span, arg.ty.clone());
            stmts.push(HirStmt {
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value: arg,
                },
                span: arg_span,
            });
            locals.push(HirExpr {
                kind: HirExprKind::Local(slot),
                ty: arg_ty.clone(),
                span: arg_span,
            });
            if let Some(param) = decl.and_then(|d| d.params.get(k)) {
                binds.push((param.name.clone(), slot, arg_ty.clone()));
            }
            let r = refine.params.get(k).copied().flatten();
            stmts.extend(self.boundary_checks(r, slot, &arg_ty, arg_span));
            if let Some(shape) = refine.nested_shapes.get(&k) {
                stmts.extend(
                    self.nested_clause(shape, slot, &arg_ty, arg_span)
                        .map(assert_stmt),
                );
            }
        }
        let clauses: &[ContractClause] = match (decl, clauses_ok) {
            (Some(decl), true) => &decl.contracts,
            _ => &[],
        };
        for clause in clauses.iter().filter(|c| c.kind == ContractKind::Requires) {
            if let Some(cond) = self.inline_check(module, &binds, &clause.pred) {
                stmts.push(HirStmt {
                    kind: HirStmtKind::Assert { cond },
                    span: clause.span,
                });
            }
        }
        let result = self.fresh_slot();
        stmts.push(HirStmt {
            kind: HirStmtKind::Let {
                slot: Some(result),
                value: HirExpr {
                    kind: HirExprKind::CallExtern {
                        extern_idx: idx,
                        args: locals,
                    },
                    ty: sig.ret.clone(),
                    span,
                },
            },
            span,
        });
        stmts.extend(self.boundary_checks(refine.ret, result, &sig.ret, span));
        stmts.extend(
            self.nested_clause(&refine.returned, result, &sig.ret, span)
                .map(assert_stmt),
        );
        binds.push((String::from("result"), result, sig.ret.clone()));
        for clause in clauses.iter().filter(|c| c.kind == ContractKind::Ensures) {
            if let Some(cond) = self.inline_check(module, &binds, &clause.pred) {
                stmts.push(HirStmt {
                    kind: HirStmtKind::Assert { cond },
                    span: clause.span,
                });
            }
        }
        let tail = HirExpr {
            kind: HirExprKind::Local(result),
            ty: sig.ret.clone(),
            span,
        };
        let block = HirBlock {
            stmts,
            tail: Some(bx(tail)),
            ty: sig.ret.clone(),
            span,
        };
        Some(Ck::new(
            HirExprKind::Block(block),
            sig.ret.clone(),
            span,
            div,
        ))
    }

    /// Prelude `assume(cond)` in a `test` body: `if !cond { return false }`.
    fn assume_call(&mut self, args: &[Expr], span: Span) -> Option<Ck> {
        let [cond] = args else {
            self.d
                .error("E0202", span, "`assume` expects exactly 1 argument");
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        };
        if !self.in_test {
            let _ = self.expr(cond, None);
            self.d.report(
                Diagnostic::error(
                    "E0430",
                    span,
                    "`assume` can only be used inside `test` blocks",
                )
                .with_label("not inside a `test` block")
                .with_hint(
                    "use `assume(cond)` in a property test to discard generated inputs; in functions, state the condition with `requires` or check it and return early",
                ),
            );
            return None;
        }
        if self.reject_in_lambda("`assume`", span) {
            let _ = self.expr(cond, None);
            return None;
        }
        let cond = self.expr_against(cond, &TypeRef::Bool)?;
        self.saw_assume = true;
        let cond_span = cond.e.span;
        let not = HirExpr {
            kind: HirExprKind::Unary {
                op: UnaryOp::Not,
                expr: bx(cond.e),
            },
            ty: TypeRef::Bool,
            span: cond_span,
        };
        let discard = HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Return(Some(HirExpr {
                    kind: HirExprKind::Bool(false),
                    ty: TypeRef::Bool,
                    span,
                })),
                span,
            }],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        let check = HirExpr {
            kind: HirExprKind::If {
                cond: bx(not),
                then_block: discard,
                else_expr: None,
            },
            ty: TypeRef::Unit,
            span,
        };
        let block = HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Expr(check),
                span,
            }],
            tail: None,
            ty: TypeRef::Unit,
            span,
        };
        Some(Ck::new(
            HirExprKind::Block(block),
            TypeRef::Unit,
            span,
            cond.div,
        ))
    }

    /// The refined alias that `receiver` names (`Percent` or `mod.Percent`), if any.
    fn refined_receiver(&mut self, receiver: &Expr) -> Option<u32> {
        let g = self.g;
        match &receiver.kind {
            ExprKind::Ident(name) if self.local(name).is_none() => {
                let entry = g
                    .items
                    .get(self.module)
                    .and_then(|ns| ns.get(name.as_str()))
                    .copied()
                    .or_else(|| {
                        g.selective_items
                            .get(self.module)
                            .and_then(|sel| sel.get(name.as_str()))
                            .map(|s| s.entry)
                    })?;
                let ItemKind::TypeAlias(idx) = entry.kind else {
                    return None;
                };
                g.refines.contains_key(&idx).then_some(idx)
            }
            ExprKind::Field {
                target,
                field,
                field_span,
            } => {
                let ExprKind::Ident(m) = &target.kind else {
                    return None;
                };
                if self.local(m).is_some() || !self.is_module_ref(m) {
                    return None;
                }
                let target_mod = g.imported_module(self.module, m)?;
                let entry = g.items.get(target_mod)?.get(field.as_str()).copied()?;
                let ItemKind::TypeAlias(idx) = entry.kind else {
                    return None;
                };
                if !g.refines.contains_key(&idx) {
                    return None;
                }
                if !entry.is_pub {
                    self.d.error_hint(
                        "E0102",
                        *field_span,
                        format!("type `{m}.{field}` is private"),
                        format!("mark `{field}` as `pub` in module `{m}`"),
                    );
                }
                Some(idx)
            }
            _ => None,
        }
    }

    /// `Refined.of(x)`: `Some(x)` when `x` satisfies the refinement, else `None`.
    ///
    /// Lowers to: `x` into a temporary, then `if pred(temp) { Some(temp) } else { None }`.
    fn refined_of(&mut self, refine: u32, args: &[Expr], span: Span) -> Option<Ck> {
        let g = self.g;
        let name = g.refines.get(&refine).map(|r| r.name.clone())?;
        let [arg] = args else {
            self.d.error(
                "E0202",
                span,
                format!("`{name}.of` expects exactly 1 argument"),
            );
            for arg in args {
                let _ = self.expr(arg, None);
            }
            return None;
        };
        let base = g.alias_type(refine)?;
        let value = self.expr_against(arg, &base)?;
        if self.table.is_none() {
            self.d.error(
                "E0207",
                span,
                format!("`{name}.of` cannot be used inside a refinement predicate"),
            );
            return None;
        }
        let slot = self.fresh_slot();
        let mut cond: Option<HirExpr> = None;
        for check in self.refine_checks(refine, slot, &base) {
            cond = Some(match cond {
                None => check.cond,
                Some(prev) => HirExpr {
                    kind: HirExprKind::Binary {
                        op: BinOp::And,
                        left: bx(prev),
                        right: bx(check.cond),
                    },
                    ty: TypeRef::Bool,
                    span,
                },
            });
        }
        let cond = cond?;
        let opt_ty = TypeRef::Option(bx(base.clone()));
        let value_span = value.e.span;
        let some = HirExpr {
            kind: HirExprKind::VariantInit {
                type_id: OPTION_TYPE_ID,
                variant_idx: 1,
                args: alloc::vec![HirExpr {
                    kind: HirExprKind::Local(slot),
                    ty: base,
                    span: value_span,
                }],
            },
            ty: opt_ty.clone(),
            span,
        };
        let none = HirExpr {
            kind: HirExprKind::VariantInit {
                type_id: OPTION_TYPE_ID,
                variant_idx: 0,
                args: Vec::new(),
            },
            ty: opt_ty.clone(),
            span,
        };
        let pick = HirExpr {
            kind: HirExprKind::If {
                cond: bx(cond),
                then_block: HirBlock {
                    stmts: Vec::new(),
                    tail: Some(bx(some)),
                    ty: opt_ty.clone(),
                    span,
                },
                else_expr: Some(bx(none)),
            },
            ty: opt_ty.clone(),
            span,
        };
        let block = HirBlock {
            stmts: alloc::vec![HirStmt {
                kind: HirStmtKind::Let {
                    slot: Some(slot),
                    value: value.e,
                },
                span: value_span,
            }],
            tail: Some(bx(pick)),
            ty: opt_ty.clone(),
            span,
        };
        self.of_sites.entry(span).or_insert(refine);
        Some(Ck::new(HirExprKind::Block(block), opt_ty, span, value.div))
    }
}
