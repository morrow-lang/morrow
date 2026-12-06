use std::collections::BTreeMap;
use std::fmt;

use morrow_core::{HostValue, MapKey, canonicalize_float};

/// Error when converting between Rust values and `HostValue`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueConversionError {
    pub message: String,
}

impl ValueConversionError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ValueConversionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValueConversionError {}

/// Convert a Rust value into a `HostValue`.
pub trait IntoValue {
    fn into_value(self) -> Result<HostValue, ValueConversionError>;
}

/// Extract a typed Rust value from a `HostValue`.
pub trait FromValue: Sized {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError>;
}

impl IntoValue for () {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        Ok(HostValue::Unit)
    }
}

impl FromValue for () {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Unit => Ok(()),
            _ => Err(ValueConversionError::new("expected Unit")),
        }
    }
}

impl IntoValue for bool {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        Ok(HostValue::Bool(self))
    }
}

impl FromValue for bool {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Bool(v) => Ok(*v),
            _ => Err(ValueConversionError::new("expected Bool")),
        }
    }
}

impl IntoValue for i64 {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        Ok(HostValue::Int(self))
    }
}

impl FromValue for i64 {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Int(v) => Ok(*v),
            _ => Err(ValueConversionError::new("expected Int")),
        }
    }
}

impl IntoValue for f64 {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        canonicalize_float(self)
            .map(HostValue::Float)
            .map_err(|_| ValueConversionError::new("float must be finite"))
    }
}

impl FromValue for f64 {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Float(v) => Ok(*v),
            _ => Err(ValueConversionError::new("expected Float")),
        }
    }
}

impl IntoValue for String {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        Ok(HostValue::String(self))
    }
}

impl IntoValue for &str {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        Ok(HostValue::String(self.to_owned()))
    }
}

impl FromValue for String {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::String(s) => Ok(s.clone()),
            _ => Err(ValueConversionError::new("expected String")),
        }
    }
}

impl<T: IntoValue> IntoValue for Vec<T> {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        let mut out = Vec::with_capacity(self.len());
        for item in self {
            out.push(item.into_value()?);
        }
        Ok(HostValue::List(out))
    }
}

impl<T: FromValue> FromValue for Vec<T> {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::List(items) => {
                let mut out = Self::with_capacity(items.len());
                for item in items {
                    out.push(T::from_value(item)?);
                }
                Ok(out)
            }
            _ => Err(ValueConversionError::new("expected List")),
        }
    }
}

impl<T: IntoValue> IntoValue for Option<T> {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        match self {
            None => Ok(HostValue::Variant {
                type_name: String::from("Option"),
                variant_name: String::from("None"),
                fields: Vec::new(),
            }),
            Some(v) => Ok(HostValue::Variant {
                type_name: String::from("Option"),
                variant_name: String::from("Some"),
                fields: vec![v.into_value()?],
            }),
        }
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            } if type_name == "Option" => match variant_name.as_str() {
                "None" if fields.is_empty() => Ok(None),
                "Some" if fields.len() == 1 => {
                    let first = fields
                        .first()
                        .ok_or_else(|| ValueConversionError::new("missing Some payload"))?;
                    Ok(Some(T::from_value(first)?))
                }
                _ => Err(ValueConversionError::new("invalid Option variant")),
            },
            _ => Err(ValueConversionError::new("expected Option")),
        }
    }
}

impl<T: IntoValue, E: IntoValue> IntoValue for Result<T, E> {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        match self {
            Ok(v) => Ok(HostValue::Variant {
                type_name: String::from("Result"),
                variant_name: String::from("Ok"),
                fields: vec![v.into_value()?],
            }),
            Err(e) => Ok(HostValue::Variant {
                type_name: String::from("Result"),
                variant_name: String::from("Err"),
                fields: vec![e.into_value()?],
            }),
        }
    }
}

impl<T: FromValue, E: FromValue> FromValue for Result<T, E> {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            } if type_name == "Result" && fields.len() == 1 => {
                let first = fields
                    .first()
                    .ok_or_else(|| ValueConversionError::new("missing Result payload"))?;
                match variant_name.as_str() {
                    "Ok" => Ok(Ok(T::from_value(first)?)),
                    "Err" => Ok(Err(E::from_value(first)?)),
                    _ => Err(ValueConversionError::new("invalid Result variant")),
                }
            }
            _ => Err(ValueConversionError::new("expected Result")),
        }
    }
}

impl<V: IntoValue> IntoValue for BTreeMap<String, V> {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        let mut entries = Vec::with_capacity(self.len());
        for (k, v) in self {
            entries.push((MapKey::String(k), v.into_value()?));
        }
        Ok(HostValue::map_from_entries(entries))
    }
}

impl<V: FromValue> FromValue for BTreeMap<String, V> {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Map(entries) => {
                let mut out = Self::new();
                for (k, v) in entries {
                    match k {
                        MapKey::String(s) => {
                            out.insert(s.clone(), V::from_value(v)?);
                        }
                        MapKey::Int(_) => {
                            return Err(ValueConversionError::new("expected String map key"));
                        }
                    }
                }
                Ok(out)
            }
            _ => Err(ValueConversionError::new("expected Map")),
        }
    }
}

impl<V: IntoValue> IntoValue for BTreeMap<i64, V> {
    fn into_value(self) -> Result<HostValue, ValueConversionError> {
        let mut entries = Vec::with_capacity(self.len());
        for (k, v) in self {
            entries.push((MapKey::Int(k), v.into_value()?));
        }
        Ok(HostValue::map_from_entries(entries))
    }
}

impl<V: FromValue> FromValue for BTreeMap<i64, V> {
    fn from_value(value: &HostValue) -> Result<Self, ValueConversionError> {
        match value {
            HostValue::Map(entries) => {
                let mut out = Self::new();
                for (k, v) in entries {
                    match k {
                        MapKey::Int(n) => {
                            out.insert(*n, V::from_value(v)?);
                        }
                        MapKey::String(_) => {
                            return Err(ValueConversionError::new("expected Int map key"));
                        }
                    }
                }
                Ok(out)
            }
            _ => Err(ValueConversionError::new("expected Map")),
        }
    }
}
