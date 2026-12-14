//! Human-readable `Display` and versioned canonical JSON rendering for [`OutputExplanation`].

use std::fmt;

use morrow_core::json::JsonWriter;

use super::{
    BaselinePlan, BranchEvidence, CounterfactualOutcome, InputEffect, InputOrigin,
    InterventionKind, LayerOutputEffect, OUTPUT_EXPLANATION_FORMAT, OUTPUT_EXPLANATION_VERSION,
    OutputConstruction, OutputExplanation, compose_kind_name,
};
use crate::ConfigError;
use crate::impact::SourceSite;

/// Concise epistemic boundary statement included in both JSON and text reports.
pub(super) const SCOPE_NOTE: &str = "These trials show what changed for the tested inputs. Other inputs or combinations may give different results. A failed trial is inconclusive.";

fn write_site_json(w: &mut JsonWriter, site: Option<&SourceSite>) {
    match site {
        None => w.push_null(),
        Some(s) => {
            w.push_raw("{\"source\":");
            w.push_str(&s.source);
            w.push_raw(",\"line\":");
            w.push_u32(s.line);
            w.push_raw(",\"col\":");
            w.push_u32(s.col);
            w.push_raw(",\"span\":[");
            w.push_u32(s.span.0);
            w.push_char(',');
            w.push_u32(s.span.1);
            w.push_raw("]}");
        }
    }
}

fn write_branches_json(w: &mut JsonWriter, branches: &[BranchEvidence]) {
    w.push_char('[');
    for (i, b) in branches.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"kind\":");
        w.push_str(b.kind.as_str());
        w.push_raw(",\"site\":");
        write_site_json(w, Some(&b.site));
        w.push_char('}');
    }
    w.push_char(']');
}

fn write_outcome_json(w: &mut JsonWriter, outcome: &CounterfactualOutcome) {
    match outcome {
        CounterfactualOutcome::Changed {
            counterfactual_output,
            counterfactual_present,
            output_omitted,
            fuel_used,
            mem_peak,
        } => {
            w.push_raw("{\"status\":\"changed\",\"counterfactual_present\":");
            w.push_bool(*counterfactual_present);
            w.push_raw(",\"counterfactual_output\":");
            match counterfactual_output {
                Some(raw) => w.push_raw(raw),
                None => w.push_null(),
            }
            w.push_raw(",\"output_omitted\":");
            w.push_bool(*output_omitted);
            w.push_raw(",\"fuel_used\":");
            w.push_u64(*fuel_used);
            w.push_raw(",\"mem_peak\":");
            w.push_u64(*mem_peak);
            w.push_char('}');
        }
        CounterfactualOutcome::Unchanged {
            fuel_used,
            mem_peak,
        } => {
            w.push_raw("{\"status\":\"unchanged\",\"fuel_used\":");
            w.push_u64(*fuel_used);
            w.push_raw(",\"mem_peak\":");
            w.push_u64(*mem_peak);
            w.push_char('}');
        }
        CounterfactualOutcome::Unavailable {
            stage,
            kind,
            message,
        } => {
            w.push_raw("{\"status\":\"unavailable\",\"stage\":");
            w.push_str(stage);
            w.push_raw(",\"kind\":");
            w.push_str(kind);
            w.push_raw(",\"message\":");
            w.push_str(message);
            w.push_char('}');
        }
        CounterfactualOutcome::Untested { reason } => {
            w.push_raw("{\"status\":\"untested\",\"reason\":");
            w.push_str(reason);
            w.push_char('}');
        }
    }
}

fn write_origin_json(w: &mut JsonWriter, origin: &InputOrigin) {
    w.push_raw("{\"kind\":");
    w.push_str(origin.kind.as_str());
    w.push_raw(",\"source\":");
    w.push_str(&origin.source);
    w.push_raw(",\"via_layer\":");
    match &origin.via_layer {
        Some(layer) => w.push_str(layer),
        None => w.push_null(),
    }
    w.push_raw(",\"site\":");
    write_site_json(w, origin.site.as_ref());
    w.push_char('}');
}

fn write_baseline_json(w: &mut JsonWriter, plan: &BaselinePlan) {
    w.push_raw("{\"status\":");
    match plan {
        BaselinePlan::Validated { sha256, stats } => {
            w.push_str("validated");
            w.push_raw(",\"sha256\":");
            w.push_str(sha256);
            w.push_raw(",\"fuel_used\":");
            w.push_u64(stats.fuel_used);
            w.push_raw(",\"mem_peak\":");
            w.push_u64(stats.mem_peak);
        }
        BaselinePlan::Compose(err) => {
            w.push_str("unavailable");
            w.push_raw(",\"stage\":\"compose\",\"kind\":");
            w.push_str(compose_kind_name(err.kind));
            if let Some(path) = &err.path {
                w.push_raw(",\"path\":");
                w.push_str(path);
            }
            w.push_raw(",\"message\":");
            w.push_str(&err.to_string());
        }
        BaselinePlan::Evaluate(err) => {
            w.push_str("unavailable");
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

fn write_construction_json(w: &mut JsonWriter, construction: Option<&OutputConstruction>) {
    let Some(c) = construction else {
        w.push_null();
        return;
    };
    w.push_raw("{\"record\":");
    w.push_str(&c.record_name);
    w.push_raw(",\"record_pointer\":");
    w.push_str(&c.record_pointer);
    w.push_raw(",\"field\":");
    match &c.field_name {
        Some(name) => w.push_str(name),
        None => w.push_null(),
    }
    w.push_raw(",\"omitted_default\":");
    w.push_bool(c.omitted_default);
    w.push_raw(",\"ambiguous\":");
    w.push_bool(c.ambiguous);
    w.push_raw(",\"constructor_site\":");
    write_site_json(w, c.constructor_site.as_ref());
    w.push_raw(",\"default_site\":");
    write_site_json(w, c.default_site.as_ref());
    w.push_char('}');
}

fn to_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

pub(super) fn to_json(exp: &OutputExplanation) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"format\":");
    w.push_str(OUTPUT_EXPLANATION_FORMAT);
    w.push_raw(",\"version\":");
    w.push_u32(OUTPUT_EXPLANATION_VERSION);
    w.push_raw(",\"export\":");
    w.push_str(&exp.export);
    w.push_raw(",\"pointer\":");
    w.push_str(&exp.pointer);
    w.push_raw(",\"limits\":{\"fuel\":");
    w.push_u64(exp.limits.fuel);
    w.push_raw(",\"memory_bytes\":");
    w.push_u64(exp.limits.memory_bytes);
    w.push_raw(",\"call_depth\":");
    w.push_u32(exp.limits.call_depth);
    w.push_raw("},\"baseline\":");
    write_baseline_json(&mut w, &exp.baseline);
    w.push_raw(",\"target\":{\"present\":");
    w.push_bool(exp.target_present);
    w.push_raw(",\"value\":");
    match &exp.observed_value {
        Some(raw) => w.push_raw(raw),
        None => w.push_null(),
    }
    w.push_raw(",\"omitted\":");
    w.push_bool(exp.observed_value_omitted);
    w.push_raw("},\"output_construction\":");
    write_construction_json(&mut w, exp.output_construction.as_ref());

    w.push_raw(",\"input_effects\":[");
    for (i, item) in exp.input_effects.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        write_input_effect_json(&mut w, item);
    }
    w.push_raw("],\"layer_effects\":[");
    for (i, item) in exp.layer_effects.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        write_layer_effect_json(&mut w, item);
    }
    w.push_raw("],\"budget\":{\"complete\":");
    w.push_bool(exp.is_complete());
    w.push_raw(",\"max_evaluations\":");
    w.push_u64(to_u64(exp.budget.max_evaluations));
    w.push_raw(",\"evaluations_used\":");
    w.push_u64(to_u64(exp.budget.evaluations_used));
    w.push_raw(",\"max_trace_steps\":");
    w.push_u64(to_u64(exp.budget.max_trace_steps));
    w.push_raw(",\"max_branch_traces\":");
    w.push_u64(to_u64(exp.budget.max_branch_traces));
    w.push_raw(",\"branch_traces_used\":");
    w.push_u64(to_u64(exp.budget.branch_traces_used));
    w.push_raw(",\"max_report_bytes\":");
    w.push_u64(to_u64(exp.budget.max_report_bytes));
    w.push_raw(",\"candidates_discovered\":");
    w.push_u64(to_u64(exp.budget.candidates_discovered));
    w.push_raw(",\"candidates_omitted\":");
    w.push_u64(to_u64(exp.budget.candidates_omitted));
    w.push_raw(",\"layers_omitted\":");
    w.push_u64(to_u64(exp.budget.layers_omitted));
    w.push_raw(",\"values_omitted\":");
    w.push_u64(to_u64(exp.budget.values_omitted));
    w.push_raw(",\"total_counterfactual_fuel\":");
    w.push_u64(exp.budget.total_counterfactual_fuel);
    w.push_raw(",\"source_trace\":");
    w.push_str(exp.budget.source_trace.as_str());
    w.push_raw("},\"scope\":");
    w.push_str(SCOPE_NOTE);
    w.push_char('}');
    w.into_string()
}

fn write_input_effect_json(w: &mut JsonWriter, item: &InputEffect) {
    w.push_raw("{\"path\":");
    w.push_str(&item.path);
    w.push_raw(",\"pointer\":");
    w.push_str(&item.pointer);
    w.push_raw(",\"origin\":");
    write_origin_json(w, &item.origin);
    w.push_raw(",\"observed_input\":");
    match &item.observed_input {
        Some(raw) => w.push_raw(raw),
        None => w.push_null(),
    }
    w.push_raw(",\"observed_input_omitted\":");
    w.push_bool(item.observed_input_omitted);
    w.push_raw(",\"intervention\":");
    w.push_str(item.intervention.as_str());
    w.push_raw(",\"counterfactual_input\":");
    match &item.counterfactual_input {
        Some(raw) => w.push_raw(raw),
        None => w.push_null(),
    }
    w.push_raw(",\"counterfactual_input_omitted\":");
    w.push_bool(item.counterfactual_input_omitted);
    w.push_raw(",\"counterfactual_source\":");
    match &item.counterfactual_source {
        Some(src) => w.push_str(src),
        None => w.push_null(),
    }
    w.push_raw(",\"counterfactual_site\":");
    write_site_json(w, item.counterfactual_site.as_ref());
    w.push_raw(",\"outcome\":");
    write_outcome_json(w, &item.outcome);
    w.push_raw(",\"changed_branches\":");
    write_branches_json(w, &item.changed_branches);
    w.push_char('}');
}

fn write_layer_effect_json(w: &mut JsonWriter, item: &LayerOutputEffect) {
    w.push_raw("{\"layer\":");
    w.push_str(&item.layer);
    w.push_raw(",\"changed_inputs\":[");
    for (i, ptr) in item.changed_inputs.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(ptr);
    }
    w.push_raw("],\"omitted_inputs\":");
    w.push_u64(to_u64(item.omitted_inputs));
    w.push_raw(",\"outcome\":");
    write_outcome_json(w, &item.outcome);
    w.push_raw(",\"changed_branches\":");
    write_branches_json(w, &item.changed_branches);
    w.push_char('}');
}

fn fmt_site(site: &SourceSite) -> String {
    if site.line > 0 {
        format!("{}:{}:{}", site.source, site.line, site.col)
    } else {
        site.source.clone()
    }
}

fn fmt_origin(origin: &InputOrigin) -> String {
    let mut out = format!("{} {}", origin.kind.as_str(), origin.source);
    if let Some(via) = &origin.via_layer {
        out.push_str(" via ");
        out.push_str(via);
    }
    out
}

const fn fmt_json_or(val: Option<&str>, present: bool, omitted: bool) -> &str {
    match val {
        Some(text) => text,
        None if omitted => "(omitted)",
        None if !present => "(absent)",
        None => "(unavailable)",
    }
}

pub(super) fn fmt_display(exp: &OutputExplanation, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let shown_ptr = if exp.pointer.is_empty() {
        "(root)"
    } else {
        exp.pointer.as_str()
    };
    writeln!(
        f,
        "output `{shown_ptr}` of `{}` (fuel {}, memory {}, depth {} per run)",
        exp.export, exp.limits.fuel, exp.limits.memory_bytes, exp.limits.call_depth
    )?;
    match &exp.baseline {
        BaselinePlan::Validated { sha256, .. } => {
            writeln!(f, "  baseline: validated sha256:{sha256}")?;
        }
        BaselinePlan::Compose(err) => {
            writeln!(f, "  baseline: unavailable: composition failed: {err}")?;
            return writeln!(
                f,
                "explanation unavailable: baseline configuration must validate under the given limits"
            );
        }
        BaselinePlan::Evaluate(err) => {
            writeln!(f, "  baseline: unavailable: evaluation failed: {err}")?;
            return writeln!(
                f,
                "explanation unavailable: baseline configuration must validate under the given limits"
            );
        }
    }
    let observed_text = fmt_json_or(
        exp.observed_value.as_deref(),
        exp.target_present,
        exp.observed_value_omitted,
    );
    writeln!(f, "  observed output: {observed_text}")?;

    if let Some(c) = &exp.output_construction {
        write!(f, "  matching output construction: {}", c.record_name)?;
        if let Some(field) = &c.field_name {
            write!(f, ".{field}")?;
        }
        if c.omitted_default {
            write!(f, " (omitted default")?;
            if let Some(ds) = &c.default_site {
                write!(f, " at {}", fmt_site(ds))?;
            }
            write!(f, ")")?;
        }
        if let Some(cs) = &c.constructor_site {
            write!(f, " at {}", fmt_site(cs))?;
        }
        if c.ambiguous {
            write!(f, " [multiple matching constructors]")?;
        }
        writeln!(f)?;
    }

    fmt_sensitive_inputs(exp, observed_text, f)?;
    fmt_sensitive_layers(exp, observed_text, f)?;
    fmt_inconclusive(exp, f)?;

    let unchanged_count = exp
        .input_effects
        .iter()
        .filter(|e| matches!(e.outcome, CounterfactualOutcome::Unchanged { .. }))
        .count();
    let untested_count = exp
        .input_effects
        .iter()
        .filter(|e| matches!(e.outcome, CounterfactualOutcome::Untested { .. }))
        .count();
    writeln!(
        f,
        "bounds: {}/{} counterfactual runs used; {} unchanged inputs; {} untestable; {} candidates omitted; {} layers omitted; source trace {}",
        exp.budget.evaluations_used,
        exp.budget.max_evaluations,
        unchanged_count,
        untested_count,
        exp.budget.candidates_omitted,
        exp.budget.layers_omitted,
        exp.budget.source_trace.as_str()
    )?;
    writeln!(f, "scope: {SCOPE_NOTE}")
}

fn fmt_sensitive_inputs(
    exp: &OutputExplanation,
    observed_text: &str,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    let changed_inputs: Vec<&InputEffect> = exp.sensitive_inputs().collect();
    writeln!(f, "sensitive inputs (measured counterfactual changes):")?;
    if changed_inputs.is_empty() {
        return writeln!(
            f,
            "  none observed among tested single-input counterfactuals"
        );
    }
    for item in changed_inputs {
        let obs_in = fmt_json_or(
            item.observed_input.as_deref(),
            true,
            item.observed_input_omitted,
        );
        let cf_in = fmt_json_or(
            item.counterfactual_input.as_deref(),
            true,
            item.counterfactual_input_omitted,
        );
        let cf_src = item
            .counterfactual_source
            .as_deref()
            .unwrap_or("counterfactual");
        let kind_tag = match item.intervention {
            InterventionKind::SyntheticProbe => "probe",
            _ => "revert",
        };
        writeln!(
            f,
            "  {} ({}) = {obs_in}",
            item.path,
            fmt_origin(&item.origin)
        )?;
        if let CounterfactualOutcome::Changed {
            counterfactual_output,
            counterfactual_present,
            output_omitted,
            ..
        } = &item.outcome
        {
            let cf_out = fmt_json_or(
                counterfactual_output.as_deref(),
                *counterfactual_present,
                *output_omitted,
            );
            writeln!(
                f,
                "    {kind_tag} input -> {cf_in} ({cf_src}) => output: {observed_text} -> {cf_out}"
            )?;
        }
        for branch in &item.changed_branches {
            writeln!(
                f,
                "    observed branch difference: {} at {}",
                branch.kind.as_str(),
                fmt_site(&branch.site)
            )?;
        }
    }
    Ok(())
}

fn fmt_sensitive_layers(
    exp: &OutputExplanation,
    observed_text: &str,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    let changed_layers: Vec<&LayerOutputEffect> = exp.sensitive_layers().collect();
    if changed_layers.is_empty() {
        return Ok(());
    }
    writeln!(f, "sensitive layers (measured layer removals):")?;
    for item in changed_layers {
        if let CounterfactualOutcome::Changed {
            counterfactual_output,
            counterfactual_present,
            output_omitted,
            ..
        } = &item.outcome
        {
            let cf_out = fmt_json_or(
                counterfactual_output.as_deref(),
                *counterfactual_present,
                *output_omitted,
            );
            write!(
                f,
                "  without `{}` => output: {observed_text} -> {cf_out}",
                item.layer
            )?;
            if !item.changed_inputs.is_empty() {
                write!(f, " (inputs: {}", item.changed_inputs.join(", "))?;
                if item.omitted_inputs > 0 {
                    write!(f, ", +{} more", item.omitted_inputs)?;
                }
                write!(f, ")")?;
            }
            writeln!(f)?;
            for branch in &item.changed_branches {
                writeln!(
                    f,
                    "    observed branch difference: {} at {}",
                    branch.kind.as_str(),
                    fmt_site(&branch.site)
                )?;
            }
        }
    }
    Ok(())
}

fn fmt_inconclusive(exp: &OutputExplanation, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let unavailable_inputs: Vec<&InputEffect> = exp.unavailable_inputs().collect();
    let unavailable_layers: Vec<&LayerOutputEffect> = exp
        .layer_effects
        .iter()
        .filter(|l| matches!(l.outcome, CounterfactualOutcome::Unavailable { .. }))
        .collect();
    if unavailable_inputs.is_empty() && unavailable_layers.is_empty() {
        return Ok(());
    }
    writeln!(f, "inconclusive counterfactuals (failed validation):")?;
    for item in unavailable_inputs {
        if let CounterfactualOutcome::Unavailable {
            stage,
            kind,
            message,
        } = &item.outcome
        {
            writeln!(f, "  input {}: {stage}/{kind}: {message}", item.path)?;
        }
    }
    for item in unavailable_layers {
        if let CounterfactualOutcome::Unavailable {
            stage,
            kind,
            message,
        } = &item.outcome
        {
            writeln!(
                f,
                "  without layer `{}`: {stage}/{kind}: {message}",
                item.layer
            )?;
        }
    }
    Ok(())
}
