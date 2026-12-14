//! History of one entry inside a value that replaces as a unit: a list index, a map
//! entry, an option payload, a variant payload, or a record field nested in any of
//! these. Each write of the enclosing value is examined after it has been decoded, so
//! the composer and the VM need no further instrumentation.

use std::fmt::Write as _;

use morrow_core::{HostValue, MapKey, MapKeyType, TypeDef, TypeId, TypeRef};

use super::{ComposeError, ComposeErrorKind, ConfigProgram, DefaultValue, Json, json_read};

/// One step from an enclosing value towards the observed entry.
#[derive(Debug)]
pub(super) enum Step {
    /// Enter the payload of `Some`. Option layers are transparent in paths.
    Some {
        tagged: bool,
    },
    Field(TypeId, usize),
    Index(usize),
    Key(MapKey),
    /// Enter a variant payload: the tag and the position among several payload values.
    Variant(String, usize),
}

/// The steps to the observed entry and the entry's own type.
#[derive(Debug)]
pub(super) struct Route {
    pub steps: Vec<Step>,
    pub ty: TypeRef,
}

fn unobserved(path: &str, message: impl Into<String>) -> ComposeError {
    ComposeError::new(ComposeErrorKind::Unobserved, message).at(path, "")
}

/// Read the text after an enclosing value's own path, checking each segment against
/// `ty`. Segments use the same spelling as composition errors: `.field`, `[0]`,
/// `.key`, `["key.with.dots"]`, `.Ok`, and `.Variant[1]` for several payload values.
pub(super) fn route(
    cfg: &ConfigProgram,
    ty: &TypeRef,
    rest: &str,
    full: &str,
    clearable: bool,
) -> Result<Route, ComposeError> {
    let mut steps = Vec::new();
    let mut ty = ty.clone();
    let mut rest = rest;
    while !rest.is_empty() {
        while let TypeRef::Option(inner) = ty {
            let sparse = match steps.last() {
                Some(Step::Field(id, _)) => cfg.meta.patches.contains(id),
                None => clearable,
                _ => false,
            };
            steps.push(Step::Some {
                tagged: !sparse && super::super::nullable_payload(&inner),
            });
            ty = *inner;
        }
        let at = full.len().saturating_sub(rest.len());
        let shown = full.get(..at).unwrap_or(full);
        let (step, next_ty, next) = segment(cfg, &ty, rest, full, shown)?;
        steps.push(step);
        ty = next_ty;
        rest = next;
    }
    Ok(Route { steps, ty })
}

/// One segment of `rest` against `ty`: the step, the type it reaches, and what follows.
fn segment<'r>(
    cfg: &ConfigProgram,
    ty: &TypeRef,
    rest: &'r str,
    full: &str,
    shown: &str,
) -> Result<(Step, TypeRef, &'r str), ComposeError> {
    let expected = |what: &str| unobserved(full, format!("{shown}: expected {what}"));
    match ty {
        TypeRef::Record(id) => {
            let (name, next) = dotted(rest).ok_or_else(|| expected("`.field` after a record"))?;
            let fields = cfg.record_fields(ty).unwrap_or_default();
            let Some((i, field)) = fields.iter().enumerate().find(|(_, f)| f.name == name) else {
                let near = morrow_core::closest(name, fields.iter().map(|f| f.name.as_str()));
                return Err(missing(full, shown, "field", name, near));
            };
            Ok((Step::Field(*id, i), field.ty.clone(), next))
        }
        TypeRef::List(inner) => {
            let (index, next) =
                bracket_index(rest).ok_or_else(|| expected("`[index]` after a list"))?;
            Ok((Step::Index(index), inner.as_ref().clone(), next))
        }
        TypeRef::Map(key_ty, value_ty) => {
            let (key, next) =
                map_key(rest).ok_or_else(|| expected("`.key` or `[\"key\"]` after a map"))?;
            let key = match key_ty {
                MapKeyType::String => MapKey::String(key),
                MapKeyType::Int => key
                    .parse::<i64>()
                    .ok()
                    .filter(|n| n.to_string() == key)
                    .map(MapKey::Int)
                    .ok_or_else(|| {
                        unobserved(
                            full,
                            format!("{shown}: map key `{key}` is not a canonical Int"),
                        )
                    })?,
            };
            Ok((Step::Key(key), value_ty.as_ref().clone(), next))
        }
        TypeRef::Result(ok, err) => {
            let (tag, next) = dotted(rest).ok_or_else(|| expected("`.Ok` or `.Err`"))?;
            let payload = match tag {
                "Ok" => ok,
                "Err" => err,
                _ => return Err(missing(full, shown, "variant", tag, None)),
            };
            Ok((
                Step::Variant(tag.to_owned(), 0),
                payload.as_ref().clone(),
                next,
            ))
        }
        TypeRef::Enum(id) => variant_segment(cfg, *id, rest, full, shown),
        other => Err(unobserved(
            full,
            format!(
                "{shown}: `{}` has no fields or entries",
                other.display_with(&cfg.program.types)
            ),
        )),
    }
}

fn variant_segment<'r>(
    cfg: &ConfigProgram,
    id: TypeId,
    rest: &'r str,
    full: &str,
    shown: &str,
) -> Result<(Step, TypeRef, &'r str), ComposeError> {
    let Some(TypeDef::Enum { variants, .. }) = cfg.program.types.get(id) else {
        return Err(unobserved(full, "unknown enum"));
    };
    let (tag, next) = dotted(rest)
        .ok_or_else(|| unobserved(full, format!("{shown}: expected `.Variant` after an enum")))?;
    let Some(def) = variants.iter().find(|v| v.name == tag) else {
        let near = morrow_core::closest(tag, variants.iter().map(|v| v.name.as_str()));
        return Err(missing(full, shown, "variant", tag, near));
    };
    let (position, next) = match def.payload.len() {
        0 => {
            return Err(unobserved(
                full,
                format!("{shown}.{tag}: variant has no payload"),
            ));
        }
        1 => (0, next),
        _ => bracket_index(next).ok_or_else(|| {
            unobserved(
                full,
                format!("{shown}.{tag}: expected `[index]` of a payload value"),
            )
        })?,
    };
    let ty = def.payload.get(position).cloned().ok_or_else(|| {
        unobserved(
            full,
            format!("{shown}.{tag}: no payload value at index {position}"),
        )
    })?;
    Ok((Step::Variant(tag.to_owned(), position), ty, next))
}

/// An unknown field or variant name, with the closest known one.
fn missing(full: &str, shown: &str, what: &str, name: &str, near: Option<&str>) -> ComposeError {
    let mut message = format!("{shown}: no {what} `{name}`");
    if name.len() <= 256
        && let Some(near) = near
    {
        let _ = write!(message, "; did you mean `{shown}.{near}`?");
    }
    unobserved(full, message)
}

/// `.name` up to the next separator.
fn dotted(rest: &str) -> Option<(&str, &str)> {
    let body = rest.strip_prefix('.')?;
    let end = body.find(['.', '[']).unwrap_or(body.len());
    let (name, next) = body.split_at(end);
    (!name.is_empty()).then_some((name, next))
}

/// `[digits]` without sign or leading zeros.
fn bracket_index(rest: &str) -> Option<(usize, &str)> {
    let body = rest.strip_prefix('[')?;
    let end = body.find(']')?;
    let (digits, next) = body.split_at(end);
    if digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || (digits.len() > 1 && digits.starts_with('0'))
    {
        return None;
    }
    Some((digits.parse().ok()?, next.get(1..)?))
}

/// `.key`, `[digits]`, or a JSON string in brackets such as `["a.b"]`.
fn map_key(rest: &str) -> Option<(String, &str)> {
    if let Some((name, next)) = dotted(rest) {
        return Some((name.to_owned(), next));
    }
    let body = rest.strip_prefix('[')?;
    if !body.starts_with('"') {
        // Map keys use the full signed Int range on every host, including
        // 32-bit hosts whose list indices are narrower.
        let (text, next) = body.split_once(']')?;
        let n = text.parse::<i64>().ok()?;
        return (n.to_string() == text).then(|| (text.to_owned(), next));
    }
    let mut escaped = false;
    let mut close = None;
    for (i, c) in body.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => {
                close = Some(i);
                break;
            }
            _ => {}
        }
    }
    let close = close?;
    let quoted = body.get(..=close)?;
    let next = body.get(close.saturating_add(1)..)?.strip_prefix(']')?;
    match json_read::parse(quoted).ok()? {
        Json::String(key) => Some((key, next)),
        _ => None,
    }
}

/// Where the observed entry's value came from within one write of its enclosing value.
#[derive(Clone, Copy)]
pub(super) enum Origin<'v> {
    /// Written in the layer JSON. `fallback` is the declared default a partial record
    /// at this position would draw missing fields from.
    Json {
        node: &'v Json,
        fallback: Option<DefaultValue<'v>>,
    },
    /// Filled from a declared default.
    Default(DefaultValue<'v>),
    /// An omitted option without a declared default.
    Implicit,
}

impl<'v> Origin<'v> {
    /// The origin of a whole layer write.
    pub(super) const fn written(node: &'v Json) -> Self {
        Self::Json {
            node,
            fallback: None,
        }
    }
}

/// The observed entry within one decoded write.
#[derive(Clone, Copy)]
pub(super) enum Found<'v> {
    Present(&'v HostValue, Origin<'v>),
    /// The write left no entry. `empty` is true when the enclosing collection was empty
    /// or an enclosing option was `None`.
    Missing {
        empty: bool,
    },
}

/// Follow `steps` through a decoded value and, in parallel, through what produced it.
pub(super) fn find<'v>(
    cfg: &'v ConfigProgram,
    value: &'v HostValue,
    origin: Origin<'v>,
    steps: &[Step],
) -> Result<Found<'v>, ComposeError> {
    let mut value = value;
    let mut origin = origin;
    for step in steps {
        match advance(cfg, step, value, origin)? {
            Ok((child, next)) => {
                value = child;
                origin = next;
            }
            Err(empty) => return Ok(Found::Missing { empty }),
        }
    }
    Ok(Found::Present(value, origin))
}

type Advance<'v> = Result<(&'v HostValue, Origin<'v>), bool>;

/// Take one step, or report the entry missing (`Err(empty)`).
fn advance<'v>(
    cfg: &'v ConfigProgram,
    step: &Step,
    value: &'v HostValue,
    origin: Origin<'v>,
) -> Result<Advance<'v>, ComposeError> {
    let written = |node: Option<&'v Json>| node.map_or(Origin::Implicit, Origin::written);
    Ok(match (step, value) {
        (
            Step::Some { tagged },
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) => match fields.first() {
            Some(child) if variant_name == "Some" => {
                let next = if *tagged
                    && let Origin::Json {
                        node: Json::Object(entries),
                        ..
                    } = origin
                {
                    written(entries.first().map(|(_, node)| node))
                } else {
                    enter(origin, child)
                };
                Ok((child, next))
            }
            _ => Err(true),
        },
        (Step::Field(id, i), HostValue::Record { fields, .. }) => match fields.get(*i) {
            Some(child) => Ok((child, field(cfg, origin, value, *id, *i)?)),
            None => Err(false),
        },
        (Step::Index(i), HostValue::List(items)) => {
            items.get(*i).map_or(Err(items.is_empty()), |child| {
                let next = match origin {
                    Origin::Json {
                        node: Json::Array(nodes),
                        ..
                    } => written(nodes.get(*i)),
                    other => enter(other, child),
                };
                Ok((child, next))
            })
        }
        (Step::Key(key), HostValue::Map(entries)) => match entries.iter().find(|(k, _)| k == key) {
            Some((_, child)) => Ok((
                child,
                match origin {
                    Origin::Json {
                        node: Json::Object(nodes),
                        ..
                    } => {
                        let text = match key {
                            MapKey::String(s) => s.clone(),
                            MapKey::Int(n) => n.to_string(),
                        };
                        written(nodes.iter().find(|(k, _)| *k == text).map(|e| &e.1))
                    }
                    other => enter(other, child),
                },
            )),
            None => Err(entries.is_empty()),
        },
        (
            Step::Variant(tag, position),
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) => match fields.get(*position) {
            Some(child) if variant_name == tag => Ok((
                child,
                match origin {
                    Origin::Json {
                        node: Json::Object(entries),
                        ..
                    } => {
                        let payload = entries.first().map(|(_, node)| node);
                        written(match (payload, fields.len()) {
                            (Some(node), 1) => Some(node),
                            (Some(Json::Array(items)), _) => items.get(*position),
                            _ => None,
                        })
                    }
                    other => enter(other, child),
                },
            )),
            _ => Err(false),
        },
        _ => Err(false),
    })
}

/// Origin of an element, entry, or payload. Declared defaults keep their location.
const fn enter<'v>(origin: Origin<'v>, child: &'v HostValue) -> Origin<'v> {
    match origin {
        Origin::Json { node, .. } => match node {
            // An option payload shares its node with the option.
            Json::Null => Origin::Implicit,
            _ => Origin::Json {
                node,
                fallback: None,
            },
        },
        Origin::Default(d) => Origin::Default(DefaultValue {
            value: child,
            span: d.span,
            origin: None,
        }),
        Origin::Implicit => Origin::Implicit,
    }
}

/// Origin of record field `i`. A field missing from the layer JSON was filled from the
/// same default the composer used.
fn field<'v>(
    cfg: &'v ConfigProgram,
    origin: Origin<'v>,
    record: &'v HostValue,
    id: TypeId,
    i: usize,
) -> Result<Origin<'v>, ComposeError> {
    Ok(match origin {
        Origin::Json { node, fallback } => {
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
            child.map_or_else(
                || declared.map_or(Origin::Implicit, Origin::Default),
                |node| Origin::Json {
                    node,
                    fallback: declared,
                },
            )
        }
        Origin::Default(d) => {
            let parent = DefaultValue { value: record, ..d };
            cfg.field_default(Some(parent), id, i)?
                .map_or(Origin::Implicit, Origin::Default)
        }
        Origin::Implicit => Origin::Implicit,
    })
}
