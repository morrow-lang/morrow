use alloc::string::String;
use core::fmt::Write as _;

/// Minimal zero-dependency RFC 8259 JSON string builder.
#[derive(Debug, Default, Clone)]
pub struct JsonWriter {
    buf: String,
}

impl JsonWriter {
    pub const fn new() -> Self {
        Self { buf: String::new() }
    }

    pub fn into_string(self) -> String {
        self.buf
    }

    pub fn as_str(&self) -> &str {
        &self.buf
    }

    pub fn push_raw(&mut self, s: &str) {
        self.buf.push_str(s);
    }

    pub fn push_char(&mut self, ch: char) {
        self.buf.push(ch);
    }

    pub fn push_null(&mut self) {
        self.buf.push_str("null");
    }

    pub fn push_bool(&mut self, value: bool) {
        self.buf.push_str(if value { "true" } else { "false" });
    }

    pub fn push_u32(&mut self, value: u32) {
        let _ = write!(self.buf, "{value}");
    }

    pub fn push_u64(&mut self, value: u64) {
        let _ = write!(self.buf, "{value}");
    }

    pub fn push_i64(&mut self, value: i64) {
        let _ = write!(self.buf, "{value}");
    }

    pub fn push_str(&mut self, value: &str) {
        self.buf.push('"');
        for ch in value.chars() {
            match ch {
                '"' => self.buf.push_str("\\\""),
                '\\' => self.buf.push_str("\\\\"),
                '\x08' => self.buf.push_str("\\b"),
                '\x0C' => self.buf.push_str("\\f"),
                '\n' => self.buf.push_str("\\n"),
                '\r' => self.buf.push_str("\\r"),
                '\t' => self.buf.push_str("\\t"),
                c if u32::from(c) < 0x20 => {
                    let code = u32::from(c);
                    let _ = write!(self.buf, "\\u{code:04x}");
                }
                c => self.buf.push(c),
            }
        }
        self.buf.push('"');
    }
}
