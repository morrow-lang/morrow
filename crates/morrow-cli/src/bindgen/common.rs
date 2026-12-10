//! Helpers shared by every `morrow bindgen` back end: the canonical contract manifest and its
//! digest, identifier case conversion, keyword escaping, unique naming, string literals, doc
//! comments, and a scan of which Morrow type shapes an interface uses.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use morrow::MapKeyType;
use morrow::contract::{Contract, ContractConst, ContractFn};

use super::{Function, Model, Shape, Ty};
use crate::args::BindgenMode;

// ----- contract manifest ------------------------------------------------------------------

/// The structural contract of `model`, as the shared `morrow::contract` verifier reads it.
pub fn contract(model: &Model) -> Contract {
    let item = |f: &Function| ContractFn {
        name: f.name.clone(),
        signature: f.contract.clone(),
        uses: f.uses.clone(),
    };
    Contract {
        interface: model.interface.clone(),
        externs: model.externs.iter().map(item).collect(),
        exports: model.exports.iter().map(item).collect(),
        consts: model
            .consts
            .iter()
            .map(|c| ContractConst {
                name: c.name.clone(),
                ty: c.ty.morrow().to_owned(),
                optional: c.optional,
            })
            .collect(),
    }
}

/// Canonical contract manifest JSON, embedded in every generated file as `CONTRACT_JSON`.
pub fn contract_json(model: &Model) -> String {
    contract(model).to_json()
}

/// Lowercase hex SHA-256 of [`contract_json`], embedded as `CONTRACT_SHA256`.
pub fn contract_sha256(model: &Model) -> String {
    morrow::sha256::sha256_hex(contract_json(model).as_bytes())
}

/// The `CONTRACT_SHA256` digest recorded in generated text, if any.
pub fn recorded_sha256(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (_, rest) = line.split_once("CONTRACT_SHA256")?;
        let start = rest.find(|c: char| c.is_ascii_hexdigit())?;
        let digest: String = rest
            .chars()
            .skip(start)
            .take_while(char::is_ascii_hexdigit)
            .collect();
        (digest.len() == 64).then_some(digest)
    })
}

/// Same as [`recorded_sha256`]; named for generated output that is known to carry one.
pub fn contract_sha256_of(text: &str) -> Option<String> {
    recorded_sha256(text)
}

/// Header lines (without comment markers) shared by every language.
pub fn header_lines(model: &Model, lang: &str, mode: BindgenMode) -> Vec<String> {
    let mode = match mode {
        BindgenMode::Both => "both",
        BindgenMode::Stepped => "stepped",
        BindgenMode::Blocking => "blocking",
    };
    let mut lines = vec![format!(
        "Typed {lang} host bindings for the Morrow host interface `{}`.",
        model.interface
    )];
    if let Some(contract) = &model.contract {
        lines.push(format!("Plugin contract module: `{contract}`."));
    }
    lines.push(format!("Mode: {mode}."));
    lines
}

// ----- identifiers ------------------------------------------------------------------------

/// Words of an identifier: split at `_`, at lower-to-upper changes, and before the last
/// capital of an acronym run (`HTTPServer` -> `HTTP`, `Server`).
pub fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' || !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let prev = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
        let next = chars.get(i.saturating_add(1)).copied();
        let boundary = c.is_ascii_uppercase()
            && prev.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
            });
        if boundary && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(c);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest: String = chars.collect();
    let rest = if word.chars().all(|c| !c.is_ascii_lowercase()) {
        rest.to_ascii_lowercase()
    } else {
        rest
    };
    format!("{}{rest}", first.to_ascii_uppercase())
}

/// `git_branches` -> `GitBranches`.
pub fn to_pascal_case(name: &str) -> String {
    let out: String = words(name).iter().map(|w| capitalize(w)).collect();
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        // Keep the name exported in Go and type-like elsewhere.
        return format!("V{out}");
    }
    fallback(out)
}

/// `git_branches` -> `gitBranches`.
pub fn to_camel_case(name: &str) -> String {
    let words = words(name);
    let mut out = String::new();
    for (i, word) in words.iter().enumerate() {
        if i == 0 {
            out.push_str(&word.to_ascii_lowercase());
        } else {
            out.push_str(&capitalize(word));
        }
    }
    fallback(out)
}

/// `fetchAll` -> `fetch_all`.
pub fn to_snake_case(name: &str) -> String {
    let out = words(name)
        .iter()
        .map(|w| w.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("_");
    fallback(out)
}

/// A name that cannot start with a digit and is never empty.
fn fallback(name: String) -> String {
    if name.is_empty() {
        String::from("value")
    } else if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v{name}")
    } else {
        name
    }
}

/// Append `_` to `name` while it is a keyword (Python, Go, and Zig style escaping).
pub fn escape_suffix(name: String, keywords: &[&str]) -> String {
    let mut name = name;
    while keywords.contains(&name.as_str()) {
        name.push('_');
    }
    name
}

/// The unqualified part of a qualified Morrow name (`zdeck.Candidate` -> `Candidate`).
pub fn short_name(qualified: &str) -> &str {
    qualified
        .rsplit_once('.')
        .map_or(qualified, |(_, short)| short)
}

/// Hands out names that are unique within one scope.
#[derive(Debug, Clone, Default)]
pub struct Namer {
    taken: BTreeSet<String>,
}

impl Namer {
    pub fn new(reserved: &[&str]) -> Self {
        Self {
            taken: reserved.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// `base`, or `base2`, `base3`, ... when taken.
    pub fn claim(&mut self, base: &str) -> String {
        let mut candidate = base.to_owned();
        let mut n: u32 = 2;
        while self.taken.contains(&candidate) {
            candidate = format!("{base}{n}");
            n = n.saturating_add(1);
        }
        self.taken.insert(candidate.clone());
        candidate
    }

    /// Whether `name` is already handed out or reserved.
    pub fn is_taken(&self, name: &str) -> bool {
        self.taken.contains(name)
    }
}

/// Unique `PascalCase` names for every nominal type, in model order. A short name shared by
/// two modules is prefixed with its module (`a.Item`, `b.Item` -> `AItem`, `BItem`).
pub fn type_names(model: &Model, namer: &mut Namer) -> Vec<String> {
    let shorts: Vec<&str> = model.types.iter().map(|t| short_name(&t.name)).collect();
    model
        .types
        .iter()
        .map(|t| {
            let short = short_name(&t.name);
            let shared = shorts.iter().filter(|s| **s == short).count() > 1;
            let base = if shared {
                to_pascal_case(&t.name.replace('.', "_"))
            } else {
                to_pascal_case(short)
            };
            namer.claim(&base)
        })
        .collect()
}

// ----- literals and comments --------------------------------------------------------------

/// How a string literal spells a non-ASCII or control character.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unicode {
    /// `\u00e9` and `\U0001f600` (Go, Python, C#).
    Fixed,
    /// `\u{e9}` (TypeScript, Swift, Zig).
    Braced,
}

/// A double-quoted string literal valid in every target language.
pub fn quote(text: &str, unicode: Unicode) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' '..='~' => out.push(c),
            _ => {
                let code = u32::from(c);
                let _ = match (unicode, code > 0xFFFF) {
                    (Unicode::Fixed, false) => write!(out, "\\u{code:04x}"),
                    (Unicode::Fixed, true) => write!(out, "\\U{code:08x}"),
                    (Unicode::Braced, _) => write!(out, "\\u{{{code:x}}}"),
                };
            }
        }
    }
    out.push('"');
    out
}

/// Doc text as line comments: each line prefixed with `indent` and `marker` (`///`, `#`).
pub fn doc_comment(out: &mut String, indent: &str, marker: &str, doc: Option<&str>) {
    let Some(doc) = doc else {
        return;
    };
    for line in doc.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            let _ = writeln!(out, "{indent}{marker}");
        } else {
            let _ = writeln!(out, "{indent}{marker} {line}");
        }
    }
}

/// Remove trailing blank lines, leaving exactly one final newline.
pub fn finish(mut text: String) -> String {
    while text.ends_with("\n\n") {
        text.pop();
    }
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

// ----- type usage -------------------------------------------------------------------------

/// Which Morrow type shapes appear anywhere in an interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // one flag per independent type shape
pub struct Uses {
    pub unit: bool,
    pub float: bool,
    pub list: bool,
    pub string_map: bool,
    pub int_map: bool,
    pub option: bool,
    /// An `Option` whose payload is itself an `Option`.
    pub nested_option: bool,
    /// An `Option<Unit>`.
    pub option_unit: bool,
    pub result: bool,
}

impl Uses {
    pub fn of(model: &Model) -> Self {
        let mut uses = Self::default();
        for nominal in &model.types {
            match &nominal.shape {
                Shape::Record(fields) => fields.iter().for_each(|f| uses.add(&f.ty)),
                Shape::Enum(variants) => variants
                    .iter()
                    .flat_map(|v| &v.payload)
                    .for_each(|ty| uses.add(ty)),
            }
        }
        for func in model.externs.iter().chain(&model.exports) {
            func.params.iter().for_each(|p| uses.add(&p.ty));
            uses.add(&func.ret);
        }
        uses
    }

    fn add(&mut self, ty: &Ty) {
        match ty {
            Ty::Unit => self.unit = true,
            Ty::Float => self.float = true,
            Ty::Bool | Ty::Int | Ty::String | Ty::Named(_) => {}
            Ty::List(inner) => {
                self.list = true;
                self.add(inner);
            }
            Ty::Map(key, value) => {
                match key {
                    MapKeyType::String => self.string_map = true,
                    MapKeyType::Int => self.int_map = true,
                }
                self.add(value);
            }
            Ty::Option(inner) => {
                self.option = true;
                match **inner {
                    Ty::Option(_) => self.nested_option = true,
                    Ty::Unit => self.option_unit = true,
                    _ => {}
                }
                self.add(inner);
            }
            Ty::Result(ok, err) => {
                self.result = true;
                self.add(ok);
                self.add(err);
            }
        }
    }
}

/// Whether a nominal enum has no payload on any variant.
pub fn is_unit_enum(variants: &[super::Variant]) -> bool {
    !variants.is_empty() && variants.iter().all(|v| v.payload.is_empty())
}

/// Structural identifier spelling of a type: `List<Option<Int>>` -> `ListOptionInt`.
pub fn mangle(ty: &Ty, named: &dyn Fn(&str) -> String) -> String {
    match ty {
        Ty::Unit => String::from("Unit"),
        Ty::Bool => String::from("Bool"),
        Ty::Int => String::from("Int"),
        Ty::Float => String::from("Float"),
        Ty::String => String::from("String"),
        Ty::List(inner) => format!("List{}", mangle(inner, named)),
        Ty::Map(MapKeyType::String, v) => format!("MapString{}", mangle(v, named)),
        Ty::Map(MapKeyType::Int, v) => format!("MapInt{}", mangle(v, named)),
        Ty::Option(inner) => format!("Option{}", mangle(inner, named)),
        Ty::Result(ok, err) => format!("Result{}Or{}", mangle(ok, named), mangle(err, named)),
        Ty::Named(name) => named(name),
    }
}

/// Record `ty` and every composite type inside it.
pub fn collect_composites(ty: &Ty, seen: &mut std::collections::BTreeMap<String, Ty>) {
    match ty {
        Ty::List(inner) | Ty::Map(_, inner) | Ty::Option(inner) => {
            seen.insert(ty.morrow(), ty.clone());
            collect_composites(inner, seen);
        }
        Ty::Result(ok, err) => {
            seen.insert(ty.morrow(), ty.clone());
            collect_composites(ok, seen);
            collect_composites(err, seen);
        }
        Ty::Unit | Ty::Bool | Ty::Int | Ty::Float | Ty::String | Ty::Named(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_identifier_case() {
        assert_eq!(to_pascal_case("git_branches"), "GitBranches");
        assert_eq!(to_pascal_case("fetchAll"), "FetchAll");
        assert_eq!(to_pascal_case("HTTPServer"), "HttpServer");
        assert_eq!(to_camel_case("git_branches"), "gitBranches");
        assert_eq!(to_camel_case("VERSION"), "version");
        assert_eq!(to_snake_case("fetchAll"), "fetch_all");
        assert_eq!(to_snake_case("HTTPServer"), "http_server");
        assert_eq!(to_snake_case("_"), "value");
        assert_eq!(to_pascal_case("2d"), "V2d");
    }

    #[test]
    fn quotes_and_escapes() {
        assert_eq!(quote("a\"b\\c", Unicode::Fixed), "\"a\\\"b\\\\c\"");
        assert_eq!(quote("é", Unicode::Fixed), "\"\\u00e9\"");
        assert_eq!(quote("é", Unicode::Braced), "\"\\u{e9}\"");
        assert_eq!(escape_suffix(String::from("class"), &["class"]), "class_");
    }

    #[test]
    fn finds_recorded_digests() {
        let digest = "ab".repeat(32);
        assert_eq!(
            recorded_sha256(&format!("x\nconst CONTRACT_SHA256 = \"{digest}\"\n")),
            Some(digest)
        );
        assert_eq!(recorded_sha256("CONTRACT_SHA256 = \"abc\""), None);
    }

    #[test]
    fn namer_claims_unique_names() {
        let mut namer = Namer::new(&["Verify"]);
        assert_eq!(namer.claim("Verify"), "Verify2");
        assert_eq!(namer.claim("Item"), "Item");
        assert_eq!(namer.claim("Item"), "Item2");
    }
}
