//! Draft 2020-12 schema for one complete input document.
use super::{
    ConfigError, ConfigProgram, DefaultValue, Json, Ranges, TypeDef, TypeId, TypeRef, decode_err, s,
};
use crate::config::{
    JSON_SCHEMA_DRAFT, def_schema_with, nullable, obj, object_schema, pretty, schema_node,
    tagged_schema,
};

impl ConfigProgram {
    /// Describe the complete input, including defaults and representable integer bounds.
    /// Arbitrary guest predicates and contracts still run at evaluation.
    pub fn input_schema(&self, export: &str) -> Result<String, ConfigError> {
        let params: Vec<_> = self.params(export)?.collect();
        let mut properties = Vec::new();
        let mut required = Vec::new();
        for &(name, ty, bounds) in &params {
            properties.push((name.to_owned(), self.range_schema(ty, bounds)));
            if !matches!(ty, TypeRef::Option(_)) {
                required.push(s(name));
            }
        }
        let mut defs = Vec::new();
        let mut budget = super::MAX_DEFAULT_BYTES;
        for def in crate::schema::reachable_defs(&self.program.types, params.iter().map(|p| p.1)) {
            let schema = if let TypeDef::Record { name, .. } = def {
                let (id, _) = self
                    .program
                    .types
                    .find_by_name(name)
                    .ok_or_else(|| decode_err("unknown record"))?;
                self.record_schema(id, None, 0, &mut budget)?
            } else {
                let checks = self
                    .program
                    .types
                    .find_by_name(def.name())
                    .and_then(|(id, _)| self.meta.payloads.get(&id));
                def_schema_with::<true>(&self.program, def, |i, n, ty| {
                    let rule = checks
                        .and_then(|m| m.get(&(u8::try_from(i).ok()?, n)))
                        .unwrap_or(&Ranges::Empty);
                    self.range_schema(ty, rule)
                })
            };
            defs.push((def.name().to_owned(), schema));
        }
        defs.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut body = object_schema(properties, required);
        if let Json::Object(entries) = &mut body {
            entries.push(("$schema".into(), s(JSON_SCHEMA_DRAFT)));
            entries.push((
                "title".into(),
                s(&format!("{}.{export} arguments", self.root)),
            ));
            if !defs.is_empty() {
                entries.push(("$defs".into(), Json::Object(defs)));
            }
        }
        let mut out = pretty(&body);
        out.push('\n');
        Ok(out)
    }

    fn record_schema(
        &self,
        id: TypeId,
        inherited: Option<DefaultValue<'_>>,
        depth: u32,
        budget: &mut usize,
    ) -> Result<Json, ConfigError> {
        if depth > super::MAX_DEPTH {
            return Err(decode_err("strict schema nesting too deep"));
        }
        let Some(TypeDef::Record { fields, .. }) = self.program.types.get(id) else {
            return Err(decode_err("unknown record"));
        };
        let mut properties = Vec::with_capacity(fields.len());
        let mut required = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            let default = self.field_default(inherited, id, i)?;
            // A parent may supply a value even for a required child field. Such a
            // property needs a local shape, independent of the shared definition.
            let mut property = match (&field.ty, default) {
                (TypeRef::Record(child), Some(d))
                    if d.origin.is_none_or(|o| !o.explicit.is_empty()) =>
                {
                    self.record_schema(*child, Some(d), depth.saturating_add(1), budget)?
                }
                _ => self.range_schema(
                    &field.ty,
                    self.meta.fields.get(&(id, i)).unwrap_or(&Ranges::Empty),
                ),
            };
            if let Some(d) = default {
                super::super::session::charge(d.value, depth, budget)
                    .ok_or_else(|| decode_err("strict schema exceeds default expansion budget"))?;
                if !self.clearable(id, &field.ty)
                    && let Json::Object(entries) = &mut property
                {
                    entries.push(("default".into(), self.input_node(&field.ty, d.value)?));
                }
            } else if !matches!(field.ty, TypeRef::Option(_)) {
                required.push(s(&field.name));
            }
            properties.push((field.name.clone(), property));
        }
        Ok(object_schema(properties, required))
    }
    fn range_schema(&self, ty: &TypeRef, checks: &Ranges) -> Json {
        match (ty, checks) {
            (TypeRef::Int, Ranges::Alias(b)) => obj(vec![
                ("type", s("integer")),
                ("minimum", Json::Number(b.min.to_string())),
                ("maximum", Json::Number(b.max.to_string())),
            ]),
            (TypeRef::Option(t), Ranges::Some(c)) => nullable(self.range_schema(t, c)),
            (TypeRef::Result(ok, err), Ranges::Result(pair)) => obj(vec![(
                "oneOf",
                Json::Array(vec![
                    tagged_schema("Ok", self.range_schema(ok, &pair.0)),
                    tagged_schema("Err", self.range_schema(err, &pair.1)),
                ]),
            )]),
            (TypeRef::List(t), Ranges::Item(c)) => obj(vec![
                ("type", s("array")),
                ("items", self.range_schema(t, c)),
            ]),
            (TypeRef::Map(_, t), Ranges::Item(c)) => {
                let mut node = schema_node::<true>(&self.program, ty);
                if let Json::Object(entries) = &mut node
                    && let Some((_, child)) = entries
                        .iter_mut()
                        .find(|(k, _)| k == "additionalProperties")
                {
                    *child = self.range_schema(t, c);
                }
                node
            }
            _ => schema_node::<true>(&self.program, ty),
        }
    }
}
