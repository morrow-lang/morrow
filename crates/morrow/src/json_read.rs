//! Minimal strict RFC 8259 JSON reader used to load transcripts (zero dependencies).

use std::collections::BTreeSet;

/// Maximum nesting of arrays and objects accepted by [`parse`].
const MAX_DEPTH: u32 = 512;

/// Maximum object size checked with a linear scan before allocating a sorted index.
/// Keeps small objects free of extra key copies.
const LINEAR_KEY_LIMIT: usize = 16;

/// Parsed JSON value. Numbers keep their source text so integers stay exact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

impl Json {
    /// Value of `key` when `self` is an object.
    #[cfg(test)]
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Short name of this value's JSON type, for error messages.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "a boolean",
            Self::Number(_) => "a number",
            Self::String(_) => "a string",
            Self::Array(_) => "an array",
            Self::Object(_) => "an object",
        }
    }
}

/// Parse `text` as exactly one JSON value (surrounding whitespace allowed).
pub fn parse(text: &str) -> Result<Json, String> {
    parse_bounded(text, MAX_DEPTH)
}

/// Parse `text` as exactly one JSON value with an explicit maximum nesting depth.
pub fn parse_bounded(text: &str, max_depth: u32) -> Result<Json, String> {
    let mut remaining = usize::MAX;
    parse_limited(text, max_depth, &mut remaining)
}

/// Count values before allocating them. Strict layers share one document budget.
pub fn parse_limited(text: &str, max_depth: u32, remaining: &mut usize) -> Result<Json, String> {
    let mut p = Parser {
        text,
        pos: 0,
        max_depth,
        remaining: *remaining,
    };
    p.skip_ws();
    let value = p.value(0)?;
    p.skip_ws();
    if p.pos < p.bytes().len() {
        return Err(p.error("trailing characters after JSON value"));
    }
    *remaining = p.remaining;
    Ok(value)
}

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    max_depth: u32,
    remaining: usize,
}

impl<'a> Parser<'a> {
    const fn bytes(&self) -> &'a [u8] {
        self.text.as_bytes()
    }

    #[cold]
    #[inline(never)]
    fn error(&self, message: &str) -> String {
        format!("invalid JSON at byte {}: {message}", self.pos)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes().get(self.pos).copied()
    }

    const fn bump(&mut self) {
        self.pos = self.pos.saturating_add(1);
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.bump();
        Some(b)
    }

    #[inline]
    fn skip_ws(&mut self) {
        if !matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            return;
        }
        self.bump();
        if let Some(rest) = self.bytes().get(self.pos..) {
            let mut n = 0usize;
            for &b in rest {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    n = n.saturating_add(1);
                } else {
                    break;
                }
            }
            self.pos = self.pos.saturating_add(n);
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
        if self
            .bytes()
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(word.as_bytes()))
        {
            self.pos = self.pos.saturating_add(word.len());
            return Ok(value);
        }
        for &b in word.as_bytes() {
            if self.next() != Some(b) {
                return Err(self.error(&format!("expected `{word}`")));
            }
        }
        Ok(value)
    }

    fn value(&mut self, depth: u32) -> Result<Json, String> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or_else(|| self.error("too many JSON values"))?;
        if depth > self.max_depth {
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

    fn child_depth(&self, depth: u32) -> Result<u32, String> {
        depth
            .checked_add(1)
            .ok_or_else(|| self.error("nesting too deep"))
    }

    fn array(&mut self, depth: u32) -> Result<Json, String> {
        self.bump();
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.bump();
            return Ok(Json::Array(items));
        }
        let next_depth = self.child_depth(depth)?;
        loop {
            self.skip_ws();
            items.push(self.value(next_depth)?);
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b']') => return Ok(Json::Array(items)),
                _ => return Err(self.error("expected `,` or `]`")),
            }
        }
    }

    fn object(&mut self, depth: u32) -> Result<Json, String> {
        self.bump();
        let mut entries: Vec<(String, Json)> = Vec::new();
        let mut seen: Option<BTreeSet<String>> = None;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.bump();
            return Ok(Json::Object(entries));
        }
        let next_depth = self.child_depth(depth)?;
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.error("expected a string key"));
            }
            let key = self.string()?;
            // Reject duplicates before reading the value, including escaped spellings.
            // Switch once to a deterministic index, retaining source order in entries.
            if entries.len() == LINEAR_KEY_LIMIT {
                seen = Some(entries.iter().map(|(k, _)| k.clone()).collect());
            }
            let duplicate = seen.as_mut().map_or_else(
                || entries.iter().any(|(k, _)| *k == key),
                |index| !index.insert(key.clone()),
            );
            if duplicate {
                return Err(self.error(&format!("duplicate key `{key}`")));
            }
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            let value = self.value(next_depth)?;
            entries.push((key, value));
            self.skip_ws();
            match self.next() {
                Some(b',') => {}
                Some(b'}') => return Ok(Json::Object(entries)),
                _ => return Err(self.error("expected `,` or `}`")),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let Some(rest) = self.bytes().get(self.pos..) else {
            return 0;
        };
        let mut count = 0usize;
        for &b in rest {
            if b.is_ascii_digit() {
                count = count.saturating_add(1);
            } else {
                break;
            }
        }
        self.pos = self.pos.saturating_add(count);
        count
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
            .text
            .get(start..self.pos)
            .ok_or_else(|| self.error("invalid number"))?;
        Ok(Json::Number(text.to_owned()))
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut code = 0u32;
        for _ in 0..4 {
            let digit = match self.next() {
                Some(b @ b'0'..=b'9') => u32::from(b.saturating_sub(b'0')),
                Some(b @ b'a'..=b'f') => u32::from(b.saturating_sub(b'a')).saturating_add(10),
                Some(b @ b'A'..=b'F') => u32::from(b.saturating_sub(b'A')).saturating_add(10),
                _ => return Err(self.error("expected four hex digits")),
            };
            code = code.wrapping_shl(4) | digit;
        }
        Ok(code)
    }

    fn escape(&mut self, out: &mut String) -> Result<(), String> {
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
        out.push(ch);
        Ok(())
    }

    fn string(&mut self) -> Result<String, String> {
        self.bump();
        let start = self.pos;
        let rest = self.bytes().get(start..).unwrap_or(&[]);
        for (offset, &b) in rest.iter().enumerate() {
            if b >= 0x20 && b != b'"' && b != b'\\' {
                continue;
            }
            let end = start.saturating_add(offset);
            match b {
                b'"' => {
                    self.pos = end.saturating_add(1);
                    return self
                        .text
                        .get(start..end)
                        .map(str::to_owned)
                        .ok_or_else(|| self.error("invalid UTF-8 in string"));
                }
                b'\\' => {
                    let prefix = self
                        .text
                        .get(start..end)
                        .ok_or_else(|| self.error("invalid UTF-8 in string"))?;
                    let cap = offset.saturating_add(offset.min(64)).saturating_add(16);
                    let mut out = String::with_capacity(cap);
                    out.push_str(prefix);
                    self.pos = end.saturating_add(1);
                    return self.string_escaped(out);
                }
                _ => {
                    self.pos = end.saturating_add(1);
                    return Err(self.error("control character in string"));
                }
            }
        }
        self.pos = self.bytes().len();
        Err(self.error("unterminated string"))
    }

    #[cold]
    #[inline(never)]
    fn string_escaped(&mut self, mut out: String) -> Result<String, String> {
        self.escape(&mut out)?;
        loop {
            let start = self.pos;
            let rest = self.bytes().get(start..).unwrap_or(&[]);
            let mut found = None;
            for (offset, &b) in rest.iter().enumerate() {
                if b >= 0x20 && b != b'"' && b != b'\\' {
                    continue;
                }
                found = Some((offset, b));
                break;
            }
            let Some((offset, b)) = found else {
                self.pos = self.bytes().len();
                return Err(self.error("unterminated string"));
            };
            let end = start.saturating_add(offset);
            if offset > 0 {
                let chunk = self
                    .text
                    .get(start..end)
                    .ok_or_else(|| self.error("invalid UTF-8 in string"))?;
                out.push_str(chunk);
            }
            self.pos = end.saturating_add(1);
            match b {
                b'"' => return Ok(out),
                b'\\' => self.escape(&mut out)?,
                _ => return Err(self.error("control character in string")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::arithmetic_side_effects)]

    use std::fmt::Write as _;

    use super::*;

    #[test]
    fn parses_nested_values() {
        let v = parse(r#" {"a": [1, -2.5e3, true, null], "b": "x\u00e9\ud83d\ude00\n"} "#).unwrap();
        assert_eq!(
            v.get("a"),
            Some(&Json::Array(vec![
                Json::Number("1".into()),
                Json::Number("-2.5e3".into()),
                Json::Bool(true),
                Json::Null,
            ]))
        );
        assert_eq!(v.get("b"), Some(&Json::String("x\u{e9}\u{1F600}\n".into())));
    }

    #[test]
    fn rejects_malformed_input() {
        for bad in [
            "",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "01",
            "1.",
            "-",
            "\"\\x\"",
            "\"a",
            "[1] 2",
            "{\"a\":1,\"a\":2}",
            "\"\\ud800\"",
            "\"\\udc00\"",
            "\"\\ud800\\u0041\"",
            "tru",
            "trux",
            "\"\u{1}\"",
            "\"a\\nb\u{1}\"",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        let deep = "[".repeat(600) + &"]".repeat(600);
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn preserves_exact_error_offsets() {
        assert_eq!(
            parse("\"a\u{1}\"").unwrap_err(),
            "invalid JSON at byte 3: control character in string"
        );
        assert_eq!(
            parse("\"a\\nb\u{1}\"").unwrap_err(),
            "invalid JSON at byte 6: control character in string"
        );
        assert_eq!(
            parse("\"a\\n").unwrap_err(),
            "invalid JSON at byte 4: unterminated string"
        );
        assert_eq!(
            parse("tru").unwrap_err(),
            "invalid JSON at byte 3: expected `true`"
        );
        assert_eq!(
            parse("trux").unwrap_err(),
            "invalid JSON at byte 4: expected `true`"
        );
        assert_eq!(
            parse(r#"{"a":1,"a":INVALID}"#).unwrap_err(),
            "invalid JSON at byte 10: duplicate key `a`"
        );
    }

    #[test]
    fn parse_bounded_enforces_exact_depth() {
        // max_depth = 0: top-level scalar and empty containers pass; children fail.
        assert_eq!(parse_bounded("42", 0).unwrap(), Json::Number("42".into()));
        assert_eq!(parse_bounded("[]", 0).unwrap(), Json::Array(vec![]));
        assert_eq!(parse_bounded("{}", 0).unwrap(), Json::Object(vec![]));
        assert!(
            parse_bounded("[1]", 0)
                .unwrap_err()
                .contains("nesting too deep")
        );
        assert!(
            parse_bounded(r#"{"a":1}"#, 0)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // max_depth = 64 (strict SDK depth).
        let ok_arr = "[".repeat(64) + "1" + &"]".repeat(64);
        assert!(parse_bounded(&ok_arr, 64).is_ok());
        let bad_arr = "[".repeat(65) + "1" + &"]".repeat(65);
        assert!(
            parse_bounded(&bad_arr, 64)
                .unwrap_err()
                .contains("nesting too deep")
        );

        let ok_obj = r#"{"a":"#.repeat(64) + "1" + &"}".repeat(64);
        assert!(parse_bounded(&ok_obj, 64).is_ok());
        let bad_obj = r#"{"a":"#.repeat(65) + "1" + &"}".repeat(65);
        assert!(
            parse_bounded(&bad_obj, 64)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // Default parse still allows 512 and rejects 513.
        let ok_default = "[".repeat(512) + "1" + &"]".repeat(512);
        assert!(parse(&ok_default).is_ok());
        let bad_default = "[".repeat(513) + "1" + &"]".repeat(513);
        assert!(
            parse(&bad_default)
                .unwrap_err()
                .contains("nesting too deep")
        );

        // Hostile unclosed deep inputs fail fast.
        assert!(parse_bounded(&"[".repeat(10_000), 64).is_err());
        assert!(parse_bounded(&r#"{"a":"#.repeat(10_000), 64).is_err());
    }

    #[test]
    fn wide_object_preserves_order_and_rejects_duplicates() {
        for count in [16usize, 17, 32, 64, 512, 2048] {
            let mut json = String::from("{");
            for i in 0..count {
                if i > 0 {
                    json.push(',');
                }
                let _ = write!(json, r#""k{i}":{i}"#);
            }
            json.push('}');
            let Json::Object(entries) = parse(&json).unwrap() else {
                panic!("expected object");
            };
            assert_eq!(entries.len(), count);
            for (i, (k, v)) in entries.iter().enumerate() {
                assert_eq!(*k, format!("k{i}"));
                assert_eq!(*v, Json::Number(i.to_string()));
            }
        }

        // Duplicate right at threshold boundary (17th key matches 1st or 16th),
        // trailing comma at boundary, and duplicate via unicode escape.
        let mut at_limit = String::from("{");
        for i in 0..LINEAR_KEY_LIMIT {
            if i > 0 {
                at_limit.push(',');
            }
            let _ = write!(at_limit, r#""k{i}":{i}"#);
        }
        assert!(
            parse(&format!("{at_limit},}}"))
                .unwrap_err()
                .contains("expected a string key")
        );
        assert!(
            parse(&format!(r#"{at_limit},"k0":INVALID}}"#))
                .unwrap_err()
                .contains("duplicate key `k0`")
        );
        assert!(
            parse(&format!(r#"{at_limit},"k{}":99}}"#, LINEAR_KEY_LIMIT - 1))
                .unwrap_err()
                .contains(&format!("duplicate key `k{}`", LINEAR_KEY_LIMIT - 1))
        );

        let mut base = String::from("{");
        for i in 0..20 {
            if i > 0 {
                base.push(',');
            }
            let _ = write!(base, r#""k{i}":{i}"#);
        }
        // Duplicate of k0 with invalid value after it: must fail on duplicate key, not value.
        let dup_first = format!(r#"{base},"k0":INVALID}}"#);
        assert!(
            parse(&dup_first)
                .unwrap_err()
                .contains("duplicate key `k0`")
        );
        // Duplicate of k19 via unicode escape (\u006b == 'k').
        let dup_escaped = format!(r#"{base},"\u006b19":99}}"#);
        assert!(
            parse(&dup_escaped)
                .unwrap_err()
                .contains("duplicate key `k19`")
        );

        // Nested wide objects preserve order independently.
        let inner = format!("{base}}}");
        let mut outer = String::from("{");
        for i in 0..20 {
            if i > 0 {
                outer.push(',');
            }
            let _ = write!(outer, r#""o{i}":{inner}"#);
        }
        outer.push('}');
        let Json::Object(outer_entries) = parse(&outer).unwrap() else {
            panic!("expected outer object");
        };
        assert_eq!(outer_entries.len(), 20);
        assert_eq!(parse_bounded("[1,2]", u32::MAX).unwrap().kind(), "an array");
    }

    #[test]
    fn strings_handle_plain_utf8_and_escapes() {
        let v = parse(
            r#"["", "hello", "héllo 🌍", "\n", "a\nb", "\"\\\/\b\f\n\r\t", "hé\n🌍\u00e9!"]"#,
        )
        .unwrap();
        assert_eq!(
            v,
            Json::Array(vec![
                Json::String(String::new()),
                Json::String("hello".into()),
                Json::String("héllo 🌍".into()),
                Json::String("\n".into()),
                Json::String("a\nb".into()),
                Json::String("\"\\/\u{8}\u{c}\n\r\t".into()),
                Json::String("hé\n🌍é!".into()),
            ])
        );
    }
}
