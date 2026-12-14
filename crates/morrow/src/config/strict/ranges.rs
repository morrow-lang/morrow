//! Check representable integer predicates before later writes can replace them.
//! Construct a diagnostic path only when unwinding a failed check.
use super::{
    ComposeError, ComposeErrorKind, ConfigProgram, HostValue, Ranges, TypeDef, TypeRef, compact, s,
};

struct Failure {
    segments: Vec<String>,
    message: String,
}

impl Failure {
    fn under(mut self, segment: String) -> Self {
        self.segments.push(segment);
        self
    }
}

impl ConfigProgram {
    pub(super) fn check_ranges(
        &self,
        ty: &TypeRef,
        checks: &Ranges,
        value: &HostValue,
        path: &str,
        source: Option<&str>,
    ) -> Result<(), ComposeError> {
        self.ranges(ty, checks, value, source.is_none())
            .map_err(|e| {
                let mut field = path.to_owned();
                for segment in e.segments.iter().rev() {
                    field.push_str(segment);
                }
                ComposeError::new(
                    ComposeErrorKind::OutOfRange,
                    format!("{field}: {}", e.message),
                )
                .at(&field, source.unwrap_or("default"))
            })
    }

    // Explicit record inputs already went through record_layers. A collection
    // inherited from a constructor can contain records that skipped that pass.
    fn nominal_checks(&self, ty: &TypeRef, inherited: bool) -> bool {
        match ty {
            TypeRef::Enum(_) => !self.meta.payloads.is_empty() || inherited,
            TypeRef::Record(_) => inherited,
            TypeRef::List(t) | TypeRef::Map(_, t) | TypeRef::Option(t) => {
                self.nominal_checks(t, inherited)
            }
            TypeRef::Result(a, b) => {
                self.nominal_checks(a, inherited) || self.nominal_checks(b, inherited)
            }
            _ => false,
        }
    }

    fn map_ranges(
        &self,
        t: &TypeRef,
        checks: &Ranges,
        entries: &[(crate::MapKey, HostValue)],
        inherited: bool,
    ) -> Result<(), Failure> {
        let (keys, values) = match checks {
            Ranges::Map(pair) => (&pair.0, &pair.1),
            _ => (&Ranges::Empty, &Ranges::Empty),
        };
        for (key, v) in entries {
            if let (crate::MapKey::Int(n), Ranges::Alias(b)) = (key, keys)
                && !(b.min..=b.max).contains(n)
            {
                return Err(Failure {
                    segments: vec![format!("[{n}]")],
                    message: format!("expected map key in {}..={}, found {n}", b.min, b.max),
                });
            }
            self.ranges(t, values, v, inherited).map_err(|e| {
                e.under(match key {
                    crate::MapKey::Int(n) => format!("[{n}]"),
                    crate::MapKey::String(name) => format!("[{}]", compact(&s(name))),
                })
            })?;
        }
        Ok(())
    }

    fn ranges(
        &self,
        ty: &TypeRef,
        checks: &Ranges,
        value: &HostValue,
        inherited: bool,
    ) -> Result<(), Failure> {
        if matches!(checks, Ranges::Empty) && !self.nominal_checks(ty, inherited) {
            return Ok(());
        }
        match (ty, value) {
            (TypeRef::Int, HostValue::Int(n)) => {
                if let Ranges::Alias(b) = checks
                    && !(b.min..=b.max).contains(n)
                {
                    return Err(Failure {
                        segments: Vec::new(),
                        message: format!("expected {}..={}, found {n}", b.min, b.max),
                    });
                }
            }
            (TypeRef::List(t), HostValue::List(items)) => {
                for (i, v) in items.iter().enumerate() {
                    self.ranges(t, child(checks), v, inherited)
                        .map_err(|e| e.under(format!("[{i}]")))?;
                }
            }
            (TypeRef::Map(_, t), HostValue::Map(entries)) => {
                self.map_ranges(t, checks, entries, inherited)?;
            }
            (TypeRef::Option(t), HostValue::Variant { fields, .. }) => {
                if let [v] = fields.as_slice() {
                    self.ranges(t, child(checks), v, inherited)?;
                }
            }
            (
                TypeRef::Result(ok, err),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) => {
                if let [v] = fields.as_slice() {
                    let success = variant_name == "Ok";
                    let shape = if let Ranges::Result(pair) = checks {
                        if success { &pair.0 } else { &pair.1 }
                    } else {
                        &Ranges::Empty
                    };
                    self.ranges(if success { ok } else { err }, shape, v, inherited)
                        .map_err(|e| e.under(format!(".{variant_name}")))?;
                }
            }
            (TypeRef::Record(id), HostValue::Record { fields, .. }) if inherited => {
                if let Some(TypeDef::Record { fields: defs, .. }) = self.program.types.get(*id) {
                    for (n, (v, def)) in fields.iter().zip(defs).enumerate() {
                        let shape = self.meta.fields.get(&(*id, n)).unwrap_or(&Ranges::Empty);
                        self.ranges(&def.ty, shape, v, true)
                            .map_err(|e| e.under(format!(".{}", def.name)))?;
                    }
                }
            }
            (
                TypeRef::Enum(id),
                HostValue::Variant {
                    variant_name,
                    fields,
                    ..
                },
            ) => {
                if let Some(TypeDef::Enum { variants, .. }) = self.program.types.get(*id)
                    && let Some((idx, variant)) = variants
                        .iter()
                        .enumerate()
                        .find(|(_, v)| v.name == *variant_name)
                    && let Ok(idx) = u8::try_from(idx)
                {
                    for (n, (v, t)) in fields.iter().zip(&variant.payload).enumerate() {
                        let shape = self
                            .meta
                            .payloads
                            .get(id)
                            .and_then(|m| m.get(&(idx, n)))
                            .unwrap_or(&Ranges::Empty);
                        self.ranges(t, shape, v, inherited).map_err(|e| {
                            e.under(if fields.len() > 1 {
                                format!(".{variant_name}[{n}]")
                            } else {
                                format!(".{variant_name}")
                            })
                        })?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn child(checks: &Ranges) -> &Ranges {
    match checks {
        Ranges::Item(c) | Ranges::Some(c) => c,
        _ => &Ranges::Empty,
    }
}
