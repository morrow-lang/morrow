//! Exercise the real compiler and VM with the embedded std-core feature set.
#![cfg(any(feature = "std-core", feature = "stdlib"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::arithmetic_side_effects
)]
use morrow::{HostValue, IntoValue, Limits, Linker, Vm, compile_single};

#[test]
fn bounded_text_matches_rust_at_every_byte() {
    let program = compile_single(
        "main",
        r#"
import std.text
pub fn probe(s: String, i: Int, suffix: String) -> List<String> {
    [
        text.byte_prefix(s, i),
        text.char_at(s, i).unwrap_or(""),
        text.floor_char_boundary(s, i).to_string(),
        text.ceil_char_boundary(s, i).to_string(),
        text.next_char_boundary(s, i).to_string(),
        text.prev_char_boundary(s, i).to_string(),
        text.truncate(s, i, suffix),
    ]
}
"#,
    )
    .unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let mut vm = Vm::new();
    for s in ["", "abé文👋x\u{301}🦀", "🦀🦀🦀🦀🦀🦀", "A\0B"] {
        for i in (0..=i64::try_from(s.len()).unwrap() + 1).chain([i64::MIN, i64::MAX]) {
            let at = usize::try_from(i.max(0)).unwrap_or(usize::MAX).min(s.len());
            for suffix in ["", "…", "....", "🦀🦀🦀"] {
                let max = usize::try_from(i.max(0)).unwrap_or(usize::MAX);
                let cut = if s.chars().count() > max {
                    let suffix = if suffix.chars().count() <= max {
                        suffix
                    } else {
                        ""
                    };
                    s.chars()
                        .take(max - suffix.chars().count())
                        .collect::<String>()
                        + suffix
                } else {
                    s.to_owned()
                };
                let expected = vec![
                    s.get(..s.floor_char_boundary(at)).unwrap().to_owned(),
                    s.get(at..)
                        .and_then(|v| v.chars().next())
                        .filter(|_| i >= 0)
                        .map(|c| c.to_string())
                        .unwrap_or_default(),
                    s.floor_char_boundary(at).to_string(),
                    s.ceil_char_boundary(at).to_string(),
                    s.ceil_char_boundary(at + 1).to_string(),
                    s.floor_char_boundary(at.saturating_sub(1)).to_string(),
                    cut,
                ];
                let args = [
                    HostValue::String(s.into()),
                    HostValue::Int(i),
                    HostValue::String(suffix.into()),
                ];
                let out = instance
                    .call(&mut vm, &mut (), "probe", &args, Limits::default())
                    .unwrap();
                assert_eq!(
                    out.value,
                    expected.into_value().unwrap(),
                    "{s:?}, {i}, {suffix:?}"
                );
            }
        }
    }
}

#[test]
fn huge_label_does_not_materialize_input_or_suffix() {
    let program = compile_single(
        "main",
        r#"
import std.text
pub fn short(s: String) -> String { text.truncate(s, 60, s) }
pub fn find(s: String) -> Option<Int> { text.find_between(s, "🦀", 1, 128) }
"#,
    )
    .unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let input = [HostValue::String("🦀".repeat(262_144))];
    for (name, expected) in [
        ("short", HostValue::String("🦀".repeat(60))),
        ("find", Some(4_i64).into_value().unwrap()),
    ] {
        let limits = Limits {
            fuel: 40_000,
            memory_bytes: 1_048_576 + 4096,
            ..Limits::default()
        };
        let result = instance
            .call(&mut Vm::new(), &mut (), name, &input, limits)
            .unwrap();
        assert_eq!(result.value, expected);
    }
}

#[test]
#[ignore = "set GRAPHEME_BREAK_TEST to Unicode 18.0 GraphemeBreakTest.txt"]
fn unicode_grapheme_vectors() {
    let data = std::fs::read_to_string(std::env::var_os("GRAPHEME_BREAK_TEST").unwrap()).unwrap();
    assert!(data.starts_with("# GraphemeBreakTest-18.0.0.txt"));
    let program = compile_single(
        "main",
        r"
import std.unicode
pub fn boundaries(s: String) -> List<Int> {
    let mut offsets = [0]
    let mut i = 0
    while i < s.byte_len() {
        let j = unicode.next_grapheme(s, i)
        assert_eq(unicode.prev_grapheme(s, j), i)
        offsets.push(j)
        offsets.push(unicode.word_at(s, j - 1, false).end)
        offsets.push(unicode.word_at(s, i, true).end)
        i = j
    }
    offsets
}
",
    )
    .unwrap();
    let instance = Linker::<()>::new().instantiate(&program).unwrap();
    let mut vm = Vm::new();
    let mut count = 0;
    for line in data.lines() {
        let mut s = String::new();
        let mut breaks = Vec::new();
        for token in line.split('#').next().unwrap().split_whitespace() {
            match token {
                "÷" => breaks.push(s.len()),
                "×" => (),
                cp => s.push(char::from_u32(u32::from_str_radix(cp, 16).unwrap()).unwrap()),
            }
        }
        if s.is_empty() {
            continue;
        }
        // The vector supplies the official cluster starts. Compute editor runs
        // independently from the first scalar of each cluster in Rust.
        let mut expected = vec![0_i64];
        for (index, &end) in breaks.iter().enumerate().skip(1) {
            expected.push(i64::try_from(end).unwrap());
            for big in [false, true] {
                let class = |at| {
                    let c = s.get(at..).unwrap().chars().next().unwrap();
                    (c.is_whitespace(), big || c.is_alphanumeric() || c == '_')
                };
                let kind = class(*breaks.get(index - 1).unwrap());
                let next = breaks
                    .iter()
                    .copied()
                    .skip(index)
                    .find(|&at| at == s.len() || class(at) != kind)
                    .unwrap();
                expected.push(i64::try_from(next).unwrap());
            }
        }
        let result = instance
            .call(
                &mut vm,
                &mut (),
                "boundaries",
                &[HostValue::String(s)],
                Limits {
                    fuel: 2_000_000,
                    ..Limits::default()
                },
            )
            .unwrap();
        assert_eq!(result.value, expected.into_value().unwrap(), "{line}");
        count += 1;
    }
    println!("{count} grapheme cases");
    assert_eq!(count, 853);
}
