//! Exhaustive search over the reachable states of a pure state machine.
//!
//! A program describes the machine with ordinary pure exports:
//!
//! - **init** `fn() -> S`: the starting state.
//! - **step** `fn(S, A) -> S` or `fn(S, A) -> Option<S>`: the state after an action. `None`
//!   means the action is not possible in that state.
//! - **rule** `fn(S) -> Bool` (optional): what must hold in every reachable state.
//!
//! [`search_states`] runs every action in every state it finds, breadth first, on the real
//! VM. The first state that breaks the rule, or the first action that traps, is therefore
//! reached by a shortest path. The verdict never overstates what is known:
//!
//! - [`VerificationStatus::Counterexample`]: a real path breaks the rule or traps.
//! - [`VerificationStatus::ExhaustiveWithinDomain`]: every reachable state was visited, for
//!   the listed actions, and nothing failed.
//! - [`VerificationStatus::Inconclusive`]: the state limit stopped the search. Every path of
//!   up to [`StateSearchReport::complete_depth`] actions was still checked.
//!
//! The search is deterministic: no randomness, clock, or I/O.

use std::collections::BTreeSet;
use std::fmt::{self, Write as _};
use std::sync::Arc;

use morrow_bytecode::Program;
use morrow_core::json::JsonWriter;
use morrow_core::{HostValue, Limits, RunStats, Trap, TrapKind, TypeDef, TypeRef, TypeTable};
use morrow_vm::NoopHost;

use crate::compare::{InputDomain, VerificationStatus, reached_externs, write_opt_str, write_trap};
use crate::linker::CallError;
use crate::session::Session;
use crate::testgen::{GeneratedTest, TestGenError, display_value, mr_literal, string_literal};
use crate::transcript::write_host_value;

/// Most distinct actions one search accepts.
pub const MAX_ACTIONS: usize = 1024;

/// Deepest payload nesting followed while listing the values of an action type.
const MAX_ACTION_NESTING: usize = 8;

/// Where the actions tried in every state come from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ActionSource {
    /// Every value of the action type, which must be finite: `Bool`, `Unit`, enums, and
    /// records, `Option`s, and `Result`s made of them.
    #[default]
    EveryValue,
    /// A pure export `fn() -> List<A>` that lists them.
    Export(String),
    /// A finite domain with one entry, for scalar action types.
    Domain(InputDomain),
}

/// What to search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateSearchOptions {
    /// Export that returns the starting state.
    pub init: String,
    /// Export that applies one action.
    pub step: String,
    /// Export that must return `true` in every reachable state. Without one the search only
    /// looks for traps.
    pub rule: Option<String>,
    pub actions: ActionSource,
    /// Most distinct states visited.
    pub max_states: usize,
    /// Limits of every single VM run.
    pub limits: Limits,
}

impl Default for StateSearchOptions {
    fn default() -> Self {
        Self {
            init: String::from("init"),
            step: String::from("step"),
            rule: None,
            actions: ActionSource::EveryValue,
            max_states: 10_000,
            limits: Limits::default(),
        }
    }
}

/// How a path fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateFailureKind {
    /// The rule returned `false` in the last state of the path.
    RuleBroken,
    /// Running `export` trapped. When it is the step, the last action of the path trapped and
    /// has no resulting state.
    Trapped { export: String, trap: Trap },
}

/// One action of a failing path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatePathStep {
    pub action: HostValue,
    /// The state after the action; `None` when the step trapped.
    pub state: Option<HostValue>,
}

/// A shortest path from the starting state to a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateFailure {
    pub kind: StateFailureKind,
    /// The starting state; `None` when `init` itself trapped.
    pub start: Option<HostValue>,
    pub path: Vec<StatePathStep>,
}

/// Result of [`search_states`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateSearchReport {
    pub status: VerificationStatus,
    pub init: String,
    pub step: String,
    pub rule: Option<String>,
    /// Actions tried in every state.
    pub actions: usize,
    /// Distinct states visited.
    pub states: usize,
    /// Steps that led to a state, whether or not it was new.
    pub transitions: u64,
    /// Every path of up to this many actions was checked.
    pub complete_depth: usize,
    pub failure: Option<StateFailure>,
    pub note: Option<String>,
}

impl StateSearchReport {
    /// Canonical JSON form of the report.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"mode\":\"states\",\"status\":\"");
        w.push_raw(self.status.as_str());
        w.push_raw("\",\"init\":");
        w.push_str(&self.init);
        w.push_raw(",\"step\":");
        w.push_str(&self.step);
        w.push_raw(",\"rule\":");
        write_opt_str(&mut w, self.rule.as_deref());
        w.push_raw(",\"actions\":");
        push_usize(&mut w, self.actions);
        w.push_raw(",\"states\":");
        push_usize(&mut w, self.states);
        w.push_raw(",\"transitions\":");
        w.push_u64(self.transitions);
        w.push_raw(",\"complete_depth\":");
        push_usize(&mut w, self.complete_depth);
        w.push_raw(",\"failure\":");
        match &self.failure {
            Some(failure) => write_failure(&mut w, failure),
            None => w.push_null(),
        }
        w.push_raw(",\"note\":");
        write_opt_str(&mut w, self.note.as_deref());
        w.push_char('}');
        w.into_string()
    }
}

fn push_usize(w: &mut JsonWriter, n: usize) {
    w.push_u64(u64::try_from(n).unwrap_or(u64::MAX));
}

fn write_failure(w: &mut JsonWriter, failure: &StateFailure) {
    let write_state = |w: &mut JsonWriter, state: Option<&HostValue>| match state {
        Some(state) => write_host_value(w, state),
        None => w.push_null(),
    };
    match &failure.kind {
        StateFailureKind::RuleBroken => w.push_raw("{\"kind\":\"rule_broken\""),
        StateFailureKind::Trapped { export, trap } => {
            w.push_raw("{\"kind\":\"trapped\",\"export\":");
            w.push_str(export);
            w.push_raw(",\"trap\":");
            write_trap(w, trap);
        }
    }
    w.push_raw(",\"start\":");
    write_state(w, failure.start.as_ref());
    w.push_raw(",\"path\":[");
    for (i, step) in failure.path.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"action\":");
        write_state(w, Some(&step.action));
        w.push_raw(",\"state\":");
        write_state(w, step.state.as_ref());
        w.push_char('}');
    }
    w.push_raw("]}");
}

/// Why a search could not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateSearchError {
    ExportNotFound(String),
    /// The export reaches host externs, so a state would not determine what happens next.
    ImpureExport {
        export: String,
        externs: Vec<String>,
    },
    /// The export does not have the shape its role needs.
    WrongSignature {
        export: String,
        expected: String,
        actual: String,
    },
    /// The actions could not be listed.
    InvalidActions(String),
}

impl fmt::Display for StateSearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found in program"),
            Self::ImpureExport { export, externs } => write!(
                f,
                "export `{export}` reaches host externs ({}); a state search needs pure exports",
                externs.join(", ")
            ),
            Self::WrongSignature {
                export,
                expected,
                actual,
            } => write!(f, "export `{export}` is `{actual}`, but must be {expected}"),
            Self::InvalidActions(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for StateSearchError {}

// -------------------------------------------------------------------------------------------
// Checking the machine's shape
// -------------------------------------------------------------------------------------------

/// What the checked signatures say about the machine.
struct Machine {
    action: TypeRef,
    /// The step returns `Option<S>`.
    optional: bool,
}

fn signature_text(params: &[TypeRef], ret: &TypeRef, types: &TypeTable) -> String {
    let params: Vec<String> = params.iter().map(|p| p.display_with(types)).collect();
    format!("fn({}) -> {}", params.join(", "), ret.display_with(types))
}

fn pure_signature<'p>(
    program: &'p Program,
    export: &str,
) -> Result<(&'p [TypeRef], &'p TypeRef), StateSearchError> {
    let (idx, func) = program
        .find_export(export)
        .ok_or_else(|| StateSearchError::ExportNotFound(export.to_owned()))?;
    let externs = reached_externs(program, idx);
    if !externs.is_empty() {
        return Err(StateSearchError::ImpureExport {
            export: export.to_owned(),
            externs,
        });
    }
    Ok((&func.sig.params, &func.sig.ret))
}

fn check_machine(
    program: &Program,
    options: &StateSearchOptions,
) -> Result<Machine, StateSearchError> {
    let types = &program.types;
    let wrong = |export: &str, params: &[TypeRef], ret: &TypeRef, expected: String| {
        StateSearchError::WrongSignature {
            export: export.to_owned(),
            expected,
            actual: signature_text(params, ret, types),
        }
    };
    let (params, state) = pure_signature(program, &options.init)?;
    if !params.is_empty() {
        let expected = String::from("the start function `fn() -> State`");
        return Err(wrong(&options.init, params, state, expected));
    }
    let (params, ret) = pure_signature(program, &options.step)?;
    let optional = matches!(ret, TypeRef::Option(inner) if **inner == *state);
    let action = match params {
        [from, action] if from == state && (ret == state || optional) => action,
        _ => {
            let s = state.display_with(types);
            let expected = format!(
                "the step function `fn({s}, Action) -> {s}` or `fn({s}, Action) -> Option<{s}>`"
            );
            return Err(wrong(&options.step, params, ret, expected));
        }
    };
    if let Some(rule) = &options.rule {
        let (params, ret) = pure_signature(program, rule)?;
        if params != std::slice::from_ref(state) || *ret != TypeRef::Bool {
            let expected = format!("the rule `fn({}) -> Bool`", state.display_with(types));
            return Err(wrong(rule, params, ret, expected));
        }
    }
    Ok(Machine {
        action: action.clone(),
        optional,
    })
}

// -------------------------------------------------------------------------------------------
// Listing actions
// -------------------------------------------------------------------------------------------

/// Every value of `ty` in declaration order, or `None` when there are more than
/// [`MAX_ACTIONS`] or the type is not finite.
fn every_value(ty: &TypeRef, types: &TypeTable, depth: usize) -> Option<Vec<HostValue>> {
    let depth = depth.checked_sub(1)?;
    let variants = |type_name: &str, variants: &[(&str, &[TypeRef])]| {
        let mut out = Vec::new();
        for (name, payload) in variants {
            for fields in every_tuple(payload, types, depth)? {
                out.push(HostValue::Variant {
                    type_name: type_name.to_owned(),
                    variant_name: (*name).to_owned(),
                    fields,
                });
            }
            if out.len() > MAX_ACTIONS {
                return None;
            }
        }
        Some(out)
    };
    match ty {
        TypeRef::Unit => Some(vec![HostValue::Unit]),
        TypeRef::Bool => Some(vec![HostValue::Bool(false), HostValue::Bool(true)]),
        TypeRef::Int | TypeRef::Float | TypeRef::String | TypeRef::List(_) | TypeRef::Map(..) => {
            None
        }
        TypeRef::Option(inner) => variants(
            "Option",
            &[("None", &[]), ("Some", std::slice::from_ref(&**inner))],
        ),
        TypeRef::Result(ok, err) => variants(
            "Result",
            &[
                ("Ok", std::slice::from_ref(&**ok)),
                ("Err", std::slice::from_ref(&**err)),
            ],
        ),
        TypeRef::Record(id) | TypeRef::Enum(id) => match types.get(*id)? {
            TypeDef::Record { name, fields } => {
                let fields: Vec<TypeRef> = fields.iter().map(|f| f.ty.clone()).collect();
                Some(
                    every_tuple(&fields, types, depth)?
                        .into_iter()
                        .map(|fields| HostValue::Record {
                            type_name: name.clone(),
                            fields,
                        })
                        .collect(),
                )
            }
            TypeDef::Enum { name, variants: v } => {
                let v: Vec<(&str, &[TypeRef])> = v
                    .iter()
                    .map(|v| (v.name.as_str(), v.payload.as_slice()))
                    .collect();
                variants(name, &v)
            }
        },
    }
}

/// Every combination of one value per type, in lexicographic order.
fn every_tuple(tys: &[TypeRef], types: &TypeTable, depth: usize) -> Option<Vec<Vec<HostValue>>> {
    let mut out: Vec<Vec<HostValue>> = vec![Vec::new()];
    for ty in tys {
        let values = every_value(ty, types, depth)?;
        if out.len().checked_mul(values.len())? > MAX_ACTIONS {
            return None;
        }
        out = out
            .iter()
            .flat_map(|head| {
                values.iter().map(move |value| {
                    let mut tuple = head.clone();
                    tuple.push(value.clone());
                    tuple
                })
            })
            .collect();
    }
    Some(out)
}

fn list_actions(
    program: &Program,
    session: &mut Session,
    options: &StateSearchOptions,
    action: &TypeRef,
) -> Result<Vec<HostValue>, StateSearchError> {
    let types = &program.types;
    let invalid = StateSearchError::InvalidActions;
    let too_many = || {
        invalid(format!(
            "the search takes at most {MAX_ACTIONS} actions; list fewer"
        ))
    };
    let actions = match &options.actions {
        ActionSource::EveryValue => {
            every_value(action, types, MAX_ACTION_NESTING).ok_or_else(|| {
                let action = action.display_with(types);
                invalid(format!(
                    "`{action}` has no short finite list of values, so the actions must be \
                     named: add a pure export `fn() -> List<{action}>`"
                ))
            })?
        }
        ActionSource::Export(export) => {
            let (params, ret) = pure_signature(program, export)?;
            if !params.is_empty() || !matches!(ret, TypeRef::List(inner) if **inner == *action) {
                return Err(StateSearchError::WrongSignature {
                    export: export.clone(),
                    expected: format!(
                        "the action list `fn() -> List<{}>`",
                        action.display_with(types)
                    ),
                    actual: signature_text(params, ret, types),
                });
            }
            match session.call(&mut NoopHost, export, &[], options.limits) {
                Ok(outcome) => match outcome.value {
                    HostValue::List(values) => values,
                    other => {
                        return Err(invalid(format!(
                            "export `{export}` returned {}, not a list",
                            display_value(&other, types)
                        )));
                    }
                },
                Err(CallError::Trap(trap)) => {
                    return Err(invalid(format!(
                        "export `{export}` trapped {}: {}",
                        trap.kind, trap.message
                    )));
                }
                Err(CallError::ExportNotFound(name)) => {
                    return Err(StateSearchError::ExportNotFound(name));
                }
            }
        }
        ActionSource::Domain(domain) => {
            domain
                .validate(std::slice::from_ref(action))
                .map_err(|msg| invalid(format!("invalid action domain: {msg}")))?;
            domain
                .iter_ordered(u64::try_from(MAX_ACTIONS).unwrap_or(u64::MAX))
                .ok_or_else(too_many)?
                .flatten()
                .collect()
        }
    };
    if actions.is_empty() {
        return Err(invalid(String::from("there are no actions to try")));
    }
    if actions.len() > MAX_ACTIONS {
        return Err(too_many());
    }
    Ok(actions)
}

// -------------------------------------------------------------------------------------------
// Search
// -------------------------------------------------------------------------------------------

/// A visited state and how it was first reached.
struct Node {
    state: HostValue,
    /// Parent node and index of the action taken there; `None` for the starting state.
    from: Option<(usize, usize)>,
    depth: usize,
}

struct Search<'p> {
    options: &'p StateSearchOptions,
    session: Session,
    actions: Vec<HostValue>,
    nodes: Vec<Node>,
    /// Canonical text of every visited state (`HostValue` itself is not `Ord`).
    seen: BTreeSet<String>,
    transitions: u64,
}

/// How the search ended.
enum End {
    Complete,
    Failed(StateFailure),
    /// The state limit was reached while expanding a state at this depth.
    Limit(usize),
}

impl Search<'_> {
    fn call(&mut self, export: &str, args: &[HostValue]) -> Result<HostValue, StateFailureKind> {
        match self
            .session
            .call(&mut NoopHost, export, args, self.options.limits)
        {
            Ok(outcome) => Ok(outcome.value),
            Err(CallError::Trap(trap)) => Err(StateFailureKind::Trapped {
                export: export.to_owned(),
                trap,
            }),
            // Every export was looked up before the search began.
            Err(CallError::ExportNotFound(name)) => Err(StateFailureKind::Trapped {
                trap: Trap {
                    kind: TrapKind::BadBytecode,
                    message: format!("export `{name}` not found"),
                    frames: Vec::new(),
                    omitted_frames: 0,
                    stats: RunStats::default(),
                },
                export: name,
            }),
        }
    }

    /// The path to `node`, optionally followed by one more action that has no state.
    fn failure(
        &self,
        kind: StateFailureKind,
        node: usize,
        trapped_action: Option<usize>,
    ) -> StateFailure {
        let action_at = |i: usize| self.actions.get(i).cloned().unwrap_or(HostValue::Unit);
        let mut path: Vec<StatePathStep> = trapped_action
            .map(|action| StatePathStep {
                action: action_at(action),
                state: None,
            })
            .into_iter()
            .collect();
        let mut start = None;
        let mut at = Some(node);
        while let Some(current) = at.and_then(|i| self.nodes.get(i)) {
            at = if let Some((parent, action)) = current.from {
                path.push(StatePathStep {
                    action: action_at(action),
                    state: Some(current.state.clone()),
                });
                Some(parent)
            } else {
                start = Some(current.state.clone());
                None
            };
        }
        path.reverse();
        StateFailure { kind, start, path }
    }

    /// Record a new state and check the rule in it. Returns the failure, if any.
    fn visit(&mut self, node: Node) -> Option<StateFailure> {
        let state = node.state.clone();
        let index = self.nodes.len();
        self.nodes.push(node);
        let rule = self.options.rule.as_deref()?;
        match self.call(rule, std::slice::from_ref(&state)) {
            Ok(HostValue::Bool(true)) => None,
            Ok(_) => Some(self.failure(StateFailureKind::RuleBroken, index, None)),
            Err(kind) => Some(self.failure(kind, index, None)),
        }
    }

    fn run(&mut self, machine: &Machine) -> End {
        let options = self.options;
        let start = match self.call(&options.init, &[]) {
            Ok(state) => state,
            Err(kind) => {
                return End::Failed(StateFailure {
                    kind,
                    start: None,
                    path: Vec::new(),
                });
            }
        };
        self.seen.insert(start.format_canonical());
        if let Some(failure) = self.visit(Node {
            state: start,
            from: None,
            depth: 0,
        }) {
            return End::Failed(failure);
        }
        let mut current = 0_usize;
        while let Some(node) = self.nodes.get(current) {
            let depth = node.depth;
            let mut args = [node.state.clone(), HostValue::Unit];
            for index in 0..self.actions.len() {
                if let (Some(slot), Some(action)) = (args.get_mut(1), self.actions.get(index)) {
                    *slot = action.clone();
                }
                let next = match self.call(&options.step, &args) {
                    Ok(value) => value,
                    Err(kind) => return End::Failed(self.failure(kind, current, Some(index))),
                };
                let next = if machine.optional {
                    match some_payload(next) {
                        Some(state) => state,
                        None => continue,
                    }
                } else {
                    next
                };
                self.transitions = self.transitions.saturating_add(1);
                let key = next.format_canonical();
                if self.seen.contains(&key) {
                    continue;
                }
                if self.nodes.len() >= options.max_states {
                    return End::Limit(depth);
                }
                self.seen.insert(key);
                if let Some(failure) = self.visit(Node {
                    state: next,
                    from: Some((current, index)),
                    depth: depth.saturating_add(1),
                }) {
                    return End::Failed(failure);
                }
            }
            current = current.saturating_add(1);
        }
        End::Complete
    }
}

/// The payload of `Some(value)`; `None` for `None`.
fn some_payload(value: HostValue) -> Option<HostValue> {
    match value {
        HostValue::Variant { mut fields, .. } => fields.pop(),
        _ => None,
    }
}

/// Visit every state `options.step` can reach from `options.init`, breadth first, and check
/// `options.rule` in each.
///
/// Every reported failure is a shortest path in number of actions, and each of its steps ran
/// on the real VM.
pub fn search_states(
    program: &Arc<Program>,
    options: &StateSearchOptions,
) -> Result<StateSearchReport, StateSearchError> {
    let machine = check_machine(program, options)?;
    let mut session = Session::new(Arc::clone(program));
    let actions = list_actions(program, &mut session, options, &machine.action)?;
    let mut search = Search {
        options,
        session,
        actions,
        nodes: Vec::new(),
        seen: BTreeSet::new(),
        transitions: 0,
    };
    let end = search.run(&machine);
    let deepest = search.nodes.last().map_or(0, |node| node.depth);
    let mut report = StateSearchReport {
        status: VerificationStatus::ExhaustiveWithinDomain,
        init: options.init.clone(),
        step: options.step.clone(),
        rule: options.rule.clone(),
        actions: search.actions.len(),
        states: search.nodes.len(),
        transitions: search.transitions,
        complete_depth: deepest,
        failure: None,
        note: None,
    };
    match end {
        End::Complete => {}
        End::Failed(failure) => {
            report.status = VerificationStatus::Counterexample;
            // Every shorter path was checked before this one.
            report.complete_depth = failure.path.len().saturating_sub(1);
            report.failure = Some(failure);
        }
        End::Limit(depth) => {
            report.status = VerificationStatus::Inconclusive;
            report.complete_depth = depth;
            report.note = Some(format!(
                "stopped at the limit of {} states; every path of up to {depth} actions was \
                 checked",
                options.max_states
            ));
        }
    }
    Ok(report)
}

// -------------------------------------------------------------------------------------------
// Regression tests
// -------------------------------------------------------------------------------------------

/// A `test` block for `program`'s root module that repeats the failing path of `report`.
///
/// The test fails until the path no longer breaks the rule or traps. A step that returns
/// `Option` may also start refusing one of the actions; the test passes then, because the
/// failing state is out of reach on that path.
pub fn generate_state_test(
    program: &Program,
    report: &StateSearchReport,
    test_name: &str,
) -> Result<GeneratedTest, TestGenError> {
    let failure = report.failure.as_ref().ok_or_else(|| {
        TestGenError::UnsupportedType(String::from("the report has no failing path"))
    })?;
    let (_, step) = program
        .find_export(&report.step)
        .ok_or_else(|| TestGenError::ExportNotFound(report.step.clone()))?;
    let (_, init) = program
        .find_export(&report.init)
        .ok_or_else(|| TestGenError::ExportNotFound(report.init.clone()))?;
    let action_type = step.sig.params.get(1).ok_or_else(|| {
        TestGenError::UnsupportedType(String::from("the step function takes no action"))
    })?;
    let optional = step.sig.ret != init.sig.ret;
    let mut body = String::new();
    // The last state exists unless `init` or the last action trapped.
    let ends_in_state = failure.start.is_some()
        && failure
            .path
            .last()
            .is_none_or(|taken| taken.state.is_some());
    let checked_by = report.rule.as_ref().filter(|_| ends_in_state);
    let start = if failure.path.is_empty() && checked_by.is_none() {
        "_"
    } else {
        "s0"
    };
    let _ = writeln!(body, "    let {start} = {}()", report.init);
    for (i, taken) in failure.path.iter().enumerate() {
        let action = mr_literal(&taken.action, action_type, &program.types, None)?;
        let next = i.saturating_add(1);
        let call = format!("{}(s{i}, {action})", report.step);
        if taken.state.is_none() {
            let _ = writeln!(body, "    let _ = {call}");
        } else if optional {
            let _ = writeln!(
                body,
                "    let Some(s{next}) = {call} else {{\n        return\n    }}"
            );
        } else {
            let _ = writeln!(body, "    let s{next} = {call}");
        }
    }
    if let Some(rule) = checked_by {
        let _ = writeln!(body, "    assert({rule}(s{}))", failure.path.len());
    }
    let test_name = if test_name.is_empty() {
        default_test_name(report)
    } else {
        test_name.to_owned()
    };
    Ok(GeneratedTest {
        source: format!("test {} {{\n{body}}}\n", string_literal(&test_name)),
        test_name,
        uses_call_ordinals: false,
        warnings: Vec::new(),
    })
}

/// `<rule> holds after <n> actions`, or `<step> does not trap after <n> actions`.
pub fn default_test_name(report: &StateSearchReport) -> String {
    let actions = report.failure.as_ref().map_or(0, |f| f.path.len());
    let plural = if actions == 1 { "" } else { "s" };
    match report.failure.as_ref().map(|f| &f.kind) {
        Some(StateFailureKind::Trapped { export, .. }) => {
            format!("{export} does not trap after {actions} action{plural}")
        }
        _ => format!(
            "{} holds after {actions} action{plural}",
            report.rule.as_deref().unwrap_or("the rule")
        ),
    }
}
