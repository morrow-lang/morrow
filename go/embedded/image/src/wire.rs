//! Little-endian encoding of Morrow values shared with `wire.go`.
use alloc::{string::String, vec::Vec};
use morrow_core::{HostValue, MapKey};

pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1)?.first().copied()
    }
    pub fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    pub fn str(&mut self) -> Option<&'a str> {
        let n = self.u32()? as usize;
        core::str::from_utf8(self.take(n)?).ok()
    }
    pub fn values(&mut self, depth: u32) -> Option<Vec<HostValue>> {
        let n = self.u32()?;
        (0..n).map(|_| self.value(depth)).collect()
    }
    pub fn value(&mut self, depth: u32) -> Option<HostValue> {
        let depth = depth.checked_sub(1)?;
        Some(match self.u8()? {
            0 => HostValue::Unit,
            1 => HostValue::Bool(self.u8()? != 0),
            2 => HostValue::Int(self.u64()?.cast_signed()),
            3 => HostValue::float(f64::from_bits(self.u64()?)).ok()?,
            4 => HostValue::String(self.str()?.into()),
            5 => HostValue::List(self.values(depth)?),
            6 => {
                let n = self.u32()?;
                let mut out = Vec::new();
                for _ in 0..n {
                    let key = match self.value(depth)? {
                        HostValue::Int(i) => MapKey::Int(i),
                        HostValue::String(s) => MapKey::String(s),
                        _ => return None,
                    };
                    out.push((key, self.value(depth)?));
                }
                HostValue::Map(out)
            }
            7 => HostValue::Record {
                type_name: self.str()?.into(),
                fields: self.values(depth)?,
            },
            8 => HostValue::Variant {
                type_name: self.str()?.into(),
                variant_name: self.str()?.into(),
                fields: self.values(depth)?,
            },
            _ => return None,
        })
    }
}

fn len(out: &mut Vec<u8>, n: usize) {
    out.extend_from_slice(&u32::try_from(n).unwrap_or(u32::MAX).to_le_bytes());
}
pub fn put_str(out: &mut Vec<u8>, s: &str) {
    len(out, s.len());
    out.extend_from_slice(s.as_bytes());
}
pub fn put_values(out: &mut Vec<u8>, vs: &[HostValue]) {
    len(out, vs.len());
    for v in vs {
        put(out, v);
    }
}
fn put_int(out: &mut Vec<u8>, n: i64) {
    out.push(2);
    out.extend_from_slice(&n.to_le_bytes());
}
fn put_string(out: &mut Vec<u8>, s: &String) {
    out.push(4);
    put_str(out, s);
}
pub fn put(out: &mut Vec<u8>, v: &HostValue) {
    match v {
        HostValue::Unit => out.push(0),
        HostValue::Bool(b) => out.extend_from_slice(&[1, u8::from(*b)]),
        HostValue::Int(n) => put_int(out, *n),
        HostValue::Float(f) => {
            out.push(3);
            out.extend_from_slice(&f.to_bits().to_le_bytes());
        }
        HostValue::String(s) => put_string(out, s),
        HostValue::List(vs) => {
            out.push(5);
            put_values(out, vs);
        }
        HostValue::Map(es) => {
            out.push(6);
            len(out, es.len());
            for (k, v) in es {
                match k {
                    MapKey::Int(n) => put_int(out, *n),
                    MapKey::String(s) => put_string(out, s),
                }
                put(out, v);
            }
        }
        HostValue::Record { type_name, fields } => {
            out.push(7);
            put_str(out, type_name);
            put_values(out, fields);
        }
        HostValue::Variant {
            type_name,
            variant_name,
            fields,
        } => {
            out.push(8);
            put_str(out, type_name);
            put_str(out, variant_name);
            put_values(out, fields);
        }
    }
}
