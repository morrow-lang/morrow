//! Generate the range index in std/unicode.mr, independently of Cargo builds.
//! Run from the repository root with the pinned Rust toolchain:
//! rustc --edition 2021 --crate-name ucd --crate-type rlib ~/.cargo/registry/src/*/unicode-segmentation-1.14.0/src/tables.rs -o target/libucd.rlib
//! rustc --edition 2024 --extern ucd=target/libucd.rlib crates/morrow-std/tools/unicode.rs -o target/unicode
//! target/unicode
//! See LICENSE-unicode-segmentation for the upstream data license.
use std::{fs, io};
use ucd::grapheme::{GraphemeCat::*, grapheme_category};

fn properties(c: char) -> u32 {
    let kind = if c.is_whitespace() {
        1
    } else if c.is_alphanumeric() || c == '_' {
        2
    } else {
        0
    };
    let class = match grapheme_category(c).2 {
        GC_Any => 0,
        GC_CR => 1,
        GC_LF => 2,
        GC_Control => 3,
        GC_Extend => 4,
        GC_ZWJ => 5,
        GC_SpacingMark => 6,
        GC_Prepend => 7,
        GC_L => 8,
        GC_V => 9,
        GC_T => 10,
        GC_LV => 11,
        GC_LVT => 12,
        GC_InCB_Consonant => 13,
        GC_Extended_Pictographic => 14,
        GC_Regional_Indicator => 15,
    };
    let indic = if ucd::is_incb_linker(c) {
        20
    } else if c == '\u{200c}' {
        40
    } else {
        0
    };
    kind * 100 + indic + class
}

fn main() -> io::Result<()> {
    assert_eq!(ucd::UNICODE_VERSION, (18, 0, 0));
    assert_eq!(char::UNICODE_VERSION, (18, 0, 0));
    let path = "crates/morrow-std/std/unicode.mr";
    let source = fs::read_to_string(path)?;
    let (manual, _) = source
        .split_once("const RANGES: String = ")
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut out = format!("{manual}const RANGES: String = \"");
    let mut previous = None;
    for c in char::MIN..=char::MAX {
        let value = properties(c);
        if previous != Some(value) {
            out.push_str(&format!("{:07}{value:03}", u32::from(c)));
            previous = Some(value);
        }
    }
    out.push_str("\"\n");
    fs::write(path, out)
}
