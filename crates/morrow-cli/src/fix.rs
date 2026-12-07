//! `morrow fix`: apply machine-applicable compiler fixes to the entry file.

use std::fmt::Write as _;
use std::fs;

use morrow::{
    Applicability, CompileLimits, CompileOptions, Diagnostic, Severity, SourceId, SourceSet,
};
use morrow_core::compute_line_col;
use morrow_core::json::JsonWriter;

use crate::args::FixArgs;
use crate::commands::{discover, read_text};
use crate::report::{self, Failure};

/// Fix passes: a later pass picks up fixes that conflicted with or were uncovered by an
/// earlier one. Bounded so a fix that does not resolve its diagnostic cannot loop.
const MAX_PASSES: usize = 4;

/// A byte-range replacement in the entry file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// A fix chosen for application in one pass.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Planned {
    code: &'static str,
    title: String,
    edits: Vec<Edit>,
}

/// An applied fix, located in the text it was applied to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Applied {
    code: &'static str,
    title: String,
    line: u32,
    col: u32,
}

/// Whether two edits touch the same bytes, or insert at the same offset (ambiguous order).
const fn conflicts(a: &Edit, b: &Edit) -> bool {
    a.start == b.start || (a.start < b.end && b.start < a.end)
}

/// Convert a fix's edits to byte ranges in `text`, or `None` if any edit targets another
/// file, is out of bounds, splits a UTF-8 character, or overlaps a sibling edit.
fn edits_for(fix: &morrow::Fix, text: &str) -> Option<Vec<Edit>> {
    if fix.edits.is_empty() {
        return None;
    }
    let mut edits = Vec::with_capacity(fix.edits.len());
    for edit in &fix.edits {
        if edit.span.source != SourceId(0) {
            return None;
        }
        let start = usize::try_from(edit.span.start).ok()?;
        let end = usize::try_from(edit.span.end).ok()?;
        if start > end
            || end > text.len()
            || !text.is_char_boundary(start)
            || !text.is_char_boundary(end)
        {
            return None;
        }
        edits.push(Edit {
            start,
            end,
            text: edit.new_text.clone(),
        });
    }
    edits.sort_by_key(|e| (e.start, e.end));
    let overlapping = edits
        .iter()
        .zip(edits.iter().skip(1))
        .any(|(a, b)| conflicts(a, b));
    (!overlapping).then_some(edits)
}

/// Pick at most one machine-applicable fix per diagnostic, skipping conflicting ones.
fn plan(diags: &[Diagnostic], text: &str) -> Vec<Planned> {
    let mut planned: Vec<Planned> = Vec::new();
    for diag in diags {
        for fix in &diag.fixes {
            if fix.applicability != Applicability::MachineApplicable {
                continue;
            }
            let Some(edits) = edits_for(fix, text) else {
                continue;
            };
            // Two diagnostics often offer the very same fix (e.g. two assignments to one
            // immutable `x`); apply it once.
            if planned.iter().any(|p| p.edits == edits) {
                break;
            }
            let clash = planned
                .iter()
                .flat_map(|p| p.edits.iter())
                .any(|taken| edits.iter().any(|e| conflicts(e, taken)));
            if clash {
                continue;
            }
            planned.push(Planned {
                code: diag.code,
                title: fix.title.clone(),
                edits,
            });
            break;
        }
    }
    planned
}

/// Apply non-overlapping `edits` to `text`, last offset first so earlier offsets stay valid.
fn apply(text: &str, planned: &[Planned]) -> Option<String> {
    let mut edits: Vec<&Edit> = planned.iter().flat_map(|p| p.edits.iter()).collect();
    edits.sort_by_key(|e| std::cmp::Reverse((e.start, e.end)));
    let mut out = String::new();
    let mut tail_start = text.len();
    let mut pieces: Vec<&str> = Vec::with_capacity(edits.len().saturating_mul(2));
    for edit in &edits {
        if edit.end > tail_start {
            return None;
        }
        pieces.push(text.get(edit.end..tail_start)?);
        pieces.push(&edit.text);
        tail_start = edit.start;
    }
    out.push_str(text.get(..tail_start)?);
    for piece in pieces.iter().rev() {
        out.push_str(piece);
    }
    Some(out)
}

/// A copy of `sources` whose entry module (`SourceId(0)`) has `text`.
fn with_entry_text(sources: &SourceSet, text: &str) -> Result<SourceSet, Failure> {
    let mut out = SourceSet::new();
    for file in sources.files() {
        let body = if file.id == SourceId(0) {
            text
        } else {
            file.text.as_str()
        };
        let added = match &file.origin {
            Some(origin) => out.add_with_origin(file.name.clone(), body, origin.clone()),
            None => out.add(file.name.clone(), body),
        };
        added.map_err(|err| Failure::Error(format!("cannot load `{}`: {err}", file.name)))?;
    }
    Ok(out)
}

fn analyze(sources: &SourceSet, root: &str) -> Vec<Diagnostic> {
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: true,
    };
    morrow::analyze(sources, root, &options).diagnostics
}

/// Machine-applicable fixes still offered for the entry file.
fn pending(diags: &[Diagnostic]) -> usize {
    diags
        .iter()
        .filter(|d| {
            d.fixes.iter().any(|f| {
                f.applicability == Applicability::MachineApplicable
                    && f.edits.iter().all(|e| e.span.source == SourceId(0))
            })
        })
        .count()
}

pub fn fix(args: &FixArgs) -> Result<(), Failure> {
    let original = read_text(&args.input)?;
    let (sources, root, _) = discover(&args.input, &original, &args.libs)?;
    let mut current = original.clone();
    let mut applied: Vec<Applied> = Vec::new();
    let mut diags = analyze(&sources, &root);
    for _ in 0..MAX_PASSES {
        let planned = plan(&diags, &current);
        if planned.is_empty() {
            break;
        }
        let next = apply(&current, &planned).ok_or_else(|| {
            Failure::Error(String::from(
                "internal error: fix edits could not be applied",
            ))
        })?;
        for p in planned {
            let offset = p.edits.first().map_or(0, |e| e.start);
            let pos = compute_line_col(&current, u32::try_from(offset).unwrap_or(u32::MAX));
            applied.push(Applied {
                code: p.code,
                title: p.title,
                line: pos.line,
                col: pos.col,
            });
        }
        current = next;
        diags = analyze(&with_entry_text(&sources, &current)?, &root);
    }

    let write = !args.dry_run && current != original;
    if write {
        fs::write(&args.input, &current).map_err(|err| {
            Failure::Error(format!("cannot write `{}`: {err}", args.input.display()))
        })?;
    }
    let remaining = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let skipped = pending(&diags);
    let path = args.input.display().to_string();
    if args.json {
        return report::stdout(&json_report(
            &applied,
            args.dry_run,
            write,
            skipped,
            remaining,
        ));
    }
    let mut out = String::new();
    let verb = if args.dry_run { "would fix" } else { "fixed" };
    for fix in &applied {
        let _ = writeln!(
            out,
            "{verb} {path}:{}:{}: [{}] {}",
            fix.line, fix.col, fix.code, fix.title
        );
    }
    let count = fixes(applied.len());
    if applied.is_empty() {
        let _ = writeln!(out, "no machine-applicable fixes for `{path}`");
    } else if args.dry_run {
        let _ = writeln!(
            out,
            "would apply {count} to `{path}` (dry run: file unchanged)"
        );
    } else {
        let _ = writeln!(out, "applied {count} to `{path}`");
    }
    if skipped > 0 {
        let _ = writeln!(
            out,
            "skipped {} that could not be applied safely",
            fixes(skipped)
        );
    }
    if remaining > 0 {
        let _ = writeln!(
            out,
            "{} remaining; run `morrow check {path}` for details",
            report::plural(remaining, "error")
        );
    }
    report::stdout(&out)
}

/// `1 fix`, `2 fixes`.
fn fixes(count: usize) -> String {
    if count == 1 {
        String::from("1 fix")
    } else {
        format!("{count} fixes")
    }
}

fn json_report(
    applied: &[Applied],
    dry_run: bool,
    written: bool,
    skipped: usize,
    remaining: usize,
) -> String {
    let mut w = JsonWriter::new();
    w.push_raw("{\"ok\":true,\"applied\":");
    w.push_u64(u64::try_from(applied.len()).unwrap_or(u64::MAX));
    w.push_raw(",\"dry_run\":");
    w.push_raw(if dry_run { "true" } else { "false" });
    w.push_raw(",\"written\":");
    w.push_raw(if written { "true" } else { "false" });
    w.push_raw(",\"fixes\":[");
    for (idx, fix) in applied.iter().enumerate() {
        if idx > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"code\":");
        w.push_str(fix.code);
        w.push_raw(",\"title\":");
        w.push_str(&fix.title);
        w.push_raw(",\"line\":");
        w.push_u64(u64::from(fix.line));
        w.push_raw(",\"col\":");
        w.push_u64(u64::from(fix.col));
        w.push_char('}');
    }
    w.push_raw("],\"skipped\":");
    w.push_u64(u64::try_from(skipped).unwrap_or(u64::MAX));
    w.push_raw(",\"remaining_errors\":");
    w.push_u64(u64::try_from(remaining).unwrap_or(u64::MAX));
    w.push_raw("}\n");
    w.into_string()
}

#[cfg(test)]
mod tests {
    use morrow::{Fix, Span, TextEdit};

    use super::*;

    fn diag(code: &'static str, fixes: Vec<Fix>) -> Diagnostic {
        let mut d = Diagnostic::error(code, Span::new(SourceId(0), 0, 0), "msg");
        d.fixes = fixes;
        d
    }

    fn fix(edits: &[(u32, u32, &str)]) -> Fix {
        fix_in(SourceId(0), Applicability::MachineApplicable, edits)
    }

    fn fix_in(source: SourceId, applicability: Applicability, edits: &[(u32, u32, &str)]) -> Fix {
        Fix::new(
            "title",
            applicability,
            edits
                .iter()
                .map(|(s, e, t)| TextEdit::new(Span::new(source, *s, *e), *t))
                .collect(),
        )
    }

    #[test]
    fn applies_in_reverse_order_and_skips_conflicts() {
        let text = "let a = 1\nlet b = 2\n";
        let diags = vec![
            diag("E0210", vec![fix(&[(0, 3, "let mut")])]),
            diag("E0210", vec![fix(&[(10, 13, "let mut")])]),
            // Overlaps the first fix: skipped.
            diag("E0001", vec![fix(&[(1, 2, "X")])]),
            // Same edit as the first fix: deduplicated.
            diag("E0210", vec![fix(&[(0, 3, "let mut")])]),
            // Not machine-applicable, in another file, or not on a char boundary: ignored.
            diag(
                "E0103",
                vec![fix_in(
                    SourceId(0),
                    Applicability::MaybeIncorrect,
                    &[(4, 5, "z")],
                )],
            ),
            diag(
                "E0103",
                vec![fix_in(
                    SourceId(1),
                    Applicability::MachineApplicable,
                    &[(4, 5, "z")],
                )],
            ),
            diag("E0103", vec![fix(&[(4, 99, "z")])]),
        ];
        let planned = plan(&diags, text);
        assert_eq!(planned.len(), 2);
        assert_eq!(
            apply(text, &planned).unwrap(),
            "let mut a = 1\nlet mut b = 2\n"
        );
    }

    #[test]
    fn rejects_edits_inside_a_character_and_same_offset_inserts() {
        let text = "\"é\"";
        assert!(edits_for(&fix(&[(2, 3, "e")]), text).is_none());
        assert!(edits_for(&fix(&[(1, 3, "e")]), text).is_some());
        assert!(edits_for(&fix(&[(1, 1, "a"), (1, 1, "b")]), text).is_none());
        assert!(edits_for(&fix(&[]), text).is_none());
        let multi = edits_for(&fix(&[(3, 4, "'"), (0, 1, "'")]), text).unwrap();
        let planned = vec![Planned {
            code: "E0000",
            title: String::new(),
            edits: multi,
        }];
        assert_eq!(apply(text, &planned).unwrap(), "'é'");
    }

    #[test]
    fn json_report_shape() {
        let applied = vec![Applied {
            code: "E0210",
            title: String::from("make `x` mutable"),
            line: 2,
            col: 5,
        }];
        assert_eq!(
            json_report(&applied, true, false, 0, 0),
            "{\"ok\":true,\"applied\":1,\"dry_run\":true,\"written\":false,\"fixes\":[{\"code\":\"E0210\",\"title\":\"make `x` mutable\",\"line\":2,\"col\":5}],\"skipped\":0,\"remaining_errors\":0}\n"
        );
    }
}
