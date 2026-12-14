use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt::{self, Write as _};

use crate::json::JsonWriter;
use crate::trap::TrapKind;

/// Canonicalize an IEEE `f64` under Morrow's finite-only float contract:
/// rejects NaN and infinities, and normalizes `-0.0` to `+0.0`.
pub fn canonicalize_float(value: f64) -> Result<f64, TrapKind> {
    if !value.is_finite() {
        return Err(TrapKind::FloatNotFinite);
    }
    if value == 0.0 { Ok(0.0) } else { Ok(value) }
}

/// Format a canonical finite `f64` deterministically, ensuring integer-valued
/// floats include a decimal point (`0.0`, `1.0`).
pub fn format_float_canonical(value: f64) -> String {
    let normalized = if value == 0.0 { 0.0 } else { value };
    let mut s = String::new();
    let _ = write!(s, "{normalized}");
    if !s.contains('.') && !s.contains('e') && !s.contains('E') {
        s.push_str(".0");
    }
    s
}

/// Deterministic sorted map key (`Int` or `String`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum MapKey {
    Int(i64),
    String(String),
}

impl PartialOrd for MapKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for MapKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Int(a), Self::Int(b)) => a.cmp(b),
            (Self::String(a), Self::String(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Int(_), Self::String(_)) => Ordering::Less,
            (Self::String(_), Self::Int(_)) => Ordering::Greater,
        }
    }
}

/// Owned value tree passed across the host / VM boundary.
#[derive(Debug, Clone)]
pub enum HostValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    List(Vec<Self>),
    /// Sorted by `MapKey` with unique keys.
    Map(Vec<(MapKey, Self)>),
    Record {
        type_name: String,
        fields: Vec<Self>,
    },
    Variant {
        type_name: String,
        variant_name: String,
        fields: Vec<Self>,
    },
}

impl PartialEq for HostValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unit, Self::Unit) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::Int(a), Self::Int(b)) => a == b,
            (Self::Float(a), Self::Float(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::List(a), Self::List(b)) => a == b,
            (Self::Map(a), Self::Map(b)) => a == b,
            (
                Self::Record {
                    type_name: ta,
                    fields: fa,
                },
                Self::Record {
                    type_name: tb,
                    fields: fb,
                },
            ) => ta == tb && fa == fb,
            (
                Self::Variant {
                    type_name: ta,
                    variant_name: va,
                    fields: fa,
                },
                Self::Variant {
                    type_name: tb,
                    variant_name: vb,
                    fields: fb,
                },
            ) => ta == tb && va == vb && fa == fb,
            _ => false,
        }
    }
}

impl Eq for HostValue {}

impl HostValue {
    /// Construct a finite normalized float `HostValue`.
    pub fn float(v: f64) -> Result<Self, TrapKind> {
        canonicalize_float(v).map(Self::Float)
    }

    /// Construct a canonical sorted `HostValue::Map` (later duplicate keys win).
    pub fn map_from_entries(mut entries: Vec<(MapKey, Self)>) -> Self {
        // Stable sort preserves insertion order within each key. dedup_by passes
        // the later item first and keeps the earlier slot.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.dedup_by(|later, earlier| {
            if later.0 != earlier.0 {
                return false;
            }
            core::mem::swap(&mut earlier.1, &mut later.1);
            true
        });
        Self::Map(entries)
    }

    /// Format this value in Morrow's canonical printable form (used by CLI & conformance).
    pub fn format_canonical(&self) -> String {
        let mut out = String::new();
        self.write_canonical(&mut out);
        out
    }

    fn write_canonical(&self, out: &mut String) {
        match self {
            Self::Unit => out.push_str("()"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Float(f) => out.push_str(&format_float_canonical(*f)),
            Self::String(s) => {
                let mut jw = JsonWriter::new();
                jw.push_str(s);
                out.push_str(jw.as_str());
            }
            Self::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_canonical(out);
                }
                out.push(']');
            }
            Self::Map(entries) => {
                if entries.is_empty() {
                    out.push_str("[:]");
                } else {
                    out.push('[');
                    for (i, (k, v)) in entries.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        match k {
                            MapKey::Int(n) => {
                                let _ = write!(out, "{n}");
                            }
                            MapKey::String(s) => {
                                let mut jw = JsonWriter::new();
                                jw.push_str(s);
                                out.push_str(jw.as_str());
                            }
                        }
                        out.push_str(": ");
                        v.write_canonical(out);
                    }
                    out.push(']');
                }
            }
            Self::Record { type_name, fields } => {
                out.push_str(type_name);
                out.push('(');
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    field.write_canonical(out);
                }
                out.push(')');
            }
            Self::Variant {
                type_name,
                variant_name,
                fields,
            } => {
                if type_name != "Option" && type_name != "Result" {
                    out.push_str(type_name);
                    out.push_str("::");
                }
                out.push_str(variant_name);
                if !fields.is_empty() {
                    out.push('(');
                    for (i, field) in fields.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        field.write_canonical(out);
                    }
                    out.push(')');
                }
            }
        }
    }

    /// Write canonical JSON representation of a `HostValue`.
    pub fn write_json(&self, w: &mut JsonWriter) {
        match self {
            Self::Unit => w.push_null(),
            Self::Bool(b) => w.push_bool(*b),
            Self::Int(n) => w.push_i64(*n),
            Self::Float(f) => w.push_raw(&format_float_canonical(*f)),
            Self::String(s) => w.push_str(s),
            Self::List(items) => {
                w.push_char('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    item.write_json(w);
                }
                w.push_char(']');
            }
            Self::Map(entries) => {
                w.push_raw("{\"$map\":[");
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    w.push_char('[');
                    match k {
                        MapKey::Int(n) => w.push_i64(*n),
                        MapKey::String(s) => w.push_str(s),
                    }
                    w.push_char(',');
                    v.write_json(w);
                    w.push_char(']');
                }
                w.push_raw("]}");
            }
            Self::Record { type_name, fields } => {
                w.push_raw("{\"$record\":");
                w.push_str(type_name);
                w.push_raw(",\"fields\":[");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    f.write_json(w);
                }
                w.push_raw("]}");
            }
            Self::Variant {
                type_name,
                variant_name,
                fields,
            } => {
                w.push_raw("{\"$variant\":");
                w.push_str(variant_name);
                w.push_raw(",\"type\":");
                w.push_str(type_name);
                w.push_raw(",\"fields\":[");
                for (i, f) in fields.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    f.write_json(w);
                }
                w.push_raw("]}");
            }
        }
    }
}

/// Error returned by a host callback to trigger a `HostError` trap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError {
    pub message: String,
}

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
