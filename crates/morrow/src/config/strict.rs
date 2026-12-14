//! Typed sparse input layers for pure exports. The compiler pairs the metadata and
//! program at construction time, so callers cannot attach stale defaults to an image.

use std::{collections::BTreeMap, fmt, fmt::Write as _, sync::Arc};

use morrow_compiler::config::{Metadata, Origin, Ranges};
use morrow_core::{FieldDef, Span, TypeId, compute_line_col};

use super::{
    CompileError, CompileOptions, ConfigError, ConfigFormat, DecodeRecords, HostValue, Json,
    MAX_DEPTH, Program, SourceSet, TypeDef, TypeRef, compact, decode_err, from_node, json_read,
    none_value, obj, s,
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
    json_read::parse_limited(text, 63, &mut remaining)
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
        self.input_node(ty, value).map(|node| compact(&node))
    }

    /// Render a strict value. Use JSON for lossless round trips.
    pub fn format_value(
        &self,
        ty: &TypeRef,
        value: &HostValue,
        format: ConfigFormat,
    ) -> Result<String, ConfigError> {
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
        let mut indexes = BTreeMap::new();
        for (i, def) in program.types.defs().iter().enumerate() {
            if let TypeDef::Record { fields, .. } = def
                && fields.len() > 8
                && let Some(id) = u16::try_from(i)
                    .ok()
                    .and_then(|i| morrow_core::USER_TYPE_START.checked_add(i))
            {
                indexes.insert(
                    TypeId(id),
                    fields
                        .iter()
                        .enumerate()
                        .map(|(i, f)| (f.name.clone(), i))
                        .collect(),
                );
            }
        }
        Ok(Self {
            #[cfg(feature = "debug")]
            compile_options: *options,
            program: Arc::new(program),
            sources,
            meta,
            root: root.to_owned(),
            indexes,
        })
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

    fn params(
        &self,
        export: &str,
    ) -> Result<impl Iterator<Item = (&str, &TypeRef, &Ranges)>, ConfigError> {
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
        Ok(params
            .iter()
            .zip(&func.sig.params)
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
        let params: Vec<_> = self
            .params(export)
            .map_err(|e| ComposeError::new(ComposeErrorKind::Export, e.to_string()))?
            .collect();
        let mut decoder = Strict {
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
        };
        let mut remaining = MAX_VALUES;
        let parsed = layers
            .iter()
            .map(|layer| {
                let node =
                    json_read::parse_limited(layer.json, 64, &mut remaining).map_err(|e| {
                        ComposeError::new(ComposeErrorKind::InvalidDocument, e).at("", layer.name)
                    })?;
                let Json::Object(entries) = node else {
                    return Err(ComposeError::new(
                        ComposeErrorKind::InvalidDocument,
                        "expected an object of named arguments",
                    )
                    .at("", layer.name));
                };
                Ok(entries)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut columns = vec![Column::Empty; params.len()];
        for (entries, layer) in parsed.iter().zip(layers) {
            for (key, node) in entries {
                let Some(slot) = params
                    .iter()
                    .position(|(name, _, _)| name == key)
                    .and_then(|i| columns.get_mut(i))
                else {
                    return Err(unknown(layer.name, "", key, params.iter().map(|p| p.0)));
                };
                slot.push(Write {
                    source: layer.name,
                    node,
                });
            }
        }
        let mut args = Vec::with_capacity(params.len());
        for ((name, ty, bounds), writes) in params.into_iter().zip(columns) {
            args.push(decoder.resolve(
                ty,
                writes.writes(),
                None,
                (bounds, false),
                &mut name.to_owned(),
                0,
            )?);
        }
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
struct Write<'a> {
    source: &'a str,
    node: &'a Json,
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
enum Column<'a> {
    #[default]
    Empty,
    One(Write<'a>),
    Many(Vec<Write<'a>>),
}

impl<'a> Column<'a> {
    fn push(&mut self, w: Write<'a>) {
        match self {
            Self::Empty => *self = Self::One(w),
            Self::One(first) => *self = Self::Many(vec![*first, w]),
            Self::Many(all) => all.push(w),
        }
    }

    fn writes(&self) -> &[Write<'a>] {
        match self {
            Self::Empty => &[],
            Self::One(w) => std::slice::from_ref(w),
            Self::Many(all) => all,
        }
    }
}

struct Strict<'a> {
    cfg: &'a ConfigProgram,
    deny: bool,
    remaining: usize,
    history: Option<ConfigExplanation>,
}

impl DecodeRecords for Strict<'_> {
    const LOSSLESS: bool = true;
    type Error = ComposeError;
    fn record(
        &mut self,
        _: &Program,
        id: TypeId,
        entries: &[(String, Json)],
        path: &mut String,
        next: u32,
    ) -> Result<HostValue, ComposeError> {
        self.record_layers(id, core::iter::once(("", entries)), None, path, next)
    }
}

impl Strict<'_> {
    fn resolve(
        &mut self,
        ty: &TypeRef,
        writes: &[Write<'_>],
        default: Option<DefaultValue<'_>>,
        (bounds, clearable): (&Ranges, bool),
        path: &mut String,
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
            for w in writes {
                if !matches!(w.node, Json::Object(_)) {
                    return Err(ComposeError::new(
                        ComposeErrorKind::InvalidValue,
                        format!("{path}: expected a record, found {}", w.node.kind()),
                    )
                    .at(path, w.source));
                }
            }
            let rows = writes.iter().filter_map(|w| match w.node {
                Json::Object(entries) => Some((w.source, entries.as_slice())),
                _ => None,
            });
            return self.record_layers(*id, rows, default, path, depth.saturating_add(1));
        }
        let cfg = self.cfg;
        let program = &cfg.program;
        let observing = self.history.as_ref().is_some_and(|h| h.path == *path);
        let route = self.route(ty, path, clearable)?;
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
                            ComposeError::limit(
                                "expanded configuration exceeds record and default budget",
                            )
                            .at(path, "")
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
                from_node(self, program, inner, w.node, path, depth.saturating_add(1))
                    .map(super::some_value)
            } else {
                from_node(self, program, ty, w.node, path, depth)
            };
            self.history = history;
            let value = decoded.map_err(|e| e.at(path, w.source))?;
            cfg.check_ranges(ty, bounds, &value, path, Some(w.source))?;
            if self.deny
                && let Some(source) = previous
                && result.as_ref() != Some(&value)
            {
                let mut error = ComposeError::new(
                    ComposeErrorKind::Conflict,
                    format!(
                        "{path}: conflicting values from `{source}` and `{}`",
                        w.source
                    ),
                )
                .at(path, w.source);
                error.previous_layer = Some(source.to_owned());
                return Err(error);
            }
            if observing && let Some(h) = &mut self.history {
                h.push(cfg, ty, &value, "set", w.source.to_owned())?;
            }
            let at = Some((&value, Source::written(w.node)));
            self.entry(route.as_ref(), at, Some(w.source), || w.source.to_owned())?;
            previous = Some(w.source);
            result = Some(value);
        }
        let value = result.ok_or_else(|| missing_value(ty, path, depth))?;
        if writes.is_empty() {
            cfg.check_ranges(ty, bounds, &value, path, None)?;
        }
        Ok(value)
    }

    /// The route to an observed entry inside the value at `path`, which replaces as a
    /// unit. `None` when nothing below `path` is observed.
    fn route(
        &mut self,
        ty: &TypeRef,
        path: &str,
        clearable: bool,
    ) -> Result<Option<Route>, ComposeError> {
        let Some(h) = &mut self.history else {
            return Ok(None);
        };
        let Some(rest) = h
            .path
            .strip_prefix(path)
            .filter(|rest| rest.starts_with(['.', '[']))
        else {
            return Ok(None);
        };
        let route = provenance::route(self.cfg, ty, rest, &h.path, clearable)?;
        h.element = true;
        Ok(Some(route))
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

    fn record_layers<'a>(
        &mut self,
        id: TypeId,
        rows: impl Iterator<Item = (&'a str, &'a [(String, Json)])>,
        default: Option<DefaultValue<'_>>,
        path: &mut String,
        next: u32,
    ) -> Result<HostValue, ComposeError> {
        let cfg = self.cfg;
        let Some(TypeDef::Record { name, fields }) = cfg.program.types.get(id) else {
            return Err(decode_err("unknown record").into());
        };
        self.spend(fields.len().saturating_mul(64).saturating_add(name.len()))?;
        let mut columns = vec![Column::Empty; fields.len()];
        for (source, entries) in rows {
            for (key, node) in entries {
                let i = cfg.indexes.get(&id).map_or_else(
                    || fields.iter().position(|f| f.name == *key),
                    |index| index.get(key).copied(),
                );
                let Some(column) = i.and_then(|i| columns.get_mut(i)) else {
                    return Err(unknown(
                        source,
                        path,
                        key,
                        fields.iter().map(|f| f.name.as_str()),
                    ));
                };
                column.push(Write { source, node });
            }
        }
        let mut values = Vec::with_capacity(fields.len());
        for (i, (FieldDef { name, ty }, writes)) in fields.iter().zip(columns).enumerate() {
            let fallback = cfg.field_default(default, id, i)?;
            let len = path.len();
            path.push('.');
            path.push_str(name);
            values.push(self.resolve(
                ty,
                writes.writes(),
                fallback,
                (
                    cfg.meta.fields.get(&(id, i)).unwrap_or(&Ranges::Empty),
                    cfg.clearable(id, ty),
                ),
                path,
                next,
            )?);
            path.truncate(len);
        }
        Ok(HostValue::Record {
            type_name: name.clone(),
            fields: values,
        })
    }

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
