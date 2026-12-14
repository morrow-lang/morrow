//! Walk strictly composed inputs, record each input's observed origin (layer,
//! declared default, or implicit `None`), and build deterministic, range-respecting
//! single-input counterfactual mutations on [`HostValue`] trees.

use crate::json_read::{ArenaNode, JsonArena};
use std::fmt::Write as _;

use morrow_compiler::config::{Bounds, Ranges};
use morrow_core::{
    FieldDef, HostValue, MapKey, MapKeyType, Span, TypeDef, TypeId, TypeRef, canonicalize_float,
    compute_line_col,
};

use super::pointer::push_pointer;
use super::{InputOrigin, InputOriginKind, InterventionKind};
use crate::config::strict::{
    ArenaColumn as Column, ArenaWrite as Write, ComposeError, ComposeErrorKind, ConfigLayer,
    ConfigProgram, DefaultValue, Json, MAX_DEPTH, MAX_VALUES, PathFrame, none_value, provenance,
};
use crate::config::strict::{ArenaStrict as Strict, MAX_DEFAULT_BYTES};
use crate::config::{compact, s, session::charge, some_value};
use crate::impact::SourceSite;

/// Maximum elements/entries explored inside one list or map when collecting inner leaves.
const MAX_COLLECTION_ITEMS: usize = 32;
/// Hard cap on collected candidates so massive records cannot exhaust host memory.
const MAX_COLLECTED_CANDIDATES: usize = 1024;
/// Maximum recursion depth when synthesizing a fresh probe value.
const MAX_SYNTH_DEPTH: u32 = 8;

/// One step from a parameter root to the mutated node in `baseline_args`.
#[derive(Clone, Debug)]
pub(super) enum MutationStep {
    Field(usize),
    Some,
    Index(usize),
    MapEntry(usize),
    VariantPayload(usize),
}

/// Exact location of one input value inside `baseline_args`.
#[derive(Clone, Debug)]
pub(super) struct MutationPath {
    pub(super) param_idx: usize,
    pub(super) steps: Vec<MutationStep>,
}

/// Planned counterfactual value(s) for one candidate input.
#[derive(Clone, Debug)]
pub(super) enum InterventionPlan {
    /// Replace with a real prior value from an earlier layer, declared default, or implicit `None`.
    Revert {
        kind: InterventionKind,
        value: HostValue,
        source: String,
        site: Option<SourceSite>,
    },
    /// Replace with a deterministic, type- and range-valid synthetic probe value.
    /// May contain up to 2 fallback values (e.g. `n+1`, `n-1`) for scalar boundary cases.
    Probe { values: Vec<HostValue> },
    /// No distinct valid value exists within the input's type/bounds (e.g. `Unit`, singleton Int).
    Untestable { reason: &'static str },
}

/// One individual input field or collection element eligible for counterfactual testing.
#[derive(Clone, Debug)]
pub(super) struct InputCandidate {
    pub(super) path: String,
    pub(super) pointer: String,
    pub(super) ty: TypeRef,
    pub(super) mutation: MutationPath,
    pub(super) depth: usize,
    pub(super) observed: HostValue,
    pub(super) origin: InputOrigin,
    pub(super) plan: InterventionPlan,
}

/// All discovered candidates plus any skipped beyond hard collection caps.
pub(super) struct DiscoveredInputs {
    pub(super) candidates: Vec<InputCandidate>,
    pub(super) skipped_during_discovery: usize,
}

/// Convert a compiler [`Span`] into a [`SourceSite`] using `ConfigProgram`'s origin names.
pub(super) fn source_site_from_span(cfg: &ConfigProgram, span: Span) -> Option<SourceSite> {
    let file = cfg.sources.get_by_id(span.source)?;
    let pos = compute_line_col(&file.text, span.start);
    Some(SourceSite {
        source: file.origin.clone().unwrap_or_else(|| file.name.clone()),
        line: pos.line,
        col: pos.col,
        span: (span.start, span.end),
    })
}

/// Replace the value at `target` in a clone of `baseline_args`.
pub(super) fn apply_mutation(
    baseline_args: &[HostValue],
    target: &MutationPath,
    replacement: HostValue,
) -> Option<Vec<HostValue>> {
    let mut args = baseline_args.to_vec();
    let root = args.get_mut(target.param_idx)?;
    replace_in_value(root, &target.steps, replacement)?;
    Some(args)
}

fn replace_in_value(
    slot: &mut HostValue,
    steps: &[MutationStep],
    replacement: HostValue,
) -> Option<()> {
    let Some((first, rest)) = steps.split_first() else {
        *slot = replacement;
        return Some(());
    };
    match (first, slot) {
        (MutationStep::Field(i), HostValue::Record { fields, .. })
        | (MutationStep::VariantPayload(i), HostValue::Variant { fields, .. }) => {
            replace_in_value(fields.get_mut(*i)?, rest, replacement)
        }
        (
            MutationStep::Some,
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) if variant_name == "Some" => replace_in_value(fields.first_mut()?, rest, replacement),
        (MutationStep::Index(i), HostValue::List(items)) => {
            replace_in_value(items.get_mut(*i)?, rest, replacement)
        }
        (MutationStep::MapEntry(i), HostValue::Map(entries)) => {
            replace_in_value(&mut entries.get_mut(*i)?.1, rest, replacement)
        }
        _ => None,
    }
}

/// Extract a value inside `root` following a typed map key or record/index step.
fn prior_child<'v>(
    prior: Option<(
        &'v HostValue,
        &'v str,
        Option<&'v SourceSite>,
        InterventionKind,
    )>,
    step: &InnerStep<'_>,
) -> Option<(
    &'v HostValue,
    &'v str,
    Option<&'v SourceSite>,
    InterventionKind,
)> {
    let (val, src, site, kind) = prior?;
    let next = match (step, val) {
        (InnerStep::Field(i), HostValue::Record { fields, .. }) => fields.get(*i)?,
        (
            InnerStep::Some,
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) if variant_name == "Some" => fields.first()?,
        (InnerStep::Index(i), HostValue::List(items)) => items.get(*i)?,
        (InnerStep::MapKey(key), HostValue::Map(entries)) => {
            &entries.iter().find(|(k, _)| k == *key)?.1
        }
        (
            InnerStep::Variant(tag, pos),
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) if variant_name == *tag => fields.get(*pos)?,
        _ => return None,
    };
    Some((next, src, site, kind))
}

enum InnerStep<'a> {
    Field(usize),
    Some,
    Index(usize),
    MapKey(&'a MapKey),
    Variant(&'a str, usize),
}

/// Parse `layers` and discover all individual input candidates and their observed origins.
pub(super) fn discover_inputs(
    cfg: &ConfigProgram,
    export: &str,
    layers: &[ConfigLayer<'_>],
    baseline_args: &[HostValue],
) -> Result<DiscoveredInputs, ComposeError> {
    let params: Vec<_> = cfg
        .params(export)
        .map_err(|e| ComposeError::new(ComposeErrorKind::Export, e.to_string()))?
        .collect();
    let mut remaining = MAX_VALUES;
    let mut arena = JsonArena::new();
    let mut columns = vec![Column::Empty; params.len()];
    let mut pool = Vec::new();
    for layer in layers {
        let root = arena
            .parse_limited(layer.json, 64, &mut remaining)
            .map_err(|e| {
                ComposeError::new(ComposeErrorKind::InvalidDocument, e).at("", layer.name)
            })?;
        let ArenaNode::Object { start, len } = arena.node(root) else {
            return Err(ComposeError::new(
                ComposeErrorKind::InvalidDocument,
                "expected an object of named arguments",
            )
            .at("", layer.name));
        };
        for &(key, node) in arena.entries_slice(start, len) {
            if let Some(slot) = params
                .iter()
                .position(|(name, _, _)| *name == arena.str_ref(key))
                .and_then(|i| columns.get_mut(i))
            {
                slot.push(
                    Write {
                        source: layer.name,
                        node,
                    },
                    &mut pool,
                );
            }
        }
    }

    let mut collector = Collector {
        cfg,
        arena,
        candidates: Vec::new(),
        skipped: 0,
        remaining: MAX_DEFAULT_BYTES,
        synthesis: MAX_DEFAULT_BYTES,
    };

    for (param_idx, (((name, ty, bounds), writes), arg)) in params
        .into_iter()
        .zip(columns)
        .zip(baseline_args)
        .enumerate()
    {
        let mut path = name.to_owned();
        let mut pointer = String::new();
        push_pointer(&mut pointer, name);
        let mut steps = Vec::new();
        collector.walk_composed(
            param_idx,
            ty,
            writes.writes(),
            None,
            (bounds, false),
            arg,
            &mut path,
            &mut pointer,
            &mut steps,
            0,
        )?;
    }

    Ok(DiscoveredInputs {
        candidates: collector.candidates,
        skipped_during_discovery: collector.skipped,
    })
}

struct PriorFound {
    kind: InterventionKind,
    value: HostValue,
    source: String,
    site: Option<SourceSite>,
}

struct Collector<'a> {
    arena: JsonArena<'a>,
    cfg: &'a ConfigProgram,
    candidates: Vec<InputCandidate>,
    skipped: usize,
    remaining: usize,
    synthesis: usize,
}

impl Collector<'_> {
    // Child candidates overlap their parents. Bound the total retained weight
    // independently of the layer and VM limits, including repeated labels.
    fn push_candidate(&mut self, candidate: InputCandidate) {
        let c = &candidate;
        let mut left = self.remaining;
        let fits = (|| {
            for text in [
                c.path.as_str(),
                &c.pointer,
                &c.origin.source,
                c.origin.via_layer.as_deref().unwrap_or_default(),
            ] {
                left = left.checked_sub(text.len())?;
            }
            charge(&c.observed, 0, &mut left)?;
            match &c.plan {
                InterventionPlan::Revert { value, source, .. } => {
                    left = left.checked_sub(source.len())?;
                    charge(value, 0, &mut left)?;
                }
                InterventionPlan::Probe { values } => {
                    for value in values {
                        charge(value, 0, &mut left)?;
                    }
                }
                InterventionPlan::Untestable { .. } => {}
            }
            Some(())
        })();
        if fits.is_none() {
            self.skipped = self.skipped.saturating_add(1);
            return;
        }
        self.remaining = left;
        self.candidates.push(candidate);
    }

    const fn exhausted(&mut self, depth: u32) -> bool {
        if depth > MAX_DEPTH
            || self.remaining == 0
            || self.candidates.len() >= MAX_COLLECTED_CANDIDATES
        {
            self.skipped = self.skipped.saturating_add(1);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn walk_composed(
        &mut self,
        param_idx: usize,
        ty: &TypeRef,
        writes: &[Write<'_>],
        default: Option<DefaultValue<'_>>,
        (bounds, clearable): (&Ranges, bool),
        value: &HostValue,
        path: &mut String,
        pointer: &mut String,
        steps: &mut Vec<MutationStep>,
        depth: u32,
    ) -> Result<(), ComposeError> {
        if self.exhausted(depth) {
            return Ok(());
        }
        // Records merge field-by-field across layers.
        if let TypeRef::Record(id) = ty
            && let HostValue::Record { fields: vals, .. } = value
            && (!writes.is_empty() || default.is_some())
        {
            let Some(TypeDef::Record { fields: defs, .. }) = self.cfg.program.types.get(*id) else {
                return Ok(());
            };
            let mut columns = vec![Column::Empty; defs.len()];
            let mut pool = Vec::new();
            for w in writes {
                if let ArenaNode::Object { start, len } = self.arena.node(w.node) {
                    for &(key, node) in self.arena.entries_slice(start, len) {
                        let key = self.arena.str_ref(key);
                        let idx = self.cfg.indexes.get(id).map_or_else(
                            || defs.iter().position(|f| f.name == key),
                            |index| index.get(key).copied(),
                        );
                        if let Some(col) = idx.and_then(|i| columns.get_mut(i)) {
                            col.push(
                                Write {
                                    source: w.source,
                                    node,
                                },
                                &mut pool,
                            );
                        }
                    }
                }
            }
            let next_depth = depth.saturating_add(1);
            for (i, ((FieldDef { name, ty: fty }, col), fval)) in
                defs.iter().zip(columns).zip(vals).enumerate()
            {
                let fallback = self.cfg.field_default(default, *id, i)?;
                let fbounds = self
                    .cfg
                    .meta
                    .fields
                    .get(&(*id, i))
                    .unwrap_or(&Ranges::Empty);
                let fclearable = self.cfg.clearable(*id, fty);
                let path_len = path.len();
                let ptr_len = pointer.len();
                path.push('.');
                path.push_str(name);
                push_pointer(pointer, name);
                steps.push(MutationStep::Field(i));
                self.walk_composed(
                    param_idx,
                    fty,
                    col.writes(),
                    fallback,
                    (fbounds, fclearable),
                    fval,
                    path,
                    pointer,
                    steps,
                    next_depth,
                )?;
                steps.pop();
                path.truncate(path_len);
                pointer.truncate(ptr_len);
            }
            return Ok(());
        }

        // Leaf or unit-replacing container (`List`, `Map`, `Option`, `Enum`, `Result`, scalar).
        let written;
        let (origin, prov_origin, enclosing_layer) = if let Some(last) = writes.last() {
            (
                InputOrigin {
                    kind: InputOriginKind::Layer,
                    source: last.source.to_owned(),
                    via_layer: None,
                    site: None,
                },
                {
                    written = self.arena.to_json(last.node);
                    provenance::Origin::written(&written)
                },
                Some(last.source),
            )
        } else if let Some(d) = default {
            (
                InputOrigin {
                    kind: InputOriginKind::Default,
                    source: self.cfg.location(d.span),
                    via_layer: None,
                    site: source_site_from_span(self.cfg, d.span),
                },
                provenance::Origin::Default(d),
                None,
            )
        } else {
            (
                InputOrigin {
                    kind: InputOriginKind::ImplicitNone,
                    source: String::from("implicit None"),
                    via_layer: None,
                    site: None,
                },
                provenance::Origin::Implicit,
                None,
            )
        };

        let prior = self.find_prior(ty, writes, default, clearable, bounds, value, path);

        // Build the candidate for this leaf or container itself.
        let plan = prior.as_ref().map_or_else(
            || self.probe_plan(ty, bounds, clearable, value),
            |p| InterventionPlan::Revert {
                kind: p.kind,
                value: p.value.clone(),
                source: p.source.clone(),
                site: p.site.clone(),
            },
        );

        self.push_candidate(InputCandidate {
            path: path.clone(),
            pointer: pointer.clone(),
            ty: ty.clone(),
            mutation: MutationPath {
                param_idx,
                steps: steps.clone(),
            },
            depth: steps.len(),
            observed: value.clone(),
            origin,
            plan,
        });

        // Also explore inner leaves of unit-replacing containers so individual fields inside
        // lists, maps, options, and enums can be pinpointed.
        let prior_ref = prior
            .as_ref()
            .map(|p| (&p.value, p.source.as_str(), p.site.as_ref(), p.kind));
        self.walk_inner(
            param_idx,
            ty,
            (bounds, clearable),
            value,
            prov_origin,
            enclosing_layer,
            prior_ref,
            path,
            pointer,
            steps,
            depth.saturating_add(1),
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn find_prior(
        &self,
        ty: &TypeRef,
        writes: &[Write<'_>],
        default: Option<DefaultValue<'_>>,
        clearable: bool,
        bounds: &Ranges,
        current: &HostValue,
        path: &str,
    ) -> Option<PriorFound> {
        if writes.is_empty() {
            return None;
        }
        // Walk backwards through earlier writes for the most recent distinct value.
        let mut decoder = Strict {
            cfg: self.cfg,
            deny: false,
            remaining: MAX_DEFAULT_BYTES,
            history: None,
            col_pool: Vec::new(),
            write_pool: Vec::new(),
            single_slots: Vec::new(),
        };
        for w in writes.iter().rev().skip(1) {
            if let Some(decoded) = decoder
                .resolve_arena(
                    ty,
                    &self.arena,
                    std::slice::from_ref(w),
                    None,
                    (bounds, clearable),
                    &PathFrame::root(path),
                    None,
                    0,
                )
                .ok()
                && decoded != *current
            {
                return Some(PriorFound {
                    kind: InterventionKind::RevertToLayer,
                    value: decoded,
                    source: w.source.to_owned(),
                    site: None,
                });
            }
        }
        // Otherwise fall back to declared default or implicit None if distinct.
        if let Some(d) = default
            && d.value != current
        {
            return Some(PriorFound {
                kind: InterventionKind::RevertToDefault,
                value: d.value.clone(),
                source: self.cfg.location(d.span),
                site: source_site_from_span(self.cfg, d.span),
            });
        }
        if matches!(ty, TypeRef::Option(_)) {
            let none = none_value();
            if *current != none {
                return Some(PriorFound {
                    kind: InterventionKind::RevertToImplicitNone,
                    value: none,
                    source: String::from("implicit None"),
                    site: None,
                });
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn walk_inner(
        &mut self,
        param_idx: usize,
        ty: &TypeRef,
        (bounds, clearable): (&Ranges, bool),
        value: &HostValue,
        origin: provenance::Origin<'_>,
        enclosing_layer: Option<&str>,
        prior: Option<(&HostValue, &str, Option<&SourceSite>, InterventionKind)>,
        path: &mut String,
        pointer: &mut String,
        steps: &mut Vec<MutationStep>,
        depth: u32,
    ) -> Result<(), ComposeError> {
        if self.exhausted(depth) {
            return Ok(());
        }
        let next_depth = depth.saturating_add(1);
        match (ty, value) {
            (
                TypeRef::Option(inner),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) if variant_name == "Some" => {
                let Some(child) = fields.first() else {
                    return Ok(());
                };
                let tagged = !clearable && crate::config::nullable_payload(inner);
                let child_origin = if tagged
                    && let provenance::Origin::Json {
                        node: Json::Object(entries),
                        ..
                    } = origin
                {
                    entries
                        .first()
                        .map_or(provenance::Origin::Implicit, |(_, node)| {
                            provenance::Origin::written(node)
                        })
                } else {
                    enter_origin(origin, child)
                };
                let child_bounds = child_ranges(bounds);
                let child_prior = prior_child(prior, &InnerStep::Some);
                let ptr_len = pointer.len();
                if tagged {
                    push_pointer(pointer, "Some");
                }
                steps.push(MutationStep::Some);
                self.emit_or_descend_inner(
                    param_idx,
                    inner,
                    child_bounds,
                    false,
                    None,
                    child,
                    child_origin,
                    enclosing_layer,
                    child_prior,
                    path,
                    pointer,
                    steps,
                    next_depth,
                )?;
                steps.pop();
                pointer.truncate(ptr_len);
            }
            (TypeRef::List(inner), HostValue::List(items)) => {
                let child_bounds = child_ranges(bounds);
                if items.len() > MAX_COLLECTION_ITEMS {
                    self.skipped = self
                        .skipped
                        .saturating_add(items.len().saturating_sub(MAX_COLLECTION_ITEMS));
                }
                for (i, item) in items.iter().take(MAX_COLLECTION_ITEMS).enumerate() {
                    let child_origin = match origin {
                        provenance::Origin::Json {
                            node: Json::Array(nodes),
                            ..
                        } => nodes
                            .get(i)
                            .map_or(provenance::Origin::Implicit, provenance::Origin::written),
                        other => enter_origin(other, item),
                    };
                    let child_prior = prior_child(prior, &InnerStep::Index(i));
                    let path_len = path.len();
                    let ptr_len = pointer.len();
                    let _ = write!(path, "[{i}]");
                    let _ = write!(pointer, "/{i}");
                    steps.push(MutationStep::Index(i));
                    self.emit_or_descend_inner(
                        param_idx,
                        inner,
                        child_bounds,
                        false,
                        None,
                        item,
                        child_origin,
                        enclosing_layer,
                        child_prior,
                        path,
                        pointer,
                        steps,
                        next_depth,
                    )?;
                    steps.pop();
                    path.truncate(path_len);
                    pointer.truncate(ptr_len);
                }
            }
            (TypeRef::Map(_, val_ty), HostValue::Map(entries)) => {
                let child_bounds = child_ranges(bounds);
                if entries.len() > MAX_COLLECTION_ITEMS {
                    self.skipped = self
                        .skipped
                        .saturating_add(entries.len().saturating_sub(MAX_COLLECTION_ITEMS));
                }
                for (entry_idx, (key, val)) in entries.iter().take(MAX_COLLECTION_ITEMS).enumerate()
                {
                    let key_text = match key {
                        MapKey::String(k) => k.clone(),
                        MapKey::Int(n) => n.to_string(),
                    };
                    let child_origin = match origin {
                        provenance::Origin::Json {
                            node: Json::Object(nodes),
                            ..
                        } => nodes
                            .iter()
                            .find(|(k, _)| *k == key_text)
                            .map_or(provenance::Origin::Implicit, |(_, n)| {
                                provenance::Origin::written(n)
                            }),
                        other => enter_origin(other, val),
                    };
                    let child_prior = prior_child(prior, &InnerStep::MapKey(key));
                    let path_len = path.len();
                    let ptr_len = pointer.len();
                    append_map_key_path(path, key);
                    push_pointer(pointer, &key_text);
                    steps.push(MutationStep::MapEntry(entry_idx));
                    self.emit_or_descend_inner(
                        param_idx,
                        val_ty,
                        child_bounds,
                        false,
                        None,
                        val,
                        child_origin,
                        enclosing_layer,
                        child_prior,
                        path,
                        pointer,
                        steps,
                        next_depth,
                    )?;
                    steps.pop();
                    path.truncate(path_len);
                    pointer.truncate(ptr_len);
                }
            }
            (
                TypeRef::Result(ok_ty, err_ty),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) => {
                let Some(payload) = fields.first() else {
                    return Ok(());
                };
                let (payload_ty, payload_bounds) = if variant_name == "Ok" {
                    (
                        ok_ty.as_ref(),
                        match bounds {
                            Ranges::Result(pair) => &pair.0,
                            _ => &Ranges::Empty,
                        },
                    )
                } else {
                    (
                        err_ty.as_ref(),
                        match bounds {
                            Ranges::Result(pair) => &pair.1,
                            _ => &Ranges::Empty,
                        },
                    )
                };
                let child_origin = variant_payload_origin(origin, 0, 1, payload);
                let child_prior = prior_child(prior, &InnerStep::Variant(variant_name, 0));
                let path_len = path.len();
                let ptr_len = pointer.len();
                path.push('.');
                path.push_str(variant_name);
                push_pointer(pointer, variant_name);
                steps.push(MutationStep::VariantPayload(0));
                self.emit_or_descend_inner(
                    param_idx,
                    payload_ty,
                    payload_bounds,
                    false,
                    None,
                    payload,
                    child_origin,
                    enclosing_layer,
                    child_prior,
                    path,
                    pointer,
                    steps,
                    next_depth,
                )?;
                steps.pop();
                path.truncate(path_len);
                pointer.truncate(ptr_len);
            }
            (
                TypeRef::Enum(id),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) => {
                let Some(TypeDef::Enum { variants, .. }) = self.cfg.program.types.get(*id) else {
                    return Ok(());
                };
                let Some((v_idx, vdef)) = variants
                    .iter()
                    .enumerate()
                    .find(|(_, v)| v.name == *variant_name)
                else {
                    return Ok(());
                };
                let v_idx_u8 = u8::try_from(v_idx).ok();
                for (pos, (payload, payload_ty)) in fields.iter().zip(&vdef.payload).enumerate() {
                    let payload_bounds = v_idx_u8
                        .and_then(|vi| {
                            self.cfg
                                .meta
                                .payloads
                                .get(id)
                                .and_then(|m| m.get(&(vi, pos)))
                        })
                        .unwrap_or(&Ranges::Empty);
                    let child_origin = variant_payload_origin(origin, pos, fields.len(), payload);
                    let child_prior = prior_child(prior, &InnerStep::Variant(variant_name, pos));
                    let path_len = path.len();
                    let ptr_len = pointer.len();
                    path.push('.');
                    path.push_str(variant_name);
                    push_pointer(pointer, variant_name);
                    if fields.len() > 1 {
                        let _ = write!(path, "[{pos}]");
                        let _ = write!(pointer, "/{pos}");
                    }
                    steps.push(MutationStep::VariantPayload(pos));
                    self.emit_or_descend_inner(
                        param_idx,
                        payload_ty,
                        payload_bounds,
                        false,
                        None,
                        payload,
                        child_origin,
                        enclosing_layer,
                        child_prior,
                        path,
                        pointer,
                        steps,
                        next_depth,
                    )?;
                    steps.pop();
                    path.truncate(path_len);
                    pointer.truncate(ptr_len);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Either descend into a record inside a collection/option/variant, or emit an inner leaf.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn emit_or_descend_inner(
        &mut self,
        param_idx: usize,
        ty: &TypeRef,
        bounds: &Ranges,
        clearable: bool,
        field_default: Option<DefaultValue<'_>>,
        value: &HostValue,
        origin: provenance::Origin<'_>,
        enclosing_layer: Option<&str>,
        prior: Option<(&HostValue, &str, Option<&SourceSite>, InterventionKind)>,
        path: &mut String,
        pointer: &mut String,
        steps: &mut Vec<MutationStep>,
        depth: u32,
    ) -> Result<(), ComposeError> {
        if self.exhausted(depth) {
            return Ok(());
        }
        if let TypeRef::Record(id) = ty
            && let HostValue::Record { fields: vals, .. } = value
        {
            let Some(TypeDef::Record { fields: defs, .. }) = self.cfg.program.types.get(*id) else {
                return Ok(());
            };
            let next_depth = depth.saturating_add(1);
            for (i, (FieldDef { name, ty: fty }, fval)) in defs.iter().zip(vals).enumerate() {
                let (child_origin, declared) = inner_field_origin(self.cfg, origin, value, *id, i)?;
                let fbounds = self
                    .cfg
                    .meta
                    .fields
                    .get(&(*id, i))
                    .unwrap_or(&Ranges::Empty);
                let fclearable = self.cfg.clearable(*id, fty);
                let child_prior = prior_child(prior, &InnerStep::Field(i));
                let path_len = path.len();
                let ptr_len = pointer.len();
                path.push('.');
                path.push_str(name);
                push_pointer(pointer, name);
                steps.push(MutationStep::Field(i));
                self.emit_or_descend_inner(
                    param_idx,
                    fty,
                    fbounds,
                    fclearable,
                    declared,
                    fval,
                    child_origin,
                    enclosing_layer,
                    child_prior,
                    path,
                    pointer,
                    steps,
                    next_depth,
                )?;
                steps.pop();
                path.truncate(path_len);
                pointer.truncate(ptr_len);
            }
            return Ok(());
        }

        let input_origin = match (origin, enclosing_layer) {
            (provenance::Origin::Json { .. }, Some(layer)) => InputOrigin {
                kind: InputOriginKind::Layer,
                source: layer.to_owned(),
                via_layer: None,
                site: None,
            },
            (provenance::Origin::Default(d), via) => InputOrigin {
                kind: InputOriginKind::Default,
                source: self.cfg.location(d.span),
                via_layer: via.map(str::to_owned),
                site: source_site_from_span(self.cfg, d.span),
            },
            (_, via) => InputOrigin {
                kind: InputOriginKind::ImplicitNone,
                source: String::from("implicit None"),
                via_layer: via.map(str::to_owned),
                site: None,
            },
        };

        // Pick counterfactual: distinct prior value at this inner path, else distinct field default,
        // else deterministic probe.
        let plan = if let Some((pval, psrc, psite, pkind)) = prior
            && pval != value
        {
            InterventionPlan::Revert {
                kind: pkind,
                value: pval.clone(),
                source: psrc.to_owned(),
                site: psite.cloned(),
            }
        } else if matches!(origin, provenance::Origin::Json { .. })
            && let Some(d) = field_default
            && d.value != value
        {
            InterventionPlan::Revert {
                kind: InterventionKind::RevertToDefault,
                value: d.value.clone(),
                source: self.cfg.location(d.span),
                site: source_site_from_span(self.cfg, d.span),
            }
        } else {
            self.probe_plan(ty, bounds, clearable, value)
        };

        self.push_candidate(InputCandidate {
            path: path.clone(),
            pointer: pointer.clone(),
            ty: ty.clone(),
            mutation: MutationPath {
                param_idx,
                steps: steps.clone(),
            },
            depth: steps.len(),
            observed: value.clone(),
            origin: input_origin,
            plan,
        });

        // Continue walking nested containers inside collections/options/variants.
        self.walk_inner(
            param_idx,
            ty,
            (bounds, clearable),
            value,
            origin,
            enclosing_layer,
            prior,
            path,
            pointer,
            steps,
            depth.saturating_add(1),
        )
    }

    fn probe_plan(
        &mut self,
        ty: &TypeRef,
        bounds: &Ranges,
        clearable: bool,
        current: &HostValue,
    ) -> InterventionPlan {
        if clearable && matches!(ty, TypeRef::Option(t) if matches!(**t, TypeRef::Option(_))) {
            // Patch field `Option<Option<T>>`: toggle between None / Some(None) / Some(Some(v)).
            let alt = match current {
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                } if variant_name == "Some" => match fields.first() {
                    Some(HostValue::Variant {
                        variant_name: inner_name,
                        ..
                    }) if inner_name == "None" => none_value(),
                    _ => some_value(none_value()),
                },
                _ => some_value(none_value()),
            };
            return InterventionPlan::Probe { values: vec![alt] };
        }
        let values = synthesize_distinct_probes(self.cfg, ty, bounds, current, &mut self.synthesis);
        if values.is_empty() {
            let reason = match ty {
                TypeRef::Unit | TypeRef::Int => "singleton_domain",
                _ => "unsupported_probe",
            };
            InterventionPlan::Untestable { reason }
        } else {
            InterventionPlan::Probe { values }
        }
    }
}

const fn child_ranges(checks: &Ranges) -> &Ranges {
    match checks {
        Ranges::Item(c) | Ranges::Some(c) => c,
        Ranges::Map(pair) => &pair.1,
        _ => &Ranges::Empty,
    }
}

const fn enter_origin<'v>(
    origin: provenance::Origin<'v>,
    child: &'v HostValue,
) -> provenance::Origin<'v> {
    match origin {
        provenance::Origin::Json { node, .. } => match node {
            Json::Null => provenance::Origin::Implicit,
            _ => provenance::Origin::Json {
                node,
                fallback: None,
            },
        },
        provenance::Origin::Default(d) => provenance::Origin::Default(DefaultValue {
            value: child,
            span: d.span,
            origin: None,
        }),
        provenance::Origin::Implicit => provenance::Origin::Implicit,
    }
}

fn variant_payload_origin<'v>(
    origin: provenance::Origin<'v>,
    pos: usize,
    arity: usize,
    child: &'v HostValue,
) -> provenance::Origin<'v> {
    match origin {
        provenance::Origin::Json {
            node: Json::Object(entries),
            ..
        } => {
            let payload = entries.first().map(|(_, node)| node);
            let node = match (payload, arity) {
                (Some(n), 1) => Some(n),
                (Some(Json::Array(items)), _) => items.get(pos),
                _ => None,
            };
            node.map_or(provenance::Origin::Implicit, provenance::Origin::written)
        }
        other => enter_origin(other, child),
    }
}

fn inner_field_origin<'v>(
    cfg: &'v ConfigProgram,
    origin: provenance::Origin<'v>,
    record: &'v HostValue,
    id: TypeId,
    i: usize,
) -> Result<(provenance::Origin<'v>, Option<DefaultValue<'v>>), ComposeError> {
    match origin {
        provenance::Origin::Json { node, fallback } => {
            let declared = cfg.field_default(fallback, id, i)?;
            let name = cfg
                .record_fields(&TypeRef::Record(id))
                .and_then(|fs| fs.get(i))
                .map(|f| f.name.as_str())
                .unwrap_or_default();
            let child = match node {
                Json::Object(entries) => entries.iter().find(|(k, _)| k == name).map(|e| &e.1),
                _ => None,
            };
            let next = child.map_or_else(
                || declared.map_or(provenance::Origin::Implicit, provenance::Origin::Default),
                |n| provenance::Origin::Json {
                    node: n,
                    fallback: declared,
                },
            );
            Ok((next, declared))
        }
        provenance::Origin::Default(d) => {
            let parent = DefaultValue { value: record, ..d };
            let declared = cfg.field_default(Some(parent), id, i)?;
            let next = declared.map_or(provenance::Origin::Implicit, provenance::Origin::Default);
            Ok((next, declared))
        }
        provenance::Origin::Implicit => Ok((provenance::Origin::Implicit, None)),
    }
}

fn append_map_key_path(path: &mut String, key: &MapKey) {
    match key {
        MapKey::Int(n) => {
            let _ = write!(path, "[{n}]");
        }
        MapKey::String(name) => {
            if name.is_empty() || name.contains(['.', '[', ']', '"']) {
                let _ = write!(path, "[{}]", compact(&s(name)));
            } else {
                path.push('.');
                path.push_str(name);
            }
        }
    }
}

/// Synthesize 0, 1, or 2 deterministic, type- and range-valid values distinct from `current`.
#[allow(clippy::too_many_lines)]
fn synthesize_distinct_probes(
    cfg: &ConfigProgram,
    ty: &TypeRef,
    bounds: &Ranges,
    current: &HostValue,
    budget: &mut usize,
) -> Vec<HostValue> {
    match (ty, current) {
        (TypeRef::Bool, HostValue::Bool(b)) => vec![HostValue::Bool(!b)],
        (TypeRef::Int, HostValue::Int(n)) => int_probes(*n, bounds),
        (TypeRef::Float, HostValue::Float(f)) => float_probes(*f),
        (TypeRef::String, HostValue::String(text)) => {
            let alt = if text.is_empty() {
                String::from("__morrow_probe__")
            } else if text.ends_with("_probe") {
                format!("{text}_alt")
            } else {
                format!("{text}_probe")
            };
            vec![HostValue::String(alt)]
        }
        (TypeRef::Option(inner), HostValue::Variant { variant_name, .. }) => {
            if variant_name == "Some" {
                vec![none_value()]
            } else {
                synthesize_fresh(cfg, inner, child_ranges(bounds), 0, budget)
                    .map(|v| vec![some_value(v)])
                    .unwrap_or_default()
            }
        }
        (TypeRef::List(inner), HostValue::List(items)) => {
            if items.is_empty() {
                synthesize_fresh(cfg, inner, child_ranges(bounds), 0, budget)
                    .map(|v| vec![HostValue::List(vec![v])])
                    .unwrap_or_default()
            } else {
                vec![HostValue::List(Vec::new())]
            }
        }
        (TypeRef::Map(key_ty, val_ty), HostValue::Map(entries)) => {
            if entries.is_empty() {
                let key = match key_ty {
                    MapKeyType::String => MapKey::String(String::from("__morrow_probe__")),
                    MapKeyType::Int => {
                        let n = if let Ranges::Map(pair) = bounds
                            && let Ranges::Alias(b) = pair.0
                        {
                            if b.max < b.min {
                                return Vec::new();
                            }
                            0.clamp(b.min, b.max)
                        } else {
                            0
                        };
                        MapKey::Int(n)
                    }
                };
                synthesize_fresh(cfg, val_ty, child_ranges(bounds), 0, budget)
                    .map(|v| vec![HostValue::Map(vec![(key, v)])])
                    .unwrap_or_default()
            } else {
                vec![HostValue::Map(Vec::new())]
            }
        }
        (
            TypeRef::Enum(id),
            HostValue::Variant {
                type_name,
                variant_name,
                ..
            },
        ) => {
            let Some(TypeDef::Enum { variants, .. }) = cfg.program.types.get(*id) else {
                return Vec::new();
            };
            // Prefer a distinct unit variant first; otherwise synthesize a distinct variant's payload.
            if let Some(unit) = variants
                .iter()
                .find(|v| v.name != *variant_name && v.payload.is_empty())
            {
                return vec![HostValue::Variant {
                    type_name: type_name.clone(),
                    variant_name: unit.name.clone(),
                    fields: Vec::new(),
                }];
            }
            for (v_idx, v) in variants.iter().enumerate() {
                if v.name == *variant_name {
                    continue;
                }
                let v_idx_u8 = u8::try_from(v_idx).ok();
                let mut payload = Vec::with_capacity(v.payload.len());
                let mut ok = true;
                for (pos, pty) in v.payload.iter().enumerate() {
                    let pbounds = v_idx_u8
                        .and_then(|vi| cfg.meta.payloads.get(id).and_then(|m| m.get(&(vi, pos))))
                        .unwrap_or(&Ranges::Empty);
                    let Some(val) = synthesize_fresh(cfg, pty, pbounds, 1, budget) else {
                        ok = false;
                        break;
                    };
                    payload.push(val);
                }
                if ok {
                    return vec![HostValue::Variant {
                        type_name: type_name.clone(),
                        variant_name: v.name.clone(),
                        fields: payload,
                    }];
                }
            }
            Vec::new()
        }
        (TypeRef::Result(ok_ty, err_ty), HostValue::Variant { variant_name, .. }) => {
            let (target_tag, target_ty, target_bounds) = if variant_name == "Ok" {
                (
                    "Err",
                    err_ty.as_ref(),
                    match bounds {
                        Ranges::Result(pair) => &pair.1,
                        _ => &Ranges::Empty,
                    },
                )
            } else {
                (
                    "Ok",
                    ok_ty.as_ref(),
                    match bounds {
                        Ranges::Result(pair) => &pair.0,
                        _ => &Ranges::Empty,
                    },
                )
            };
            synthesize_fresh(cfg, target_ty, target_bounds, 1, budget)
                .map(|val| {
                    vec![HostValue::Variant {
                        type_name: String::from("Result"),
                        variant_name: target_tag.to_owned(),
                        fields: vec![val],
                    }]
                })
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn int_probes(n: i64, bounds: &Ranges) -> Vec<HostValue> {
    let range = match bounds {
        Ranges::Alias(b) => *b,
        _ => Bounds {
            min: i64::MIN,
            max: i64::MAX,
        },
    };
    if range.min >= range.max {
        return Vec::new();
    }
    let in_range = |v: i64| v != n && (range.min..=range.max).contains(&v);
    let mut out = Vec::with_capacity(2);
    if let Some(up) = n.checked_add(1)
        && in_range(up)
    {
        out.push(HostValue::Int(up));
    }
    if let Some(down) = n.checked_sub(1)
        && in_range(down)
    {
        out.push(HostValue::Int(down));
    }
    if out.is_empty() {
        if in_range(range.min) {
            out.push(HostValue::Int(range.min));
        } else if in_range(range.max) {
            out.push(HostValue::Int(range.max));
        }
    }
    out
}

fn float_probes(f: f64) -> Vec<HostValue> {
    let mut out = Vec::with_capacity(2);
    let candidates = [f + 1.0, f - 1.0, 0.0, 1.0];
    for c in candidates {
        if let Ok(canon) = canonicalize_float(c)
            && canon.to_bits() != f.to_bits()
            && !out
                .iter()
                .any(|existing| matches!(existing, HostValue::Float(x) if x.to_bits() == canon.to_bits()))
        {
            out.push(HostValue::Float(canon));
            if out.len() == 2 {
                break;
            }
        }
    }
    out
}

/// Synthesize one deterministic valid value of type `ty` respecting `bounds` and defaults.
fn synthesize_fresh(
    cfg: &ConfigProgram,
    ty: &TypeRef,
    bounds: &Ranges,
    depth: u32,
    budget: &mut usize,
) -> Option<HostValue> {
    *budget = budget.checked_sub(128)?;
    if depth > MAX_SYNTH_DEPTH {
        return None;
    }
    let next = depth.saturating_add(1);
    match ty {
        TypeRef::Unit => Some(HostValue::Unit),
        TypeRef::Bool => Some(HostValue::Bool(true)),
        TypeRef::Int => {
            let v = match bounds {
                Ranges::Alias(b) if b.max < b.min => return None,
                Ranges::Alias(b) => {
                    if (b.min..=b.max).contains(&1) {
                        1
                    } else if (b.min..=b.max).contains(&0) {
                        0
                    } else {
                        b.min
                    }
                }
                _ => 1,
            };
            Some(HostValue::Int(v))
        }
        TypeRef::Float => Some(HostValue::Float(1.0)),
        TypeRef::String => Some(HostValue::String(String::from("__morrow_probe__"))),
        TypeRef::Option(_) => Some(none_value()),
        TypeRef::List(_) => Some(HostValue::List(Vec::new())),
        TypeRef::Map(_, _) => Some(HostValue::Map(Vec::new())),
        TypeRef::Record(id) => {
            let TypeDef::Record { name, fields } = cfg.program.types.get(*id)? else {
                return None;
            };
            let mut vals = Vec::with_capacity(fields.len());
            for (i, field) in fields.iter().enumerate() {
                if let Ok(Some(d)) = cfg.field_default(None, *id, i) {
                    charge(d.value, depth, budget)?;
                    vals.push(d.value.clone());
                } else {
                    let fbounds = cfg.meta.fields.get(&(*id, i)).unwrap_or(&Ranges::Empty);
                    vals.push(synthesize_fresh(cfg, &field.ty, fbounds, next, budget)?);
                }
            }
            Some(HostValue::Record {
                type_name: name.clone(),
                fields: vals,
            })
        }
        TypeRef::Enum(id) => {
            let TypeDef::Enum { name, variants } = cfg.program.types.get(*id)? else {
                return None;
            };
            if let Some(unit) = variants.iter().find(|v| v.payload.is_empty()) {
                return Some(HostValue::Variant {
                    type_name: name.clone(),
                    variant_name: unit.name.clone(),
                    fields: Vec::new(),
                });
            }
            for (v_idx, v) in variants.iter().enumerate() {
                let v_idx_u8 = u8::try_from(v_idx).ok();
                let mut payload = Vec::with_capacity(v.payload.len());
                let mut ok = true;
                for (pos, pty) in v.payload.iter().enumerate() {
                    let pbounds = v_idx_u8
                        .and_then(|vi| cfg.meta.payloads.get(id).and_then(|m| m.get(&(vi, pos))))
                        .unwrap_or(&Ranges::Empty);
                    let Some(val) = synthesize_fresh(cfg, pty, pbounds, next, budget) else {
                        ok = false;
                        break;
                    };
                    payload.push(val);
                }
                if ok {
                    return Some(HostValue::Variant {
                        type_name: name.clone(),
                        variant_name: v.name.clone(),
                        fields: payload,
                    });
                }
            }
            None
        }
        TypeRef::Result(ok_ty, _) => {
            let ok_bounds = match bounds {
                Ranges::Result(pair) => &pair.0,
                _ => &Ranges::Empty,
            };
            let val = synthesize_fresh(cfg, ok_ty, ok_bounds, next, budget)?;
            Some(HostValue::Variant {
                type_name: String::from("Result"),
                variant_name: String::from("Ok"),
                fields: vec![val],
            })
        }
    }
}
