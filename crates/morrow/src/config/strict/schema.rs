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
        self.schema(
            params.iter().map(|p| p.1),
            object_schema(properties, required),
            &format!("{}.{export} arguments", self.root),
            true,
        )
    }

    /// Schema of a successful strict JSON evaluation, after unwrapping an outer Result.
    pub fn output_schema(&self, export: &str) -> Result<String, ConfigError> {
        let ty = super::super::export_output_type(&self.program, export)
            .ok_or_else(|| decode_err("unknown export"))?;
        self.schema(
            [&ty],
            self.range_schema(&ty, self.meta.outputs.get(export).unwrap_or(&Ranges::Empty)),
            &format!("{}.{export}", self.root),
            false,
        )
    }

    fn schema<'a>(
        &'a self,
        roots: impl IntoIterator<Item = &'a TypeRef>,
        mut body: Json,
        title: &str,
        input: bool,
    ) -> Result<String, ConfigError> {
        let mut defs = Vec::new();
        let mut budget = super::MAX_DEFAULT_BYTES;
        for def in crate::schema::reachable_defs(&self.program.types, roots) {
            let schema = if let TypeDef::Record { name, .. } = def {
                let (id, _) = self
                    .program
                    .types
                    .find_by_name(name)
                    .ok_or_else(|| decode_err("unknown record"))?;
                if input {
                    self.record_schema(id, None, 0, &mut budget)?
                } else {
                    self.output_record(id)?
                }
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

        if let Json::Object(entries) = &mut body {
            entries.push(("$schema".into(), s(JSON_SCHEMA_DRAFT)));
            entries.push(("title".into(), s(title)));
            if !defs.is_empty() {
                entries.push(("$defs".into(), Json::Object(defs)));
            }
        }
        let mut out = pretty(&body);
        out.push('\n');
        Ok(out)
    }

    fn output_record(&self, id: TypeId) -> Result<Json, ConfigError> {
        let Some(TypeDef::Record { fields, .. }) = self.program.types.get(id) else {
            return Err(decode_err("unknown record"));
        };
        let mut props = Vec::new();
        let mut required = Vec::new();
        for (i, field) in fields.iter().enumerate() {
            if !(self.meta.patches.contains(&id) && matches!(field.ty, TypeRef::Option(_))) {
                required.push(s(&field.name));
            }
            props.push((field.name.clone(), self.field_schema(id, i, &field.ty)));
        }
        Ok(object_schema(props, required))
    }

    fn field_schema(&self, id: TypeId, i: usize, ty: &TypeRef) -> Json {
        let bounds = self.meta.fields.get(&(id, i)).unwrap_or(&Ranges::Empty);
        if self.clearable(id, ty)
            && let TypeRef::Option(inner) = ty
        {
            let rule = if let Ranges::Some(c) = bounds {
                c.as_ref()
            } else {
                &Ranges::Empty
            };
            self.range_schema(inner, rule)
        } else {
            self.range_schema(ty, bounds)
        }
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
                _ => self.field_schema(id, i, &field.ty),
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
            (TypeRef::Option(t), Ranges::Some(c)) => {
                let node = self.range_schema(t, c);
                nullable(if super::super::nullable_payload(t) {
                    tagged_schema("Some", node)
                } else {
                    node
                })
            }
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
            (TypeRef::Map(_, t), Ranges::Map(pair)) => {
                let mut node = schema_node::<true>(&self.program, ty);
                if let Json::Object(entries) = &mut node {
                    for (key, property) in entries {
                        if key == "additionalProperties" {
                            *property = self.range_schema(t, &pair.1);
                        } else if key == "propertyNames"
                            && let Ranges::Alias(b) = pair.0
                        {
                            *property = obj(vec![("pattern", s(&key_pattern(b.min, b.max)))]);
                        }
                    }
                }
                node
            }
            _ => schema_node::<true>(&self.program, ty),
        }
    }
}

// JSON object keys are strings. Cover a signed interval with disjoint decimal
// blocks, each sharing a prefix, a range of digits and a free suffix. At most
// two partial blocks per decimal place, even for an entire i64 interval.
fn key_pattern(min: i64, max: i64) -> String {
    // start and end are at most 2^64. scale is a positive power of ten
    // bounded by end, and each step advances by at most end - start.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "u64 interval widened to u128"
    )]
    fn blocks(out: &mut Vec<String>, sign: &str, from: u64, to: u64) {
        use std::fmt::Write as _;
        // The next power of ten and the exclusive upper bound fit in u128.
        let mut start = u128::from(from);
        let end = u128::from(to) + 1;
        while start < end {
            let mut scale = 1u128;
            let mut digits = 0u32;
            while start != 0 && start.is_multiple_of(scale * 10) && scale * 10 <= end - start {
                scale *= 10;
                digits += 1;
            }
            let prefix = start / scale / 10;
            let first = start / scale % 10;
            let count = (10 - first).min((end - start) / scale);
            let mut block = sign.to_owned();
            if prefix > 0 {
                let _ = write!(block, "{prefix}");
            }
            if count == 1 {
                let _ = write!(block, "{first}");
            } else {
                let _ = write!(block, "[{first}-{}]", first + count - 1);
            }
            if digits > 0 {
                let _ = write!(block, "[0-9]{{{digits}}}");
            }
            out.push(block);
            start += count * scale;
        }
    }

    let mut parts = Vec::new();
    if min < 0 {
        blocks(
            &mut parts,
            "-",
            max.min(-1).unsigned_abs(),
            min.unsigned_abs(),
        );
    }
    if max >= 0 {
        blocks(
            &mut parts,
            "",
            min.max(0).unsigned_abs(),
            max.unsigned_abs(),
        );
    }
    if parts.is_empty() {
        return "a^".into();
    }
    format!("^({})$", parts.join("|"))
}
