//! Translate browser JSON to the exported signature's host value types.

use morrow::{
    FieldDef, HostValue, MapKey, MapKeyType, TypeDef, TypeRef, TypeTable, canonicalize_float,
};

use crate::json::Json;

mod tagged;

pub use tagged::{
    decode as decode_tagged, write as write_tagged, write_consts as write_tagged_consts,
    write_values as write_tagged_values,
};

pub fn decode_arguments(
    args: &[Json],
    params: &[TypeRef],
    types: &TypeTable,
    tagged: bool,
) -> Result<Vec<HostValue>, String> {
    if args.len() != params.len() {
        return Err(format!(
            "expected {} arguments, got {}",
            params.len(),
            args.len()
        ));
    }
    args.iter()
        .zip(params)
        .enumerate()
        .map(|(i, (json, ty))| {
            let value = if tagged {
                decode_tagged(json, ty, types)
            } else {
                decode(json, ty, types)
            };
            value.map_err(|err| format!("argument {i}: {err}"))
        })
        .collect()
}

pub fn decode(json: &Json, ty: &TypeRef, types: &TypeTable) -> Result<HostValue, String> {
    let value = match (ty, json) {
        (TypeRef::Unit, Json::Null) => Some(HostValue::Unit),
        (TypeRef::Bool, Json::Bool(value)) => Some(HostValue::Bool(*value)),
        (TypeRef::Int, Json::Number(value)) => value.parse().ok().map(HostValue::Int),
        (TypeRef::Float, Json::Number(value)) => value
            .parse()
            .ok()
            .and_then(|n| canonicalize_float(n).ok())
            .map(HostValue::Float),
        (TypeRef::String, Json::String(value)) => Some(HostValue::String(value.clone())),
        (TypeRef::List(inner), Json::Array(values)) => {
            return values
                .iter()
                .map(|value| decode(value, inner, types))
                .collect::<Result<_, _>>()
                .map(HostValue::List);
        }
        (TypeRef::Map(key, inner), Json::Object(_)) => return map(json, *key, inner, types),
        (TypeRef::Option(inner), _) => {
            let variants = [
                ("None", &[][..]),
                ("Some", std::slice::from_ref(inner.as_ref())),
            ];
            return if json.get("$variant").is_some()
                && json.get("type").and_then(Json::as_str) == Some("Option")
            {
                tagged_variant(json, "Option", variants, types)
            } else if matches!(json, Json::Null) {
                Ok(variant("Option", "None", Vec::new()))
            } else {
                Ok(variant("Option", "Some", vec![decode(json, inner, types)?]))
            };
        }
        (TypeRef::Result(ok, err), _) => {
            return tagged_variant(
                json,
                "Result",
                [
                    ("Ok", std::slice::from_ref(ok.as_ref())),
                    ("Err", std::slice::from_ref(err.as_ref())),
                ],
                types,
            );
        }
        (TypeRef::Record(id), Json::Object(_)) => {
            if let Some(TypeDef::Record { name, fields }) = types.get(*id) {
                return record(json, name, fields, types);
            }
            None
        }
        (TypeRef::Enum(id), _) => {
            if let Some(TypeDef::Enum { name, variants }) = types.get(*id) {
                return tagged_variant(
                    json,
                    name,
                    variants
                        .iter()
                        .map(|v| (v.name.as_str(), v.payload.as_slice())),
                    types,
                );
            }
            None
        }
        _ => None,
    };
    value.ok_or_else(|| format!("expected JSON for {}", ty.display_with(types)))
}

fn map(
    json: &Json,
    key: MapKeyType,
    inner: &TypeRef,
    types: &TypeTable,
) -> Result<HostValue, String> {
    let mut entries = Vec::new();
    if let Some(pairs) = json.get("$map").and_then(Json::as_array)
        && json.as_object().is_some_and(|object| object.len() == 1)
    {
        for entry in pairs {
            let Some([pair_key, value]) = entry.as_array() else {
                return Err("expected a [key, value] pair in $map".to_owned());
            };
            let key = match (key, pair_key) {
                (MapKeyType::String, Json::String(key)) => MapKey::String(key.clone()),
                (MapKeyType::Int, Json::Number(key)) => MapKey::Int(int_key(key)?),
                _ => return Err(format!("expected {key} map key")),
            };
            entries.push((key, decode(value, inner, types)?));
        }
    } else if let Some(fields) = json.as_object() {
        for (name, value) in fields {
            let key = match key {
                MapKeyType::Int => MapKey::Int(int_key(name)?),
                MapKeyType::String => MapKey::String(name.clone()),
            };
            entries.push((key, decode(value, inner, types)?));
        }
    }
    sorted_map(entries)
}

fn sorted_map(mut entries: Vec<(MapKey, HostValue)>) -> Result<HostValue, String> {
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if entries
        .iter()
        .zip(entries.iter().skip(1))
        .any(|(a, b)| a.0 == b.0)
    {
        return Err("duplicate map key".to_owned());
    }
    Ok(HostValue::Map(entries))
}

fn int_key(text: &str) -> Result<i64, String> {
    text.parse::<i64>()
        .ok()
        .filter(|value| value.to_string() == text)
        .ok_or_else(|| format!("invalid Int map key `{text}`"))
}

fn record(
    json: &Json,
    name: &str,
    fields: &[FieldDef],
    types: &TypeTable,
) -> Result<HostValue, String> {
    let values = if json.get("$record").and_then(Json::as_str) == Some(name) {
        let values = json
            .get("fields")
            .and_then(Json::as_array)
            .ok_or("expected record fields array")?;
        if values.len() != fields.len() {
            return Err(format!("expected {} fields for {name}", fields.len()));
        }
        fields
            .iter()
            .zip(values)
            .map(|(field, value)| decode(value, &field.ty, types))
            .collect::<Result<_, _>>()?
    } else {
        fields
            .iter()
            .map(|field| {
                let value = json
                    .get(&field.name)
                    .or_else(|| matches!(field.ty, TypeRef::Option(_)).then_some(&Json::Null))
                    .ok_or_else(|| format!("missing field `{}` in {name}", field.name))?;
                decode(value, &field.ty, types)
                    .map_err(|err| format!("field `{}`: {err}", field.name))
            })
            .collect::<Result<_, _>>()?
    };
    Ok(HostValue::Record {
        type_name: name.to_owned(),
        fields: values,
    })
}

fn variant(ty: &str, name: &str, fields: Vec<HostValue>) -> HostValue {
    HostValue::Variant {
        type_name: ty.to_owned(),
        variant_name: name.to_owned(),
        fields,
    }
}

fn tagged_variant<'a>(
    json: &Json,
    ty: &str,
    variants: impl IntoIterator<Item = (&'a str, &'a [TypeRef])>,
    types: &TypeTable,
) -> Result<HostValue, String> {
    let (name, value, tagged) = match json {
        Json::String(name) => (name.as_str(), None, false),
        Json::Object(fields) if fields.len() == 1 => {
            let (name, value) = fields.first_key_value().ok_or("expected variant key")?;
            (name.as_str(), Some(value), false)
        }
        Json::Object(_) if json.get("type").and_then(Json::as_str) == Some(ty) => (
            json.get("$variant")
                .and_then(Json::as_str)
                .ok_or("expected a $variant name")?,
            json.get("fields"),
            true,
        ),
        _ => return Err(format!("expected JSON variant for {ty}")),
    };
    let (_, payload) = variants
        .into_iter()
        .find(|(candidate, _)| *candidate == name)
        .ok_or_else(|| format!("unknown variant `{name}` for {ty}"))?;
    let fields = match (tagged, value, payload) {
        (false, None, []) => Vec::new(),
        (false, Some(value), [inner]) => vec![decode(value, inner, types)?],
        (_, Some(Json::Array(values)), _) if values.len() == payload.len() => values
            .iter()
            .zip(payload)
            .map(|(value, inner)| decode(value, inner, types))
            .collect::<Result<_, _>>()?,
        _ => {
            return Err(format!(
                "expected {} fields for {ty}::{name}",
                payload.len()
            ));
        }
    };
    Ok(variant(ty, name, fields))
}
