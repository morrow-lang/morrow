//! Bounded, evidence-based explanations of a selected derived output JSON Pointer.
//!
//! Combines three strictly separated kinds of evidence without modifying the compiler or VM:
//!
//! 1. **Observed composition origins**: where each input field or collection element came from
//!    (supplied layer, declared source default with span, or implicit `None`).
//! 2. **Measured bounded counterfactuals**: single-input reverts (to prior layer or default)
//!    and deterministic type-/range-valid probes, plus optional layer-removal counterfactuals
//!    to surface coupled multi-field invariants, all executed under the caller's [`Limits`].
//! 3. **Optional sidecar source spans**: when `include_source_spans` is enabled and the crate
//!    is built with the `debug` feature, a lazy `DebugSidecar` + bounded stepped trace locates
//!    the enclosing output record constructor, any omitted output field default, and source
//!    branches whose direction counts differed in changed counterfactual runs.
//!
//! No result claims universal causation: unchanged probes do not rule out thresholds, masking,
//! or multi-input interactions, and failed counterfactuals are reported as inconclusive.

mod inputs;
mod pointer;
mod render;
mod trace;

use std::fmt;
use std::sync::Arc;

use morrow_bytecode::BranchKind;
use morrow_core::sha256::sha256_hex;
use morrow_core::{HostValue, Limits, RunStats};

use self::inputs::{InputCandidate, InterventionPlan, apply_mutation, discover_inputs};
use self::pointer::{lookup_json, validate_output_pointer};
use crate::config::strict::{
    ComposeError, ComposeErrorKind, ComposeOptions, ConfigError, ConfigLayer, ConfigProgram, Json,
    compact,
};
use crate::config::{ConfigSession, diff_nodes};
use crate::impact::SourceSite;

/// Format tag of [`OutputExplanation::to_json`].
pub const OUTPUT_EXPLANATION_FORMAT: &str = "morrow-config-output-explanation";

/// Schema version of [`OutputExplanation::to_json`].
pub const OUTPUT_EXPLANATION_VERSION: u32 = 1;

const DEFAULT_MAX_EVALUATIONS: usize = 64;
const DEFAULT_MAX_TRACE_STEPS: usize = 200_000;
const DEFAULT_MAX_BRANCH_TRACES: usize = 8;
const DEFAULT_MAX_REPORT_BYTES: usize = 1 << 20;
const MAX_LAYER_CHANGED_INPUTS: usize = 32;

/// Bounds and toggles for [`ConfigProgram::explain_output_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputExplainOptions {
    /// Maximum counterfactual VM evaluations beyond the baseline run (default: `64`).
    pub max_evaluations: usize,
    /// Maximum single-steps per traced run for sidecar source spans (default: `200_000`).
    pub max_trace_steps: usize,
    /// Maximum changed counterfactuals to single-step for divergent branch spans (default: `8`).
    pub max_branch_traces: usize,
    /// Maximum bytes of retained JSON values and labels in the report (default: `1 MiB`).
    pub max_report_bytes: usize,
    /// Run deterministic type-/range-valid synthetic probes for inputs with no distinct prior
    /// layer or default value (default: `true`).
    pub include_probes: bool,
    /// Also measure removing each supplied layer within the remaining evaluation budget
    /// (default: `true`).
    pub include_layer_effects: bool,
    /// Collect output constructor, omitted-default, and divergent branch spans via
    /// `DebugSidecar` when available (default: `true`). Input default declaration spans from
    /// `ConfigProgram` metadata are always included.
    pub include_source_spans: bool,
}

impl Default for OutputExplainOptions {
    fn default() -> Self {
        Self {
            max_evaluations: DEFAULT_MAX_EVALUATIONS,
            max_trace_steps: DEFAULT_MAX_TRACE_STEPS,
            max_branch_traces: DEFAULT_MAX_BRANCH_TRACES,
            max_report_bytes: DEFAULT_MAX_REPORT_BYTES,
            include_probes: true,
            include_layer_effects: true,
            include_source_spans: true,
        }
    }
}

impl OutputExplainOptions {
    #[must_use]
    pub const fn max_evaluations(mut self, count: usize) -> Self {
        self.max_evaluations = count;
        self
    }

    #[must_use]
    pub const fn max_trace_steps(mut self, steps: usize) -> Self {
        self.max_trace_steps = steps;
        self
    }

    #[must_use]
    pub const fn max_branch_traces(mut self, count: usize) -> Self {
        self.max_branch_traces = count;
        self
    }

    #[must_use]
    pub const fn max_report_bytes(mut self, bytes: usize) -> Self {
        self.max_report_bytes = bytes;
        self
    }

    #[must_use]
    pub const fn include_probes(mut self, include: bool) -> Self {
        self.include_probes = include;
        self
    }

    #[must_use]
    pub const fn include_layer_effects(mut self, include: bool) -> Self {
        self.include_layer_effects = include;
        self
    }

    #[must_use]
    pub const fn include_source_spans(mut self, include: bool) -> Self {
        self.include_source_spans = include;
        self
    }
}

/// Where an input value in the baseline configuration came from (observed during composition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputOriginKind {
    /// Written explicitly by a supplied layer.
    Layer,
    /// Filled from a declared field or constructor default in Morrow source.
    Default,
    /// Omitted `Option` field with no declared default (`None`).
    ImplicitNone,
}

impl InputOriginKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Layer => "layer",
            Self::Default => "default",
            Self::ImplicitNone => "implicit_none",
        }
    }
}

/// Observed origin of one input value in the baseline configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputOrigin {
    pub kind: InputOriginKind,
    /// Layer name, `file:line:col` default location, or `"implicit None"`.
    pub source: String,
    /// When a default filled a field inside a layer's element or option, that enclosing layer.
    pub via_layer: Option<String>,
    /// Source span of the declared default, when `kind == InputOriginKind::Default`.
    pub site: Option<SourceSite>,
}

/// How an individual input was changed for its counterfactual run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InterventionKind {
    /// Reverted only this input to the value written by an earlier supplied layer.
    RevertToLayer,
    /// Reverted only this input to its declared source default.
    RevertToDefault,
    /// Reverted only this input to implicit `None`.
    RevertToImplicitNone,
    /// Replaced only this input with a deterministic type- and range-valid synthetic probe.
    SyntheticProbe,
    /// No distinct valid alternative value exists within the input's type/bounds.
    Untestable,
}

impl InterventionKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RevertToLayer => "revert_to_layer",
            Self::RevertToDefault => "revert_to_default",
            Self::RevertToImplicitNone => "revert_to_implicit_none",
            Self::SyntheticProbe => "synthetic_probe",
            Self::Untestable => "untestable",
        }
    }

    pub const fn is_revert(self) -> bool {
        matches!(
            self,
            Self::RevertToLayer | Self::RevertToDefault | Self::RevertToImplicitNone
        )
    }
}

/// Measured result of running the export on a counterfactual input under the baseline limits.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CounterfactualOutcome {
    /// The counterfactual validated and the selected output JSON Pointer changed
    /// (including appearing from absent or becoming absent).
    Changed {
        /// Compact typed JSON at `pointer` in the counterfactual run, or `None` when absent
        /// or omitted for report size budget.
        counterfactual_output: Option<String>,
        /// Whether `pointer` existed in the counterfactual output.
        counterfactual_present: bool,
        /// Whether `counterfactual_output` was omitted to stay within `max_report_bytes`.
        output_omitted: bool,
        fuel_used: u64,
        mem_peak: u64,
    },
    /// The counterfactual validated and the selected output JSON Pointer stayed identical.
    /// Does not prove the input can never affect the output under other inputs.
    Unchanged { fuel_used: u64, mem_peak: u64 },
    /// The counterfactual failed composition or evaluation (contract, trap, or limit).
    /// Inconclusive: neither confirms nor rules out sensitivity.
    Unavailable {
        stage: &'static str,
        kind: &'static str,
        message: String,
    },
    /// No counterfactual run was executed for this candidate.
    Untested { reason: &'static str },
}

/// One source branch whose taken/not-taken counts differed between baseline and counterfactual.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct BranchEvidence {
    pub kind: BranchKind,
    pub site: SourceSite,
}

/// Measured counterfactual evidence for one individual input field or element.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputEffect {
    /// Strict input path, e.g. `opts.web.port` or `opts.hosts[0].port`.
    pub path: String,
    /// RFC 6901 JSON Pointer inside the composed input object, e.g. `/opts/web/port`.
    pub pointer: String,
    /// Observed origin of this input in the baseline configuration.
    pub origin: InputOrigin,
    /// Compact typed JSON of this input in the baseline (`None` when omitted for budget).
    pub observed_input: Option<String>,
    /// Whether `observed_input` was omitted to stay within `max_report_bytes`.
    pub observed_input_omitted: bool,
    /// How the counterfactual input was chosen.
    pub intervention: InterventionKind,
    /// Compact typed JSON of the counterfactual input (`None` if untestable or omitted).
    pub counterfactual_input: Option<String>,
    /// Whether `counterfactual_input` was omitted to stay within `max_report_bytes`.
    pub counterfactual_input_omitted: bool,
    /// Source of the counterfactual input (prior layer name, default location, `"implicit None"`,
    /// or `"synthetic probe"`).
    pub counterfactual_source: Option<String>,
    /// Source span of the counterfactual default, when `intervention == RevertToDefault`.
    pub counterfactual_site: Option<SourceSite>,
    /// Measured outcome of the counterfactual evaluation.
    pub outcome: CounterfactualOutcome,
    /// Observed source branches whose direction counts differed in this counterfactual run.
    pub changed_branches: Vec<BranchEvidence>,
}

/// Measured counterfactual evidence from omitting one entire supplied layer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LayerOutputEffect {
    pub layer: String,
    /// JSON Pointers of composed inputs that differed when this layer was omitted (bounded).
    pub changed_inputs: Vec<String>,
    /// Count of additional changed input pointers omitted for compactness.
    pub omitted_inputs: usize,
    pub outcome: CounterfactualOutcome,
    pub changed_branches: Vec<BranchEvidence>,
}

/// Observed output record construction provenance from `DebugSidecar` + bounded stepped trace.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutputConstruction {
    pub record_name: String,
    pub record_pointer: String,
    pub field_name: Option<String>,
    pub omitted_default: bool,
    pub ambiguous: bool,
    pub constructor_site: Option<SourceSite>,
    pub default_site: Option<SourceSite>,
}

/// Status of optional `DebugSidecar` stepped source-span tracing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SourceTraceStatus {
    /// Baseline (and changed counterfactuals up to budget) traced completely.
    Complete,
    /// Trace hit `max_trace_steps` or `max_branch_traces`; partial spans may be present.
    Truncated,
    /// Disabled by [`OutputExplainOptions::include_source_spans`] = `false`.
    Disabled,
    /// Built without the `debug` feature, or sidecar digest did not match the compiled program.
    Unavailable,
}

impl SourceTraceStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Truncated => "truncated",
            Self::Disabled => "disabled",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Accounting of configured limits and work performed while building [`OutputExplanation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExplainBudget {
    pub max_evaluations: usize,
    pub evaluations_used: usize,
    pub max_trace_steps: usize,
    pub max_branch_traces: usize,
    pub branch_traces_used: usize,
    pub max_report_bytes: usize,
    pub candidates_discovered: usize,
    pub candidates_omitted: usize,
    pub layers_omitted: usize,
    pub values_omitted: usize,
    pub total_counterfactual_fuel: u64,
    pub source_trace: SourceTraceStatus,
}

#[derive(Debug)]
enum BaselinePlan {
    Validated { sha256: String, stats: RunStats },
    Compose(ComposeError),
    Evaluate(ConfigError),
}

/// Bounded, evidence-based explanation of one derived output JSON Pointer.
#[derive(Debug)]
pub struct OutputExplanation {
    export: String,
    pointer: String,
    limits: Limits,
    baseline: BaselinePlan,
    target_present: bool,
    observed_value: Option<String>,
    observed_value_omitted: bool,
    output_construction: Option<OutputConstruction>,
    input_effects: Vec<InputEffect>,
    layer_effects: Vec<LayerOutputEffect>,
    budget: ExplainBudget,
}

impl OutputExplanation {
    pub fn export(&self) -> &str {
        &self.export
    }

    pub fn pointer(&self) -> &str {
        &self.pointer
    }

    pub const fn limits(&self) -> Limits {
        self.limits
    }

    /// Whether the baseline configuration composed and validated.
    pub const fn baseline_validated(&self) -> bool {
        matches!(self.baseline, BaselinePlan::Validated { .. })
    }

    /// SHA-256 of the validated baseline output document.
    pub fn baseline_sha256(&self) -> Option<&str> {
        match &self.baseline {
            BaselinePlan::Validated { sha256, .. } => Some(sha256),
            _ => None,
        }
    }

    /// Metering stats of the validated baseline evaluation.
    pub const fn baseline_stats(&self) -> Option<RunStats> {
        match &self.baseline {
            BaselinePlan::Validated { stats, .. } => Some(*stats),
            _ => None,
        }
    }

    /// Why the baseline failed to compose (mirrors `LayerEffect::with_layer_compose_error`).
    pub const fn baseline_compose_error(&self) -> Option<&ComposeError> {
        match &self.baseline {
            BaselinePlan::Compose(err) => Some(err),
            _ => None,
        }
    }

    /// Why the baseline failed to evaluate (mirrors `LayerEffect::with_layer_error`).
    pub const fn baseline_error(&self) -> Option<&ConfigError> {
        match &self.baseline {
            BaselinePlan::Evaluate(err) => Some(err),
            _ => None,
        }
    }

    /// Whether `pointer` exists in the validated baseline output.
    pub const fn target_present(&self) -> bool {
        self.target_present
    }

    /// Compact typed JSON at `pointer` in the baseline output, or `None` when absent,
    /// baseline failed, or omitted for report budget.
    pub fn observed_value(&self) -> Option<&str> {
        self.observed_value.as_deref()
    }

    /// Whether `observed_value` was omitted to stay within `max_report_bytes`.
    pub const fn observed_value_omitted(&self) -> bool {
        self.observed_value_omitted
    }

    /// Observed enclosing output record construction site from sidecar replay, if available.
    pub const fn output_construction(&self) -> Option<&OutputConstruction> {
        self.output_construction.as_ref()
    }

    /// All recorded single-input counterfactual results, sorted by input JSON Pointer.
    pub fn input_effects(&self) -> &[InputEffect] {
        &self.input_effects
    }

    /// Individual inputs whose counterfactual changed the selected output JSON Pointer.
    pub fn sensitive_inputs(&self) -> impl Iterator<Item = &InputEffect> {
        self.input_effects
            .iter()
            .filter(|e| matches!(e.outcome, CounterfactualOutcome::Changed { .. }))
    }

    /// Individual inputs whose counterfactual failed validation (inconclusive).
    pub fn unavailable_inputs(&self) -> impl Iterator<Item = &InputEffect> {
        self.input_effects
            .iter()
            .filter(|e| matches!(e.outcome, CounterfactualOutcome::Unavailable { .. }))
    }

    /// Measured layer-removal counterfactuals (in supplied layer order).
    pub fn layer_effects(&self) -> &[LayerOutputEffect] {
        &self.layer_effects
    }

    /// Supplied layers whose omission changed the selected output JSON Pointer.
    pub fn sensitive_layers(&self) -> impl Iterator<Item = &LayerOutputEffect> {
        self.layer_effects
            .iter()
            .filter(|e| matches!(e.outcome, CounterfactualOutcome::Changed { .. }))
    }

    /// Execution and retention budget accounting.
    pub const fn budget(&self) -> ExplainBudget {
        self.budget
    }

    /// Whether baseline validated and all discovered inputs and layers were tested without
    /// hitting evaluation or trace truncation limits.
    pub const fn is_complete(&self) -> bool {
        self.baseline_validated()
            && self.budget.candidates_omitted == 0
            && self.budget.layers_omitted == 0
            && self.budget.values_omitted == 0
            && !matches!(self.budget.source_trace, SourceTraceStatus::Truncated)
    }

    /// Versioned JSON: format `morrow-config-output-explanation`, version 1.
    pub fn to_json(&self) -> String {
        render::to_json(self)
    }
}

impl fmt::Display for OutputExplanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        render::fmt_display(self, f)
    }
}

const fn compose_kind_name(kind: ComposeErrorKind) -> &'static str {
    match kind {
        ComposeErrorKind::InvalidDocument => "invalid_document",
        ComposeErrorKind::InvalidValue => "invalid_value",
        ComposeErrorKind::UnknownField => "unknown_field",
        ComposeErrorKind::MissingValue => "missing_value",
        ComposeErrorKind::Conflict => "conflict",
        ComposeErrorKind::OutOfRange => "out_of_range",
        ComposeErrorKind::Limit => "limit",
        ComposeErrorKind::Unobserved => "unobserved",
        ComposeErrorKind::Export => "export",
    }
}

const fn eval_kind_name(err: &ConfigError) -> &'static str {
    match err {
        ConfigError::Trap(_) => "trap",
        ConfigError::Domain(_) => "domain",
        _ => "other",
    }
}

/// Charge `text` against `remaining` bytes; returns `(Some(text), false)` if it fits,
/// else `(None, true)`.
fn retain_string(text: String, remaining: &mut usize) -> (Option<String>, bool) {
    remaining
        .checked_sub(text.len())
        .map_or((None, true), |rest| {
            *remaining = rest;
            (Some(text), false)
        })
}

// Reserve the identifying labels before encoding any optional values. A
// trial without its input path or layer name cannot be interpreted safely.
fn after_labels(c: &InputCandidate, bytes: usize) -> Option<usize> {
    let source = match &c.plan {
        InterventionPlan::Revert { source, .. } => source.as_str(),
        InterventionPlan::Probe { .. } => "synthetic probe",
        InterventionPlan::Untestable { .. } => "",
    };
    [
        c.path.as_str(),
        &c.pointer,
        &c.origin.source,
        c.origin.via_layer.as_deref().unwrap_or_default(),
        source,
    ]
    .into_iter()
    .try_fold(bytes, |left, text| left.checked_sub(text.len()))
}

const fn charge_outcome(
    outcome: &CounterfactualOutcome,
    bytes: &mut usize,
    budget: &mut ExplainBudget,
) -> bool {
    match outcome {
        CounterfactualOutcome::Unavailable { message, .. } => {
            let Some(left) = bytes.checked_sub(message.len()) else {
                return false;
            };
            *bytes = left;
        }
        CounterfactualOutcome::Changed {
            output_omitted: true,
            ..
        } => {
            budget.values_omitted = budget.values_omitted.saturating_add(1);
        }
        _ => {}
    }
    true
}

fn retain_json_value(node: Option<&Json>, remaining: &mut usize) -> (Option<String>, bool, bool) {
    let Some(n) = node else {
        return (None, false, false);
    };
    let text = compact(n);
    let (kept, omitted) = retain_string(text, remaining);
    (kept, true, omitted)
}

fn encode_input_value(
    cfg: &ConfigProgram,
    ty: &morrow_core::TypeRef,
    val: &HostValue,
    remaining: &mut usize,
) -> (Option<String>, bool) {
    let Ok(node) = cfg.input_node(ty, val) else {
        return (None, false);
    };
    retain_string(compact(&node), remaining)
}

impl ConfigProgram {
    /// Explain a selected derived output JSON Pointer using [`OutputExplainOptions::default`].
    ///
    /// Mirrors [`ConfigProgram::explain_layer`]: returns `Err` only for requests that cannot
    /// be explained at all (oversized input, missing/impure export, malformed or statically
    /// impossible output JSON Pointer). A baseline that fails composition or evaluation is
    /// returned inside [`OutputExplanation`] so callers can inspect or render it.
    pub fn explain_output(
        &self,
        export: &str,
        layers: &[ConfigLayer<'_>],
        pointer: &str,
        compose: ComposeOptions<'_>,
        limits: Limits,
    ) -> Result<OutputExplanation, ComposeError> {
        self.explain_output_with(
            export,
            layers,
            pointer,
            compose,
            OutputExplainOptions::default(),
            limits,
        )
    }

    /// Explain a selected derived output JSON Pointer with explicit bounds and toggles.
    #[allow(clippy::too_many_lines)]
    pub fn explain_output_with(
        &self,
        export: &str,
        layers: &[ConfigLayer<'_>],
        pointer: &str,
        compose: ComposeOptions<'_>,
        options: OutputExplainOptions,
        limits: Limits,
    ) -> Result<OutputExplanation, ComposeError> {
        super::check_layer_limits(layers)?;
        let export_error =
            |e: ConfigError| ComposeError::new(ComposeErrorKind::Export, e.to_string());
        let params: Vec<_> = self.params(export).map_err(export_error)?.collect();
        let reaches = crate::schema::export_reaches(&self.program, export).unwrap_or_default();
        if !reaches.is_empty() {
            return Err(export_error(ConfigError::ImpureExport {
                export: export.to_owned(),
                reaches,
            }));
        }
        let output_ty = crate::config::export_output_type(&self.program, export)
            .ok_or_else(|| export_error(ConfigError::ExportNotFound(export.to_owned())))?;
        let parsed_pointer = validate_output_pointer(self, &output_ty, pointer)?;

        let mut compose_opts = compose;
        compose_opts.explain = None;

        let mut budget = ExplainBudget {
            max_evaluations: options.max_evaluations,
            evaluations_used: 0,
            max_trace_steps: options.max_trace_steps,
            max_branch_traces: options.max_branch_traces,
            branch_traces_used: 0,
            max_report_bytes: options.max_report_bytes,
            candidates_discovered: 0,
            candidates_omitted: 0,
            layers_omitted: 0,
            values_omitted: 0,
            total_counterfactual_fuel: 0,
            source_trace: if options.include_source_spans {
                SourceTraceStatus::Unavailable
            } else {
                SourceTraceStatus::Disabled
            },
        };

        // 1. Compose baseline.
        let baseline_input = match self.compose(export, layers, compose_opts) {
            Ok(input) => input,
            Err(err) if err.kind == ComposeErrorKind::Limit => return Err(err),
            Err(err) => {
                return Ok(OutputExplanation {
                    export: export.to_owned(),
                    pointer: parsed_pointer.raw,
                    limits,
                    baseline: BaselinePlan::Compose(err),
                    target_present: false,
                    observed_value: None,
                    observed_value_omitted: false,
                    output_construction: None,
                    input_effects: Vec::new(),
                    layer_effects: Vec::new(),
                    budget,
                });
            }
        };

        // Build one reusable pure ConfigSession (compiles FastPlan once, fresh limits per call).
        let mut session = ConfigSession::new(Arc::clone(&self.program), 0);

        // 2. Evaluate baseline.
        let baseline_outcome = match session.eval(export, &baseline_input.args, limits) {
            Ok((outcome, _)) => outcome,
            Err(err) => {
                return Ok(OutputExplanation {
                    export: export.to_owned(),
                    pointer: parsed_pointer.raw,
                    limits,
                    baseline: BaselinePlan::Evaluate(err),
                    target_present: false,
                    observed_value: None,
                    observed_value_omitted: false,
                    output_construction: None,
                    input_effects: Vec::new(),
                    layer_effects: Vec::new(),
                    budget,
                });
            }
        };

        let baseline_out_json = self.input_node(&output_ty, &baseline_outcome.value)?;
        let baseline_sha256 = sha256_hex(compact(&baseline_out_json).as_bytes());
        let baseline_target = lookup_json(&baseline_out_json, &parsed_pointer.segments).cloned();

        let mut report_bytes = options.max_report_bytes;
        let (observed_value, target_present, observed_value_omitted) =
            retain_json_value(baseline_target.as_ref(), &mut report_bytes);

        // 3. Optional lazy sidecar + stepped baseline trace for output construction & branch map.
        let (baseline_trace, trace_status) = if options.include_source_spans {
            trace::trace_baseline(
                self,
                export,
                &baseline_input.args,
                &baseline_outcome.value,
                &parsed_pointer,
                limits,
                options.max_trace_steps,
            )
        } else {
            (None, SourceTraceStatus::Disabled)
        };
        budget.source_trace = trace_status;
        let output_construction = baseline_trace.as_ref().and_then(|t| t.construction.clone());

        // 4. Discover all individual input candidates and prioritize reverts before probes.
        let discovered = discover_inputs(self, export, layers, &baseline_input.args)?;
        budget.candidates_discovered = discovered
            .candidates
            .len()
            .saturating_add(discovered.skipped_during_discovery);
        budget.candidates_omitted = discovered.skipped_during_discovery;

        let mut prioritized = discovered.candidates;
        prioritized.sort_by_key(|c| {
            let tier: u8 = match &c.plan {
                InterventionPlan::Revert { .. } => 0,
                InterventionPlan::Probe { .. } => 1,
                InterventionPlan::Untestable { .. } => 2,
            };
            (tier, c.depth)
        });

        budget.values_omitted = usize::from(observed_value_omitted);
        let mut input_effects = Vec::new();
        for candidate in prioritized {
            let is_probe = matches!(candidate.plan, InterventionPlan::Probe { .. });
            if is_probe && !options.include_probes {
                budget.candidates_omitted = budget.candidates_omitted.saturating_add(1);
                continue;
            }
            let Some(mut left) = after_labels(&candidate, report_bytes) else {
                budget.candidates_omitted = budget.candidates_omitted.saturating_add(1);
                continue;
            };
            let effect = if matches!(candidate.plan, InterventionPlan::Untestable { .. }) {
                build_untestable_effect(self, candidate, &mut left)
            } else if budget.evaluations_used >= options.max_evaluations {
                budget.candidates_omitted = budget.candidates_omitted.saturating_add(1);
                continue;
            } else {
                evaluate_input_candidate(
                    self,
                    &mut session,
                    export,
                    &output_ty,
                    &parsed_pointer,
                    &baseline_input.args,
                    baseline_target.as_ref(),
                    baseline_trace.as_ref(),
                    candidate,
                    options,
                    limits,
                    &mut budget,
                    &mut left,
                )?
            };
            if !charge_outcome(&effect.outcome, &mut left, &mut budget) {
                budget.candidates_omitted = budget.candidates_omitted.saturating_add(1);
                continue;
            }
            report_bytes = left;
            budget.values_omitted = budget
                .values_omitted
                .saturating_add(usize::from(effect.observed_input_omitted))
                .saturating_add(usize::from(effect.counterfactual_input_omitted));
            input_effects.push(effect);
        }

        // Canonical deterministic order by input JSON Pointer (then path).
        input_effects.sort_by(|a, b| a.pointer.cmp(&b.pointer).then_with(|| a.path.cmp(&b.path)));

        // 5. Optional layer-level counterfactuals with remaining evaluation budget.
        let mut layer_effects = Vec::new();
        if options.include_layer_effects && !layers.is_empty() {
            let mut baseline_in_entries = Vec::with_capacity(params.len());
            for ((name, ty, _), arg) in params.iter().zip(&baseline_input.args) {
                baseline_in_entries.push(((*name).to_owned(), self.input_node(ty, arg)?));
            }
            let baseline_in_json = Json::Object(baseline_in_entries);

            for (layer_idx, layer) in layers.iter().enumerate() {
                if budget.evaluations_used >= options.max_evaluations {
                    budget.layers_omitted = budget.layers_omitted.saturating_add(1);
                    continue;
                }
                let Some(mut left) = report_bytes.checked_sub(layer.name.len()) else {
                    budget.layers_omitted = budget.layers_omitted.saturating_add(1);
                    continue;
                };
                let without_layers: Vec<ConfigLayer<'_>> = layers
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| *i != layer_idx)
                    .map(|(_, l)| *l)
                    .collect();
                let effect = evaluate_layer_counterfactual(
                    self,
                    &mut session,
                    export,
                    &params,
                    &output_ty,
                    &parsed_pointer,
                    &baseline_in_json,
                    baseline_target.as_ref(),
                    baseline_trace.as_ref(),
                    layer.name,
                    &without_layers,
                    compose_opts,
                    options,
                    limits,
                    &mut budget,
                    &mut left,
                )?;
                if !charge_outcome(&effect.outcome, &mut left, &mut budget) {
                    budget.layers_omitted = budget.layers_omitted.saturating_add(1);
                    continue;
                }
                report_bytes = left;
                budget.values_omitted = budget.values_omitted.saturating_add(effect.omitted_inputs);
                layer_effects.push(effect);
            }
        }

        Ok(OutputExplanation {
            export: export.to_owned(),
            pointer: parsed_pointer.raw,
            limits,
            baseline: BaselinePlan::Validated {
                sha256: baseline_sha256,
                stats: baseline_outcome.stats,
            },
            target_present,
            observed_value,
            observed_value_omitted,
            output_construction,
            input_effects,
            layer_effects,
            budget,
        })
    }
}

fn build_untestable_effect(
    cfg: &ConfigProgram,
    candidate: InputCandidate,
    report_bytes: &mut usize,
) -> InputEffect {
    let reason = match candidate.plan {
        InterventionPlan::Untestable { reason } => reason,
        _ => "unsupported_probe",
    };
    let (observed_input, observed_input_omitted) =
        encode_input_value(cfg, &candidate.ty, &candidate.observed, report_bytes);
    InputEffect {
        path: candidate.path,
        pointer: candidate.pointer,
        origin: candidate.origin,
        observed_input,
        observed_input_omitted,
        intervention: InterventionKind::Untestable,
        counterfactual_input: None,
        counterfactual_input_omitted: false,
        counterfactual_source: None,
        counterfactual_site: None,
        outcome: CounterfactualOutcome::Untested { reason },
        changed_branches: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn evaluate_input_candidate(
    cfg: &ConfigProgram,
    session: &mut ConfigSession,
    export: &str,
    output_ty: &morrow_core::TypeRef,
    parsed_pointer: &pointer::OutputPointer,
    baseline_args: &[HostValue],
    baseline_target: Option<&Json>,
    baseline_trace: Option<&trace::BaselineTrace>,
    candidate: InputCandidate,
    options: OutputExplainOptions,
    limits: Limits,
    budget: &mut ExplainBudget,
    report_bytes: &mut usize,
) -> Result<InputEffect, ComposeError> {
    let (observed_input, observed_input_omitted) =
        encode_input_value(cfg, &candidate.ty, &candidate.observed, report_bytes);

    let (intervention, cf_source, cf_site, trial_values) = match candidate.plan {
        InterventionPlan::Revert {
            kind,
            value,
            source,
            site,
        } => (kind, Some(source), site, vec![value]),
        InterventionPlan::Probe { values } => (
            InterventionKind::SyntheticProbe,
            Some(String::from("synthetic probe")),
            None,
            values,
        ),
        InterventionPlan::Untestable { reason } => {
            return Ok(InputEffect {
                path: candidate.path,
                pointer: candidate.pointer,
                origin: candidate.origin,
                observed_input,
                observed_input_omitted,
                intervention: InterventionKind::Untestable,
                counterfactual_input: None,
                counterfactual_input_omitted: false,
                counterfactual_source: None,
                counterfactual_site: None,
                outcome: CounterfactualOutcome::Untested { reason },
                changed_branches: Vec::new(),
            });
        }
    };

    let mut chosen_value: Option<HostValue> = None;
    let mut chosen_args: Option<Vec<HostValue>> = None;
    let mut final_outcome = CounterfactualOutcome::Untested {
        reason: "evaluation_budget",
    };

    for trial in trial_values {
        if budget.evaluations_used >= options.max_evaluations {
            budget.candidates_omitted = budget.candidates_omitted.saturating_add(1);
            break;
        }
        let Some(cf_args) = apply_mutation(baseline_args, &candidate.mutation, trial.clone())
        else {
            final_outcome = CounterfactualOutcome::Untested {
                reason: "unsupported_probe",
            };
            break;
        };
        budget.evaluations_used = budget.evaluations_used.saturating_add(1);
        chosen_value = Some(trial);

        match session.eval(export, &cf_args, limits) {
            Ok((outcome, _)) => {
                budget.total_counterfactual_fuel = budget
                    .total_counterfactual_fuel
                    .saturating_add(outcome.stats.fuel_used);
                let cf_out_json = cfg.input_node(output_ty, &outcome.value)?;
                let cf_target = lookup_json(&cf_out_json, &parsed_pointer.segments);
                if cf_target == baseline_target {
                    final_outcome = CounterfactualOutcome::Unchanged {
                        fuel_used: outcome.stats.fuel_used,
                        mem_peak: outcome.stats.mem_peak,
                    };
                } else {
                    let (counterfactual_output, counterfactual_present, output_omitted) =
                        retain_json_value(cf_target, report_bytes);
                    final_outcome = CounterfactualOutcome::Changed {
                        counterfactual_output,
                        counterfactual_present,
                        output_omitted,
                        fuel_used: outcome.stats.fuel_used,
                        mem_peak: outcome.stats.mem_peak,
                    };
                    chosen_args = Some(cf_args);
                }
                // Validated cleanly: no need to try a fallback probe value.
                break;
            }
            Err(err) => {
                final_outcome = CounterfactualOutcome::Unavailable {
                    stage: "evaluate",
                    kind: eval_kind_name(&err),
                    message: err.to_string(),
                };
                // For synthetic probes (e.g. upper boundary `n+1` hitting a contract), try
                // the fallback probe (`n-1`) if one exists and budget remains.
                if intervention != InterventionKind::SyntheticProbe {
                    break;
                }
            }
        }
    }

    let (counterfactual_input, counterfactual_input_omitted) =
        chosen_value.as_ref().map_or((None, false), |v| {
            encode_input_value(cfg, &candidate.ty, v, report_bytes)
        });

    let changed_branches = if matches!(final_outcome, CounterfactualOutcome::Changed { .. })
        && let Some(cf_args) = &chosen_args
        && let Some(trace) = baseline_trace
    {
        if budget.branch_traces_used < options.max_branch_traces {
            budget.branch_traces_used = budget.branch_traces_used.saturating_add(1);
            let (branches, truncated) = trace::trace_changed_branches(
                cfg,
                trace,
                export,
                cf_args,
                limits,
                options.max_trace_steps,
            );
            if truncated {
                budget.source_trace = SourceTraceStatus::Truncated;
            }
            branches
        } else {
            if matches!(budget.source_trace, SourceTraceStatus::Complete) {
                budget.source_trace = SourceTraceStatus::Truncated;
            }
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Ok(InputEffect {
        path: candidate.path,
        pointer: candidate.pointer,
        origin: candidate.origin,
        observed_input,
        observed_input_omitted,
        intervention,
        counterfactual_input,
        counterfactual_input_omitted,
        counterfactual_source: cf_source,
        counterfactual_site: cf_site,
        outcome: final_outcome,
        changed_branches,
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn evaluate_layer_counterfactual(
    cfg: &ConfigProgram,
    session: &mut ConfigSession,
    export: &str,
    params: &[(
        &str,
        &morrow_core::TypeRef,
        &morrow_compiler::config::Ranges,
    )],
    output_ty: &morrow_core::TypeRef,
    parsed_pointer: &pointer::OutputPointer,
    baseline_in_json: &Json,
    baseline_target: Option<&Json>,
    baseline_trace: Option<&trace::BaselineTrace>,
    layer_name: &str,
    without_layers: &[ConfigLayer<'_>],
    compose_opts: ComposeOptions<'_>,
    options: OutputExplainOptions,
    limits: Limits,
    budget: &mut ExplainBudget,
    report_bytes: &mut usize,
) -> Result<LayerOutputEffect, ComposeError> {
    let without_input = match cfg.compose(export, without_layers, compose_opts) {
        Ok(input) => input,
        Err(err) if err.kind == ComposeErrorKind::Limit => return Err(err),
        Err(err) => {
            return Ok(LayerOutputEffect {
                layer: layer_name.to_owned(),
                changed_inputs: Vec::new(),
                omitted_inputs: 0,
                outcome: CounterfactualOutcome::Unavailable {
                    stage: "compose",
                    kind: compose_kind_name(err.kind),
                    message: err.to_string(),
                },
                changed_branches: Vec::new(),
            });
        }
    };

    let mut without_in_entries = Vec::with_capacity(params.len());
    for ((name, ty, _), arg) in params.iter().zip(&without_input.args) {
        without_in_entries.push(((*name).to_owned(), cfg.input_node(ty, arg)?));
    }
    let without_in_json = Json::Object(without_in_entries);

    let mut changed_inputs = Vec::new();
    let mut omitted_inputs = 0usize;
    diff_nodes(
        &mut String::new(),
        &without_in_json,
        baseline_in_json,
        &mut |ptr, _| {
            if changed_inputs.len() >= MAX_LAYER_CHANGED_INPUTS {
                omitted_inputs = omitted_inputs.saturating_add(1);
                return;
            }
            if let Some(rest) = report_bytes.checked_sub(ptr.len()) {
                *report_bytes = rest;
                changed_inputs.push(ptr.to_owned());
            } else {
                omitted_inputs = omitted_inputs.saturating_add(1);
            }
        },
    );

    // If omitting this layer left all composed inputs identical, the pure export is guaranteed
    // to produce the identical output without spending an extra evaluation.
    if changed_inputs.is_empty() && omitted_inputs == 0 {
        return Ok(LayerOutputEffect {
            layer: layer_name.to_owned(),
            changed_inputs,
            omitted_inputs,
            outcome: CounterfactualOutcome::Unchanged {
                fuel_used: 0,
                mem_peak: 0,
            },
            changed_branches: Vec::new(),
        });
    }

    budget.evaluations_used = budget.evaluations_used.saturating_add(1);
    let outcome = match session.eval(export, &without_input.args, limits) {
        Ok((run, _)) => {
            budget.total_counterfactual_fuel = budget
                .total_counterfactual_fuel
                .saturating_add(run.stats.fuel_used);
            let cf_out_json = cfg.input_node(output_ty, &run.value)?;
            let cf_target = lookup_json(&cf_out_json, &parsed_pointer.segments);
            if cf_target == baseline_target {
                CounterfactualOutcome::Unchanged {
                    fuel_used: run.stats.fuel_used,
                    mem_peak: run.stats.mem_peak,
                }
            } else {
                let (counterfactual_output, counterfactual_present, output_omitted) =
                    retain_json_value(cf_target, report_bytes);
                CounterfactualOutcome::Changed {
                    counterfactual_output,
                    counterfactual_present,
                    output_omitted,
                    fuel_used: run.stats.fuel_used,
                    mem_peak: run.stats.mem_peak,
                }
            }
        }
        Err(err) => CounterfactualOutcome::Unavailable {
            stage: "evaluate",
            kind: eval_kind_name(&err),
            message: err.to_string(),
        },
    };

    let changed_branches = if matches!(outcome, CounterfactualOutcome::Changed { .. })
        && let Some(trace) = baseline_trace
    {
        if budget.branch_traces_used < options.max_branch_traces {
            budget.branch_traces_used = budget.branch_traces_used.saturating_add(1);
            let (branches, truncated) = trace::trace_changed_branches(
                cfg,
                trace,
                export,
                &without_input.args,
                limits,
                options.max_trace_steps,
            );
            if truncated {
                budget.source_trace = SourceTraceStatus::Truncated;
            }
            branches
        } else {
            if matches!(budget.source_trace, SourceTraceStatus::Complete) {
                budget.source_trace = SourceTraceStatus::Truncated;
            }
            Vec::new()
        }
    } else {
        Vec::new()
    };

    Ok(LayerOutputEffect {
        layer: layer_name.to_owned(),
        changed_inputs,
        omitted_inputs,
        outcome,
        changed_branches,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

    use super::*;
    use crate::{CompileOptions, SourceSet};

    fn compile(source: &str) -> ConfigProgram {
        let mut sources = SourceSet::new();
        sources
            .add_with_origin("app", source, "project/app.mr")
            .unwrap();
        ConfigProgram::compile(&sources, "app", &CompileOptions::default()).unwrap()
    }

    const fn layer<'a>(name: &'a str, json: &'a str) -> ConfigLayer<'a> {
        ConfigLayer { name, json }
    }

    #[test]
    fn options_can_disable_probes_layers_and_source_spans_and_cap_evaluations() {
        let src = r"
pub record Opts {
    a: Int = 1,
    b: Int = 2,
    c: Int = 3,
}
pub record Out {
    sum: Int,
}
pub fn main(opts: Opts) -> Out {
    Out(sum: opts.a + opts.b + opts.c)
}
";
        let p = compile(src);
        let layers = [layer("prod", r#"{"opts":{"a":10}}"#)];
        let limits = Limits::default();

        // Only reverts (probes disabled): only `opts.a` runs; `opts.b` and `opts.c` omitted.
        let opts = OutputExplainOptions::default()
            .include_probes(false)
            .include_layer_effects(false)
            .include_source_spans(false);
        let exp = p
            .explain_output_with(
                "main",
                &layers,
                "/sum",
                ComposeOptions::default(),
                opts,
                limits,
            )
            .unwrap();
        assert_eq!(exp.budget().evaluations_used, 1);
        assert_eq!(exp.budget().candidates_omitted, 2);
        assert_eq!(exp.budget().source_trace, SourceTraceStatus::Disabled);
        assert!(exp.output_construction().is_none());
        assert_eq!(exp.layer_effects().len(), 0);
        assert_eq!(exp.input_effects().len(), 1);
        assert_eq!(exp.input_effects()[0].path, "opts.a");
        assert_eq!(
            exp.input_effects()[0].intervention,
            InterventionKind::RevertToDefault
        );
        assert!(!exp.is_complete());

        // Tight max_evaluations = 1 with probes enabled prioritizes the overridden field `opts.a`.
        let tight = OutputExplainOptions::default()
            .max_evaluations(1)
            .include_source_spans(false);
        let exp = p
            .explain_output_with(
                "main",
                &layers,
                "/sum",
                ComposeOptions::default(),
                tight,
                limits,
            )
            .unwrap();
        assert_eq!(exp.budget().evaluations_used, 1);
        assert_eq!(exp.budget().candidates_omitted, 2);
        assert_eq!(exp.budget().layers_omitted, 1);
        assert_eq!(exp.input_effects().len(), 1);
        assert_eq!(exp.input_effects()[0].path, "opts.a");
        assert!(!exp.is_complete());

        // max_evaluations = 0 still validates baseline and omits all counterfactuals.
        let zero = OutputExplainOptions::default()
            .max_evaluations(0)
            .include_source_spans(false);
        let exp = p
            .explain_output_with(
                "main",
                &layers,
                "/sum",
                ComposeOptions::default(),
                zero,
                limits,
            )
            .unwrap();
        assert!(exp.baseline_validated());
        assert_eq!(exp.observed_value(), Some("15"));
        assert_eq!(exp.budget().evaluations_used, 0);
        assert_eq!(exp.budget().candidates_omitted, 3);
        assert_eq!(exp.budget().layers_omitted, 1);
    }

    #[test]
    fn report_byte_budget_omits_large_values_without_losing_change_detection() {
        let src = r#"
pub record Opts {
    payload: String = "small",
}
pub record Out {
    copy: String,
}
pub fn main(opts: Opts) -> Out {
    Out(copy: opts.payload)
}
"#;
        let p = compile(src);
        let big = format!(r#"{{"opts":{{"payload":"{}"}}}}"#, "x".repeat(500));
        let layers = [layer("prod", &big)];
        let opts = OutputExplainOptions::default()
            .max_report_bytes(64)
            .include_layer_effects(false)
            .include_source_spans(false);
        let exp = p
            .explain_output_with(
                "main",
                &layers,
                "/copy",
                ComposeOptions::default(),
                opts,
                Limits::default(),
            )
            .unwrap();
        assert!(exp.target_present());
        assert!(exp.observed_value_omitted());
        assert!(!exp.is_complete());
        assert!(exp.budget().values_omitted >= 2);
        assert!(exp.observed_value().is_none());
        let sensitive: Vec<_> = exp.sensitive_inputs().collect();
        assert_eq!(sensitive.len(), 1);
        assert_eq!(sensitive[0].path, "opts.payload");
        assert!(sensitive[0].observed_input_omitted);
        assert!(matches!(
            &sensitive[0].outcome,
            CounterfactualOutcome::Changed {
                counterfactual_output: Some(v),
                counterfactual_present: true,
                output_omitted: false,
                ..
            } if v == "\"small\""
        ));
    }

    #[cfg(feature = "debug")]
    #[test]
    fn trace_step_budget_truncates_cleanly() {
        let src = r#"
pub record Opts {
    flag: Bool = false,
}
pub record Out {
    label: String,
}
pub fn main(opts: Opts) -> Out {
    let label = if opts.flag { "on" } else { "off" }
    Out(label: label)
}
"#;
        let p = compile(src);
        let layers = [layer("prod", r#"{"opts":{"flag":true}}"#)];
        let opts = OutputExplainOptions::default().max_trace_steps(1);
        let exp = p
            .explain_output_with(
                "main",
                &layers,
                "/label",
                ComposeOptions::default(),
                opts,
                Limits::default(),
            )
            .unwrap();
        assert_eq!(exp.budget().source_trace, SourceTraceStatus::Truncated);
        assert!(!exp.is_complete());
        // Counterfactual sensitivity still works despite truncated source trace.
        assert_eq!(exp.sensitive_inputs().count(), 1);
    }
}
