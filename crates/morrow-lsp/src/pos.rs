//! Byte offsets <-> LSP positions, and `file://` URIs <-> filesystem paths.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::json::JsonValue;

/// Unit in which LSP `character` offsets are counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    Utf8,
    /// The LSP default.
    #[default]
    Utf16,
}

impl Encoding {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utf8 => "utf-8",
            Self::Utf16 => "utf-16",
        }
    }

    const fn units(self, c: char) -> usize {
        match self {
            Self::Utf8 => c.len_utf8(),
            Self::Utf16 => c.len_utf16(),
        }
    }
}

/// A zero-based LSP position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

impl Position {
    pub fn to_json(self) -> JsonValue {
        JsonValue::object([
            ("line", JsonValue::from(self.line)),
            ("character", JsonValue::from(self.character)),
        ])
    }

    pub fn from_json(value: &JsonValue) -> Option<Self> {
        Some(Self {
            line: value.get("line")?.as_u32()?,
            character: value.get("character")?.as_u32()?,
        })
    }
}

/// Largest char boundary of `text` at or below `offset`.
fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut at = offset.min(text.len());
    while at > 0 && !text.is_char_boundary(at) {
        at = at.saturating_sub(1);
    }
    at
}

/// LSP position of byte `offset` in `text` (clamped to the text and to char boundaries).
pub fn position(text: &str, offset: usize, encoding: Encoding) -> Position {
    let offset = floor_boundary(text, offset);
    let before = text.get(..offset).unwrap_or("");
    let line_start = before.rfind('\n').map_or(0, |i| i.saturating_add(1));
    let line = before.bytes().filter(|b| *b == b'\n').count();
    let column: usize = before
        .get(line_start..)
        .unwrap_or("")
        .chars()
        .map(|c| encoding.units(c))
        .sum();
    Position {
        line: u32::try_from(line).unwrap_or(u32::MAX),
        character: u32::try_from(column).unwrap_or(u32::MAX),
    }
}

/// Byte offset of LSP `pos` in `text`. Positions past a line's end clamp to the line end;
/// positions inside a surrogate pair clamp to the start of that character.
pub fn offset(text: &str, pos: Position, encoding: Encoding) -> usize {
    let mut line_start = 0usize;
    for _ in 0..pos.line {
        match text.get(line_start..).and_then(|rest| rest.find('\n')) {
            Some(i) => line_start = line_start.saturating_add(i).saturating_add(1),
            None => return text.len(),
        }
    }
    let rest = text.get(line_start..).unwrap_or("");
    let target = usize::try_from(pos.character).unwrap_or(usize::MAX);
    let mut units = 0usize;
    for (idx, c) in rest.char_indices() {
        if c == '\n' || units >= target {
            return line_start.saturating_add(idx);
        }
        units = units.saturating_add(encoding.units(c));
        if units > target {
            return line_start.saturating_add(idx);
        }
    }
    text.len()
}

/// LSP `Range` for the byte range `[start, end)` of `text`.
pub fn range(text: &str, start: usize, end: usize, encoding: Encoding) -> JsonValue {
    JsonValue::object([
        ("start", position(text, start, encoding).to_json()),
        ("end", position(text, end.max(start), encoding).to_json()),
    ])
}

/// Byte offsets `(start, end)` of an LSP `Range` JSON value.
pub fn offsets(text: &str, value: &JsonValue, encoding: Encoding) -> Option<(usize, usize)> {
    let start = Position::from_json(value.get("start")?)?;
    let end = Position::from_json(value.get("end")?)?;
    let a = offset(text, start, encoding);
    let b = offset(text, end, encoding);
    Some((a.min(b), a.max(b)))
}

const fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(b.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(b.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

/// Decode `%XX` escapes; `None` for malformed escapes or non-UTF-8 results.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hi = hex_value(*bytes.get(i.saturating_add(1))?)?;
            let lo = hex_value(*bytes.get(i.saturating_add(2))?)?;
            out.push(hi.wrapping_shl(4) | lo);
            i = i.saturating_add(3);
        } else {
            out.push(b);
            i = i.saturating_add(1);
        }
    }
    String::from_utf8(out).ok()
}

/// Whether `path` starts with a Windows drive letter like `C:`.
fn has_drive_letter(path: &str) -> bool {
    let mut chars = path.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic()
    ) && matches!(chars.next(), None | Some('/' | '\\'))
}

/// Filesystem path string of a `file://` URI, using `/` separators.
///
/// Windows drive URIs (`file:///C:/x`, `file:///c%3A/x`) yield `C:/x`; UNC URIs
/// (`file://server/share`) yield `//server/share`.
pub fn uri_to_path_string(uri: &str) -> Option<String> {
    let rest = uri
        .strip_prefix("file://")
        .or_else(|| uri.strip_prefix("FILE://"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (authority, path) = match rest.find('/') {
        Some(i) => (rest.get(..i)?, rest.get(i..)?),
        None => (rest, "/"),
    };
    let path = percent_decode(path)?;
    let authority = percent_decode(authority)?;
    if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
        return Some(format!("//{authority}{path}"));
    }
    if let Some(stripped) = path.strip_prefix('/')
        && has_drive_letter(stripped)
    {
        let mut chars = stripped.chars();
        let letter = chars.next()?.to_ascii_uppercase();
        return Some(format!("{letter}{}", chars.as_str()));
    }
    Some(path)
}

/// Filesystem path of a `file://` URI.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let text = uri_to_path_string(uri)?;
    if cfg!(windows) {
        Some(PathBuf::from(text.replace('/', "\\")))
    } else {
        Some(PathBuf::from(text))
    }
}

/// `file://` URI of a path string (either separator style).
pub fn path_string_to_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut out = String::from("file://");
    let (prefix, rest) = if has_drive_letter(&path) {
        let mut chars = path.chars();
        let letter = chars.next().map_or('c', |c| c.to_ascii_lowercase());
        // Skip the `:` after the drive letter.
        chars.next();
        (format!("/{letter}%3A"), chars.as_str().to_owned())
    } else if let Some(unc) = path.strip_prefix("//") {
        let (host, tail) = unc.split_once('/').unwrap_or((unc, ""));
        out.push_str(host);
        (String::new(), format!("/{tail}"))
    } else if path.starts_with('/') {
        (String::new(), path.clone())
    } else {
        (String::from("/"), path.clone())
    };
    out.push_str(&prefix);
    for b in rest.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// `file://` URI of a filesystem path.
pub fn path_to_uri(path: &Path) -> String {
    path_string_to_uri(&path.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::{Encoding, Position, offset, path_string_to_uri, position, uri_to_path_string};

    #[test]
    fn converts_utf16_and_utf8_positions() {
        let text = "a😀é\nxyz";
        // `😀` is two UTF-16 units and four UTF-8 bytes; `é` is one unit and two bytes.
        assert_eq!(position(text, 5, Encoding::Utf16).character, 3);
        assert_eq!(position(text, 5, Encoding::Utf8).character, 5);
        assert_eq!(
            position(text, 8, Encoding::Utf16),
            Position {
                line: 1,
                character: 0
            }
        );
        let at = |line, character, enc| offset(text, Position { line, character }, enc);
        assert_eq!(at(0, 3, Encoding::Utf16), 5);
        assert_eq!(at(0, 2, Encoding::Utf16), 1);
        assert_eq!(at(0, 99, Encoding::Utf16), 7);
        assert_eq!(at(1, 2, Encoding::Utf8), 10);
        assert_eq!(at(9, 0, Encoding::Utf8), text.len());
        // Mid-character offsets clamp down to a boundary.
        assert_eq!(position(text, 3, Encoding::Utf16).character, 1);
    }

    #[test]
    fn converts_file_uris() {
        assert_eq!(
            uri_to_path_string("file:///home/u/a%20b.mr").as_deref(),
            Some("/home/u/a b.mr")
        );
        assert_eq!(
            uri_to_path_string("file:///c%3A/Users/x.mr").as_deref(),
            Some("C:/Users/x.mr")
        );
        assert_eq!(
            uri_to_path_string("file:///C:/x.mr").as_deref(),
            Some("C:/x.mr")
        );
        assert_eq!(
            uri_to_path_string("file://server/share/x.mr").as_deref(),
            Some("//server/share/x.mr")
        );
        assert_eq!(uri_to_path_string("untitled:Untitled-1"), None);
        assert_eq!(uri_to_path_string("file:///bad%zz"), None);
        assert_eq!(
            path_string_to_uri("/home/u/a b.mr"),
            "file:///home/u/a%20b.mr"
        );
        assert_eq!(
            path_string_to_uri("C:\\Users\\x.mr"),
            "file:///c%3A/Users/x.mr"
        );
        for path in ["/tmp/ü x#.mr", "C:/a/b.mr"] {
            assert_eq!(
                uri_to_path_string(&path_string_to_uri(path)).as_deref(),
                Some(path)
            );
        }
    }
}
