//! Compare the validated plans of one export with and without one supplied layer.
//!
//! Both plans compose from the same borrowed layer text and run under the same limits.
//! The report states what differs. It does not attribute an output to an input.

use std::fmt;

use morrow_core::json::JsonWriter;
use morrow_core::sha256::sha256_hex;
use morrow_core::{Limits, RunStats};

use super::{
    ComposeError, ComposeErrorKind, ComposeOptions, ConfigError, ConfigLayer, ConfigProgram, Json,
    compact, to_node,
};
use crate::config::{ConfigDiff, DiffEntry, DiffKind, diff_nodes, eval_pure_value};

/// Most bytes of changed values one diff of a report keeps. Later changes are counted.
const MAX_DIFF_BYTES: usize = 1 << 20;

/// What removing one layer changes, compared between two complete validated plans.
///
/// "With" composes every layer. "Without" composes the same layers minus the named one.
/// Each plan runs the export, including its contracts, on a fresh VM under the same
/// limits. When either plan cannot be validated, the comparison is unavailable and the
/// report says why. It never infers which input caused which output.
#[derive(Debug)]
pub struct LayerEffect {
    export: String,
    layer: String,
    limits: Limits,
    with: Plan,
    without: Plan,
    inputs: Option<Bounded>,
    outputs: Option<Bounded>,
}

#[derive(Debug)]
enum Plan<T = String> {
    Validated {
        data: T,
        stats: RunStats,
    },
    /// The inputs did not compose.
    Compose(ComposeError),
    /// The export refused the composed inputs, trapped, or exceeded a limit.
    Evaluate(ConfigError),
}

#[derive(Debug)]
struct Bounded {
    diff: ConfigDiff,
    omitted: usize,
}

impl Plan {
    const fn status(&self) -> &'static str {
        match self {
            Self::Validated { .. } => "validated",
            Self::Compose(_) | Self::Evaluate(_) => "unavailable",
        }
    }

    fn reason(&self) -> Option<String> {
        match self {
            Self::Validated { .. } => None,
            Self::Compose(err) => Some(format!("composition failed: {err}")),
            Self::Evaluate(err) => Some(format!("evaluation failed: {err}")),
        }
    }

    fn sha256(&self) -> Option<&str> {
        match self {
            Self::Validated { data, .. } => Some(data),
            _ => None,
        }
    }
}

const fn kind_name(kind: ComposeErrorKind) -> &'static str {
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

fn bounded(old: &Json, new: &Json) -> Bounded {
    let mut entries = Vec::new();
    let mut omitted = 0usize;
    let mut left = MAX_DIFF_BYTES;
    // Bound the walk itself. A single long map key can prefix thousands of changes.
    diff_nodes(&mut String::new(), old, new, &mut |pointer, make_kind| {
        if omitted != 0 || pointer.len() > left {
            omitted = omitted.saturating_add(1);
            return;
        }
        let kind = make_kind();
        let bytes = match &kind {
            DiffKind::Added { new_json } => new_json.len(),
            DiffKind::Removed { old_json } => old_json.len(),
            DiffKind::Changed { old_json, new_json } => {
                old_json.len().saturating_add(new_json.len())
            }
        }
        .saturating_add(pointer.len());
        let Some(rest) = left.checked_sub(bytes) else {
            omitted = 1;
            return;
        };
        left = rest;
        entries.push(DiffEntry {
            pointer: pointer.to_owned(),
            kind,
        });
    });
    Bounded {
        diff: ConfigDiff {
            old_sha256: sha256_hex(compact(old).as_bytes()),
            new_sha256: sha256_hex(compact(new).as_bytes()),
            entries,
        },
        omitted,
    }
}

impl ConfigProgram {
    /// Compare the plans of `export` with and without the layer named `layer`.
    ///
    /// `layers` is the single snapshot both plans read. `options.explain` is ignored.
    /// Errors cover only a request that cannot be compared at all: an unknown or
    /// duplicated layer name, an export that is missing or reaches a host function, and
    /// oversized input. A plan that fails to compose or validate is reported as
    /// unavailable instead.
    pub fn explain_layer(
        &self,
        export: &str,
        layers: &[ConfigLayer<'_>],
        layer: &str,
        options: ComposeOptions<'_>,
        limits: Limits,
    ) -> Result<LayerEffect, ComposeError> {
        super::check_layer_limits(layers)?;
        if layer.len() > super::MAX_BYTES {
            return Err(ComposeError::limit("layer label exceeds 4 MiB"));
        }
        let matches = layers.iter().filter(|l| l.name == layer).count();
        if matches != 1 {
            let message = if matches == 0 {
                let names: Vec<&str> = layers.iter().map(|l| l.name).collect();
                format!(
                    "no supplied layer is named `{layer}`; layers: {}",
                    names.join(", ")
                )
            } else {
                format!("{matches} supplied layers are named `{layer}`; names must be unique")
            };
            return Err(ComposeError::new(
                ComposeErrorKind::InvalidDocument,
                message,
            ));
        }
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
        let mut options = options;
        options.explain = None;
        let plan = |layers: &[ConfigLayer<'_>]| -> Result<Plan<(Json, Json)>, ComposeError> {
            let input = match self.compose(export, layers, options) {
                Ok(input) => input,
                Err(err) if err.kind == ComposeErrorKind::Limit => return Err(err),
                Err(err) => return Ok(Plan::Compose(err)),
            };
            let mut inputs = Vec::with_capacity(params.len());
            for ((name, ty, _), arg) in params.iter().zip(&input.args) {
                inputs.push(((*name).to_owned(), self.input_node(ty, arg)?));
            }
            let outcome = match eval_pure_value(&self.program, export, &input.args, limits) {
                Ok(outcome) => outcome,
                Err(err) => return Ok(Plan::Evaluate(err)),
            };
            let ty = crate::config::export_output_type(&self.program, export)
                .ok_or_else(|| export_error(ConfigError::ExportNotFound(export.to_owned())))?;
            Ok(Plan::Validated {
                data: (
                    Json::Object(inputs),
                    to_node(&self.program, &ty, &outcome.value, 0)?,
                ),
                stats: outcome.stats,
            })
        };
        let with = plan(layers)?;
        let rest: Vec<ConfigLayer<'_>> =
            layers.iter().filter(|l| l.name != layer).copied().collect();
        let without = plan(&rest)?;
        let (inputs, outputs) = match (&with, &without) {
            (
                Plan::Validated {
                    data: (new_in, new_out),
                    ..
                },
                Plan::Validated {
                    data: (old_in, old_out),
                    ..
                },
            ) => (
                Some(bounded(old_in, new_in)),
                Some(bounded(old_out, new_out)),
            ),
            _ => (None, None),
        };
        // Retain digests and metering only, dropping both full documents.
        let summarize = |p: Plan<(Json, Json)>, hash: Option<&String>| match p {
            Plan::Validated {
                data: (_, value),
                stats,
            } => Plan::Validated {
                data: hash
                    .cloned()
                    .unwrap_or_else(|| sha256_hex(compact(&value).as_bytes())),
                stats,
            },
            Plan::Compose(e) => Plan::Compose(e),
            Plan::Evaluate(e) => Plan::Evaluate(e),
        };
        let with = summarize(with, outputs.as_ref().map(|b| &b.diff.new_sha256));
        let without = summarize(without, outputs.as_ref().map(|b| &b.diff.old_sha256));
        Ok(LayerEffect {
            export: export.to_owned(),
            layer: layer.to_owned(),
            limits,
            with,
            without,
            inputs,
            outputs,
        })
    }
}

impl LayerEffect {
    /// The layer whose effect was measured.
    pub fn layer(&self) -> &str {
        &self.layer
    }

    /// Whether both plans validated, so the diffs exist.
    pub const fn is_available(&self) -> bool {
        self.outputs.is_some()
    }

    /// Whether the plan with every layer validated.
    pub const fn with_layer_validated(&self) -> bool {
        matches!(self.with, Plan::Validated { .. })
    }

    /// Why the plan with every layer failed to evaluate, such as a trap or a contract.
    pub const fn with_layer_error(&self) -> Option<&ConfigError> {
        match &self.with {
            Plan::Evaluate(err) => Some(err),
            _ => None,
        }
    }

    /// Why the plan with every layer failed to compose.
    pub const fn with_layer_compose_error(&self) -> Option<&ComposeError> {
        match &self.with {
            Plan::Compose(err) => Some(err),
            _ => None,
        }
    }

    /// Output changes from the plan without the layer to the plan with it.
    pub const fn output_diff(&self) -> Option<&ConfigDiff> {
        match &self.outputs {
            Some(b) => Some(&b.diff),
            None => None,
        }
    }

    /// Composed input changes, as an object of named arguments, without to with.
    pub const fn input_diff(&self) -> Option<&ConfigDiff> {
        match &self.inputs {
            Some(b) => Some(&b.diff),
            None => None,
        }
    }

    /// Number of changed inputs and outputs excluded from the respective diffs.
    pub fn omitted_changes(&self) -> (usize, usize) {
        (
            self.inputs.as_ref().map_or(0, |b| b.omitted),
            self.outputs.as_ref().map_or(0, |b| b.omitted),
        )
    }

    /// Versioned JSON: format `morrow-config-layer-effect`, version 1.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        w.push_raw("{\"format\":");
        w.push_str("morrow-config-layer-effect");
        w.push_raw(",\"version\":1,\"export\":");
        w.push_str(&self.export);
        w.push_raw(",\"layer\":");
        w.push_str(&self.layer);
        w.push_raw(",\"limits\":{\"fuel\":");
        w.push_u64(self.limits.fuel);
        w.push_raw(",\"memory_bytes\":");
        w.push_u64(self.limits.memory_bytes);
        w.push_raw(",\"call_depth\":");
        w.push_u32(self.limits.call_depth);
        w.push_raw("},\"with\":");
        plan_json(&mut w, &self.with);
        w.push_raw(",\"without\":");
        plan_json(&mut w, &self.without);
        w.push_raw(",\"available\":");
        w.push_bool(self.is_available());
        for (key, diff) in [("inputs", &self.inputs), ("outputs", &self.outputs)] {
            w.push_raw(",\"");
            w.push_raw(key);
            w.push_raw("\":");
            match diff {
                Some(b) => {
                    w.push_raw("{\"diff\":");
                    w.push_raw(&b.diff.report_json(b.omitted));
                    w.push_raw(",\"omitted\":");
                    w.push_u64(u64::try_from(b.omitted).unwrap_or(u64::MAX));
                    w.push_char('}');
                }
                None => w.push_null(),
            }
        }
        w.push_char('}');
        w.into_string()
    }
}

fn plan_json(w: &mut JsonWriter, plan: &Plan) {
    w.push_raw("{\"status\":");
    w.push_str(plan.status());
    match plan {
        Plan::Validated { stats, .. } => {
            w.push_raw(",\"sha256\":");
            w.push_str(plan.sha256().unwrap_or_default());
            w.push_raw(",\"fuel_used\":");
            w.push_u64(stats.fuel_used);
            w.push_raw(",\"mem_peak\":");
            w.push_u64(stats.mem_peak);
        }
        Plan::Compose(err) => {
            w.push_raw(",\"stage\":\"compose\",\"kind\":");
            w.push_str(kind_name(err.kind));
            if let Some(path) = &err.path {
                w.push_raw(",\"path\":");
                w.push_str(path);
            }
            w.push_raw(",\"message\":");
            w.push_str(&err.to_string());
        }
        Plan::Evaluate(err) => {
            w.push_raw(",\"stage\":\"evaluate\",\"kind\":");
            w.push_str(match err {
                ConfigError::Trap(_) => "trap",
                ConfigError::Domain(_) => "domain",
                _ => "other",
            });
            w.push_raw(",\"message\":");
            w.push_str(&err.to_string());
        }
    }
    w.push_char('}');
}

fn write_diff(f: &mut fmt::Formatter<'_>, title: &str, b: &Bounded) -> fmt::Result {
    writeln!(f, "{title}:")?;
    if b.diff.entries.is_empty() && b.omitted == 0 {
        return writeln!(f, "  no differences");
    }
    for DiffEntry { pointer, kind } in &b.diff.entries {
        let pointer = if pointer.is_empty() {
            "(root)"
        } else {
            pointer
        };
        match kind {
            DiffKind::Added { new_json } => writeln!(f, "  + {pointer}: {new_json}")?,
            DiffKind::Removed { old_json } => writeln!(f, "  - {pointer}: {old_json}")?,
            DiffKind::Changed { old_json, new_json } => {
                writeln!(f, "  ~ {pointer}: {old_json} -> {new_json}")?;
            }
        }
    }
    if b.omitted > 0 {
        writeln!(f, "  ... {} more changes omitted", b.omitted)?;
    }
    Ok(())
}

impl fmt::Display for LayerEffect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "effect of layer `{}` on `{}` (fuel {}, memory {}, depth {} for each plan)",
            self.layer,
            self.export,
            self.limits.fuel,
            self.limits.memory_bytes,
            self.limits.call_depth
        )?;
        for (name, plan) in [("with layer", &self.with), ("without layer", &self.without)] {
            match plan.reason() {
                None => writeln!(
                    f,
                    "  {name}: validated sha256:{}",
                    plan.sha256().unwrap_or_default()
                )?,
                Some(reason) => writeln!(f, "  {name}: unavailable: {reason}")?,
            }
        }
        match (&self.inputs, &self.outputs) {
            (Some(inputs), Some(outputs)) => {
                write_diff(f, "input changes (without -> with)", inputs)?;
                write_diff(f, "output changes (without -> with)", outputs)
            }
            _ => writeln!(
                f,
                "comparison unavailable: both plans must validate under the same limits"
            ),
        }
    }
}
