//! Field-level structural diffs of [`HostValue`] trees.
//!
//! [`diff_values`] compares an old and a new value, each described by its own [`TypeTable`],
//! and reports every changed leaf with a readable path such as `items[0].price` or
//! `meta["k"]`. Records match fields by name when both tables describe them, so reordered,
//! added, and removed fields show up as clean `Added` / `Removed` entries instead of a cascade
//! of positional mismatches. Maps merge-walk their sorted keys in linear time.
//!
//! [`upgrade_record_with_defaults`] lifts a value recorded against an older program into the
//! shape of a newer one, filling fields the record gained since with their declared constant
//! defaults, so old transcripts stay comparable.
//!
//! Everything here is pure: no I/O, bounded by [`DiffLimits`].

use std::fmt::Write as _;

use morrow_bytecode::FieldDefaultInfo;
use morrow_core::json::JsonWriter;
use morrow_core::{FieldDef, HostValue, MapKey, TypeDef, TypeId, TypeRef, TypeTable};

use crate::testgen::display_value;
use crate::transcript::write_host_value;

/// Longest display string kept for one side of a change; longer ones end in `…`.
const MAX_DISPLAY_CHARS: usize = 200;

/// One step of the path from a diffed root to a changed value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathSegment {
    /// Positional argument of a call (see [`diff_args`]).
    Argument(u32),
    /// Record field, named when a type table describes the record.
    Field { index: u32, name: Option<String> },
    /// List element.
    Index(u32),
    /// Map entry.
    MapKey(MapKey),
    /// Positional payload of an enum variant, `Some`, `Ok`, or `Err`.
    Payload(u32),
}

impl PathSegment {
    /// Write the segment as a JSON object tagged by `"kind"`.
    pub fn write_json(&self, w: &mut JsonWriter) {
        match self {
            Self::Argument(i) => {
                w.push_raw("{\"kind\":\"argument\",\"index\":");
                w.push_u32(*i);
                w.push_char('}');
            }
            Self::Field { index, name } => {
                w.push_raw("{\"kind\":\"field\",\"index\":");
                w.push_u32(*index);
                w.push_raw(",\"name\":");
                match name {
                    Some(name) => w.push_str(name),
                    None => w.push_null(),
                }
                w.push_char('}');
            }
            Self::Index(i) => {
                w.push_raw("{\"kind\":\"index\",\"index\":");
                w.push_u32(*i);
                w.push_char('}');
            }
            Self::MapKey(key) => {
                w.push_raw("{\"kind\":\"map_key\",\"key\":");
                match key {
                    MapKey::Int(n) => {
                        w.push_raw("{\"int\":\"");
                        w.push_i64(*n);
                        w.push_raw("\"}");
                    }
                    MapKey::String(s) => {
                        w.push_raw("{\"string\":");
                        w.push_str(s);
                        w.push_char('}');
                    }
                }
                w.push_char('}');
            }
            Self::Payload(i) => {
                w.push_raw("{\"kind\":\"payload\",\"index\":");
                w.push_u32(*i);
                w.push_char('}');
            }
        }
    }
}

/// Render a path the way Morrow code would reach the value.
///
/// Examples: `visibility`, `items[0].price`, `meta["k"]`, `arg0.body`. Unnamed record fields print as `#<index>`,
/// variant payloads as `.<index>`, and the empty path as `(root)`.
pub fn format_path(segments: &[PathSegment]) -> String {
    if segments.is_empty() {
        return String::from("(root)");
    }
    let mut out = String::new();
    for seg in segments {
        match seg {
            PathSegment::Argument(i) => {
                if !out.is_empty() {
                    out.push('.');
                }
                let _ = write!(out, "arg{i}");
            }
            PathSegment::Field { index, name } => {
                if !out.is_empty() {
                    out.push('.');
                }
                match name {
                    Some(name) => out.push_str(name),
                    None => {
                        let _ = write!(out, "#{index}");
                    }
                }
            }
            PathSegment::Index(i) => {
                let _ = write!(out, "[{i}]");
            }
            PathSegment::MapKey(MapKey::Int(n)) => {
                let _ = write!(out, "[{n}]");
            }
            PathSegment::MapKey(MapKey::String(s)) => {
                out.push('[');
                out.push_str(&crate::testgen::string_literal(s));
                out.push(']');
            }
            PathSegment::Payload(i) => {
                if !out.is_empty() {
                    out.push('.');
                }
                let _ = write!(out, "{i}");
            }
        }
    }
    out
}

/// What happened at one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    /// Only the new value has it (record field, list element, map entry, payload).
    Added,
    /// Only the old value has it.
    Removed,
    /// Same type, different scalar value.
    Replaced,
    /// Same enum (or `Option` / `Result`), different variant.
    VariantChanged,
    /// Different kind of value or different nominal type.
    TypeChanged,
}

impl ChangeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Replaced => "replaced",
            Self::VariantChanged => "variant_changed",
            Self::TypeChanged => "type_changed",
        }
    }
}

/// One difference between the old and new value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueChange {
    pub path: Vec<PathSegment>,
    pub kind: ChangeKind,
    /// The old value at `path`; `None` for `Added`.
    pub before: Option<HostValue>,
    /// The new value at `path`; `None` for `Removed`.
    pub after: Option<HostValue>,
    /// Morrow-readable rendering of `before` (empty when absent), at most 200 characters.
    pub before_display: String,
    /// Morrow-readable rendering of `after` (empty when absent), at most 200 characters.
    pub after_display: String,
}

impl ValueChange {
    /// [`format_path`] of this change's path.
    pub fn path_string(&self) -> String {
        format_path(&self.path)
    }

    /// Write the change as a JSON object.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"path\":");
        w.push_str(&self.path_string());
        w.push_raw(",\"segments\":[");
        for (i, seg) in self.path.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            seg.write_json(w);
        }
        w.push_raw("],\"kind\":\"");
        w.push_raw(self.kind.as_str());
        w.push_raw("\",\"before\":");
        match &self.before {
            Some(v) => write_host_value(w, v),
            None => w.push_null(),
        }
        w.push_raw(",\"after\":");
        match &self.after {
            Some(v) => write_host_value(w, v),
            None => w.push_null(),
        }
        w.push_raw(",\"before_display\":");
        w.push_str(&self.before_display);
        w.push_raw(",\"after_display\":");
        w.push_str(&self.after_display);
        w.push_char('}');
    }
}

/// Work bounds for one diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffLimits {
    /// Deepest path compared structurally; deeper differences report as one `Replaced`.
    pub max_depth: usize,
    /// Most value nodes visited before the diff stops.
    pub max_nodes: usize,
    /// Most changes reported before the diff stops.
    pub max_changes: usize,
}

impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            max_depth: 64,
            max_nodes: 16_384,
            max_changes: 256,
        }
    }
}

/// Result of [`diff_values`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValueDiff {
    /// Changes in walk order (record fields in the new declaration order, then removed ones).
    pub changes: Vec<ValueChange>,
    /// A limit cut the walk short or collapsed a deep subtree; more may differ.
    pub truncated: bool,
}

impl ValueDiff {
    /// Nothing differs and nothing was skipped.
    pub const fn is_empty(&self) -> bool {
        self.changes.is_empty() && !self.truncated
    }

    /// Canonical JSON form of the diff.
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }

    /// Write `{"truncated": bool, "changes": [...]}`.
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"truncated\":");
        w.push_bool(self.truncated);
        w.push_raw(",\"changes\":[");
        for (i, change) in self.changes.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            change.write_json(w);
        }
        w.push_raw("]}");
    }
}

/// Structurally diff `old` (described by `old_types`) against `new` (described by
/// `new_types`).
pub fn diff_values(
    old: &HostValue,
    old_types: &TypeTable,
    new: &HostValue,
    new_types: &TypeTable,
    limits: DiffLimits,
) -> ValueDiff {
    let mut differ = Differ::new(old_types, new_types, limits);
    differ.walk(old, new);
    differ.finish()
}

/// Diff two argument lists, rooting each path at [`PathSegment::Argument`]. A different
/// argument count reports the extra arguments as `Added` or `Removed`.
pub fn diff_args(
    old: &[HostValue],
    old_types: &TypeTable,
    new: &[HostValue],
    new_types: &TypeTable,
    limits: DiffLimits,
) -> ValueDiff {
    let mut differ = Differ::new(old_types, new_types, limits);
    let len = old.len().max(new.len());
    for i in 0..len {
        if differ.stopped {
            break;
        }
        differ.path.push(PathSegment::Argument(to_u32(i)));
        match (old.get(i), new.get(i)) {
            (Some(a), Some(b)) => differ.walk(a, b),
            (Some(a), None) => differ.emit(ChangeKind::Removed, Some(a), None),
            (None, Some(b)) => differ.emit(ChangeKind::Added, None, Some(b)),
            (None, None) => {}
        }
        differ.path.pop();
    }
    differ.finish()
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Field definitions of `type_name` in `types`, when they describe exactly `arity` fields.
fn record_fields<'t>(
    types: &'t TypeTable,
    type_name: &str,
    arity: usize,
) -> Option<&'t [FieldDef]> {
    match types.find_by_name(type_name) {
        Some((_, TypeDef::Record { fields, .. })) if fields.len() == arity => Some(fields),
        _ => None,
    }
}

struct Differ<'t> {
    old_types: &'t TypeTable,
    new_types: &'t TypeTable,
    limits: DiffLimits,
    path: Vec<PathSegment>,
    nodes: usize,
    changes: Vec<ValueChange>,
    truncated: bool,
    stopped: bool,
}

impl<'t> Differ<'t> {
    const fn new(old_types: &'t TypeTable, new_types: &'t TypeTable, limits: DiffLimits) -> Self {
        Self {
            old_types,
            new_types,
            limits,
            path: Vec::new(),
            nodes: 0,
            changes: Vec::new(),
            truncated: false,
            stopped: false,
        }
    }

    fn finish(self) -> ValueDiff {
        ValueDiff {
            changes: self.changes,
            truncated: self.truncated,
        }
    }

    const fn stop(&mut self) {
        self.stopped = true;
        self.truncated = true;
    }

    fn emit(&mut self, kind: ChangeKind, before: Option<&HostValue>, after: Option<&HostValue>) {
        if self.stopped {
            return;
        }
        if self.changes.len() >= self.limits.max_changes {
            self.stop();
            return;
        }
        let variant_only = kind == ChangeKind::VariantChanged;
        let before_display = before.map_or_else(String::new, |v| {
            bounded_display(v, self.old_types, variant_only)
        });
        let after_display = after.map_or_else(String::new, |v| {
            bounded_display(v, self.new_types, variant_only)
        });
        self.changes.push(ValueChange {
            path: self.path.clone(),
            kind,
            before: before.cloned(),
            after: after.cloned(),
            before_display,
            after_display,
        });
    }

    fn walk(&mut self, old: &HostValue, new: &HostValue) {
        if self.stopped {
            return;
        }
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes > self.limits.max_nodes {
            self.stop();
            return;
        }
        if self.path.len() >= self.limits.max_depth {
            if old != new {
                self.truncated = true;
                self.emit(ChangeKind::Replaced, Some(old), Some(new));
            }
            return;
        }
        match (old, new) {
            (HostValue::Unit, HostValue::Unit) => {}
            (HostValue::Bool(a), HostValue::Bool(b)) if a == b => {}
            (HostValue::Int(a), HostValue::Int(b)) if a == b => {}
            (HostValue::Float(a), HostValue::Float(b)) if a.to_bits() == b.to_bits() => {}
            (HostValue::String(a), HostValue::String(b)) if a == b => {}
            (HostValue::Bool(_), HostValue::Bool(_))
            | (HostValue::Int(_), HostValue::Int(_))
            | (HostValue::Float(_), HostValue::Float(_))
            | (HostValue::String(_), HostValue::String(_)) => {
                self.emit(ChangeKind::Replaced, Some(old), Some(new));
            }
            (HostValue::List(a), HostValue::List(b)) => self.walk_list(a, b),
            (HostValue::Map(a), HostValue::Map(b)) => self.walk_map(a, b),
            (
                HostValue::Record {
                    type_name: ta,
                    fields: fa,
                },
                HostValue::Record {
                    type_name: tb,
                    fields: fb,
                },
            ) => {
                if ta == tb {
                    self.walk_record(ta, fa, fb);
                } else {
                    self.emit(ChangeKind::TypeChanged, Some(old), Some(new));
                }
            }
            (
                HostValue::Variant {
                    type_name: ta,
                    variant_name: va,
                    fields: fa,
                },
                HostValue::Variant {
                    type_name: tb,
                    variant_name: vb,
                    fields: fb,
                },
            ) => {
                if ta != tb {
                    self.emit(ChangeKind::TypeChanged, Some(old), Some(new));
                } else if va != vb {
                    self.emit(ChangeKind::VariantChanged, Some(old), Some(new));
                } else {
                    self.walk_positional(fa, fb, PathSegment::Payload);
                }
            }
            _ => self.emit(ChangeKind::TypeChanged, Some(old), Some(new)),
        }
    }

    fn walk_list(&mut self, old: &[HostValue], new: &[HostValue]) {
        self.walk_positional(old, new, PathSegment::Index);
    }

    fn walk_positional(
        &mut self,
        old: &[HostValue],
        new: &[HostValue],
        seg: fn(u32) -> PathSegment,
    ) {
        let len = old.len().max(new.len());
        for i in 0..len {
            if self.stopped {
                return;
            }
            self.path.push(seg(to_u32(i)));
            match (old.get(i), new.get(i)) {
                (Some(a), Some(b)) => self.walk(a, b),
                (Some(a), None) => self.emit(ChangeKind::Removed, Some(a), None),
                (None, Some(b)) => self.emit(ChangeKind::Added, None, Some(b)),
                (None, None) => {}
            }
            self.path.pop();
        }
    }

    /// Merge-walk two sorted maps in `O(n + m)`.
    fn walk_map(&mut self, old: &[(MapKey, HostValue)], new: &[(MapKey, HostValue)]) {
        let mut a = old.iter().peekable();
        let mut b = new.iter().peekable();
        loop {
            if self.stopped {
                return;
            }
            match (a.peek(), b.peek()) {
                (Some((ka, va)), Some((kb, vb))) => match ka.cmp(kb) {
                    std::cmp::Ordering::Equal => {
                        self.path.push(PathSegment::MapKey(ka.clone()));
                        self.walk(va, vb);
                        self.path.pop();
                        a.next();
                        b.next();
                    }
                    std::cmp::Ordering::Less => {
                        self.path.push(PathSegment::MapKey(ka.clone()));
                        self.emit(ChangeKind::Removed, Some(va), None);
                        self.path.pop();
                        a.next();
                    }
                    std::cmp::Ordering::Greater => {
                        self.path.push(PathSegment::MapKey(kb.clone()));
                        self.emit(ChangeKind::Added, None, Some(vb));
                        self.path.pop();
                        b.next();
                    }
                },
                (Some((ka, va)), None) => {
                    self.path.push(PathSegment::MapKey(ka.clone()));
                    self.emit(ChangeKind::Removed, Some(va), None);
                    self.path.pop();
                    a.next();
                }
                (None, Some((kb, vb))) => {
                    self.path.push(PathSegment::MapKey(kb.clone()));
                    self.emit(ChangeKind::Added, None, Some(vb));
                    self.path.pop();
                    b.next();
                }
                (None, None) => return,
            }
        }
    }

    fn walk_record(&mut self, type_name: &str, old: &[HostValue], new: &[HostValue]) {
        let old_defs = record_fields(self.old_types, type_name, old.len());
        let new_defs = record_fields(self.new_types, type_name, new.len());
        let (Some(old_defs), Some(new_defs)) = (old_defs, new_defs) else {
            // Positional fallback; name each field from whichever table knows it.
            let names = new_defs.or(old_defs);
            let len = old.len().max(new.len());
            for i in 0..len {
                if self.stopped {
                    return;
                }
                let name = names
                    .and_then(|defs| defs.get(i))
                    .map(|def| def.name.clone());
                self.path.push(PathSegment::Field {
                    index: to_u32(i),
                    name,
                });
                match (old.get(i), new.get(i)) {
                    (Some(a), Some(b)) => self.walk(a, b),
                    (Some(a), None) => self.emit(ChangeKind::Removed, Some(a), None),
                    (None, Some(b)) => self.emit(ChangeKind::Added, None, Some(b)),
                    (None, None) => {}
                }
                self.path.pop();
            }
            return;
        };
        // By name: new declaration order first (matched or added), then removed fields.
        for (new_idx, (new_def, new_val)) in new_defs.iter().zip(new).enumerate() {
            if self.stopped {
                return;
            }
            self.path.push(PathSegment::Field {
                index: to_u32(new_idx),
                name: Some(new_def.name.clone()),
            });
            let matched = old_defs
                .iter()
                .zip(old)
                .find(|(def, _)| def.name == new_def.name);
            match matched {
                Some((_, old_val)) => self.walk(old_val, new_val),
                None => self.emit(ChangeKind::Added, None, Some(new_val)),
            }
            self.path.pop();
        }
        for (old_idx, (old_def, old_val)) in old_defs.iter().zip(old).enumerate() {
            if self.stopped {
                return;
            }
            if new_defs.iter().any(|def| def.name == old_def.name) {
                continue;
            }
            self.path.push(PathSegment::Field {
                index: to_u32(old_idx),
                name: Some(old_def.name.clone()),
            });
            self.emit(ChangeKind::Removed, Some(old_val), None);
            self.path.pop();
        }
    }
}

/// Display `value`, capped at [`MAX_DISPLAY_CHARS`]. For a variant change, enums render
/// as `ShortType::Variant` (the path already names where it lives).
fn bounded_display(value: &HostValue, types: &TypeTable, variant_only: bool) -> String {
    let full = match value {
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } if variant_only && type_name != "Option" && type_name != "Result" => {
            let short = type_name.rsplit('.').next().unwrap_or(type_name);
            let mut out = format!("{short}::{variant_name}");
            if !fields.is_empty() {
                out.push('(');
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&display_value(f, types));
                }
                out.push(')');
            }
            out
        }
        _ => display_value(value, types),
    };
    if full.chars().count() <= MAX_DISPLAY_CHARS {
        return full;
    }
    let mut cut: String = full
        .chars()
        .take(MAX_DISPLAY_CHARS.saturating_sub(1))
        .collect();
    cut.push('…');
    cut
}

// -------------------------------------------------------------------------------------------
// Upgrading old values with new defaults
// -------------------------------------------------------------------------------------------

/// Lift `val`, recorded against an older program (described by `old_types` when known), into
/// the shape of `new_ty` in `new_types`.
///
/// Records match fields by name when `old_types` describes the old record; without it, old
/// fields map positionally onto the new declaration's leading fields. Every new field the old
/// value lacks takes its constant default from `defaults` (the new program's
/// [`FieldDefaultInfo`] list, such as `DebugSidecar::defaults`). The walk recurses through
/// lists, maps, `Option`, `Result`, and enum payloads.
///
/// Returns `None` when the value cannot fit the new type: a kind mismatch, a missing field
/// without a constant default, or an enum variant the new type no longer has.
pub fn upgrade_record_with_defaults(
    val: &HostValue,
    old_types: Option<&TypeTable>,
    new_ty: &TypeRef,
    new_types: &TypeTable,
    defaults: &[FieldDefaultInfo],
) -> Option<HostValue> {
    Upgrader {
        old_types,
        new_types,
        defaults,
    }
    .upgrade(val, new_ty, 0)
}

/// Deepest nesting [`upgrade_record_with_defaults`] follows.
const MAX_UPGRADE_DEPTH: usize = 256;

struct Upgrader<'a> {
    old_types: Option<&'a TypeTable>,
    new_types: &'a TypeTable,
    defaults: &'a [FieldDefaultInfo],
}

impl Upgrader<'_> {
    fn upgrade(&self, val: &HostValue, ty: &TypeRef, depth: usize) -> Option<HostValue> {
        if depth > MAX_UPGRADE_DEPTH {
            return None;
        }
        let next = depth.saturating_add(1);
        match (ty, val) {
            (TypeRef::Unit, HostValue::Unit)
            | (TypeRef::Bool, HostValue::Bool(_))
            | (TypeRef::Int, HostValue::Int(_))
            | (TypeRef::Float, HostValue::Float(_))
            | (TypeRef::String, HostValue::String(_)) => Some(val.clone()),
            (TypeRef::List(inner), HostValue::List(items)) => items
                .iter()
                .map(|item| self.upgrade(item, inner, next))
                .collect::<Option<Vec<_>>>()
                .map(HostValue::List),
            (TypeRef::Map(_, inner), HostValue::Map(entries)) => entries
                .iter()
                .map(|(k, v)| self.upgrade(v, inner, next).map(|v| (k.clone(), v)))
                .collect::<Option<Vec<_>>>()
                .map(HostValue::Map),
            (
                TypeRef::Option(inner),
                HostValue::Variant {
                    type_name,
                    variant_name,
                    fields,
                },
            ) if type_name == "Option" => match (variant_name.as_str(), fields.as_slice()) {
                ("None", []) => Some(val.clone()),
                ("Some", [payload]) => Some(variant(
                    "Option",
                    "Some",
                    vec![self.upgrade(payload, inner, next)?],
                )),
                _ => None,
            },
            (
                TypeRef::Result(ok, err),
                HostValue::Variant {
                    type_name,
                    variant_name,
                    fields,
                },
            ) if type_name == "Result" => match (variant_name.as_str(), fields.as_slice()) {
                ("Ok", [payload]) => Some(variant(
                    "Result",
                    "Ok",
                    vec![self.upgrade(payload, ok, next)?],
                )),
                ("Err", [payload]) => Some(variant(
                    "Result",
                    "Err",
                    vec![self.upgrade(payload, err, next)?],
                )),
                _ => None,
            },
            (TypeRef::Record(id), HostValue::Record { type_name, fields }) => {
                self.upgrade_record(*id, type_name, fields, next)
            }
            (
                TypeRef::Enum(id),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) => self.upgrade_enum(*id, variant_name, fields, next),
            _ => None,
        }
    }

    fn upgrade_record(
        &self,
        id: TypeId,
        type_name: &str,
        fields: &[HostValue],
        next: usize,
    ) -> Option<HostValue> {
        let Some(TypeDef::Record {
            name,
            fields: new_defs,
        }) = self.new_types.get(id)
        else {
            return None;
        };
        let old_defs = self
            .old_types
            .and_then(|t| record_fields(t, type_name, fields.len()));
        if old_defs.is_none() && fields.len() > new_defs.len() {
            return None;
        }
        let mut out = Vec::with_capacity(new_defs.len());
        for (idx, def) in new_defs.iter().enumerate() {
            let old_val = old_defs.map_or_else(
                || fields.get(idx),
                |old_defs| {
                    old_defs
                        .iter()
                        .zip(fields)
                        .find(|(d, _)| d.name == def.name)
                        .map(|(_, v)| v)
                },
            );
            let value = match old_val {
                Some(v) => self.upgrade(v, &def.ty, next)?,
                None => self.default_for(id, idx)?,
            };
            out.push(value);
        }
        Some(HostValue::Record {
            type_name: name.clone(),
            fields: out,
        })
    }

    fn upgrade_enum(
        &self,
        id: TypeId,
        variant_name: &str,
        fields: &[HostValue],
        next: usize,
    ) -> Option<HostValue> {
        let Some(TypeDef::Enum { name, variants }) = self.new_types.get(id) else {
            return None;
        };
        let def = variants.iter().find(|v| v.name == variant_name)?;
        if def.payload.len() != fields.len() {
            return None;
        }
        let payload = fields
            .iter()
            .zip(&def.payload)
            .map(|(v, t)| self.upgrade(v, t, next))
            .collect::<Option<Vec<_>>>()?;
        Some(HostValue::Variant {
            type_name: name.clone(),
            variant_name: String::from(variant_name),
            fields: payload,
        })
    }

    fn default_for(&self, id: TypeId, field_idx: usize) -> Option<HostValue> {
        let field_idx = u32::try_from(field_idx).ok()?;
        self.defaults
            .iter()
            .find(|d| d.type_id == id && d.field_idx == field_idx)
            .and_then(|d| d.default_value.clone())
    }
}

fn variant(type_name: &str, variant_name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: String::from(type_name),
        variant_name: String::from(variant_name),
        fields,
    }
}
