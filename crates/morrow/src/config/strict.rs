//! Typed sparse input layers for pure exports. The compiler pairs the metadata and
//! program at construction time, so callers cannot attach stale defaults to an image.

use std::{collections::BTreeMap, fmt, fmt::Write as _, sync::Arc};

use morrow_compiler::config::{Bounds, Metadata, Origin, Ranges};
use morrow_core::{FieldDef, Span, TypeId, compute_line_col};

use super::{
    CompileError, CompileOptions, ConfigError, ConfigFormat, DecodeArenaRecords, HostValue, Json,
    MAX_DEPTH, PathFrame, Program, SourceSet, TypeDef, TypeRef, compact, decode_err,
    from_arena_node, json_read, none_value, obj, s,
};

mod derived;
pub use derived::{
    BranchEvidence, CounterfactualOutcome, ExplainBudget, InputEffect, InputOrigin,
    InputOriginKind, InterventionKind, LayerOutputEffect, OUTPUT_EXPLANATION_FORMAT,
    OUTPUT_EXPLANATION_VERSION, OutputConstruction, OutputExplainOptions, OutputExplanation,
    SourceTraceStatus,
};
mod intervene;
pub use intervene::LayerEffect;
mod provenance;
mod ranges;
mod schema;

use json_read::{ArenaNode, JsonArena, NodeId};
use provenance::{Found, Origin as Source, Route};

const MAX_BYTES: usize = 4 << 20;
// A byte limit alone still permits two million one-digit list items.
const MAX_VALUES: usize = 1 << 18;
const MAX_LAYERS: usize = 64;
const MAX_DEFAULT_BYTES: usize = 16 << 20;
const MAX_HISTORY_BYTES: usize = 64 << 10;

/// Check a single argument before embedding it in a named layer. Reserve
/// one level of nesting for the enclosing object.
pub fn validate_config_json(text: &str) -> Result<(), ConfigError> {
    if text.len() > MAX_BYTES {
        return Err(decode_err("configuration exceeds 4 MiB"));
    }
    let mut remaining = MAX_VALUES;
    let mut arena = JsonArena::new();
    arena
        .parse_limited(text, 63, &mut remaining)
        .map(drop)
        .map_err(decode_err)
}

/// An object of named export arguments. Inputs borrow their labels and JSON only for composition.
#[derive(Clone, Copy, Debug)]
pub struct ConfigLayer<'a> {
    pub name: &'a str,
    pub json: &'a str,
}

fn check_layer_limits(layers: &[ConfigLayer<'_>]) -> Result<(), ComposeError> {
    if layers.len() > MAX_LAYERS
        || layers.iter().fold(0usize, |n, l| {
            n.saturating_add(l.json.len()).saturating_add(l.name.len())
        }) > MAX_BYTES
    {
        return Err(ComposeError::limit(
            "configuration exceeds 64 layers or 4 MiB",
        ));
    }
    Ok(())
}

/// By default later writes win and no history is retained.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct ComposeOptions<'a> {
    /// Reject distinct explicit writes to one leaf. Defaults never conflict.
    pub deny_conflicts: bool,
    /// Observe one named input leaf, e.g. `settings.web.port`.
    pub explain: Option<&'a str>,
}

impl<'a> ComposeOptions<'a> {
    #[must_use]
    pub const fn deny_conflicts(mut self, deny: bool) -> Self {
        self.deny_conflicts = deny;
        self
    }

    #[must_use]
    pub const fn explain(mut self, path: &'a str) -> Self {
        self.explain = Some(path);
        self
    }
}

/// Stable categories for hosts. The display message is for people.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ComposeErrorKind {
    InvalidDocument,
    InvalidValue,
    UnknownField,
    MissingValue,
    Conflict,
    OutOfRange,
    Limit,
    Unobserved,
    Export,
}

/// A composition failure. A value missing from every layer has no source label.
#[derive(Debug)]
#[non_exhaustive]
pub struct ComposeError {
    pub kind: ComposeErrorKind,
    pub path: Option<String>,
    pub layer: Option<String>,
    pub previous_layer: Option<String>,
    message: String,
}

impl ComposeError {
    fn new(kind: ComposeErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            path: None,
            layer: None,
            previous_layer: None,
        }
    }

    fn at(mut self, path: &str, layer: &str) -> Self {
        if self.path.is_none() && !path.is_empty() {
            self.path = Some(path.to_owned());
        }
        if self.layer.is_none() && !layer.is_empty() {
            self.layer = Some(layer.to_owned());
        }
        self
    }

    fn limit(message: &str) -> Self {
        Self::new(ComposeErrorKind::Limit, message)
    }
}

impl From<ConfigError> for ComposeError {
    fn from(error: ConfigError) -> Self {
        Self::new(ComposeErrorKind::InvalidValue, error.to_string())
    }
}

impl fmt::Display for ComposeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(label) = &self.layer
            && self.previous_layer.is_none()
        {
            write!(f, "{label}: ")?;
        }
        f.write_str(&self.message)
    }
}

impl std::error::Error for ComposeError {}

/// Arguments in signature order, ready for [`super::eval_pure_value`].
/// The export prologue still checks arbitrary predicates and contracts.
#[derive(Debug)]
#[non_exhaustive]
pub struct ConfigInput {
    pub args: Vec<HostValue>,
    pub explanation: Option<ConfigExplanation>,
}

/// Observed writes to one input leaf, including equal writes.
///
/// A path inside a value that replaces as a unit, such as `app.hosts[1].port` or
/// `app.env.HOME`, records one event for every write of that enclosing value, including
/// writes that remove or clear the entry.
#[derive(Debug)]
pub struct ConfigExplanation {
    path: String,
    events: Vec<Event>,
    remaining: usize,
    /// The path enters a list, map, option, or variant: report format version 2.
    element: bool,
    /// Whether the entry existed after the latest event.
    present: bool,
}

#[derive(Debug)]
struct Event {
    kind: &'static str,
    source: String,
    /// `None` when the write left no entry at this path.
    value: Option<Json>,
    /// The layer whose write a filled default belongs to.
    layer: Option<String>,
}

impl ConfigExplanation {
    fn push(
        &mut self,
        cfg: &ConfigProgram,
        ty: &TypeRef,
        value: &HostValue,
        kind: &'static str,
        source: String,
    ) -> Result<(), ComposeError> {
        self.record(cfg, Some((ty, value)), kind, source, None)
    }

    fn record(
        &mut self,
        cfg: &ConfigProgram,
        entry: Option<(&TypeRef, &HostValue)>,
        kind: &'static str,
        source: String,
        layer: Option<&str>,
    ) -> Result<(), ComposeError> {
        let label = source.len().saturating_add(layer.map_or(0, str::len));
        let mut left = MAX_DEFAULT_BYTES;
        if label > self.remaining
            || entry.is_some_and(|(_, v)| super::session::charge(v, 0, &mut left).is_none())
        {
            return Err(
                ComposeError::limit("explanation exceeds value or label budget")
                    .at(&self.path, &source),
            );
        }
        let node = entry
            .map(|(ty, value)| cfg.input_node(ty, value))
            .transpose()?;
        let bytes = node
            .as_ref()
            .map_or(0, |n| compact(n).len())
            .saturating_add(label);
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(|| {
            ComposeError::limit("explanation exceeds 64 KiB of values and labels")
                .at(&self.path, &source)
        })?;
        self.present = node.is_some();
        self.events.push(Event {
            kind,
            source,
            value: node,
            layer: layer.map(str::to_owned),
        });
        Ok(())
    }

    /// The observed input path, as requested.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the entry exists after the last write. Always true for a record field.
    pub const fn is_present(&self) -> bool {
        self.present
    }

    /// Report format version: 1 for a record field path, 2 for a path inside a list,
    /// map, option, or variant.
    pub const fn version(&self) -> usize {
        if self.element { 2 } else { 1 }
    }

    /// Versioned JSON. Each value uses Morrow's typed JSON representation. Version 2
    /// adds `present`, the kinds `absent`, `remove` and `clear`, events without a
    /// `value` when the entry did not exist, and `layer` on a default filled inside a
    /// layer's write.
    pub fn to_json(&self) -> String {
        let events = self
            .events
            .iter()
            .map(|e| {
                let mut entries = vec![("kind", s(e.kind)), ("source", s(&e.source))];
                if let Some(layer) = &e.layer {
                    entries.push(("layer", s(layer)));
                }
                if let Some(value) = &e.value {
                    entries.push(("value", value.clone()));
                } else if !self.element {
                    entries.push(("value", Json::Null));
                }
                obj(entries)
            })
            .collect();
        let mut fields = vec![
            ("format", s("morrow-config-explanation")),
            ("version", super::count(self.version())),
            ("path", s(&self.path)),
        ];
        if self.element {
            fields.push(("present", Json::Bool(self.present)));
        }
        fields.push(("events", Json::Array(events)));
        compact(&obj(fields))
    }
}

impl fmt::Display for ConfigExplanation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.events.last().map(|e| &e.value) {
            Some(Some(value)) => writeln!(f, "{} = {}", self.path, compact(value))?,
            Some(None) => writeln!(f, "{} is absent", self.path)?,
            None => {}
        }
        for e in &self.events {
            let value = e.value.as_ref().map_or_else(|| "(absent)".into(), compact);
            write!(f, "  {value}  {}  {}", e.kind, e.source)?;
            if let Some(layer) = &e.layer {
                write!(f, "  via {layer}")?;
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum DefaultSlot {
    None,
    Value(usize),
    Unmaterializable(Span),
}

const FLAG_HAS_ORIGIN: u8 = 1 << 0;
const FLAG_CLEARABLE: u8 = 1 << 1;
const FLAG_HAS_RANGES: u8 = 1 << 2;
const FLAG_SKIP_EXPLICIT_RANGES: u8 = 1 << 3;

#[derive(Debug, Clone, Copy)]
struct FieldPlan {
    default: DefaultSlot,
    int_bounds: Option<Bounds>,
    flags: u8,
}

impl FieldPlan {
    #[inline]
    const fn has_origin(self) -> bool {
        (self.flags & FLAG_HAS_ORIGIN) != 0
    }

    #[inline]
    const fn clearable(self) -> bool {
        (self.flags & FLAG_CLEARABLE) != 0
    }

    #[inline]
    const fn has_ranges(self) -> bool {
        (self.flags & FLAG_HAS_RANGES) != 0
    }

    #[inline]
    const fn skip_explicit_ranges(self) -> bool {
        (self.flags & FLAG_SKIP_EXPLICIT_RANGES) != 0
    }
}

type ParamSlices<'a> = (&'a [(String, Ranges)], &'a [TypeRef]);

#[derive(Debug, Clone, Copy)]
struct RecordSlot {
    start: u32,
    len: u32,
    indexed: bool,
}

/// A verified immutable image and the source facts needed for strict configuration.
#[derive(Debug)]
pub struct ConfigProgram {
    #[cfg(feature = "debug")]
    compile_options: CompileOptions,
    program: Arc<Program>,
    sources: SourceSet,
    meta: Metadata,
    root: String,
    // Small records use a linear scan. Index wider records once per compilation.
    indexes: BTreeMap<TypeId, BTreeMap<String, usize>>,
    // Flat O(1) lookup tables indexed by `TypeId.0 - USER_TYPE_START`.
    record_slots: Vec<RecordSlot>,
    field_plans: Vec<FieldPlan>,
}

impl ConfigProgram {
    fn clearable(&self, id: TypeId, ty: &TypeRef) -> bool {
        matches!(ty, TypeRef::Option(t) if super::nullable_payload(t))
            && self.meta.patches.contains(&id)
    }

    fn input_node(&self, ty: &TypeRef, value: &HostValue) -> Result<Json, ConfigError> {
        super::project_node(&self.program, ty, value, 0, Some(&self.meta.patches))
    }

    /// Encode a value for strict composition. Nested options remain distinct,
    /// and generated patches omit fields whose outer option is absent.
    pub fn value_json(&self, ty: &TypeRef, value: &HostValue) -> Result<String, ConfigError> {
        super::project_json(&self.program, ty, value, Some(&self.meta.patches))
    }

    /// Render a strict value. Use JSON for lossless round trips.
    pub fn format_value(
        &self,
        ty: &TypeRef,
        value: &HostValue,
        format: ConfigFormat,
    ) -> Result<String, ConfigError> {
        if format == ConfigFormat::Json {
            let mut text = self.value_json(ty, value)?;
            text.push('\n');
            return Ok(text);
        }
        super::render_node(&self.input_node(ty, value)?, format)
    }

    /// Compile once. The emitted program uses the normal instruction and accounting schedules.
    pub fn compile(
        sources: &SourceSet,
        root: &str,
        options: &CompileOptions,
    ) -> Result<Self, CompileError> {
        let sources = crate::prepare_sources(sources)?;
        let (program, meta) = match morrow_compiler::config::compile(&sources, root, options) {
            Ok(pair) => pair,
            Err(diags) => return Err(CompileError::new(diags, sources)),
        };
        if let Err(err) = crate::validate(&program) {
            let diag = crate::Diagnostic::error(
                "E0900",
                Span::new(crate::SourceId(0), 0, 0),
                format!("internal bytecode validation failed: {err}"),
            );
            return Err(CompileError::new(vec![diag], sources));
        }
        let (indexes, record_slots, field_plans) = build_record_plans(&program, &meta);
        Ok(Self {
            #[cfg(feature = "debug")]
            compile_options: *options,
            program: Arc::new(program),
            sources,
            meta,
            root: root.to_owned(),
            indexes,
            record_slots,
            field_plans,
        })
    }

    #[inline]
    fn record_plan(&self, id: TypeId) -> Option<(RecordSlot, &[FieldPlan])> {
        let idx = usize::from(id.0.checked_sub(morrow_core::USER_TYPE_START)?);
        let slot = *self.record_slots.get(idx)?;
        let start = usize::try_from(slot.start).ok()?;
        let len = usize::try_from(slot.len).ok()?;
        let end = start.checked_add(len)?;
        Some((slot, self.field_plans.get(start..end)?))
    }

    pub const fn program(&self) -> &Arc<Program> {
        &self.program
    }
    pub const fn sources(&self) -> &SourceSet {
        &self.sources
    }

    fn unobserved(&self, export: &str, h: &ConfigExplanation) -> Result<ComposeError, ConfigError> {
        let mut message = format!(
            "no observed input leaf `{}`; use a parameter and record field path",
            h.path
        );
        if let Some((parent, requested)) = h.path.rsplit_once('.') {
            let mut parts = parent.split('.');
            let root = parts.next().unwrap_or_default();
            let mut ty = self.params(export)?.find(|p| p.0 == root).map(|p| p.1);
            for name in parts {
                ty = ty
                    .and_then(|t| self.record_fields(t))
                    .and_then(|fs| fs.iter().find(|f| f.name == name))
                    .map(|f| &f.ty);
            }
            if requested.len() <= 256
                && let Some(fields) = ty.and_then(|t| self.record_fields(t))
                && let Some(name) =
                    morrow_core::closest(requested, fields.iter().map(|f| f.name.as_str()))
                && name != requested
            {
                let _ = write!(message, "; did you mean `{parent}.{name}`?");
            }
        }
        Ok(ComposeError::new(ComposeErrorKind::Unobserved, message).at(&h.path, ""))
    }

    fn record_fields(&self, ty: &TypeRef) -> Option<&[FieldDef]> {
        let TypeRef::Record(id) = ty else {
            return None;
        };
        let TypeDef::Record { fields, .. } = self.program.types.get(*id)? else {
            return None;
        };
        Some(fields)
    }

    fn params_slices(&self, export: &str) -> Result<ParamSlices<'_>, ConfigError> {
        let Some((_, func)) = self.program.find_export(export) else {
            return Err(ConfigError::ExportNotFound(export.to_owned()));
        };
        let Some(params) = self
            .meta
            .params
            .get(export)
            .filter(|p| p.len() == func.sig.params.len())
        else {
            return Err(decode_err(format!(
                "missing source parameter names for `{export}`"
            )));
        };
        Ok((params.as_slice(), func.sig.params.as_slice()))
    }

    fn params(
        &self,
        export: &str,
    ) -> Result<impl Iterator<Item = (&str, &TypeRef, &Ranges)>, ConfigError> {
        let (params, tys) = self.params_slices(export)?;
        Ok(params
            .iter()
            .zip(tys)
            .map(|((name, b), ty)| (name.as_str(), ty, b)))
    }

    fn default_at(&self, id: TypeId, i: usize) -> Result<Option<DefaultValue<'_>>, ConfigError> {
        let Ok(idx) = u32::try_from(i) else {
            return Ok(None);
        };
        let defaults = &self.meta.defaults;
        let Ok(index) = defaults.binary_search_by_key(&(id, idx), |d| (d.type_id, d.field_idx))
        else {
            return Ok(None);
        };
        let Some(d) = defaults.get(index) else {
            return Ok(None);
        };
        let value = d.value.as_ref().ok_or_else(|| {
            decode_err(format!(
                "cannot materialize default at {}",
                self.location(d.span)
            ))
        })?;
        Ok(Some(DefaultValue {
            value,
            span: d.span,
            origin: self.meta.origins.get(&(id, i)),
        }))
    }

    #[inline]
    fn default_from_plan(
        &self,
        id: TypeId,
        i: usize,
        plan: FieldPlan,
    ) -> Result<Option<DefaultValue<'_>>, ConfigError> {
        match plan.default {
            DefaultSlot::None => Ok(None),
            DefaultSlot::Value(pos) => {
                let Some(d) = self.meta.defaults.get(pos) else {
                    return Ok(None);
                };
                let Some(value) = d.value.as_ref() else {
                    return Err(decode_err(format!(
                        "cannot materialize default at {}",
                        self.location(d.span)
                    )));
                };
                let origin = if plan.has_origin() {
                    self.meta.origins.get(&(id, i))
                } else {
                    None
                };
                Ok(Some(DefaultValue {
                    value,
                    span: d.span,
                    origin,
                }))
            }
            DefaultSlot::Unmaterializable(span) => Err(decode_err(format!(
                "cannot materialize default at {}",
                self.location(span)
            ))),
        }
    }

    #[inline]
    fn field_default_planned<'a>(
        &'a self,
        parent: Option<DefaultValue<'a>>,
        id: TypeId,
        i: usize,
        plan: FieldPlan,
    ) -> Result<Option<DefaultValue<'a>>, ConfigError> {
        if let Some(d) = parent
            && let HostValue::Record { fields, .. } = d.value
            && let Some(value) = fields.get(i)
        {
            let origin = d.origin.and_then(|o| o.explicit.get(&i));
            if d.origin.is_some()
                && origin.is_none()
                && let Some(declared) = self.default_from_plan(id, i, plan)?
            {
                // Location information must never override the constructor's value.
                return Ok(Some(DefaultValue { value, ..declared }));
            }
            return Ok(Some(DefaultValue {
                value,
                span: origin.map_or(d.span, |o| o.span),
                origin,
            }));
        }
        self.default_from_plan(id, i, plan)
    }

    fn location(&self, span: Span) -> String {
        let Some(file) = self.sources.get_by_id(span.source) else {
            return String::from("unknown source");
        };
        let pos = compute_line_col(&file.text, span.start);
        format!(
            "{}:{}:{}",
            file.origin.as_ref().unwrap_or(&file.name),
            pos.line,
            pos.col
        )
    }

    /// Compose sparse records left to right. Lists, maps, options and tagged values
    /// replace as a unit. Call the export with the returned arguments to finish validation.
    pub fn compose(
        &self,
        export: &str,
        layers: &[ConfigLayer<'_>],
        options: ComposeOptions<'_>,
    ) -> Result<ConfigInput, ComposeError> {
        if options.explain.is_some_and(|p| p.len() > 4096) {
            return Err(ComposeError::limit("explanation path exceeds 4096 bytes"));
        }
        check_layer_limits(layers)?;
        let params = self
            .params_slices(export)
            .map_err(|e| ComposeError::new(ComposeErrorKind::Export, e.to_string()))?;
        let mut decoder = ArenaStrict {
            cfg: self,
            deny: options.deny_conflicts,
            remaining: MAX_DEFAULT_BYTES,
            history: options.explain.map(|path| ConfigExplanation {
                path: path.to_owned(),
                events: Vec::new(),
                remaining: MAX_HISTORY_BYTES,
                element: false,
                present: false,
            }),
            col_pool: Vec::new(),
            write_pool: Vec::new(),
            single_slots: Vec::new(),
        };
        let mut arena = JsonArena::new();
        let mut remaining = MAX_VALUES;
        let args = if let [layer] = layers {
            compose_single_layer(
                &mut decoder,
                &mut arena,
                *layer,
                params,
                options.explain,
                &mut remaining,
            )?
        } else {
            compose_multi_layers(
                &mut decoder,
                &mut arena,
                layers,
                params,
                options.explain,
                &mut remaining,
            )?
        };
        if let Some(h) = &decoder.history
            && h.events.is_empty()
        {
            return Err(self.unobserved(export, h)?);
        }
        Ok(ConfigInput {
            args,
            explanation: decoder.history,
        })
    }
}

type RecordPlans = (
    BTreeMap<TypeId, BTreeMap<String, usize>>,
    Vec<RecordSlot>,
    Vec<FieldPlan>,
);

fn build_record_plans(program: &Program, meta: &Metadata) -> RecordPlans {
    let defs = program.types.defs();
    let mut indexes = BTreeMap::new();
    let total_fields: usize = defs
        .iter()
        .map(|d| match d {
            TypeDef::Record { fields, .. } => fields.len(),
            TypeDef::Enum { .. } => 0,
        })
        .sum();
    let mut record_slots = Vec::with_capacity(defs.len());
    let mut field_plans = Vec::with_capacity(total_fields);
    let has_enum_payloads = !meta.payloads.is_empty();
    for (i, def) in defs.iter().enumerate() {
        let TypeDef::Record { fields, .. } = def else {
            record_slots.push(RecordSlot {
                start: 0,
                len: 0,
                indexed: false,
            });
            continue;
        };
        let type_id = u16::try_from(i)
            .ok()
            .and_then(|idx| morrow_core::USER_TYPE_START.checked_add(idx))
            .map(TypeId);
        let use_index = if fields.len() > 8
            && let Some(id) = type_id
        {
            indexes.insert(
                id,
                fields
                    .iter()
                    .enumerate()
                    .map(|(fi, f)| (f.name.clone(), fi))
                    .collect(),
            );
            true
        } else {
            false
        };
        let is_patch = type_id.is_some_and(|id| meta.patches.contains(&id));
        let start = u32::try_from(field_plans.len()).unwrap_or(0);
        let len = u32::try_from(fields.len()).unwrap_or(0);
        record_slots.push(RecordSlot {
            start,
            len,
            indexed: use_index,
        });
        for (fi, field) in fields.iter().enumerate() {
            let default = type_id
                .and_then(|id| {
                    let fidx = u32::try_from(fi).ok()?;
                    let pos = meta
                        .defaults
                        .binary_search_by_key(&(id, fidx), |d| (d.type_id, d.field_idx))
                        .ok()?;
                    let d = meta.defaults.get(pos)?;
                    Some(if d.value.is_some() {
                        DefaultSlot::Value(pos)
                    } else {
                        DefaultSlot::Unmaterializable(d.span)
                    })
                })
                .unwrap_or(DefaultSlot::None);
            let field_ranges = type_id.and_then(|id| meta.fields.get(&(id, fi)));
            let int_bounds = match (&field.ty, field_ranges) {
                (TypeRef::Int, Some(Ranges::Alias(b))) => Some(*b),
                _ => None,
            };
            let mut flags = 0u8;
            if type_id.is_some_and(|id| meta.origins.contains_key(&(id, fi))) {
                flags |= FLAG_HAS_ORIGIN;
            }
            if is_patch && matches!(&field.ty, TypeRef::Option(t) if super::nullable_payload(t)) {
                flags |= FLAG_CLEARABLE;
            }
            if field_ranges.is_some() {
                flags |= FLAG_HAS_RANGES;
            }
            if field_ranges.is_none_or(|r| matches!(r, Ranges::Empty))
                && !explicit_nominal_checks(&field.ty, has_enum_payloads)
            {
                flags |= FLAG_SKIP_EXPLICIT_RANGES;
            }
            field_plans.push(FieldPlan {
                default,
                int_bounds,
                flags,
            });
        }
    }
    (indexes, record_slots, field_plans)
}

fn compose_single_layer<'b>(
    decoder: &mut ArenaStrict<'_, 'b>,
    arena: &mut JsonArena<'b>,
    layer: ConfigLayer<'b>,
    (param_meta, param_tys): ParamSlices<'_>,
    explain: Option<&str>,
    remaining: &mut usize,
) -> Result<Vec<HostValue>, ComposeError> {
    let root = arena
        .parse_limited(layer.json, 64, remaining)
        .map_err(|e| ComposeError::new(ComposeErrorKind::InvalidDocument, e).at("", layer.name))?;
    let ArenaNode::Object { start, len } = arena.node(root) else {
        return Err(ComposeError::new(
            ComposeErrorKind::InvalidDocument,
            "expected an object of named arguments",
        )
        .at("", layer.name));
    };
    let param_count = param_meta.len();
    let mut args = Vec::with_capacity(param_count);
    let mut local = [None; 16];
    let mut wide;
    let slots: &mut [Option<NodeId>] = if param_count <= local.len() {
        &mut local
    } else {
        wide = vec![None; param_count];
        &mut wide
    };
    for offset in 0..len {
        let Some((key_ref, val_id)) = arena.entry_at(start, offset) else {
            continue;
        };
        let key = arena.str_ref(key_ref);
        let pos = usize::try_from(offset)
            .ok()
            .filter(|&i| param_meta.get(i).is_some_and(|(n, _)| n == key))
            .or_else(|| param_meta.iter().position(|(n, _)| n == key));
        let Some(slot) = pos.and_then(|i| slots.get_mut(i)) else {
            return Err(unknown(
                layer.name,
                "",
                key,
                param_meta.iter().map(|p| p.0.as_str()),
            ));
        };
        *slot = Some(val_id);
    }
    for (i, ((name, bounds), ty)) in param_meta.iter().zip(param_tys).enumerate() {
        let write = slots.get(i).copied().flatten().map(|node| ArenaWrite {
            source: layer.name,
            node,
        });
        let path = PathFrame::root(name);
        let target = root_target(explain, name);
        args.push(decoder.resolve_arena(
            ty,
            arena,
            write.as_slice(),
            None,
            (bounds, false),
            &path,
            target,
            0,
        )?);
    }
    Ok(args)
}

fn compose_multi_layers<'b>(
    decoder: &mut ArenaStrict<'_, 'b>,
    arena: &mut JsonArena<'b>,
    layers: &[ConfigLayer<'b>],
    (param_meta, param_tys): ParamSlices<'_>,
    explain: Option<&str>,
    remaining: &mut usize,
) -> Result<Vec<HostValue>, ComposeError> {
    let mut parsed = Vec::with_capacity(layers.len());
    for layer in layers {
        let root = arena
            .parse_limited(layer.json, 64, remaining)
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
        parsed.push((start, len));
    }
    let mut columns = decoder.take_columns(param_meta.len());
    for ((start, len), layer) in parsed.into_iter().zip(layers) {
        for offset in 0..len {
            let Some((key_ref, val_id)) = arena.entry_at(start, offset) else {
                continue;
            };
            let key = arena.str_ref(key_ref);
            let pos = usize::try_from(offset)
                .ok()
                .filter(|&i| param_meta.get(i).is_some_and(|(n, _)| n == key))
                .or_else(|| param_meta.iter().position(|(n, _)| n == key));
            let Some(slot) = pos.and_then(|i| columns.get_mut(i)) else {
                decoder.return_columns(columns);
                return Err(unknown(
                    layer.name,
                    "",
                    key,
                    param_meta.iter().map(|p| p.0.as_str()),
                ));
            };
            slot.push(
                ArenaWrite {
                    source: layer.name,
                    node: val_id,
                },
                &mut decoder.write_pool,
            );
        }
    }
    let mut args = Vec::with_capacity(param_meta.len());
    for (((name, bounds), ty), writes) in param_meta.iter().zip(param_tys).zip(columns.iter()) {
        let path = PathFrame::root(name);
        let target = root_target(explain, name);
        match decoder.resolve_arena(
            ty,
            arena,
            writes.writes(),
            None,
            (bounds, false),
            &path,
            target,
            0,
        ) {
            Ok(v) => args.push(v),
            Err(e) => {
                decoder.return_columns(columns);
                return Err(e);
            }
        }
    }
    decoder.return_columns(columns);
    Ok(args)
}

const fn explicit_nominal_checks(ty: &TypeRef, has_enum_payloads: bool) -> bool {
    match ty {
        TypeRef::Enum(_) => has_enum_payloads,
        TypeRef::List(t) | TypeRef::Map(_, t) | TypeRef::Option(t) => {
            explicit_nominal_checks(t, has_enum_payloads)
        }
        TypeRef::Result(a, b) => {
            explicit_nominal_checks(a, has_enum_payloads)
                || explicit_nominal_checks(b, has_enum_payloads)
        }
        _ => false,
    }
}

#[inline]
fn root_target<'a>(explain: Option<&'a str>, param: &str) -> Option<&'a str> {
    explain
        .and_then(|path| path.strip_prefix(param))
        .filter(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

#[inline]
fn field_target<'a>(parent: Option<&'a str>, field: &str) -> Option<&'a str> {
    parent
        .and_then(|rest| rest.strip_prefix('.'))
        .and_then(|rest| rest.strip_prefix(field))
        .filter(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
}

#[cold]
#[inline(never)]
fn unknown<'a>(
    label: &str,
    path: &str,
    key: &str,
    names: impl Iterator<Item = &'a str>,
) -> ComposeError {
    let full = if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    };
    let mut message = format!("{full}: unknown field");
    if key.len() <= 256
        && let Some(name) = morrow_core::closest(key, names)
    {
        let _ = write!(message, "; did you mean `{name}`?");
    }
    ComposeError::new(ComposeErrorKind::UnknownField, message).at(&full, label)
}

#[derive(Clone, Copy)]
struct ArenaWrite<'a> {
    source: &'a str,
    node: NodeId,
}

#[derive(Clone, Copy)]
struct DefaultValue<'a> {
    value: &'a HostValue,
    span: Span,
    origin: Option<&'a Origin>,
}

// Most fields have at most one explicit value. Allocate a vector only
// when a second layer also writes that field.
#[derive(Clone, Default)]
enum ArenaColumn<'a> {
    #[default]
    Empty,
    One(ArenaWrite<'a>),
    Many(Vec<ArenaWrite<'a>>),
}

impl<'a> ArenaColumn<'a> {
    #[inline]
    fn push(&mut self, w: ArenaWrite<'a>, pool: &mut Vec<Vec<ArenaWrite<'a>>>) {
        match self {
            Self::Empty => *self = Self::One(w),
            Self::One(first) => {
                let mut all = pool.pop().unwrap_or_default();
                all.clear();
                all.push(*first);
                all.push(w);
                *self = Self::Many(all);
            }
            Self::Many(all) => all.push(w),
        }
    }

    #[inline]
    fn writes(&self) -> &[ArenaWrite<'a>] {
        match self {
            Self::Empty => &[],
            Self::One(w) => std::slice::from_ref(w),
            Self::Many(all) => all,
        }
    }
}

struct ArenaStrict<'a, 'b> {
    cfg: &'a ConfigProgram,
    deny: bool,
    remaining: usize,
    history: Option<ConfigExplanation>,
    col_pool: Vec<Vec<ArenaColumn<'b>>>,
    write_pool: Vec<Vec<ArenaWrite<'b>>>,
    single_slots: Vec<Option<NodeId>>,
}

impl DecodeArenaRecords for ArenaStrict<'_, '_> {
    const LOSSLESS: bool = true;
    type Error = ComposeError;

    #[inline]
    fn map_config_error(err: ConfigError, path: &PathFrame<'_>) -> ComposeError {
        ComposeError::from(err).at(&path.render(), "")
    }

    fn record(
        &mut self,
        _: &Program,
        id: TypeId,
        arena: &JsonArena<'_>,
        start: u32,
        len: u32,
        path: &PathFrame<'_>,
        next: u32,
    ) -> Result<HostValue, ComposeError> {
        self.record_single_layer(id, "", arena, start, len, None, path, None, next)
    }
}

impl<'b> ArenaStrict<'_, 'b> {
    #[inline]
    fn take_columns(&mut self, len: usize) -> Vec<ArenaColumn<'b>> {
        let mut cols = self.col_pool.pop().unwrap_or_default();
        cols.clear();
        cols.resize_with(len, ArenaColumn::default);
        cols
    }

    #[inline]
    fn return_columns(&mut self, mut cols: Vec<ArenaColumn<'b>>) {
        for col in &mut cols {
            if let ArenaColumn::Many(mut v) = std::mem::take(col) {
                v.clear();
                self.write_pool.push(v);
            }
        }
        cols.clear();
        self.col_pool.push(cols);
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn resolve_arena<'a>(
        &mut self,
        ty: &TypeRef,
        arena: &JsonArena<'a>,
        writes: &[ArenaWrite<'b>],
        default: Option<DefaultValue<'_>>,
        (bounds, clearable): (&Ranges, bool),
        path: &PathFrame<'_>,
        target: Option<&str>,
        depth: u32,
    ) -> Result<HostValue, ComposeError> {
        if depth > MAX_DEPTH {
            return Err(ComposeError::limit(
                "configuration exceeds typed depth limit",
            ));
        }
        if let TypeRef::Record(id) = ty
            && (!writes.is_empty() || default.is_some())
        {
            if let [w] = writes {
                let ArenaNode::Object { start, len } = arena.node(w.node) else {
                    let rendered = path.render();
                    return Err(ComposeError::new(
                        ComposeErrorKind::InvalidValue,
                        format!(
                            "{rendered}: expected a record, found {}",
                            arena.kind(w.node)
                        ),
                    )
                    .at(&rendered, w.source));
                };
                return self.record_single_layer(
                    *id,
                    w.source,
                    arena,
                    start,
                    len,
                    default,
                    path,
                    target,
                    depth.saturating_add(1),
                );
            }
            for w in writes {
                if !matches!(arena.node(w.node), ArenaNode::Object { .. }) {
                    let rendered = path.render();
                    return Err(ComposeError::new(
                        ComposeErrorKind::InvalidValue,
                        format!(
                            "{rendered}: expected a record, found {}",
                            arena.kind(w.node)
                        ),
                    )
                    .at(&rendered, w.source));
                }
            }
            return self.record_multi_layers(
                *id,
                arena,
                writes,
                default,
                path,
                target,
                depth.saturating_add(1),
            );
        }
        let cfg = self.cfg;
        let program = &cfg.program;
        let observing = matches!(target, Some(""));
        let route = if let Some(rest) = target
            && !rest.is_empty()
            && let Some(h) = &mut self.history
        {
            let r = provenance::route(cfg, ty, rest, &h.path, clearable)?;
            h.element = true;
            Some(r)
        } else {
            None
        };
        let mut result = None;
        if writes.is_empty() || observing || route.is_some() {
            if let Some(d) = default {
                if observing && let Some(h) = &mut self.history {
                    h.push(cfg, ty, d.value, "default", cfg.location(d.span))?;
                }
                let at = Some((d.value, Source::Default(d)));
                self.entry(route.as_ref(), at, None, || cfg.location(d.span))?;
                if writes.is_empty() {
                    super::session::charge(d.value, depth, &mut self.remaining).ok_or_else(
                        || {
                            let rendered = path.render();
                            ComposeError::limit(
                                "expanded configuration exceeds record and default budget",
                            )
                            .at(&rendered, "")
                        },
                    )?;
                    result = Some(d.value.clone());
                }
            } else if matches!(ty, TypeRef::Option(_)) {
                let none = none_value();
                if observing && let Some(h) = &mut self.history {
                    h.push(cfg, ty, &none, "absent", "implicit None".to_owned())?;
                }
                self.entry(route.as_ref(), None, None, || "implicit None".to_owned())?;
                result = Some(none);
            }
        }
        let mut previous: Option<&str> = None;
        for w in writes {
            // An atomic replacement has no independently surviving child writes.
            let history = self.history.take();
            // The outer option in a generated edit represents field presence.
            let decoded = if let TypeRef::Option(inner) = ty
                && clearable
            {
                from_arena_node(
                    self,
                    program,
                    inner,
                    arena,
                    w.node,
                    path,
                    depth.saturating_add(1),
                )
                .map(super::some_value)
            } else {
                from_arena_node(self, program, ty, arena, w.node, path, depth)
            };
            self.history = history;
            let value = decoded.map_err(|e| {
                if e.path.is_none() {
                    e.at(&path.render(), w.source)
                } else {
                    e.at("", w.source)
                }
            })?;
            cfg.check_ranges_lazy(ty, bounds, &value, path, Some(w.source))?;
            if self.deny
                && let Some(source) = previous
                && result.as_ref() != Some(&value)
            {
                let rendered = path.render();
                let mut error = ComposeError::new(
                    ComposeErrorKind::Conflict,
                    format!(
                        "{rendered}: conflicting values from `{source}` and `{}`",
                        w.source
                    ),
                )
                .at(&rendered, w.source);
                error.previous_layer = Some(source.to_owned());
                return Err(error);
            }
            if observing && let Some(h) = &mut self.history {
                h.push(cfg, ty, &value, "set", w.source.to_owned())?;
            }
            if let Some(ref r) = route {
                let json_node = arena.to_json(w.node);
                let at = Some((&value, Source::written(&json_node)));
                self.entry(Some(r), at, Some(w.source), || w.source.to_owned())?;
            }
            previous = Some(w.source);
            result = Some(value);
        }
        let value = result.ok_or_else(|| missing_value(ty, &path.render(), depth))?;
        if writes.is_empty() {
            cfg.check_ranges_lazy(ty, bounds, &value, path, None)?;
        }
        Ok(value)
    }

    /// Record what one write of an enclosing value did to the entry on `route`: the
    /// decoded value and its origin, or `None` for an implicit `None`.
    fn entry<'v>(
        &mut self,
        route: Option<&Route>,
        at: Option<(&'v HostValue, Source<'v>)>,
        layer: Option<&str>,
        label: impl FnOnce() -> String,
    ) -> Result<(), ComposeError> {
        let Some(r) = route else {
            return Ok(());
        };
        let found = match at {
            Some((value, origin)) => provenance::find(self.cfg, value, origin, &r.steps)?,
            None => Found::Missing { empty: true },
        };
        self.entry_event(&r.ty, found, layer, label())
    }

    fn entry_event(
        &mut self,
        ty: &TypeRef,
        found: Found<'_>,
        layer: Option<&str>,
        missing_source: String,
    ) -> Result<(), ComposeError> {
        let cfg = self.cfg;
        let Some(h) = &mut self.history else {
            return Ok(());
        };
        match found {
            Found::Present(value, origin) => {
                let (kind, source, via) = match (origin, layer) {
                    (Source::Json { .. }, Some(layer)) => ("set", layer.to_owned(), None),
                    (Source::Default(d), via) => ("default", cfg.location(d.span), via),
                    (_, via) => ("default", "implicit None".to_owned(), via),
                };
                h.record(cfg, Some((ty, value)), kind, source, via)
            }
            Found::Missing { empty } => {
                let kind = match (h.present, empty) {
                    (false, _) => "absent",
                    (true, true) => "clear",
                    (true, false) => "remove",
                };
                h.record(cfg, None, kind, missing_source, None)
            }
        }
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn record_single_layer<'a>(
        &mut self,
        id: TypeId,
        source: &'b str,
        arena: &JsonArena<'a>,
        start: u32,
        len: u32,
        default: Option<DefaultValue<'_>>,
        path: &PathFrame<'_>,
        target: Option<&str>,
        next: u32,
    ) -> Result<HostValue, ComposeError> {
        let cfg = self.cfg;
        let Some(TypeDef::Record { name, fields }) = cfg.program.types.get(id) else {
            return Err(decode_err("unknown record").into());
        };
        self.spend(fields.len().saturating_mul(64).saturating_add(name.len()))?;
        let Some((slot_meta, plans)) = cfg.record_plan(id) else {
            return Err(decode_err("unknown record").into());
        };
        let field_count = fields.len();
        let mut local = [None; 16];
        let mut wide = Vec::new();
        let slots: &mut [Option<NodeId>] = if field_count <= local.len() {
            &mut local
        } else {
            wide = std::mem::take(&mut self.single_slots);
            wide.clear();
            wide.resize(field_count, None);
            &mut wide
        };
        let index = if slot_meta.indexed {
            cfg.indexes.get(&id)
        } else {
            None
        };
        for offset in 0..len {
            let Some((key_ref, val_id)) = arena.entry_at(start, offset) else {
                continue;
            };
            let key = arena.str_ref(key_ref);
            let field_idx = usize::try_from(offset)
                .ok()
                .filter(|&i| fields.get(i).is_some_and(|f| f.name == key))
                .or_else(|| {
                    index.map_or_else(
                        || fields.iter().position(|f| f.name == key),
                        |idx_map| idx_map.get(key).copied(),
                    )
                });
            let Some(slot) = field_idx.and_then(|i| slots.get_mut(i)) else {
                return Err(unknown(
                    source,
                    &path.render(),
                    key,
                    fields.iter().map(|f| f.name.as_str()),
                ));
            };
            *slot = Some(val_id);
        }
        let mut values = Vec::with_capacity(field_count);
        let no_history = self.history.is_none();
        for (i, (FieldDef { name: fname, ty }, &plan)) in fields.iter().zip(plans).enumerate() {
            let val_opt = slots.get(i).copied().flatten();
            let child_path = path.field(fname);
            if let Some(val_id) = val_opt
                && no_history
                && !matches!(ty, TypeRef::Record(_))
                && !matches!(plan.default, DefaultSlot::Unmaterializable(_))
            {
                if next > MAX_DEPTH {
                    return Err(ComposeError::limit(
                        "configuration exceeds typed depth limit",
                    ));
                }
                let value = self.decode_single_leaf(
                    id,
                    i,
                    ty,
                    plan,
                    source,
                    arena,
                    val_id,
                    &child_path,
                    next,
                )?;
                values.push(value);
                continue;
            }
            let fallback = cfg.field_default_planned(default, id, i, plan)?;
            let write = val_opt.map(|node| ArenaWrite { source, node });
            let bounds = if plan.has_ranges() {
                cfg.meta.fields.get(&(id, i)).unwrap_or(&Ranges::Empty)
            } else {
                &Ranges::Empty
            };
            let child_target = field_target(target, fname);
            values.push(self.resolve_arena(
                ty,
                arena,
                write.as_slice(),
                fallback,
                (bounds, plan.clearable()),
                &child_path,
                child_target,
                next,
            )?);
        }
        if wide.capacity() > self.single_slots.capacity() {
            self.single_slots = wide;
        }
        Ok(HostValue::Record {
            type_name: name.clone(),
            fields: values,
        })
    }

    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn decode_single_leaf(
        &mut self,
        record_id: TypeId,
        field_idx: usize,
        ty: &TypeRef,
        plan: FieldPlan,
        source: &str,
        arena: &JsonArena<'_>,
        val_id: NodeId,
        path: &PathFrame<'_>,
        depth: u32,
    ) -> Result<HostValue, ComposeError> {
        let cfg = self.cfg;
        // Fast inline path for primitive Int / Bool fields (zero BTreeMap lookups).
        match (ty, arena.node(val_id)) {
            (TypeRef::Int, ArenaNode::Number(text)) => {
                let n = super::parse_json_i64(text).map_err(|err| {
                    let rendered = path.render();
                    let msg = match err {
                        super::IntParseErr::NotInteger => {
                            format!("{rendered}: expected Int, found a number with a fraction or exponent")
                        }
                        super::IntParseErr::OutOfRange => {
                            format!("{rendered}: integer out of range for Int")
                        }
                    };
                    ComposeError::new(ComposeErrorKind::InvalidValue, msg).at(&rendered, source)
                })?;
                if let Some(b) = plan.int_bounds
                    && !(b.min..=b.max).contains(&n)
                {
                    let rendered = path.render();
                    return Err(ComposeError::new(
                        ComposeErrorKind::OutOfRange,
                        format!("{rendered}: expected {}..={}, found {n}", b.min, b.max),
                    )
                    .at(&rendered, source));
                }
                return Ok(HostValue::Int(n));
            }
            (TypeRef::Bool, ArenaNode::Bool(b)) => return Ok(HostValue::Bool(b)),
            _ => {}
        }
        let program = &cfg.program;
        let decoded = if let TypeRef::Option(inner) = ty
            && plan.clearable()
        {
            from_arena_node(
                self,
                program,
                inner,
                arena,
                val_id,
                path,
                depth.saturating_add(1),
            )
            .map(super::some_value)
        } else {
            from_arena_node(self, program, ty, arena, val_id, path, depth)
        };
        let value = decoded.map_err(|e| {
            if e.path.is_none() {
                e.at(&path.render(), source)
            } else {
                e.at("", source)
            }
        })?;
        if !plan.skip_explicit_ranges() {
            let bounds = if plan.has_ranges() {
                cfg.meta
                    .fields
                    .get(&(record_id, field_idx))
                    .unwrap_or(&Ranges::Empty)
            } else {
                &Ranges::Empty
            };
            cfg.check_ranges_lazy(ty, bounds, &value, path, Some(source))?;
        }
        Ok(value)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_multi_layers<'a>(
        &mut self,
        id: TypeId,
        arena: &JsonArena<'a>,
        writes: &[ArenaWrite<'b>],
        default: Option<DefaultValue<'_>>,
        path: &PathFrame<'_>,
        target: Option<&str>,
        next: u32,
    ) -> Result<HostValue, ComposeError> {
        let cfg = self.cfg;
        let Some(TypeDef::Record { name, fields }) = cfg.program.types.get(id) else {
            return Err(decode_err("unknown record").into());
        };
        self.spend(fields.len().saturating_mul(64).saturating_add(name.len()))?;
        let Some((slot_meta, plans)) = cfg.record_plan(id) else {
            return Err(decode_err("unknown record").into());
        };
        let index = if slot_meta.indexed {
            cfg.indexes.get(&id)
        } else {
            None
        };
        let mut columns = self.take_columns(fields.len());
        for w in writes {
            let ArenaNode::Object { start, len } = arena.node(w.node) else {
                continue;
            };
            for offset in 0..len {
                let Some((key_ref, val_id)) = arena.entry_at(start, offset) else {
                    continue;
                };
                let key = arena.str_ref(key_ref);
                let field_idx = usize::try_from(offset)
                    .ok()
                    .filter(|&i| fields.get(i).is_some_and(|f| f.name == key))
                    .or_else(|| {
                        index.map_or_else(
                            || fields.iter().position(|f| f.name == key),
                            |idx_map| idx_map.get(key).copied(),
                        )
                    });
                let Some(column) = field_idx.and_then(|i| columns.get_mut(i)) else {
                    self.return_columns(columns);
                    return Err(unknown(
                        w.source,
                        &path.render(),
                        key,
                        fields.iter().map(|f| f.name.as_str()),
                    ));
                };
                column.push(
                    ArenaWrite {
                        source: w.source,
                        node: val_id,
                    },
                    &mut self.write_pool,
                );
            }
        }
        let mut values = Vec::with_capacity(fields.len());
        for (i, ((FieldDef { name: fname, ty }, col), &plan)) in
            fields.iter().zip(columns.iter()).zip(plans).enumerate()
        {
            let fallback = match cfg.field_default_planned(default, id, i, plan) {
                Ok(f) => f,
                Err(e) => {
                    self.return_columns(columns);
                    return Err(e.into());
                }
            };
            let bounds = if plan.has_ranges() {
                cfg.meta.fields.get(&(id, i)).unwrap_or(&Ranges::Empty)
            } else {
                &Ranges::Empty
            };
            let child_path = path.field(fname);
            let child_target = field_target(target, fname);
            match self.resolve_arena(
                ty,
                arena,
                col.writes(),
                fallback,
                (bounds, plan.clearable()),
                &child_path,
                child_target,
                next,
            ) {
                Ok(v) => values.push(v),
                Err(e) => {
                    self.return_columns(columns);
                    return Err(e);
                }
            }
        }
        self.return_columns(columns);
        Ok(HostValue::Record {
            type_name: name.clone(),
            fields: values,
        })
    }

    #[inline]
    fn spend(&mut self, bytes: usize) -> Result<(), ComposeError> {
        self.remaining = self.remaining.checked_sub(bytes).ok_or_else(|| {
            ComposeError::limit("expanded configuration exceeds record and default budget")
        })?;
        Ok(())
    }
}

impl ConfigProgram {
    fn field_default<'a>(
        &'a self,
        parent: Option<DefaultValue<'a>>,
        id: TypeId,
        i: usize,
    ) -> Result<Option<DefaultValue<'a>>, ConfigError> {
        if let Some(d) = parent
            && let HostValue::Record { fields, .. } = d.value
            && let Some(value) = fields.get(i)
        {
            let origin = d.origin.and_then(|o| o.explicit.get(&i));
            if d.origin.is_some()
                && origin.is_none()
                && let Some(declared) = self.default_at(id, i)?
            {
                // Location information must never override the constructor's value.
                return Ok(Some(DefaultValue { value, ..declared }));
            }
            return Ok(Some(DefaultValue {
                value,
                span: origin.map_or(d.span, |o| o.span),
                origin,
            }));
        }
        self.default_at(id, i)
    }
}

#[cold]
#[inline(never)]
fn missing_value(ty: &TypeRef, path: &str, depth: u32) -> ComposeError {
    let mut message = format!("{path}: missing required value");
    if matches!(ty, TypeRef::Record(_)) && depth == 0 {
        let _ = write!(
            message,
            "; supply `{path}` as {{}} to request field defaults"
        );
    }
    ComposeError::new(ComposeErrorKind::MissingValue, message).at(path, "")
}
