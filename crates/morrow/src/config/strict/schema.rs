//! Draft 2020-12 schema for one complete input document.
use super::{
    Bounds, ConfigError, ConfigProgram, DefaultValue, Json, TypeDef, TypeId, TypeRef, decode_err,
    s, to_node,
};
use crate::config::{JSON_SCHEMA_DRAFT, def_schema, object_schema, pretty, schema_node};

impl ConfigProgram {
    /// Describe the complete input, including defaults and representable integer bounds.
    /// Arbitrary guest predicates and contracts still run at evaluation.
    pub fn input_schema(&self, export: &str) -> Result<String, ConfigError> {
        let params: Vec<_> = self.params(export)?.collect();
        let mut properties = Vec::new();
        let mut required = Vec::new();
        for &(name, ty, bounds) in &params {
            properties.push((
                name.to_owned(),
                bounded(schema_node::<true>(&self.program, ty), bounds),
            ));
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
                def_schema::<true>(&self.program, def)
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
                _ => bounded(
                    schema_node::<true>(&self.program, &field.ty),
                    self.meta.fields.get(&(id, i)).copied(),
                ),
            };
            if let Some(d) = default {
                super::super::session::charge(d.value, depth, budget)
                    .ok_or_else(|| decode_err("strict schema exceeds default expansion budget"))?;
                if let Json::Object(entries) = &mut property {
                    entries.push((
                        "default".into(),
                        to_node(&self.program, &field.ty, d.value, 0)?,
                    ));
                }
            } else if !matches!(field.ty, TypeRef::Option(_)) {
                required.push(s(&field.name));
            }
            properties.push((field.name.clone(), property));
        }
        Ok(object_schema(properties, required))
    }
}

fn bounded(mut node: Json, bounds: Option<Bounds>) -> Json {
    if let Some(b) = bounds
        && let Json::Object(entries) = &mut node
    {
        entries.retain(|(key, _)| !matches!(key.as_str(), "minimum" | "maximum"));
        entries.push(("minimum".into(), Json::Number(b.min.to_string())));
        entries.push(("maximum".into(), Json::Number(b.max.to_string())));
    }
    node
}
