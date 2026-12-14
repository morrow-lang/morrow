//! RFC 6901 JSON Pointer parsing, static validation against Morrow output types,
//! and value lookup on canonical JSON and [`HostValue`] trees.

use std::fmt::Write as _;

#[cfg(feature = "debug")]
use morrow_core::HostValue;
use morrow_core::{MapKey, MapKeyType, TypeDef, TypeId, TypeRef};

use crate::config::strict::{ComposeError, ComposeErrorKind, ConfigProgram, Json};

/// Maximum length of a requested output JSON Pointer in bytes.
pub(super) const MAX_POINTER_BYTES: usize = 4096;

/// One decoded segment of an RFC 6901 JSON Pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PointerSegment {
    /// Unescaped reference token.
    pub(super) token: String,
    /// Escaped pointer prefix ending at this segment, e.g. `/firewall/1`.
    pub(super) prefix: String,
}

/// One typed navigation step through an output value, matching `project_node`.
#[cfg_attr(not(feature = "debug"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum OutputStep {
    /// Transparent `Option::Some` wrapper.
    Some,
    /// Record field index on record `TypeId`, with its declared name and enclosing pointer.
    Field {
        type_id: TypeId,
        index: usize,
        name: String,
        record_pointer: String,
    },
    /// List element index.
    Index(usize),
    /// Map entry by typed key.
    MapKey(MapKey),
    /// `Result` or `Enum` variant tag and payload position.
    Variant { tag: String, position: usize },
}

/// A parsed and statically validated RFC 6901 pointer against an export's output type.
#[derive(Clone, Debug)]
pub(super) struct OutputPointer {
    pub(super) raw: String,
    pub(super) segments: Vec<PointerSegment>,
    #[cfg_attr(not(feature = "debug"), allow(dead_code))]
    pub(super) steps: Vec<OutputStep>,
    #[cfg(feature = "debug")]
    target: TypeRef,
}

fn bad_pointer(pointer: &str, message: impl Into<String>) -> ComposeError {
    ComposeError::new(ComposeErrorKind::Unobserved, message).at(pointer, "")
}

/// Append `/token` to `pointer` using RFC 6901 escaping (`~` -> `~0`, `/` -> `~1`).
pub(super) fn push_pointer(pointer: &mut String, token: &str) {
    pointer.push('/');
    for ch in token.chars() {
        match ch {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            _ => pointer.push(ch),
        }
    }
}

/// Parse an RFC 6901 JSON Pointer into unescaped reference tokens.
pub(super) fn parse_pointer(pointer: &str) -> Result<Vec<PointerSegment>, ComposeError> {
    if pointer.len() > MAX_POINTER_BYTES {
        return Err(ComposeError::new(
            ComposeErrorKind::Limit,
            "output JSON Pointer exceeds 4096 bytes",
        )
        .at(pointer, ""));
    }
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    let Some(rest) = pointer.strip_prefix('/') else {
        let mut msg = format!("output JSON Pointer `{pointer}` must be empty or start with `/`");
        if !pointer.is_empty() && pointer.len() <= 256 {
            let mut suggested = String::new();
            push_pointer(&mut suggested, pointer);
            let _ = write!(msg, "; did you mean `{suggested}`?");
        }
        return Err(bad_pointer(pointer, msg));
    };
    // A multi-payload enum consumes two segments per typed level. Reject
    // impossible paths before allocating an escaped prefix for each segment.
    if rest.split('/').count() > 64 {
        return Err(ComposeError::limit(
            "output JSON Pointer exceeds 64 segments",
        ));
    }
    let mut segments = Vec::new();
    let mut prefix = String::new();
    for raw_token in rest.split('/') {
        let token = unescape_token(pointer, raw_token)?;
        push_pointer(&mut prefix, &token);
        segments.push(PointerSegment {
            token,
            prefix: prefix.clone(),
        });
    }
    Ok(segments)
}

fn unescape_token(pointer: &str, raw: &str) -> Result<String, ComposeError> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '~' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('0') => out.push('~'),
            Some('1') => out.push('/'),
            _ => {
                return Err(bad_pointer(
                    pointer,
                    format!(
                        "invalid escape in output JSON Pointer `{pointer}`; use `~0` for `~` and `~1` for `/`"
                    ),
                ));
            }
        }
    }
    Ok(out)
}

/// Parse canonical RFC 6901 array index (`0` or non-zero-leading ASCII digits).
fn parse_array_index(token: &str) -> Option<usize> {
    if token.is_empty()
        || !token.bytes().all(|b| b.is_ascii_digit())
        || (token.len() > 1 && token.starts_with('0'))
    {
        return None;
    }
    token.parse::<usize>().ok()
}

/// Validate `pointer` statically against `output_ty` and produce typed navigation steps.
#[allow(clippy::too_many_lines)]
pub(super) fn validate_output_pointer(
    cfg: &ConfigProgram,
    output_ty: &TypeRef,
    pointer: &str,
) -> Result<OutputPointer, ComposeError> {
    let segments = parse_pointer(pointer)?;
    let mut steps = Vec::new();
    let mut ty = output_ty.clone();
    let mut idx = 0usize;
    let mut current_prefix = String::new();

    let mut sparse_outer = false;
    while idx < segments.len() {
        while let TypeRef::Option(ref inner) = ty {
            if !sparse_outer && crate::config::nullable_payload(inner) {
                let Some(cur_seg) = segments.get(idx) else {
                    break;
                };
                if cur_seg.token != "Some" {
                    let shown = if current_prefix.is_empty() {
                        "(root)"
                    } else {
                        current_prefix.as_str()
                    };
                    return Err(bad_pointer(
                        pointer,
                        format!(
                            "{shown}: expected `Some` for nested Option, found `{}`",
                            cur_seg.token
                        ),
                    ));
                }
                steps.push(OutputStep::Some);
                idx = idx.saturating_add(1);
                current_prefix.clone_from(&cur_seg.prefix);
                ty = inner.as_ref().clone();
                continue;
            }
            sparse_outer = false;
            steps.push(OutputStep::Some);
            ty = inner.as_ref().clone();
        }
        let Some(seg) = segments.get(idx) else {
            break;
        };
        let shown = if current_prefix.is_empty() {
            "(root)"
        } else {
            current_prefix.as_str()
        };
        let (next_ty, consumed, next_sparse) = match &ty {
            TypeRef::Record(id) => {
                let fields = cfg.record_fields(&ty).unwrap_or_default();
                let Some((field_idx, field)) =
                    fields.iter().enumerate().find(|(_, f)| f.name == seg.token)
                else {
                    let near =
                        morrow_core::closest(&seg.token, fields.iter().map(|f| f.name.as_str()));
                    return Err(missing_output_member(
                        pointer,
                        &current_prefix,
                        "field",
                        &seg.token,
                        near,
                    ));
                };
                steps.push(OutputStep::Field {
                    type_id: *id,
                    index: field_idx,
                    name: field.name.clone(),
                    record_pointer: current_prefix.clone(),
                });
                (field.ty.clone(), 1usize, cfg.meta.patches.contains(id))
            }
            TypeRef::List(inner) => {
                let Some(index) = parse_array_index(&seg.token) else {
                    return Err(bad_pointer(
                        pointer,
                        format!(
                            "{shown}: expected a non-negative array index, found `{}`",
                            seg.token
                        ),
                    ));
                };
                steps.push(OutputStep::Index(index));
                (inner.as_ref().clone(), 1usize, false)
            }
            TypeRef::Map(key_ty, val_ty) => {
                let key = match key_ty {
                    MapKeyType::String => MapKey::String(seg.token.clone()),
                    MapKeyType::Int => seg
                        .token
                        .parse::<i64>()
                        .ok()
                        .filter(|n| n.to_string() == seg.token)
                        .map(MapKey::Int)
                        .ok_or_else(|| {
                            bad_pointer(
                                pointer,
                                format!("{shown}: map key `{}` is not a canonical Int", seg.token),
                            )
                        })?,
                };
                steps.push(OutputStep::MapKey(key));
                (val_ty.as_ref().clone(), 1usize, false)
            }
            TypeRef::Result(ok, err) => {
                let payload_ty = match seg.token.as_str() {
                    "Ok" => ok.as_ref().clone(),
                    "Err" => err.as_ref().clone(),
                    other => {
                        return Err(missing_output_member(
                            pointer,
                            &current_prefix,
                            "variant",
                            other,
                            None,
                        ));
                    }
                };
                steps.push(OutputStep::Variant {
                    tag: seg.token.clone(),
                    position: 0,
                });
                (payload_ty, 1usize, false)
            }
            TypeRef::Enum(id) => {
                let (next_ty, consumed) = validate_enum_step(
                    cfg,
                    *id,
                    &segments,
                    idx,
                    &current_prefix,
                    pointer,
                    &mut steps,
                )?;
                (next_ty, consumed, false)
            }
            other => {
                return Err(bad_pointer(
                    pointer,
                    format!(
                        "{shown}: `{}` has no fields or entries",
                        other.display_with(&cfg.program.types)
                    ),
                ));
            }
        };
        idx = idx.saturating_add(consumed);
        if let Some(last) = segments.get(idx.saturating_sub(1)) {
            current_prefix.clone_from(&last.prefix);
        }
        ty = next_ty;
        sparse_outer = next_sparse;
    }

    Ok(OutputPointer {
        raw: pointer.to_owned(),
        #[cfg(feature = "debug")]
        target: ty,
        segments,
        steps,
    })
}

fn validate_enum_step(
    cfg: &ConfigProgram,
    id: TypeId,
    segments: &[PointerSegment],
    idx: usize,
    current_prefix: &str,
    full_pointer: &str,
    steps: &mut Vec<OutputStep>,
) -> Result<(TypeRef, usize), ComposeError> {
    let Some(seg) = segments.get(idx) else {
        return Err(bad_pointer(
            full_pointer,
            "expected an enum variant segment",
        ));
    };
    let Some(TypeDef::Enum { variants, .. }) = cfg.program.types.get(id) else {
        return Err(bad_pointer(full_pointer, "unknown enum type"));
    };
    let Some(variant) = variants.iter().find(|v| v.name == seg.token) else {
        let near = morrow_core::closest(&seg.token, variants.iter().map(|v| v.name.as_str()));
        return Err(missing_output_member(
            full_pointer,
            current_prefix,
            "variant",
            &seg.token,
            near,
        ));
    };
    match variant.payload.as_slice() {
        [] => Err(bad_pointer(
            full_pointer,
            format!("{}: variant `{}` has no payload", seg.prefix, variant.name),
        )),
        [single] => {
            steps.push(OutputStep::Variant {
                tag: variant.name.clone(),
                position: 0,
            });
            Ok((single.clone(), 1))
        }
        many => {
            // Multi-payload enums encode as `{"Tag": [v0, v1, ...]}`.
            // Pointing at `/Tag` itself selects the payload array; `/Tag/i` selects element `i`.
            let Some(pos_seg) = segments.get(idx.saturating_add(1)) else {
                // Selecting the tuple-array itself: valid JSON Pointer, stop here.
                return Ok((TypeRef::Unit, 1));
            };
            let Some(pos) = parse_array_index(&pos_seg.token) else {
                return Err(bad_pointer(
                    full_pointer,
                    format!(
                        "{}: expected a payload index for variant `{}`",
                        seg.prefix, variant.name
                    ),
                ));
            };
            let Some(payload_ty) = many.get(pos) else {
                return Err(bad_pointer(
                    full_pointer,
                    format!(
                        "{}: variant `{}` has no payload at index {pos}",
                        seg.prefix, variant.name
                    ),
                ));
            };
            steps.push(OutputStep::Variant {
                tag: variant.name.clone(),
                position: pos,
            });
            Ok((payload_ty.clone(), 2))
        }
    }
}

fn missing_output_member(
    full_pointer: &str,
    parent_prefix: &str,
    what: &str,
    name: &str,
    near: Option<&str>,
) -> ComposeError {
    let shown = if parent_prefix.is_empty() {
        "(root)"
    } else {
        parent_prefix
    };
    let mut message = format!("{shown}: no {what} `{name}`");
    if name.len() <= 256
        && let Some(near) = near
    {
        let mut suggested = parent_prefix.to_owned();
        push_pointer(&mut suggested, near);
        let _ = write!(message, "; did you mean `{suggested}`?");
    }
    bad_pointer(full_pointer, message)
}

/// Resolve `segments` on a canonical `Json` tree. Returns `None` when absent.
pub(super) fn lookup_json<'a>(root: &'a Json, segments: &[PointerSegment]) -> Option<&'a Json> {
    let mut cur = root;
    for seg in segments {
        cur = match cur {
            Json::Object(entries) => entries
                .iter()
                .find(|(k, _)| *k == seg.token)
                .map(|(_, v)| v)?,
            Json::Array(items) => {
                let index = parse_array_index(&seg.token)?;
                items.get(index)?
            }
            _ => return None,
        };
    }
    Some(cur)
}

/// Deepest enclosing record (or root record itself) encountered while following `steps`
/// through `root`, used to match sidecar `ConstructionSite`s.
#[cfg(feature = "debug")]
pub(super) struct EnclosingRecord<'v> {
    pub(super) record_value: &'v HostValue,
    pub(super) type_id: Option<TypeId>,
    pub(super) record_pointer: String,
    pub(super) field_index: Option<u32>,
    pub(super) field_name: Option<String>,
}

/// Find the deepest enclosing record along `pointer.steps` in `root`.
///
/// Returns all enclosing records from deepest to shallowest so the caller
/// can match the innermost constructed record (and detect omitted defaults on its field).
#[cfg(feature = "debug")]
pub(super) fn enclosing_records<'v>(
    root: &'v HostValue,
    pointer: &OutputPointer,
) -> Vec<EnclosingRecord<'v>> {
    let mut found = Vec::new();
    let mut cur = root;

    let mut traversed = 0usize;
    for step in &pointer.steps {
        match (step, cur) {
            (
                OutputStep::Some,
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) if variant_name == "Some" => {
                let Some(next) = fields.first() else {
                    break;
                };
                cur = next;
            }
            (
                OutputStep::Field {
                    type_id,
                    index,
                    name,
                    record_pointer,
                },
                HostValue::Record { fields, .. },
            ) => {
                found.push(EnclosingRecord {
                    record_value: cur,
                    type_id: Some(*type_id),
                    record_pointer: record_pointer.clone(),
                    field_index: u32::try_from(*index).ok(),
                    field_name: Some(name.clone()),
                });
                let Some(next) = fields.get(*index) else {
                    break;
                };
                cur = next;
            }
            (OutputStep::Index(i), HostValue::List(items)) => {
                let Some(next) = items.get(*i) else {
                    break;
                };
                cur = next;
            }
            (OutputStep::MapKey(key), HostValue::Map(entries)) => {
                let Some((_, next)) = entries.iter().find(|(k, _)| k == key) else {
                    break;
                };
                cur = next;
            }
            (
                OutputStep::Variant { tag, position },
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) if variant_name == tag => {
                let Some(next) = fields.get(*position) else {
                    break;
                };
                cur = next;
            }
            _ => break,
        }
        traversed = traversed.saturating_add(1);
    }

    if traversed == pointer.steps.len() {
        let mut target = &pointer.target;
        while let (
            TypeRef::Option(inner),
            HostValue::Variant {
                variant_name,
                fields,
                ..
            },
        ) = (target, cur)
        {
            if variant_name != "Some" {
                break;
            }
            let Some(payload) = fields.first() else {
                break;
            };
            target = inner;
            cur = payload;
        }
        if let (TypeRef::Record(id), HostValue::Record { .. }) = (target, cur) {
            found.push(EnclosingRecord {
                record_value: cur,
                type_id: Some(*id),
                record_pointer: pointer.raw.clone(),
                field_index: None,
                field_name: None,
            });
        }
    }

    // Deepest first so the innermost record containing the target field is matched first.
    found.reverse();
    found
}
