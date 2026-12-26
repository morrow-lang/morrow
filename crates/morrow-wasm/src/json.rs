//! Minimal strict RFC 8259 JSON reader for browser requests. Based on the transcript reader in `morrow`.

use std::collections::BTreeMap;

use morrow_core::json::JsonWriter;

/// Maximum nesting of arrays and objects accepted by [`parse`].
const MAX_DEPTH: u32 = 128;

/// Parsed JSON value. Numbers keep their source text so integers stay exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

impl Json {
    /// Value of `key` when `self` is an object.
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries.get(key),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(value) => Some(value),
            _ => None,
        }
    }

    pub const fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(values) => Some(values.as_slice()),
            _ => None,
        }
    }

    pub const fn as_object(&self) -> Option<&BTreeMap<String, Self>> {
        match self {
            Self::Object(values) => Some(values),
            _ => None,
        }
    }

    pub fn write(&self, w: &mut JsonWriter) {
        match self {
            Self::Null => w.push_null(),
            Self::Bool(value) => w.push_bool(*value),
            Self::Number(value) => w.push_raw(value),
            Self::String(value) => w.push_str(value),
            Self::Array(values) => {
                w.push_char('[');
                for (i, value) in values.iter().enumerate() {
                    if i != 0 {
                        w.push_char(',');
                    }
                    value.write(w);
                }
                w.push_char(']');
            }
            Self::Object(values) => {
                w.push_char('{');
                for (i, (key, value)) in values.iter().enumerate() {
                    if i != 0 {
                        w.push_char(',');
                    }
                    w.push_str(key);
                    w.push_char(':');
                    value.write(w);
                }
                w.push_char('}');
            }
        }
    }
}

/// Parse `text` as exactly one JSON value (surrounding whitespace allowed).
pub fn parse(text: &str) -> Result<Json, String> {
    let mut p = Parser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    p.skip_ws();
    let value = p.value(0)?;
    p.skip_ws();
    if p.pos < p.bytes.len() {
        return Err(p.error("trailing characters after JSON value"));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn error(&self, message: &str) -> String {
        format!("invalid JSON at byte {}: {message}", self.pos)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    const fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.bump();
        Some(b)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.bump();
        }
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.next() == Some(byte) {
            Ok(())
        } else {
            Err(self.error(&format!("expected `{}`", char::from(byte))))
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        for &b in word.as_bytes() {
            if self.next() != Some(b) {
                return Err(self.error(&format!("expected `{word}`")));
            }
        }
        Ok(value)
    }

    fn value(&mut self, depth: u32) -> Result<Json, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("nesting too deep"));
        }
        match self.peek() {
            Some(b'n') => self.literal("null", Json::Null),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'"') => self.string().map(Json::String),
            Some(b'[') => self.array(depth),
            Some(b'{') => self.object(depth),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => Err(self.error("unexpected character")),
            None => Err(self.error("unexpected end of input")),
        }
    }

    fn array(&mut self, depth: u32) -> Result<Json, String> {
        self.expect(b'[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(Json::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value(depth.saturating_add(1))?);
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b']') => return Ok(Json::Array(items)),
                _ => return Err(self.error("expected `,` or `]`")),
            }
        }
    }

    fn object(&mut self, depth: u32) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut entries = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(Json::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a string key"));
            }
            let key = self.string()?;
            if entries.contains_key(&key) {
                return Err(self.error(&format!("duplicate key `{key}`")));
            }
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            let value = self.value(depth.saturating_add(1))?;
            entries.insert(key, value);
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b'}') => return Ok(Json::Object(entries)),
                _ => return Err(self.error("expected `,` or `}`")),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.pos;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.bump();
        }
        self.pos.saturating_sub(start)
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        match self.peek() {
            Some(b'0') => self.bump(),
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return Err(self.error("expected a digit")),
        }
        if self.peek() == Some(b'.') {
            self.bump();
            if self.digits() == 0 {
                return Err(self.error("expected a digit after `.`"));
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.bump();
            }
            if self.digits() == 0 {
                return Err(self.error("expected a digit in exponent"));
            }
        }
        let text = self
            .bytes
            .get(start..self.pos)
            .and_then(|b| std::str::from_utf8(b).ok())
            .ok_or_else(|| self.error("invalid number"))?;
        Ok(Json::Number(text.to_owned()))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut code = 0u32;
        for _ in 0..4 {
            let digit = self
                .next()
                .and_then(|b| char::from(b).to_digit(16))
                .ok_or_else(|| self.error("expected four hex digits"))?;
            code = code
                .checked_mul(16)
                .and_then(|c| c.checked_add(digit))
                .ok_or_else(|| self.error("invalid escape"))?;
        }
        Ok(code)
    }

    fn escape(&mut self, out: &mut Vec<u8>) -> Result<(), String> {
        let ch = match self.next() {
            Some(b'"') => '"',
            Some(b'\\') => '\\',
            Some(b'/') => '/',
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let hi = self.hex4()?;
                let code = if (0xD800..0xDC00).contains(&hi) {
                    if self.next() != Some(b'\\') || self.next() != Some(b'u') {
                        return Err(self.error("unpaired surrogate"));
                    }
                    let lo = self.hex4()?;
                    if !(0xDC00..0xE000).contains(&lo) {
                        return Err(self.error("unpaired surrogate"));
                    }
                    let high = hi.saturating_sub(0xD800).checked_shl(10).unwrap_or(0);
                    0x1_0000u32
                        .saturating_add(high)
                        .saturating_add(lo.saturating_sub(0xDC00))
                } else {
                    hi
                };
                char::from_u32(code).ok_or_else(|| self.error("invalid code point"))?
            }
            _ => return Err(self.error("invalid escape")),
        };
        let mut buf = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
        Ok(())
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let rest = self.bytes.get(self.pos..).unwrap_or_default();
        let Some(stop) = rest
            .iter()
            .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
        else {
            self.pos = self.bytes.len();
            return Err(self.error("unterminated string"));
        };
        let start = self.pos;
        let stop_pos = start.saturating_add(stop);
        if self.bytes.get(stop_pos) == Some(&b'"') {
            self.pos = stop_pos.saturating_add(1);
            let slice = self.bytes.get(start..stop_pos).unwrap_or_default();
            return std::str::from_utf8(slice)
                .map(str::to_owned)
                .map_err(|_| self.error("invalid UTF-8 in string"));
        }
        let mut out = Vec::with_capacity(stop.saturating_add(16));
        if let Some(prefix) = self.bytes.get(start..stop_pos) {
            out.extend_from_slice(prefix);
        }
        self.pos = stop_pos;
        loop {
            match self.next() {
                Some(b'"') => break,
                Some(b'\\') => self.escape(&mut out)?,
                Some(b) if b < 0x20 => return Err(self.error("control character in string")),
                Some(b) => {
                    out.push(b);
                    let tail = self.bytes.get(self.pos..).unwrap_or_default();
                    let run = tail
                        .iter()
                        .position(|&c| c == b'"' || c == b'\\' || c < 0x20)
                        .unwrap_or(tail.len());
                    if run > 0 {
                        if let Some(chunk) = tail.get(..run) {
                            out.extend_from_slice(chunk);
                        }
                        self.pos = self.pos.saturating_add(run);
                    }
                }
                None => return Err(self.error("unterminated string")),
            }
        }
        String::from_utf8(out).map_err(|_| self.error("invalid UTF-8 in string"))
    }
}

/// Writes one response object. Raw fields come from the compiler, VM, or a JSON writer.
pub struct Response(JsonWriter);

impl Response {
    pub fn new(ok: bool) -> Self {
        let mut w = JsonWriter::new();
        w.push_raw("{\"ok\":");
        w.push_bool(ok);
        Self(w)
    }

    pub fn field(&mut self, key: &str) -> &mut JsonWriter {
        self.0.push_char(',');
        self.0.push_str(key);
        self.0.push_char(':');
        &mut self.0
    }

    pub fn text(&mut self, key: &str, value: &str) {
        self.field(key).push_str(value);
    }

    pub fn number(&mut self, key: &str, value: impl Into<u64>) {
        self.field(key).push_u64(value.into());
    }

    pub fn raw(&mut self, key: &str, value: &str) {
        self.field(key).push_raw(value);
    }

    pub fn finish(mut self) -> String {
        self.0.push_char('}');
        self.0.into_string()
    }
}
