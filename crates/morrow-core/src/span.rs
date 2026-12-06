/// Index of a source module within a `SourceSet` or `Program` debug table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct SourceId(pub u32);

/// Byte span `[start, end)` within a UTF-8 source buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Span {
    pub source: SourceId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub const fn new(source: SourceId, start: u32, end: u32) -> Self {
        Self { source, start, end }
    }

    pub const fn merge(self, other: Self) -> Self {
        let start = if self.start < other.start {
            self.start
        } else {
            other.start
        };
        let end = if self.end > other.end {
            self.end
        } else {
            other.end
        };
        Self {
            source: self.source,
            start,
            end,
        }
    }
}

/// 1-based line and UTF-8 column (Unicode scalar count) position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

/// Compute 1-based line and column for `byte_offset` within `text`.
pub fn compute_line_col(text: &str, byte_offset: u32) -> LineCol {
    let target = usize::try_from(byte_offset).unwrap_or(usize::MAX);
    let mut line: u32 = 1;
    let mut col: u32 = 1;
    for (idx, ch) in text.char_indices() {
        if idx >= target {
            break;
        }
        if ch == '\n' {
            line = line.saturating_add(1);
            col = 1;
        } else {
            col = col.saturating_add(1);
        }
    }
    LineCol { line, col }
}
