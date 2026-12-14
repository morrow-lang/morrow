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
        Self::write_quoted(&mut self.buf, value);
    }

    /// Append one quoted JSON string to an existing buffer.
    pub fn write_quoted(out: &mut String, value: &str) {
        out.push('"');
        let mut start = 0;
        for (i, byte) in value.bytes().enumerate() {
            if byte >= 0x20 && byte != b'"' && byte != b'\\' {
                continue;
            }
            // Only ASCII escapes split a run, so both offsets are UTF-8 boundaries.
            out.push_str(value.get(start..i).unwrap_or_default());
            match byte {
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                8 => out.push_str("\\b"),
                12 => out.push_str("\\f"),
                b'\n' => out.push_str("\\n"),
                b'\r' => out.push_str("\\r"),
                b'\t' => out.push_str("\\t"),
                _ => {
                    let _ = write!(out, "\\u{byte:04x}");
                }
            }
            start = i.saturating_add(1);
        }
        out.push_str(value.get(start..).unwrap_or_default());
        out.push('"');
    }
}
