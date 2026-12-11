#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

//! v0.12 syntax: refined type aliases (`where ... else "..."`), `requires` / `ensures`
//! contract clauses, and the contextual-keyword guarantees around them.

use morrow_core::{CompileLimits, Diagnostic, SourceId};
use morrow_syntax::{ContractKind, ExprKind, Item, StmtKind, parse};

fn parse_with_diags(src: &str) -> (morrow_syntax::Module, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let module = parse(SourceId(0), src, &CompileLimits::default(), &mut diags);
    (module, diags)
}

fn parse_ok(src: &str) -> morrow_syntax::Module {
    let (module, diags) = parse_with_diags(src);
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:#?}");
    module
}

#[cfg(feature = "fmt")]
fn format_idempotent(src: &str) -> String {
    let limits = CompileLimits::default();
    let once =
        morrow_syntax::format::format_source(SourceId(0), src, &limits).expect("first format");
    let twice =
        morrow_syntax::format::format_source(SourceId(0), &once, &limits).expect("second format");
    assert_eq!(once, twice, "formatter is not idempotent");
    let (_, diags) = parse_with_diags(&once);
    assert!(
        diags.is_empty(),
        "formatted output failed to parse:\n{once}\ndiags: {diags:#?}"
    );
    once
}

#[test]
fn parses_refined_type_aliases() {
    let module = parse_ok(
        "pub type Percent = Int where 0 <= self && self <= 100\n\
         type InternalNote = PostReplyInput\n    where self.visibility == Visibility::Internal\n    else \"an internal note could become public\"\n\
         type Plain = Int\n",
    );
    let aliases: Vec<_> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::TypeAlias(d) => Some(d),
            _ => None,
        })
        .collect();
    assert_eq!(aliases.len(), 3);
    let percent = aliases[0].refinement.as_ref().expect("Percent is refined");
    assert!(matches!(percent.pred.kind, ExprKind::Binary { .. }));
    assert!(percent.message.is_none());
    let note = aliases[1]
        .refinement
        .as_ref()
        .expect("InternalNote is refined");
    assert_eq!(
        note.message.as_ref().map(|m| m.text.as_str()),
        Some("an internal note could become public")
    );
    assert!(aliases[2].refinement.is_none());
}

#[test]
fn parses_contract_clauses_on_every_function_form() {
    let module = parse_ok(
        "fn clamp(x: Int) -> Int\n    requires x > -1000\n    ensures result >= 0 else \"negative\"\n{\n    x\n}\n\
         pub extern fn post(n: Int) -> Int requires n > 0\n\
         expect pub fn render(n: Int) -> String requires n >= 0 ensures !result.is_empty()\n\
         impl Point {\n    fn scale(self, k: Int) -> Int requires k != 0 { k }\n}\n\
         record Point { x: Int }\n",
    );
    let mut kinds = Vec::new();
    for item in &module.items {
        match item {
            Item::Fn(d) => kinds.extend(d.contracts.iter().map(|c| c.kind)),
            Item::ExternFn(d) => kinds.extend(d.contracts.iter().map(|c| c.kind)),
            Item::ExpectFn(d) => kinds.extend(d.contracts.iter().map(|c| c.kind)),
            Item::Impl(d) => {
                for m in &d.methods {
                    kinds.extend(m.contracts.iter().map(|c| c.kind));
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        kinds,
        [
            ContractKind::Requires,
            ContractKind::Ensures,
            ContractKind::Requires,
            ContractKind::Requires,
            ContractKind::Ensures,
            ContractKind::Requires,
        ]
    );
}

#[test]
fn contextual_keywords_stay_usable_as_names() {
    let module = parse_ok(
        "fn where(requires: Int, ensures: Int) -> Int {\n    let result = requires + ensures\n    let where = result\n    where\n}\n\
         fn requires() -> Int { 1 }\n\
         fn ensures() -> Int { requires() }\n",
    );
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected fn");
    };
    assert_eq!(f.name, "where");
    assert_eq!(f.contracts.len(), 0);
    assert!(matches!(&f.body.stmts[0].kind, StmtKind::Let { name, .. } if name == "result"));
    assert_eq!(module.items.len(), 3);
}

#[test]
fn else_message_must_be_a_string_literal() {
    let (_, diags) = parse_with_diags("type P = Int where self > 0 else 3\n");
    assert!(
        diags
            .iter()
            .any(|d| d.message.contains("string literal message after `else`")),
        "{diags:#?}"
    );
}

#[cfg(feature = "fmt")]
#[test]
fn formats_refinements_and_contracts_canonically() {
    let src = "pub   type Percent=Int where 0<=self&&self<=100\n\
pub type InternalNote = PostReplyInput\n  where self.visibility == PostReplyInputVisibility::Internal\n        else \"an internal note could become public\"\n\
pub extern fn post_note(note:InternalNote)->Result<Int,String> requires note.body.len()>0 else \"empty\"\n\
fn clamp(x: Int) -> Int\n  requires x > -1000\n      ensures result >= 0 && result <= 100 else \"out of range\"\n{ if x < 0 { 0 } else { x } }\n\
fn twice(x: Int) -> Int requires x < 100 { x * 2 }\n\
expect pub fn render(n: Int) -> String\n requires n >= 0\n";
    let formatted = format_idempotent(src);
    assert_eq!(
        formatted,
        "pub type Percent = Int where 0 <= self && self <= 100\n\
\n\
pub type InternalNote = PostReplyInput\n    where self.visibility == PostReplyInputVisibility::Internal\n    else \"an internal note could become public\"\n\
\n\
pub extern fn post_note(note: InternalNote) -> Result<Int, String> requires note.body.len() > 0 else \"empty\"\n\
\n\
fn clamp(x: Int) -> Int\n    requires x > -1000\n    ensures result >= 0 && result <= 100 else \"out of range\"\n{\n    if x < 0 { 0 } else { x }\n}\n\
\n\
fn twice(x: Int) -> Int requires x < 100 { x * 2 }\n\
\n\
expect pub fn render(n: Int) -> String\n    requires n >= 0\n"
    );
}

#[cfg(feature = "fmt")]
#[test]
fn formats_impl_method_contracts() {
    let src = "record Point { x: Int }\nimpl Point {\n    pub fn scale(self, k: Int) -> Int\n        requires k != 0\n        ensures result != 0\n    {\n        self.x * k\n    }\n}\n";
    let formatted = format_idempotent(src);
    assert_eq!(
        formatted,
        "record Point {\n    x: Int,\n}\n\nimpl Point {\n    pub fn scale(self, k: Int) -> Int\n        requires k != 0\n        ensures result != 0\n    {\n        self.x * k\n    }\n}\n"
    );
}
