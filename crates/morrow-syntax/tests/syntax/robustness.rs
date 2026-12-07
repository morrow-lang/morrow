//! Deterministic mutation testing: arbitrary edits never panic, and whatever
//! formats successfully formats idempotently.

use morrow_core::CompileLimits;
use morrow_syntax::{format_source, lex, parse};

use crate::common::{SRC, module_sexpr};
use crate::corpus::{LITHRA, V02, ZDECK, ZDECK_HOST};

/// Small xorshift generator so the test is reproducible without dependencies.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x.wrapping_shl(13);
        x ^= x.wrapping_shr(7);
        x ^= x.wrapping_shl(17);
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        let n = u64::try_from(n.max(1)).unwrap();
        usize::try_from(self.next().checked_rem(n).unwrap()).unwrap()
    }
}

const PIECES: [&str; 32] = [
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    "\"",
    "f\"",
    "{x}",
    "\n",
    ",",
    ":",
    "::",
    ".",
    "..",
    "-",
    "=",
    "=>",
    "->",
    "?",
    "//",
    "9223372036854775808",
    "1e999",
    "\\u{",
    "é",
    "@",
    "if",
    "else",
    "match",
    "fn",
    "let",
    "_",
];

/// Extra mutation pieces for the v0.2 syntax.
const V02_PIECES: [&str; 16] = [
    "|",
    "||",
    "|>",
    "..=",
    "..",
    "r\"",
    "r#\"",
    "\"#",
    "if let ",
    "let ",
    " else ",
    " if ",
    "mock ",
    "test \"t\" ",
    "= 1",
    "\n|> f",
];

fn mutate(rng: &mut Rng, src: &str) -> String {
    mutate_with(rng, src, &PIECES)
}

fn mutate_with(rng: &mut Rng, src: &str, pieces: &[&str]) -> String {
    let mut chars: Vec<char> = src.chars().collect();
    let edits = rng.below(4).checked_add(1).unwrap();
    for _ in 0..edits {
        let at = rng.below(chars.len());
        match rng.below(3) {
            0 if !chars.is_empty() => {
                let len = rng.below(8).min(chars.len().checked_sub(at).unwrap());
                chars.drain(at..at.checked_add(len).unwrap());
            }
            1 => {
                let piece = pieces[rng.below(pieces.len())];
                for (i, c) in piece.chars().enumerate() {
                    chars.insert(at.checked_add(i).unwrap(), c);
                }
            }
            _ => {
                let len = rng.below(16).min(chars.len().checked_sub(at).unwrap());
                let copy: Vec<char> = chars[at..at.checked_add(len).unwrap()].to_vec();
                let dest = rng.below(chars.len());
                for (i, c) in copy.into_iter().enumerate() {
                    chars.insert(dest.checked_add(i).unwrap(), c);
                }
            }
        }
    }
    chars.into_iter().collect()
}

#[test]
fn mutated_sources_never_panic_and_format_idempotently() {
    let corpus = [ZDECK_HOST, ZDECK, LITHRA];
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut formatted = 0_u32;
    for round in 0..1500_usize {
        let base = corpus[round.checked_rem(corpus.len()).unwrap()];
        let src = mutate(&mut rng, base);
        if check_mutant(&src) {
            formatted = formatted.checked_add(1).unwrap();
        }
    }
    assert!(formatted > 50, "too few mutants formatted: {formatted}");
}

#[test]
fn mutated_v02_sources_never_panic_and_format_idempotently() {
    let pieces: Vec<&str> = PIECES.iter().chain(V02_PIECES.iter()).copied().collect();
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let mut formatted = 0_u32;
    for _ in 0..1500_usize {
        let src = mutate_with(&mut rng, V02, &pieces);
        if check_mutant(&src) {
            formatted = formatted.checked_add(1).unwrap();
        }
    }
    assert!(formatted > 50, "too few mutants formatted: {formatted}");
}

/// Check one mutant; returns whether it formatted successfully.
fn check_mutant(src: &str) -> bool {
    let limits = CompileLimits::default();
    let mut diags = Vec::new();
    let _ = lex(SRC, src, &mut diags);
    let mut diags = Vec::new();
    let _ = parse(SRC, src, &limits, &mut diags);
    assert!(diags.len() <= limits.max_diagnostics);
    for d in &diags {
        assert!(d.span.start <= d.span.end, "bad span {d:?}");
        assert!(
            usize::try_from(d.span.end).unwrap() <= src.len(),
            "span past end {d:?}"
        );
    }
    let Ok(out) = format_source(SRC, src, &limits) else {
        return false;
    };
    let again = format_source(SRC, &out, &limits).unwrap_or_else(|d| {
        panic!("output does not reparse: {d:?}\n--- input\n{src}\n--- output\n{out}")
    });
    assert_eq!(again, out, "not idempotent\n--- input\n{src}");
    let mut d1 = Vec::new();
    let mut d2 = Vec::new();
    assert_eq!(
        module_sexpr(&parse(SRC, src, &limits, &mut d1)),
        module_sexpr(&parse(SRC, &out, &limits, &mut d2)),
        "formatting changed the AST\n--- input\n{src}\n--- output\n{out}"
    );
    true
}

#[test]
fn arbitrary_bytes_never_panic() {
    let mut rng = Rng(42);
    let alphabet: Vec<char> = "(){}[]\"f\\u{}:;,.-=><!&|?+*/%_ \n\r\tab09é€\u{0}\u{1F600}"
        .chars()
        .collect();
    let limits = CompileLimits::default();
    for _ in 0..2000 {
        let len = rng.below(64);
        let src: String = (0..len)
            .map(|_| alphabet[rng.below(alphabet.len())])
            .collect();
        let mut diags = Vec::new();
        let _ = parse(SRC, &src, &limits, &mut diags);
        let _ = format_source(SRC, &src, &limits);
    }
}
