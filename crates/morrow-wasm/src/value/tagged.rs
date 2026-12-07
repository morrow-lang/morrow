use morrow::{
    HostValue, MapKey, MapKeyType, Program, PublicConstValue, TypeDef, TypeRef, TypeTable,
    format_float_canonical,
};
use morrow_core::json::JsonWriter;

use super::{sorted_map, variant};
use crate::json::Json;

pub fn decode(json: &Json, ty: &TypeRef, types: &TypeTable) -> Result<HostValue, String> {
    let tag = text(json, "$t")?;
    let payload = json.get("v");
    match (ty, tag, payload) {
        (TypeRef::Unit, "unit", None) => Ok(HostValue::Unit),
        (TypeRef::Bool, "bool", Some(Json::Bool(value))) => Ok(HostValue::Bool(*value)),
        (TypeRef::Int, "int", Some(Json::String(value))) => value
            .parse::<i64>()
            .ok()
            .filter(|number| number.to_string() == *value)
            .map(HostValue::Int)
            .ok_or_else(|| format!("invalid signed 64-bit Int `{value}`")),
        (TypeRef::Float, "float", Some(Json::Number(value))) => value
            .parse()
            .ok()
            .and_then(|n| HostValue::float(n).ok())
            .ok_or_else(|| "expected a finite Float".to_owned()),
        (TypeRef::String, "str", Some(Json::String(value))) => Ok(HostValue::String(value.clone())),
        (TypeRef::List(inner), "list", Some(Json::Array(values))) => values
            .iter()
            .map(|value| decode(value, inner, types))
            .collect::<Result<_, _>>()
            .map(HostValue::List),
        (TypeRef::Map(key, inner), "map", Some(Json::Array(entries))) => {
            decode_map(entries, *key, inner, types)
        }
        (TypeRef::Option(_), "none", None) => Ok(variant("Option", "None", Vec::new())),
        (TypeRef::Option(inner), "some", Some(value)) => Ok(variant(
            "Option",
            "Some",
            vec![decode(value, inner, types)?],
        )),
        (TypeRef::Result(inner, _), "ok", Some(value)) => {
            Ok(variant("Result", "Ok", vec![decode(value, inner, types)?]))
        }
        (TypeRef::Result(_, inner), "err", Some(value)) => {
            Ok(variant("Result", "Err", vec![decode(value, inner, types)?]))
        }
        (TypeRef::Record(id), "record", None) => {
            let Some(TypeDef::Record { name, fields }) = types.get(*id) else {
                return Err("invalid record type".to_owned());
            };
            expect_name(json, "name", name)?;
            let values = array(json, "fields")?;
            check_len(values, fields.len(), name)?;
            let fields = values
                .iter()
                .zip(fields)
                .map(|(value, field)| decode(value, &field.ty, types))
                .collect::<Result<_, _>>()?;
            Ok(HostValue::Record {
                type_name: name.clone(),
                fields,
            })
        }
        (TypeRef::Enum(id), "variant", None) => {
            let Some(TypeDef::Enum { name, variants }) = types.get(*id) else {
                return Err("invalid enum type".to_owned());
            };
            expect_name(json, "type", name)?;
            let case = text(json, "name")?;
            let def = variants
                .iter()
                .find(|def| def.name == case)
                .ok_or_else(|| format!("unknown variant `{case}` for {name}"))?;
            let values = array(json, "payload")?;
            check_len(values, def.payload.len(), case)?;
            let payload = values
                .iter()
                .zip(&def.payload)
                .map(|(value, ty)| decode(value, ty, types))
                .collect::<Result<_, _>>()?;
            Ok(variant(name, case, payload))
        }
        _ => Err(format!(
            "invalid tag or payload `{tag}` for {}",
            ty.display_with(types)
        )),
    }
}

fn decode_map(
    entries: &[Json],
    key: MapKeyType,
    inner: &TypeRef,
    types: &TypeTable,
) -> Result<HostValue, String> {
    let key_ty = match key {
        MapKeyType::Int => TypeRef::Int,
        MapKeyType::String => TypeRef::String,
    };
    let entries = entries
        .iter()
        .map(|entry| {
            let Some([key, value]) = entry.as_array() else {
                return Err("expected a [key, value] pair in tagged map".to_owned());
            };
            let key = match decode(key, &key_ty, types)? {
                HostValue::Int(key) => MapKey::Int(key),
                HostValue::String(key) => MapKey::String(key),
                _ => return Err(format!("expected {key_ty:?} map key")),
            };
            Ok((key, decode(value, inner, types)?))
        })
        .collect::<Result<_, _>>()?;
    sorted_map(entries)
}

fn text<'a>(json: &'a Json, field: &str) -> Result<&'a str, String> {
    json.get(field)
        .and_then(Json::as_str)
        .ok_or_else(|| format!("expected string `{field}` in tagged value"))
}

fn array<'a>(json: &'a Json, field: &str) -> Result<&'a [Json], String> {
    json.get(field)
        .and_then(Json::as_array)
        .ok_or_else(|| format!("expected array `{field}` in tagged value"))
}

fn expect_name(json: &Json, field: &str, name: &str) -> Result<(), String> {
    let actual = text(json, field)?;
    if actual == name {
        Ok(())
    } else {
        Err(format!("expected tagged type `{name}`, got `{actual}`"))
    }
}

fn check_len(values: &[Json], expected: usize, name: &str) -> Result<(), String> {
    if values.len() == expected {
        Ok(())
    } else {
        Err(format!("expected {expected} fields for {name}"))
    }
}

fn begin(w: &mut JsonWriter, tag: &str) {
    w.push_raw(r#"{"$t":"#);
    w.push_str(tag);
}

fn with_value(w: &mut JsonWriter, tag: &str, payload: impl FnOnce(&mut JsonWriter)) {
    begin(w, tag);
    w.push_raw(r#","v":"#);
    payload(w);
    w.push_char('}');
}

fn marker(w: &mut JsonWriter, tag: &str) {
    begin(w, tag);
    w.push_char('}');
}

fn write_array<T>(
    w: &mut JsonWriter,
    items: &[T],
    mut write_item: impl FnMut(&mut JsonWriter, &T),
) {
    w.push_char('[');
    for (i, item) in items.iter().enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        write_item(w, item);
    }
    w.push_char(']');
}

pub fn write_values(w: &mut JsonWriter, values: &[HostValue]) {
    write_array(w, values, write);
}

pub fn write_consts(w: &mut JsonWriter, program: &Program) {
    let string = |idx| program.string(idx).unwrap_or_default();
    write_array(w, &program.pub_consts, |w, item| match &item.value {
        PublicConstValue::Unit => marker(w, "unit"),
        PublicConstValue::Int(n) => with_value(w, "int", |w| w.push_str(&n.to_string())),
        PublicConstValue::Float(f) => {
            with_value(w, "float", |w| w.push_raw(&format_float_canonical(*f)));
        }
        PublicConstValue::Bool(b) => with_value(w, "bool", |w| w.push_bool(*b)),
        PublicConstValue::String(s) => with_value(w, "str", |w| w.push_str(string(*s))),
        PublicConstValue::StringList(items) => with_value(w, "list", |w| {
            write_array(w, items, |w, s| {
                with_value(w, "str", |w| w.push_str(string(*s)));
            });
        }),
    });
}

pub fn write(w: &mut JsonWriter, value: &HostValue) {
    match value {
        HostValue::Unit => marker(w, "unit"),
        HostValue::Bool(b) => with_value(w, "bool", |w| w.push_bool(*b)),
        HostValue::Int(n) => with_value(w, "int", |w| w.push_str(&n.to_string())),
        HostValue::Float(f) => {
            with_value(w, "float", |w| w.push_raw(&format_float_canonical(*f)));
        }
        HostValue::String(s) => with_value(w, "str", |w| w.push_str(s)),
        HostValue::List(items) => with_value(w, "list", |w| write_values(w, items)),
        HostValue::Map(entries) => with_value(w, "map", |w| {
            write_array(w, entries, |w, (key, value)| {
                w.push_char('[');
                match key {
                    MapKey::Int(n) => with_value(w, "int", |w| w.push_str(&n.to_string())),
                    MapKey::String(s) => with_value(w, "str", |w| w.push_str(s)),
                }
                w.push_char(',');
                write(w, value);
                w.push_char(']');
            });
        }),
        HostValue::Record { type_name, fields } => {
            begin(w, "record");
            w.push_raw(r#","name":"#);
            w.push_str(type_name);
            w.push_raw(r#","fields":"#);
            write_values(w, fields);
            w.push_char('}');
        }
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } => match (type_name.as_str(), variant_name.as_str(), fields.as_slice()) {
            ("Option", "None", []) => marker(w, "none"),
            ("Option", "Some", [value]) => with_value(w, "some", |w| write(w, value)),
            ("Result", "Ok", [value]) => with_value(w, "ok", |w| write(w, value)),
            ("Result", "Err", [value]) => with_value(w, "err", |w| write(w, value)),
            _ => {
                begin(w, "variant");
                w.push_raw(r#","type":"#);
                w.push_str(type_name);
                w.push_raw(r#","name":"#);
                w.push_str(variant_name);
                w.push_raw(r#","payload":"#);
                write_values(w, fields);
                w.push_char('}');
            }
        },
    }
}
