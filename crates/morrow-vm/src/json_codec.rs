//! Deterministic typed JSON codec behind `Op::JsonDecode` and `Op::JsonEncode`.
//!
//! # Mapping
//!
//! | Morrow type | JSON |
//! | --- | --- |
//! | `Unit` | `null` |
//! | `Bool` | `true` / `false` |
//! | `Int` | integer token (no fraction or exponent) within `i64` range |
//! | `Float` | any number, canonicalized (`-0.0` becomes `0.0`; non-finite is an error) |
//! | `String` | string |
//! | `List<T>` | array |
//! | `Map<String, V>` | object, keys in UTF-8 byte order |
//! | `Map<Int, V>` | object whose keys are canonical decimal integers, in numeric order |
//! | `Option<T>` | `null` for `None`, otherwise the JSON of `T` |
//! | `Result<T, E>` | `{"Ok": t}` or `{"Err": e}` |
//! | record | object with fields in declaration order |
//! | enum | `"Variant"`, `{"Variant": v}`, or `{"Variant": [a, b]}` by payload arity |
//!
//! Decoding is a strict RFC 8259 recursive descent bounded by `MAX_TYPE_DEPTH`. It rejects
//! trailing characters, duplicate keys (compared after unescaping), lone UTF-16 surrogates,
//! and numbers outside the target type. Unknown record fields are skipped after a syntax-only
//! scan; missing `Option` fields default to `None`.
//!
//! # Fuel
//!
//! - Decode: `json_decode_base_fuel(input_len)` up front, `alloc_fuel` for every object
//!   created, the number of candidate names for every record field or variant name lookup,
//!   and `sort_fuel(members, key_bytes)` for the duplicate-key check of every object.
//! - Encode: `work_fuel(output_len)` plus the allocation of the output string. Output is
//!   produced incrementally and the run traps as soon as the partial output is no longer
//!   affordable, so shared subtrees cannot force unbounded native work.

use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt::Write as _;

use morrow_bytecode::Program;
use morrow_core::costs::{
    alloc_fuel, json_decode_base_fuel, sort_fuel, string_logical_bytes, work_fuel,
};
use morrow_core::json::JsonWriter;
use morrow_core::limits::MAX_TYPE_DEPTH;
use morrow_core::{
    MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, TrapKind, TypeDef, TypeRef, canonicalize_float,
    format_float_canonical,
};

use crate::builtins::{
    alloc_owning, ensure_alloc, len_u64, new_string, none, release_all, some_owned,
};
use crate::heap::{Heap, HeapObj, Meter, Value};

// ---------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------

/// Decode failure: either a JSON-level error reported to the script as `Result::Err`, or a
/// VM trap (fuel, memory, malformed bytecode).
enum DErr {
    Json(String),
    Trap(TrapKind),
}

impl From<TrapKind> for DErr {
    fn from(kind: TrapKind) -> Self {
        Self::Trap(kind)
    }
}

type DResult<T> = Result<T, DErr>;

/// Location segment used to build `$.a[1].b` style paths in error messages.
#[derive(Clone, Copy)]
enum Seg {
    /// Raw (still escaped) key text between the quotes, as a byte range of the input.
    Key(usize, usize),
    Index(usize),
}

/// Decode the JSON text in the string `input` as `ty` and return an owned
/// `Result<ty, String>` value. Does not release `input`.
pub(super) fn decode(
    program: &Program,
    heap: &mut Heap,
    input: Value,
    ty: &TypeRef,
) -> Result<Value, TrapKind> {
    let len = heap.str_ref(input, program)?.len();
    heap.meter
        .charge_fuel(json_decode_base_fuel(len_u64(len)))?;
    // Constant strings live in the program and can be borrowed; heap strings are copied so
    // the arena can be mutated while decoding.
    let owned: String;
    let text: &str = if let Value::ConstStr(_) = input {
        program_str(program, input)?
    } else {
        owned = String::from(heap.str_ref(input, program)?);
        &owned
    };
    let decoded = {
        let mut d = Decoder {
            text,
            bytes: text.as_bytes(),
            pos: 0,
            program,
            heap,
            path: Vec::new(),
        };
        d.document(ty)
    };
    match decoded {
        Ok(v) => wrap_result(heap, 0, v),
        Err(DErr::Json(msg)) => {
            let s = new_string(heap, &msg)?;
            wrap_result(heap, 1, s)
        }
        Err(DErr::Trap(kind)) => Err(kind),
    }
}

fn program_str(program: &Program, v: Value) -> Result<&str, TrapKind> {
    match v {
        Value::ConstStr(id) => program
            .strings
            .get(usize::try_from(id).map_err(|_| TrapKind::BadBytecode)?)
            .map(String::as_str)
            .ok_or(TrapKind::BadBytecode),
        _ => Err(TrapKind::BadBytecode),
    }
}

fn wrap_result(heap: &mut Heap, variant_idx: u8, v: Value) -> Result<Value, TrapKind> {
    alloc_owning(
        heap,
        HeapObj::Variant {
            type_id: RESULT_TYPE_ID.0,
            variant_idx,
            fields: alloc::vec![v],
        },
    )
}

struct Decoder<'s, 'p, 'h> {
    text: &'s str,
    bytes: &'s [u8],
    pos: usize,
    program: &'p Program,
    heap: &'h mut Heap,
    path: Vec<Seg>,
}

const fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r')
}

/// Ordering of map keys during decode (`Int` keys compare numerically).
#[derive(Clone, Copy)]
enum KeyKind {
    Str,
    Int,
}

impl Decoder<'_, '_, '_> {
    // -----------------------------------------------------------------------------------
    // Errors and paths
    // -----------------------------------------------------------------------------------

    fn path_string(&self) -> String {
        let mut out = String::from("$");
        for seg in &self.path {
            match *seg {
                Seg::Key(start, end) => {
                    out.push('.');
                    out.push_str(self.text.get(start..end).unwrap_or("?"));
                }
                Seg::Index(i) => {
                    let _ = write!(out, "[{i}]");
                }
            }
        }
        out
    }

    fn syntax(&self, what: &str) -> DErr {
        DErr::Json(alloc::format!(
            "{}: invalid JSON at byte {}: {what}",
            self.path_string(),
            self.pos
        ))
    }

    fn schema(&self, what: &str) -> DErr {
        DErr::Json(alloc::format!("{}: {what}", self.path_string()))
    }

    /// Error for a value of the wrong JSON kind (or a syntax error if no value starts here).
    fn mismatch(&self, ty: &TypeRef) -> DErr {
        let found = match self.peek() {
            Some(b'{') => "object",
            Some(b'[') => "array",
            Some(b'"') => "string",
            Some(b't' | b'f') => "boolean",
            Some(b'n') => "null",
            Some(b'-' | b'0'..=b'9') => "number",
            None => return self.syntax("unexpected end of input"),
            Some(_) => return self.syntax("expected a JSON value"),
        };
        self.schema(&alloc::format!(
            "expected {}, found {found}",
            ty.display_with(&self.program.types)
        ))
    }

    // -----------------------------------------------------------------------------------
    // Lexing
    // -----------------------------------------------------------------------------------

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    const fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(is_ws) {
            self.bump();
        }
    }

    fn expect(&mut self, b: u8, what: &str) -> DResult<()> {
        self.skip_ws();
        if self.peek() == Some(b) {
            self.bump();
            Ok(())
        } else {
            Err(self.syntax(what))
        }
    }

    /// Consume `lit` if the input continues with it.
    fn literal(&mut self, lit: &[u8]) -> bool {
        let end = self.pos.saturating_add(lit.len());
        if self.bytes.get(self.pos..end) == Some(lit) {
            self.pos = end;
            true
        } else {
            false
        }
    }

    /// Consume one of `true`, `false`, `null` or report a syntax error.
    fn keyword(&mut self) -> DResult<()> {
        if self.literal(b"true") || self.literal(b"false") || self.literal(b"null") {
            Ok(())
        } else {
            Err(self.syntax("invalid literal"))
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.bump();
        }
        self.pos.saturating_sub(start)
    }

    /// Scan a number token. Returns its byte range and whether it is a plain integer.
    fn number(&mut self) -> DResult<(usize, usize, bool)> {
        let start = self.pos;
        let mut integer = true;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        match self.peek() {
            Some(b'0') => self.bump(),
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.syntax("invalid number")),
        }
        if self.peek() == Some(b'.') {
            integer = false;
            self.bump();
            if self.digits() == 0 {
                return Err(self.syntax("expected digits after the decimal point"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            integer = false;
            self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.bump();
            }
            if self.digits() == 0 {
                return Err(self.syntax("expected digits in the exponent"));
            }
        }
        Ok((start, self.pos, integer))
    }

    fn hex4(&mut self) -> DResult<u32> {
        let mut v = 0u32;
        for _ in 0..4 {
            let d = self
                .peek()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or_else(|| self.syntax("invalid \\u escape"))?;
            v = (v << 4) | d;
            self.bump();
        }
        Ok(v)
    }

    fn escape(&mut self) -> DResult<char> {
        let Some(e) = self.peek() else {
            return Err(self.syntax("unterminated string"));
        };
        self.bump();
        let c = match e {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => {
                let hi = self.hex4()?;
                let code = if (0xD800..0xDC00).contains(&hi) {
                    if !self.literal(b"\\u") {
                        return Err(self.syntax("lone UTF-16 surrogate"));
                    }
                    let lo = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&lo) {
                        return Err(self.syntax("lone UTF-16 surrogate"));
                    }
                    0x1_0000u32.saturating_add(((hi & 0x3FF) << 10) | (lo & 0x3FF))
                } else if (0xDC00..0xE000).contains(&hi) {
                    return Err(self.syntax("lone UTF-16 surrogate"));
                } else {
                    hi
                };
                char::from_u32(code).ok_or_else(|| self.syntax("invalid \\u escape"))?
            }
            _ => return Err(self.syntax("invalid escape")),
        };
        Ok(c)
    }

    /// Scan a string starting at `"`. Appends the unescaped text to `out` if given and
    /// returns the raw byte range between the quotes.
    fn string(&mut self, mut out: Option<&mut String>) -> DResult<(usize, usize)> {
        if self.peek() != Some(b'"') {
            return Err(self.syntax("expected a string"));
        }
        self.bump();
        let start = self.pos;
        let mut run = self.pos;
        loop {
            let Some(b) = self.peek() else {
                return Err(self.syntax("unterminated string"));
            };
            match b {
                b'"' | b'\\' => {
                    if let Some(buf) = out.as_deref_mut() {
                        // Both delimiters are ASCII, so `run..pos` is on char boundaries.
                        let piece = self.text.get(run..self.pos).ok_or(TrapKind::BadBytecode)?;
                        buf.push_str(piece);
                    }
                    if b == b'"' {
                        let end = self.pos;
                        self.bump();
                        return Ok((start, end));
                    }
                    self.bump();
                    let c = self.escape()?;
                    if let Some(buf) = out.as_deref_mut() {
                        buf.push(c);
                    }
                    run = self.pos;
                }
                0x00..=0x1F => return Err(self.syntax("control character in string")),
                _ => self.bump(),
            }
        }
    }

    // -----------------------------------------------------------------------------------
    // Typed decoding
    // -----------------------------------------------------------------------------------

    fn document(&mut self, ty: &TypeRef) -> DResult<Value> {
        let v = self.value(ty, 0)?;
        self.skip_ws();
        if self.pos < self.bytes.len() {
            self.heap.release(v);
            return Err(self.syntax("trailing characters after the JSON value"));
        }
        Ok(v)
    }

    fn value(&mut self, ty: &TypeRef, depth: u32) -> DResult<Value> {
        if depth > MAX_TYPE_DEPTH {
            return Err(self.schema(&alloc::format!(
                "nesting exceeds the maximum depth of {MAX_TYPE_DEPTH}"
            )));
        }
        self.skip_ws();
        let next = depth.saturating_add(1);
        let program = self.program;
        match ty {
            TypeRef::Unit => {
                if self.literal(b"null") {
                    Ok(Value::Unit)
                } else {
                    Err(self.mismatch(ty))
                }
            }
            TypeRef::Bool => {
                if self.literal(b"true") {
                    Ok(Value::Bool(true))
                } else if self.literal(b"false") {
                    Ok(Value::Bool(false))
                } else {
                    Err(self.mismatch(ty))
                }
            }
            TypeRef::Int | TypeRef::Float => self.number_value(ty),
            TypeRef::String => {
                if self.peek() != Some(b'"') {
                    return Err(self.mismatch(ty));
                }
                let mut s = String::new();
                self.string(Some(&mut s))?;
                Ok(new_string(self.heap, &s)?)
            }
            TypeRef::List(inner) => self.list(ty, inner, next),
            TypeRef::Map(key_ty, val_ty) => self.map(ty, *key_ty, val_ty, next),
            TypeRef::Option(inner) => {
                if self.literal(b"null") {
                    return Ok(none());
                }
                let v = self.value(inner, next)?;
                Ok(some_owned(self.heap, v)?)
            }
            TypeRef::Result(ok, err) => {
                let variants: [(&str, &[TypeRef]); 2] = [
                    ("Ok", core::slice::from_ref(ok.as_ref())),
                    ("Err", core::slice::from_ref(err.as_ref())),
                ];
                self.tagged(ty, RESULT_TYPE_ID.0, &variants, next)
            }
            TypeRef::Record(id) => match program.types.get(*id) {
                Some(TypeDef::Record { fields, .. }) => {
                    let defs: Vec<(&str, &TypeRef)> =
                        fields.iter().map(|f| (f.name.as_str(), &f.ty)).collect();
                    self.record(ty, id.0, &defs, next)
                }
                _ => Err(TrapKind::BadBytecode.into()),
            },
            TypeRef::Enum(id) => match program.types.get(*id) {
                Some(TypeDef::Enum { variants, .. }) => {
                    self.heap.meter.charge_fuel(len_u64(variants.len()))?;
                    let specs: Vec<(&str, &[TypeRef])> = variants
                        .iter()
                        .map(|v| (v.name.as_str(), v.payload.as_slice()))
                        .collect();
                    self.tagged(ty, id.0, &specs, next)
                }
                _ => Err(TrapKind::BadBytecode.into()),
            },
        }
    }

    fn number_value(&mut self, ty: &TypeRef) -> DResult<Value> {
        if !matches!(self.peek(), Some(b'-' | b'0'..=b'9')) {
            return Err(self.mismatch(ty));
        }
        let (start, end, integer) = self.number()?;
        let tok = self.text.get(start..end).ok_or(TrapKind::BadBytecode)?;
        if matches!(ty, TypeRef::Int) {
            if !integer {
                return Err(self.schema("expected Int, found a number with a fraction or exponent"));
            }
            return tok
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|_| self.schema("integer out of range for Int"));
        }
        tok.parse::<f64>()
            .ok()
            .and_then(|f| canonicalize_float(f).ok())
            .map(Value::Float)
            .ok_or_else(|| self.schema("number out of range for Float"))
    }

    fn list(&mut self, ty: &TypeRef, inner: &TypeRef, depth: u32) -> DResult<Value> {
        if self.peek() != Some(b'[') {
            return Err(self.mismatch(ty));
        }
        self.bump();
        let mut items: Vec<Value> = Vec::new();
        if let Err(e) = self.list_items(inner, depth, &mut items) {
            release_all(self.heap, &items);
            return Err(e);
        }
        Ok(alloc_owning(self.heap, HeapObj::List(items))?)
    }

    fn list_items(&mut self, inner: &TypeRef, depth: u32, items: &mut Vec<Value>) -> DResult<()> {
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(());
        }
        loop {
            self.path.push(Seg::Index(items.len()));
            let v = self.value(inner, depth);
            self.path.pop();
            items.push(v?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.bump(),
                Some(b']') => {
                    self.bump();
                    return Ok(());
                }
                _ => return Err(self.syntax("expected `,` or `]`")),
            }
        }
    }

    /// Iterate the members of an object whose `{` is the current byte. For each member the
    /// key is scanned and `member` is called positioned before the value.
    fn object(
        &mut self,
        mut member: impl FnMut(&mut Self, String, (usize, usize)) -> DResult<()>,
    ) -> DResult<()> {
        self.bump();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(());
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.syntax("expected a string key"));
            }
            let mut key = String::new();
            let raw = self.string(Some(&mut key))?;
            self.expect(b':', "expected `:`")?;
            self.path.push(Seg::Key(raw.0, raw.1));
            let r = member(self, key, raw);
            self.path.pop();
            r?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.bump(),
                Some(b'}') => {
                    self.bump();
                    return Ok(());
                }
                _ => return Err(self.syntax("expected `,` or `}`")),
            }
        }
    }

    /// Charge and run the duplicate-key check for the keys of one object.
    fn check_unique(&mut self, keys: &mut [String]) -> DResult<()> {
        let total = keys
            .iter()
            .fold(0u64, |acc, k| acc.saturating_add(len_u64(k.len())));
        self.heap
            .meter
            .charge_fuel(sort_fuel(len_u64(keys.len()), total))?;
        keys.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for pair in keys.windows(2) {
            if let [a, b] = pair
                && a == b
            {
                return Err(self.schema(&alloc::format!("duplicate key `{a}`")));
            }
        }
        Ok(())
    }

    fn map(
        &mut self,
        ty: &TypeRef,
        key_ty: MapKeyType,
        val_ty: &TypeRef,
        depth: u32,
    ) -> DResult<Value> {
        if self.peek() != Some(b'{') {
            return Err(self.mismatch(ty));
        }
        let mut entries: Vec<(String, Value)> = Vec::new();
        let parsed = self.object(|d, key, _| {
            let v = d.value(val_ty, depth)?;
            entries.push((key, v));
            Ok(())
        });
        let kind = match key_ty {
            MapKeyType::String => KeyKind::Str,
            MapKeyType::Int => KeyKind::Int,
        };
        match parsed.and_then(|()| self.finish_map(kind, &mut entries)) {
            Ok(v) => Ok(v),
            Err(e) => {
                for &(_, v) in &entries {
                    self.heap.release(v);
                }
                Err(e)
            }
        }
    }

    /// Sort, deduplicate, and allocate decoded map entries. On success `entries` is drained
    /// (ownership moved into the map); on failure the values left in it are still owned.
    fn finish_map(&mut self, kind: KeyKind, entries: &mut Vec<(String, Value)>) -> DResult<Value> {
        let mut int_keys: Vec<i64> = Vec::new();
        if matches!(kind, KeyKind::Int) {
            for (k, _) in entries.iter() {
                let n = k
                    .parse::<i64>()
                    .ok()
                    .filter(|n| alloc::format!("{n}") == *k)
                    .ok_or_else(|| {
                        self.schema(&alloc::format!("map key `{k}` is not a canonical Int"))
                    })?;
                int_keys.push(n);
            }
        }
        let total = entries
            .iter()
            .fold(0u64, |acc, (k, _)| acc.saturating_add(len_u64(k.len())));
        self.heap
            .meter
            .charge_fuel(sort_fuel(len_u64(entries.len()), total))?;
        let mut order: Vec<usize> = (0..entries.len()).collect();
        let key_at = |i: usize| entries.get(i).map_or(&[][..], |(k, _)| k.as_bytes());
        let int_at = |i: usize| int_keys.get(i).copied().unwrap_or(0);
        let cmp = |a: usize, b: usize| match kind {
            KeyKind::Str => key_at(a).cmp(key_at(b)),
            KeyKind::Int => int_at(a).cmp(&int_at(b)),
        };
        order.sort_by(|&a, &b| cmp(a, b));
        for pair in order.windows(2) {
            if let [a, b] = *pair
                && cmp(a, b) == Ordering::Equal
            {
                let k = entries.get(a).map_or("", |(k, _)| k.as_str());
                return Err(self.schema(&alloc::format!("duplicate key `{k}`")));
            }
        }
        // Allocate keys in sorted order; values move into `pairs` only once all keys exist.
        let mut keys: Vec<Value> = Vec::with_capacity(order.len());
        for &i in &order {
            let key = match kind {
                KeyKind::Int => Ok(Value::Int(int_at(i))),
                KeyKind::Str => {
                    let k = entries.get(i).map_or("", |(k, _)| k.as_str());
                    new_string(self.heap, k)
                }
            };
            match key {
                Ok(k) => keys.push(k),
                Err(kind) => {
                    release_all(self.heap, &keys);
                    return Err(kind.into());
                }
            }
        }
        let mut pairs: Vec<(Value, Value)> = Vec::with_capacity(order.len());
        for (&i, &k) in order.iter().zip(&keys) {
            let v = entries.get(i).map_or(Value::Unit, |&(_, v)| v);
            pairs.push((k, v));
        }
        entries.clear();
        Ok(alloc_owning(self.heap, HeapObj::Map(pairs))?)
    }

    fn record(
        &mut self,
        ty: &TypeRef,
        type_id: u16,
        defs: &[(&str, &TypeRef)],
        depth: u32,
    ) -> DResult<Value> {
        if self.peek() != Some(b'{') {
            return Err(self.mismatch(ty));
        }
        let mut slots: Vec<Option<Value>> = alloc::vec![None; defs.len()];
        let mut keys: Vec<String> = Vec::new();
        let lookup_fuel = len_u64(defs.len()).max(1);
        let parsed = self.object(|d, key, _| {
            d.heap.meter.charge_fuel(lookup_fuel)?;
            let found = defs.iter().position(|(name, _)| *name == key);
            keys.push(key);
            match found {
                Some(i) => {
                    let field_ty = defs.get(i).map(|&(_, t)| t).ok_or(TrapKind::BadBytecode)?;
                    let v = d.value(field_ty, depth)?;
                    let slot = slots.get_mut(i).ok_or(TrapKind::BadBytecode)?;
                    if let Some(old) = slot.replace(v) {
                        d.heap.release(old);
                    }
                    Ok(())
                }
                None => d.skip_value(depth),
            }
        });
        let built = parsed
            .and_then(|()| self.check_unique(&mut keys))
            .and_then(|()| self.fill_missing(defs, &mut slots));
        if let Err(e) = built {
            for v in slots.iter().flatten() {
                self.heap.release(*v);
            }
            return Err(e);
        }
        let fields: Vec<Value> = slots
            .into_iter()
            .map(|v| v.unwrap_or(Value::Unit))
            .collect();
        Ok(alloc_owning(
            self.heap,
            HeapObj::Record { type_id, fields },
        )?)
    }

    fn fill_missing(&self, defs: &[(&str, &TypeRef)], slots: &mut [Option<Value>]) -> DResult<()> {
        for (slot, (name, ty)) in slots.iter_mut().zip(defs) {
            if slot.is_none() {
                if matches!(ty, TypeRef::Option(_)) {
                    *slot = Some(none());
                } else {
                    return Err(self.schema(&alloc::format!("missing field `{name}`")));
                }
            }
        }
        Ok(())
    }

    /// Decode an enum-like value: `"Name"` for payload-free variants, otherwise an object
    /// with exactly one `Name` key holding the payload (an array when it has several).
    fn tagged(
        &mut self,
        ty: &TypeRef,
        type_id: u16,
        variants: &[(&str, &[TypeRef])],
        depth: u32,
    ) -> DResult<Value> {
        match self.peek() {
            Some(b'"') => {
                let mut name = String::new();
                self.string(Some(&mut name))?;
                let (variant_idx, payload) = self.find_variant(variants, &name)?;
                if !payload.is_empty() {
                    return Err(self.schema(&alloc::format!(
                        "variant `{name}` has a payload; expected an object"
                    )));
                }
                Ok(Value::EmptyVariant {
                    type_id,
                    variant_idx,
                })
            }
            Some(b'{') => {
                let mut out: Option<Value> = None;
                let mut seen = 0usize;
                let parsed = self.object(|d, name, _| {
                    seen = seen.saturating_add(1);
                    if seen > 1 {
                        return Err(d.schema("expected exactly one variant key"));
                    }
                    let (variant_idx, payload) = d.find_variant(variants, &name)?;
                    if payload.is_empty() {
                        return Err(d.schema(&alloc::format!(
                            "variant `{name}` has no payload; expected a string"
                        )));
                    }
                    out = Some(d.variant_payload(type_id, variant_idx, payload, depth)?);
                    Ok(())
                });
                match (parsed, out) {
                    (Ok(()), Some(v)) => Ok(v),
                    (Ok(()), None) => Err(self.schema("expected exactly one variant key")),
                    (Err(e), out) => {
                        if let Some(v) = out {
                            self.heap.release(v);
                        }
                        Err(e)
                    }
                }
            }
            _ => Err(self.mismatch(ty)),
        }
    }

    fn find_variant<'v>(
        &self,
        variants: &[(&str, &'v [TypeRef])],
        name: &str,
    ) -> DResult<(u8, &'v [TypeRef])> {
        let pos = variants
            .iter()
            .position(|(n, _)| *n == name)
            .ok_or_else(|| self.schema(&alloc::format!("unknown variant `{name}`")))?;
        let idx = u8::try_from(pos).map_err(|_| TrapKind::BadBytecode)?;
        let payload = variants.get(pos).map_or(&[][..], |&(_, p)| p);
        Ok((idx, payload))
    }

    fn variant_payload(
        &mut self,
        type_id: u16,
        variant_idx: u8,
        payload: &[TypeRef],
        depth: u32,
    ) -> DResult<Value> {
        let mut fields: Vec<Value> = Vec::with_capacity(payload.len());
        let result = if let [single] = payload {
            self.value(single, depth).map(|v| fields.push(v))
        } else {
            self.payload_array(payload, depth, &mut fields)
        };
        if let Err(e) = result {
            release_all(self.heap, &fields);
            return Err(e);
        }
        Ok(alloc_owning(
            self.heap,
            HeapObj::Variant {
                type_id,
                variant_idx,
                fields,
            },
        )?)
    }

    fn payload_array(
        &mut self,
        payload: &[TypeRef],
        depth: u32,
        fields: &mut Vec<Value>,
    ) -> DResult<()> {
        self.skip_ws();
        if self.peek() != Some(b'[') {
            return Err(self.schema(&alloc::format!(
                "expected an array of {} payload values",
                payload.len()
            )));
        }
        self.bump();
        let arity_error = |d: &Self| {
            d.schema(&alloc::format!(
                "expected exactly {} payload values",
                payload.len()
            ))
        };
        for (i, ty) in payload.iter().enumerate() {
            if i > 0 {
                self.skip_ws();
                if self.peek() == Some(b']') {
                    return Err(arity_error(self));
                }
                self.expect(b',', "expected `,`")?;
            }
            self.path.push(Seg::Index(i));
            let v = self.value(ty, depth);
            self.path.pop();
            fields.push(v?);
        }
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            Ok(())
        } else {
            Err(arity_error(self))
        }
    }

    // -----------------------------------------------------------------------------------
    // Skipping unknown values (syntax-only, iterative, depth-bounded)
    // -----------------------------------------------------------------------------------

    /// Scan the start of a value. Returns `Some(open)` if it opened a non-empty container
    /// (`open` is `[` or `{`), `None` if a complete value was consumed.
    fn skip_start(&mut self, depth: u32, open: usize) -> DResult<Option<u8>> {
        self.skip_ws();
        match self.peek() {
            Some(c @ (b'[' | b'{')) => {
                let level = depth.saturating_add(u32::try_from(open).unwrap_or(u32::MAX));
                if level > MAX_TYPE_DEPTH {
                    return Err(self.schema(&alloc::format!(
                        "nesting exceeds the maximum depth of {MAX_TYPE_DEPTH}"
                    )));
                }
                self.bump();
                self.skip_ws();
                let close = if c == b'[' { b']' } else { b'}' };
                if self.peek() == Some(close) {
                    self.bump();
                    return Ok(None);
                }
                if c == b'{' {
                    self.skip_key()?;
                }
                Ok(Some(c))
            }
            Some(b'"') => self.string(None).map(|_| None),
            Some(b't' | b'f' | b'n') => self.keyword().map(|()| None),
            Some(b'-' | b'0'..=b'9') => self.number().map(|_| None),
            None => Err(self.syntax("unexpected end of input")),
            Some(_) => Err(self.syntax("expected a JSON value")),
        }
    }

    fn skip_key(&mut self) -> DResult<()> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            return Err(self.syntax("expected a string key"));
        }
        self.string(None)?;
        self.expect(b':', "expected `:`")
    }

    fn skip_value(&mut self, depth: u32) -> DResult<()> {
        let mut open: Vec<u8> = Vec::new();
        loop {
            if let Some(c) = self.skip_start(depth, open.len())? {
                open.push(c);
                continue;
            }
            // A value just ended: close containers or move to the next element.
            loop {
                let Some(&top) = open.last() else {
                    return Ok(());
                };
                self.skip_ws();
                match (top, self.peek()) {
                    (b'[', Some(b',')) => {
                        self.bump();
                        break;
                    }
                    (b'{', Some(b',')) => {
                        self.bump();
                        self.skip_key()?;
                        break;
                    }
                    (b'[', Some(b']')) | (b'{', Some(b'}')) => {
                        self.bump();
                        open.pop();
                    }
                    (b'[', _) => return Err(self.syntax("expected `,` or `]`")),
                    _ => return Err(self.syntax("expected `,` or `}`")),
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------------------

enum EErr {
    Trap(TrapKind),
    /// The partial output is already too large to pay for.
    Unaffordable,
}

impl From<TrapKind> for EErr {
    fn from(kind: TrapKind) -> Self {
        Self::Trap(kind)
    }
}

/// Charge `work_fuel(len)` and check the output string allocation of `len` bytes.
fn charge_output(heap: &mut Heap, len: usize) -> Result<(), TrapKind> {
    heap.meter.charge_fuel(work_fuel(len_u64(len)))?;
    ensure_alloc(heap, string_logical_bytes(len_u64(len)))
}

fn affordable(meter: Meter, len: usize) -> bool {
    let mut probe = meter;
    let bytes = string_logical_bytes(len_u64(len));
    probe.charge_fuel(work_fuel(len_u64(len))).is_ok()
        && probe.charge_fuel(alloc_fuel(bytes)).is_ok()
        && probe.reserve_mem(bytes).is_ok()
}

/// Encode `val` (typed `ty`) as canonical compact JSON into a new string. Does not release
/// `val`.
pub(super) fn encode(
    program: &Program,
    heap: &mut Heap,
    val: Value,
    ty: &TypeRef,
) -> Result<Value, TrapKind> {
    let (result, out) = {
        let meter = heap.meter;
        let mut enc = Encoder {
            program,
            heap: &*heap,
            meter,
            w: JsonWriter::new(),
        };
        let r = enc.value(val, ty, 0);
        (r, enc.w.into_string())
    };
    match result {
        Ok(()) => {}
        Err(EErr::Trap(kind)) => return Err(kind),
        Err(EErr::Unaffordable) => {
            // The probe ran on an identical meter, so this charge fails the same way.
            charge_output(heap, out.len())?;
            return Err(TrapKind::OutOfMemory);
        }
    }
    charge_output(heap, out.len())?;
    heap.alloc_string(out)
}

struct Encoder<'a> {
    program: &'a Program,
    heap: &'a Heap,
    meter: Meter,
    w: JsonWriter,
}

impl Encoder<'_> {
    fn check(&self) -> Result<(), EErr> {
        if affordable(self.meter, self.w.as_str().len()) {
            Ok(())
        } else {
            Err(EErr::Unaffordable)
        }
    }

    #[allow(clippy::too_many_lines)] // one arm per `TypeRef` shape keeps the mapping auditable
    fn value(&mut self, val: Value, ty: &TypeRef, depth: u32) -> Result<(), EErr> {
        if depth > MAX_TYPE_DEPTH {
            return Err(crate::host::value_depth_trap(self.program).into());
        }
        let next = depth.saturating_add(1);
        let program = self.program;
        let heap = self.heap;
        match (ty, val) {
            (TypeRef::Unit, Value::Unit) => self.w.push_null(),
            (TypeRef::Bool, Value::Bool(b)) => self.w.push_bool(b),
            (TypeRef::Int, Value::Int(n)) => self.w.push_i64(n),
            (TypeRef::Float, Value::Float(f)) => {
                let f = canonicalize_float(f)?;
                self.w.push_raw(&format_float_canonical(f));
            }
            (TypeRef::String, _) => self.w.push_str(heap.str_ref(val, program)?),
            (TypeRef::List(inner), _) => {
                let HeapObj::List(items) = obj(heap, val)? else {
                    return Err(TrapKind::BadBytecode.into());
                };
                self.w.push_char('[');
                for (i, &item) in items.iter().enumerate() {
                    if i > 0 {
                        self.w.push_char(',');
                    }
                    self.value(item, inner, next)?;
                }
                self.w.push_char(']');
            }
            (TypeRef::Map(key_ty, val_ty), _) => {
                let HeapObj::Map(entries) = obj(heap, val)? else {
                    return Err(TrapKind::BadBytecode.into());
                };
                self.w.push_char('{');
                for (i, &(k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        self.w.push_char(',');
                    }
                    match (key_ty, k) {
                        (MapKeyType::Int, Value::Int(n)) => {
                            self.w.push_str(&alloc::format!("{n}"));
                        }
                        (MapKeyType::String, _) => self.w.push_str(heap.str_ref(k, program)?),
                        _ => return Err(TrapKind::BadBytecode.into()),
                    }
                    self.w.push_char(':');
                    self.value(v, val_ty, next)?;
                }
                self.w.push_char('}');
            }
            (TypeRef::Option(inner), _) => match val {
                Value::EmptyVariant {
                    type_id,
                    variant_idx: 0,
                } if type_id == OPTION_TYPE_ID.0 => self.w.push_null(),
                _ => {
                    let payload = single_payload(heap, val, OPTION_TYPE_ID.0, 1)?;
                    self.value(payload, inner, next)?;
                }
            },
            (TypeRef::Result(ok, err), _) => {
                let (type_id, variant_idx, fields) = variant(heap, val)?;
                let (name, payload_ty) = match variant_idx {
                    0 => ("Ok", ok.as_ref()),
                    1 => ("Err", err.as_ref()),
                    _ => return Err(TrapKind::BadBytecode.into()),
                };
                let [payload] = fields else {
                    return Err(TrapKind::BadBytecode.into());
                };
                if type_id != RESULT_TYPE_ID.0 {
                    return Err(TrapKind::BadBytecode.into());
                }
                self.w.push_char('{');
                self.w.push_str(name);
                self.w.push_char(':');
                self.value(*payload, payload_ty, next)?;
                self.w.push_char('}');
            }
            (TypeRef::Record(id), _) => {
                let Some(TypeDef::Record { fields: defs, .. }) = program.types.get(*id) else {
                    return Err(TrapKind::BadBytecode.into());
                };
                let HeapObj::Record { type_id, fields } = obj(heap, val)? else {
                    return Err(TrapKind::BadBytecode.into());
                };
                if *type_id != id.0 || fields.len() != defs.len() {
                    return Err(TrapKind::BadBytecode.into());
                }
                self.w.push_char('{');
                for (i, (&field, def)) in fields.iter().zip(defs).enumerate() {
                    if i > 0 {
                        self.w.push_char(',');
                    }
                    self.w.push_str(&def.name);
                    self.w.push_char(':');
                    self.value(field, &def.ty, next)?;
                }
                self.w.push_char('}');
            }
            (TypeRef::Enum(id), _) => {
                let Some(TypeDef::Enum { variants, .. }) = program.types.get(*id) else {
                    return Err(TrapKind::BadBytecode.into());
                };
                let (type_id, variant_idx, fields) = variant(heap, val)?;
                let def = variants
                    .get(usize::from(variant_idx))
                    .ok_or(TrapKind::BadBytecode)?;
                if type_id != id.0 || fields.len() != def.payload.len() {
                    return Err(TrapKind::BadBytecode.into());
                }
                match (fields, def.payload.as_slice()) {
                    ([], _) => self.w.push_str(&def.name),
                    ([field], [field_ty]) => {
                        self.w.push_char('{');
                        self.w.push_str(&def.name);
                        self.w.push_char(':');
                        self.value(*field, field_ty, next)?;
                        self.w.push_char('}');
                    }
                    _ => {
                        self.w.push_char('{');
                        self.w.push_str(&def.name);
                        self.w.push_raw(":[");
                        for (i, (&field, field_ty)) in fields.iter().zip(&def.payload).enumerate() {
                            if i > 0 {
                                self.w.push_char(',');
                            }
                            self.value(field, field_ty, next)?;
                        }
                        self.w.push_raw("]}");
                    }
                }
            }
            _ => return Err(TrapKind::BadBytecode.into()),
        }
        self.check()
    }
}

fn obj(heap: &Heap, val: Value) -> Result<&HeapObj, TrapKind> {
    match val {
        Value::HeapRef(idx) => heap.get(idx),
        _ => Err(TrapKind::BadBytecode),
    }
}

/// `(type_id, variant_idx, payload)` of a variant value.
fn variant(heap: &Heap, val: Value) -> Result<(u16, u8, &[Value]), TrapKind> {
    match val {
        Value::EmptyVariant {
            type_id,
            variant_idx,
        } => Ok((type_id, variant_idx, &[])),
        Value::HeapRef(_) => match obj(heap, val)? {
            HeapObj::Variant {
                type_id,
                variant_idx,
                fields,
            } => Ok((*type_id, *variant_idx, fields.as_slice())),
            _ => Err(TrapKind::BadBytecode),
        },
        _ => Err(TrapKind::BadBytecode),
    }
}

fn single_payload(
    heap: &Heap,
    val: Value,
    type_id: u16,
    variant_idx: u8,
) -> Result<Value, TrapKind> {
    match variant(heap, val)? {
        (t, v, [payload]) if t == type_id && v == variant_idx => Ok(*payload),
        _ => Err(TrapKind::BadBytecode),
    }
}
