//! The prover's verdicts must not depend on the order of declarations.
//!
//! Random programs of refined aliases and functions, built from the shapes that showed
//! order dependence before (parent chains, call edges through refined results, cycles,
//! tautologies near and over the step budget, `self == fN()`, bounds), must get the same
//! diagnostics in every permutation of their declarations. Each declaration is one line,
//! so a diagnostic is compared by its code, message, and the line text and columns of
//! each span it points at.
//!
//! `MORROW_ORDER_SEEDS` sets how many programs to try (default 200).

// Test-only code: assertions and plain arithmetic on small generated numbers.
#![allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    clippy::similar_names
)]

use core::fmt::Write as _;

use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{Diagnostic, SourceSet, Span};

/// `SplitMix64`: a small seeded generator, so every case replays from its seed.
struct Rng(u64);

impl Rng {
    const fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number in `0..n`.
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }

    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + i64::try_from(self.below(usize::try_from(hi - lo + 1).unwrap())).unwrap()
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// `E0 = true`, `En = (if E(n-1) { true } else { true })`: a tautology whose cost to
/// assume doubles with each level.
fn tautology(n: usize) -> String {
    let mut e = String::from("true");
    for _ in 0..n {
        e = format!("(if {e} {{ true }} else {{ true }})");
    }
    e
}

/// The declarations of one random program, one per line.
fn program(seed: u64) -> Vec<String> {
    let mut rng = Rng(seed);
    if rng.chance(40) {
        return chain_program(&mut rng);
    }
    let aliases = 3 + rng.below(6);
    let funcs = 2 + rng.below(5);
    let mut lines = Vec::new();
    for i in 0..aliases {
        let base = if i > 0 && rng.chance(35) {
            format!("T{}", rng.below(i))
        } else {
            String::from("Int")
        };
        let mut terms = Vec::new();
        for _ in 0..=rng.below(3) {
            let f = rng.below(funcs);
            terms.push(match rng.below(10) {
                0 => format!("self > {}", rng.range(-2, 3)),
                1 => format!("self <= {}", rng.range(3, 10)),
                2 => format!("self == f{f}()"),
                3 => format!("self >= f{f}()"),
                4 => format!("f{f}() > {}", rng.range(-1, 3)),
                5 => format!("(self == {} || self == f{f}())", rng.range(0, 4)),
                6 => String::from("true"),
                7 => format!("{} == true", tautology(4 + rng.below(9))),
                8 => format!("self == {}", rng.range(0, 4)),
                _ => format!("self >= 1 && self <= {}", rng.range(1, 6)),
            });
        }
        lines.push(format!("type T{i} = {base} where {}", terms.join(" && ")));
    }
    for f in 0..funcs {
        let value = rng.range(0, 6);
        if rng.chance(85) {
            lines.push(format!(
                "fn f{f}() -> T{} {{ {value} }}",
                rng.below(aliases)
            ));
        } else {
            lines.push(format!("fn f{f}() -> Int {{ {value} }}"));
        }
    }
    let (a, b) = (rng.below(aliases), rng.below(aliases));
    lines.push(format!("pub fn u(x: T{a}) -> T{b} {{ x }}"));
    lines.push(format!(
        "pub fn w(x: Int) -> Int {{ match T{b}.of(x) {{ Some(v) => v, None => 0 }} }}"
    ));
    lines.push(format!("pub fn z() -> T{a} {{ f{}() }}", rng.below(funcs)));
    lines
}

/// A chain linked through results: `T{i} = Int where self == f{i}()` with
/// `f{i}() -> T{i+1} { c }`, ending in an alias whose predicate is costly to assume, with
/// parent links, extra bounds and a call back to the start mixed in.
fn chain_program(rng: &mut Rng) -> Vec<String> {
    let links = 3 + rng.below(8);
    let c = rng.range(0, 2);
    let mut lines = Vec::new();
    for i in 0..links {
        let mut pred = format!("self == f{i}()");
        if rng.chance(20) {
            write!(pred, " && self >= {}", rng.range(0, 2)).unwrap();
        }
        if rng.chance(15) {
            pred = format!("self >= 0 && (self == {c} || {pred})");
        }
        let base = if i > 0 && rng.chance(15) {
            format!("T{}", rng.below(i))
        } else {
            String::from("Int")
        };
        lines.push(format!("type T{i} = {base} where {pred}"));
        lines.push(format!("fn f{i}() -> T{} {{ {c} }}", i + 1));
    }
    let last = if rng.chance(70) { c } else { c + 1 };
    let mut pred = format!("self == {last}");
    if rng.chance(80) {
        write!(pred, " && {} == true", tautology(6 + rng.below(9))).unwrap();
    }
    if rng.chance(20) {
        pred.push_str(" && (self == 1 || self >= g())");
        lines.push(format!("fn g() -> T0 {{ {c} }}"));
    }
    lines.push(format!("type T{links} = Int where {pred}"));
    for p in 0..rng.below(4) {
        lines.push(format!("type P{p} = T{} where true", rng.below(links + 1)));
    }
    lines.push(String::from("pub fn main() -> T0 { f0() }"));
    lines.push(format!(
        "pub fn u(x: T{}) -> Int {{ x }}",
        rng.below(links + 1)
    ));
    lines
}

/// Where `span` points: its line's text and its columns on that line.
fn place(text: &str, span: Span) -> (String, usize, usize) {
    let start = usize::try_from(span.start).unwrap();
    let end = usize::try_from(span.end).unwrap();
    let line_start = text
        .get(..start)
        .and_then(|t| t.rfind('\n'))
        .map_or(0, |i| i + 1);
    let line_end = text
        .get(line_start..)
        .and_then(|t| t.find('\n'))
        .map_or(text.len(), |i| line_start + i);
    let line = text
        .get(line_start..line_end)
        .unwrap_or_default()
        .to_owned();
    (line, start - line_start, end.saturating_sub(line_start))
}

type Key = (
    String,
    String,
    (String, usize, usize),
    Vec<(String, usize, usize)>,
);

/// The diagnostics of `lines` in order, each keyed independently of where its line is.
fn verdicts(lines: &[String]) -> Vec<Key> {
    let text = lines.join("\n");
    let mut set = SourceSet::new();
    set.add("main", &text).unwrap();
    let diags: Vec<Diagnostic> =
        compile_sources_with_options(&set, "main", &CompileOptions::default())
            .err()
            .unwrap_or_default();
    let mut keys: Vec<Key> = diags
        .iter()
        .map(|d| {
            let mut labels: Vec<_> = d.labels.iter().map(|l| place(&text, l.span)).collect();
            labels.sort();
            (
                d.code.to_owned(),
                d.message.clone(),
                place(&text, d.span),
                labels,
            )
        })
        .collect();
    keys.sort();
    keys
}

/// Seeds whose program gets different diagnostics in some permutation.
fn order_dependent(seeds: u64) -> Vec<u64> {
    let mut found = Vec::new();
    for seed in 0..seeds {
        let lines = program(seed);
        let expected = verdicts(&lines);
        let mut rng = Rng(seed ^ 0xA5A5_5A5A);
        for _ in 0..3 {
            let mut shuffled = lines.clone();
            for i in (1..shuffled.len()).rev() {
                shuffled.swap(i, rng.below(i + 1));
            }
            if verdicts(&shuffled) != expected {
                found.push(seed);
                break;
            }
        }
    }
    found
}

#[test]
fn verdicts_do_not_depend_on_declaration_order() {
    let seeds = std::env::var("MORROW_ORDER_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    let found = order_dependent(seeds);
    eprintln!(
        "{} of {seeds} programs depend on declaration order",
        found.len()
    );
    assert!(
        found.is_empty(),
        "order-dependent seeds: {found:?}; first program:\n{}",
        found
            .first()
            .map(|&s| program(s).join("\n"))
            .unwrap_or_default()
    );
}
