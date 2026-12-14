//! `morrow bindgen`: typed host bindings generated from a Morrow host interface module.
//!
//! The interface is compiled behind a synthetic root module that only imports it, so every
//! record, enum, and extern carries the qualified name a plugin sees at runtime
//! (`zdeck.Candidate`, `zdeck.git_branches`). The interface declares guest exports and metadata
//! with `expect`. An optional contract module can supply additional guest exports.
//!
//! Each signature is also rendered into a canonical structural form (nominal names plus the
//! ordered fields and variants of every type it reaches) by `morrow::CanonicalSignature`. The
//! generated `verify` checks a plugin through `morrow::check_signature`, the same renderer and
//! verifier the C ABI and every other host language use, so programs are matched by structure
//! and never by their program-local numeric `TypeId`s.

mod common;
mod csharp;
mod go;
mod python;
mod rust;
mod swift;
mod ts;
mod zig;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    Analysis, CanonicalSignature, CompileLimits, CompileOptions, ContractConst, ContractItem,
    ContractManifest, FnSig, MapKeyType, Program, SourceSet, SymbolKind, TypeDef, TypeRef,
    TypeTable,
};

use crate::args::{BindgenArgs, BindgenLang, Lib};
use crate::commands::read_text;
use crate::report::{self, Failure};

/// Name of the generated root module that imports the interface.
const SYNTHETIC_ROOT: &str = "morrow_bindgen_root";

pub fn bindgen(args: &BindgenArgs) -> Result<(), Failure> {
    let model = build_model(args)?;
    check_layout(&model, args.lang)?;
    let text = render(&model, args);
    if let Some(path) = &args.check {
        return check_output(path, &text);
    }
    args.out
        .as_ref()
        .map_or_else(|| report::stdout(&text), |path| write_output(path, &text))
}

/// Value types must have a finite native layout. Follow only inline edges:
/// Vec, slices, arrays and dictionaries already provide indirection.
fn check_layout(model: &Model, lang: BindgenLang) -> Result<(), Failure> {
    if !matches!(
        lang,
        BindgenLang::Rust | BindgenLang::Go | BindgenLang::Swift | BindgenLang::Zig
    ) {
        return Ok(());
    }
    let mut edges = BTreeMap::new();
    for nominal in &model.types {
        let mut stack: Vec<&Ty> = match &nominal.shape {
            Shape::Record(fields) => fields.iter().map(|f| &f.ty).collect(),
            Shape::Enum(variants) => variants.iter().flat_map(|v| &v.payload).collect(),
        };
        let mut inline = Vec::new();
        while let Some(ty) = stack.pop() {
            match ty {
                Ty::Named(name) => inline.push(name.as_str()),
                Ty::Option(t) if lang != BindgenLang::Go => stack.push(t),
                Ty::Result(ok, err) => {
                    stack.push(ok);
                    stack.push(err);
                }
                _ => {}
            }
        }
        edges.insert(nominal.name.as_str(), inline);
    }
    let mut done = BTreeSet::new();
    let mut active = BTreeSet::new();
    for root in edges.keys() {
        let mut work = vec![(*root, false)];
        while let Some((name, leaving)) = work.pop() {
            if leaving {
                active.remove(name);
                done.insert(name);
            } else if !done.contains(name) {
                if !active.insert(name) {
                    return Err(Failure::Error(format!(
                        "`{name}` needs recursive inline storage in {} bindings. Break the cycle with a List or Map, or use --lang contract with hand-written conversions.",
                        lang.name()
                    )));
                }
                work.push((name, true));
                if let Some(children) = edges.get(name) {
                    work.extend(children.iter().map(|&child| (child, false)));
                }
            }
        }
    }
    Ok(())
}

/// Render `model` in the language and with the options `args` selects.
fn render(model: &Model, args: &BindgenArgs) -> String {
    match args.lang {
        BindgenLang::Rust => rust::render(model, args.mode, args.serde),
        BindgenLang::Contract => {
            let mut json = contract_manifest(model).to_json();
            json.push('\n');
            json
        }
        BindgenLang::Go => go::render(model, args.mode, args.package.as_deref()),
        BindgenLang::TypeScript => ts::render(model, args.mode),
        BindgenLang::Python => python::render(model, args.mode),
        BindgenLang::Swift => swift::render(model, args.mode),
        BindgenLang::CSharp => csharp::render(model, args.mode, args.namespace.as_deref()),
        BindgenLang::Zig => zig::render(model, args.mode),
    }
}

/// Bindings for an in-memory interface module, byte for byte what `morrow bindgen` writes
/// for `args` when `args.interface.path` holds `source`. `morrow init` uses it, so the
/// bindings it scaffolds never drift from the CLI's.
pub fn render_source(args: &BindgenArgs, source: &str) -> Result<String, Failure> {
    let module = ModuleText {
        name: args.interface.name.clone(),
        text: source.to_owned(),
        origin: args.interface.path.display().to_string(),
    };
    let model = model_from(&args.interface, &[module], None)?;
    check_layout(&model, args.lang)?;
    Ok(render(&model, args))
}

/// The model's exports, externs, and constants as the shared canonical contract.
fn contract_manifest(model: &Model) -> ContractManifest {
    let item = |f: &Function| ContractItem {
        name: f.name.clone(),
        signature: CanonicalSignature {
            signature: f.contract.signature.clone(),
            types: f.contract.types.clone(),
        },
        uses: f.uses.clone(),
    };
    ContractManifest::new(
        Some(model.interface.clone()),
        model.exports.iter().map(item).collect(),
        model.externs.iter().map(item).collect(),
        model
            .consts
            .iter()
            .map(|c| ContractConst {
                name: c.name.clone(),
                ty: c.ty.morrow().to_owned(),
                optional: c.optional,
            })
            .collect(),
    )
}

/// `--check <path>`: succeed when `path` already holds exactly `text`.
fn check_output(path: &Path, text: &str) -> Result<(), Failure> {
    let existing = fs::read_to_string(path)
        .map_err(|err| Failure::Error(format!("cannot read `{}`: {err}", path.display())))?;
    if existing == text {
        return Ok(());
    }
    let recorded = common::recorded_sha256(&existing);
    let expected = common::contract_sha256_of(text);
    let why = match (recorded, expected) {
        (Some(found), Some(wanted)) if found != wanted => {
            format!("the interface contract changed (CONTRACT_SHA256 {found} -> {wanted})")
        }
        (None, _) => String::from("it has no CONTRACT_SHA256 (not generated by morrow bindgen?)"),
        _ => String::from(
            "the contract is unchanged, but the code differs (the file was edited, or the \
             options or generator changed)",
        ),
    };
    Err(Failure::Error(format!(
        "`{}` is out of date: {why}; regenerate it with the same `morrow bindgen` arguments \
         and `--out` instead of `--check`",
        path.display()
    )))
}

fn write_output(path: &Path, text: &str) -> Result<(), Failure> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            Failure::Error(format!("cannot create `{}`: {err}", parent.display()))
        })?;
    }
    fs::write(path, text)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", path.display())))
}

// ----- model ------------------------------------------------------------------------------

/// Everything the language back ends render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// Module name of the interface (`zdeck`).
    pub interface: String,
    /// Exact text of the interface module file.
    pub interface_source: String,
    /// Module name of the contract given with `--exports`, if any.
    pub contract: Option<String>,
    /// Nominal types in a stable order: interface types first, then contract types.
    pub types: Vec<Nominal>,
    /// Every extern declared by the interface module, in declaration order.
    pub externs: Vec<Function>,
    /// Expected exports from the interface, followed by additional contract module exports.
    pub exports: Vec<Function>,
    /// Public constants expected from the guest, in interface declaration order.
    pub consts: Vec<ExpectedConst>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedConst {
    pub name: String,
    pub optional: bool,
    pub ty: ConstTy,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstTy {
    Unit,
    Bool,
    Int,
    Float,
    String,
    StringList,
}

impl ConstTy {
    fn from_ref(ty: &TypeRef) -> Option<Self> {
        Some(match ty {
            TypeRef::Unit => Self::Unit,
            TypeRef::Bool => Self::Bool,
            TypeRef::Int => Self::Int,
            TypeRef::Float => Self::Float,
            TypeRef::String => Self::String,
            TypeRef::List(inner) if **inner == TypeRef::String => Self::StringList,
            _ => return None,
        })
    }

    pub const fn morrow(self) -> &'static str {
        match self {
            Self::Unit => "Unit",
            Self::Bool => "Bool",
            Self::Int => "Int",
            Self::Float => "Float",
            Self::String => "String",
            Self::StringList => "List<String>",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nominal {
    /// Qualified runtime type name (`zdeck.Candidate`, or `Options` for a contract root type).
    pub name: String,
    pub doc: Option<String>,
    pub shape: Shape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    Record(Vec<Field>),
    Enum(Vec<Variant>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub ty: Ty,
    pub doc: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub name: String,
    pub payload: Vec<Ty>,
    pub doc: Option<String>,
}

/// A Morrow type with nominal types resolved to their qualified names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    Unit,
    Bool,
    Int,
    Float,
    String,
    List(Box<Self>),
    Map(MapKeyType, Box<Self>),
    Option(Box<Self>),
    Result(Box<Self>, Box<Self>),
    Named(String),
}

impl Ty {
    fn from_ref(types: &TypeTable, ty: &TypeRef) -> Result<Self, Failure> {
        Ok(match ty {
            TypeRef::Unit => Self::Unit,
            TypeRef::Bool => Self::Bool,
            TypeRef::Int => Self::Int,
            TypeRef::Float => Self::Float,
            TypeRef::String => Self::String,
            TypeRef::List(inner) => Self::List(Box::new(Self::from_ref(types, inner)?)),
            TypeRef::Map(key, value) => Self::Map(*key, Box::new(Self::from_ref(types, value)?)),
            TypeRef::Option(inner) => Self::Option(Box::new(Self::from_ref(types, inner)?)),
            TypeRef::Result(ok, err) => Self::Result(
                Box::new(Self::from_ref(types, ok)?),
                Box::new(Self::from_ref(types, err)?),
            ),
            TypeRef::Record(id) | TypeRef::Enum(id) => {
                let def = types.get(*id).ok_or_else(|| {
                    Failure::Error(format!("compiled program has no type #{}", id.0))
                })?;
                Self::Named(def.name().to_owned())
            }
        })
    }

    /// Morrow spelling, e.g. `List<zdeck.Candidate>`.
    pub fn morrow(&self) -> String {
        match self {
            Self::Unit => String::from("Unit"),
            Self::Bool => String::from("Bool"),
            Self::Int => String::from("Int"),
            Self::Float => String::from("Float"),
            Self::String => String::from("String"),
            Self::List(inner) => format!("List<{}>", inner.morrow()),
            Self::Map(key, value) => format!("Map<{key}, {}>", value.morrow()),
            Self::Option(inner) => format!("Option<{}>", inner.morrow()),
            Self::Result(ok, err) => format!("Result<{}, {}>", ok.morrow(), err.morrow()),
            Self::Named(name) => name.clone(),
        }
    }

    fn named(&self, out: &mut Vec<String>) {
        match self {
            Self::Unit | Self::Bool | Self::Int | Self::Float | Self::String => {}
            Self::List(inner) | Self::Map(_, inner) | Self::Option(inner) => inner.named(out),
            Self::Result(ok, err) => {
                ok.named(out);
                err.named(out);
            }
            Self::Named(name) => out.push(name.clone()),
        }
    }
}

/// An extern of the interface or an export of the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Function {
    /// Runtime name: qualified for externs (`zdeck.git_branches`), plain for exports.
    pub name: String,
    /// Unqualified source name (`git_branches`).
    pub short: String,
    pub params: Vec<Param>,
    pub ret: Ty,
    pub doc: Option<String>,
    pub contract: Contract,
    pub uses: Option<Vec<String>>,
}

impl Function {
    /// Morrow spelling of the declaration, e.g. `git_branches(cwd: String) -> List<String>`.
    pub fn morrow(&self) -> String {
        let params: Vec<String> = self
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty.morrow()))
            .collect();
        format!(
            "{}({}) -> {}",
            self.name,
            params.join(", "),
            self.ret.morrow()
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Ty,
}

/// Canonical structural form of one signature, compared verbatim by the generated `verify`
/// and by the shared `morrow::contract` verifier every other language delegates to.
pub use morrow::contract::Signature as Contract;

/// Canonical structural rendering of `sig`; see [`morrow::contract::signature`].
///
/// Keep in sync with the `bindgen_render_*` functions emitted by `rust.rs`: the generated
/// Rust `verify` compares its rendering of a plugin against these strings.
pub fn contract(types: &TypeTable, sig: &FnSig) -> Contract {
    morrow::contract::signature(types, sig)
}

// ----- loading ----------------------------------------------------------------------------

/// A module file read from disk.
struct ModuleText {
    name: String,
    text: String,
    origin: String,
}

impl ModuleText {
    fn read(name: &str, path: &Path) -> Result<Self, Failure> {
        Ok(Self {
            name: name.to_owned(),
            text: read_text(path)?,
            origin: path.display().to_string(),
        })
    }
}

/// One compiled root with its semantic index.
struct Compiled {
    program: Arc<Program>,
    analysis: Analysis,
}

fn compile(root: &ModuleText, modules: &[ModuleText]) -> Result<Compiled, Failure> {
    let mut sources = SourceSet::new();
    for module in std::iter::once(root).chain(modules) {
        sources
            .add_with_origin(
                module.name.clone(),
                module.text.clone(),
                module.origin.clone(),
            )
            .map_err(|err| Failure::Error(format!("cannot load `{}`: {err}", module.origin)))?;
    }
    let program =
        morrow::compile(&sources, &root.name, &CompileLimits::default()).map_err(|err| {
            report::diagnostics(&err, err.sources(), false, "compile");
            Failure::Reported
        })?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests: false,
    };
    let analysis = morrow::analyze(&sources, &root.name, &options);
    Ok(Compiled { program, analysis })
}

fn check_names(interface: &Lib, contract: Option<&str>, libs: &[Lib]) -> Result<(), Failure> {
    let mut seen = BTreeSet::new();
    seen.insert(SYNTHETIC_ROOT);
    let names = std::iter::once(interface.name.as_str())
        .chain(contract)
        .chain(libs.iter().map(|lib| lib.name.as_str()));
    for name in names {
        if !seen.insert(name) {
            return Err(Failure::Error(format!(
                "module name `{name}` is used twice; rename one with `--interface <name>=<path>` \
                 or `--lib <name>=<path>`"
            )));
        }
    }
    Ok(())
}

// ----- semantic index (docs, visibility, parameter names) ---------------------------------

#[derive(Debug, Default)]
struct TypeDocs {
    doc: Option<String>,
    public: bool,
    members: BTreeMap<String, Option<String>>,
}

#[derive(Debug)]
struct FnDocs {
    doc: Option<String>,
    detail: String,
}

/// Docs and declarations of every analyzed module, keyed by `(module, name)`.
#[derive(Debug, Default)]
struct Index {
    types: BTreeMap<(String, String), TypeDocs>,
    fns: BTreeMap<(String, String), FnDocs>,
}

impl Index {
    fn add(&mut self, analysis: &Analysis) {
        for module in &analysis.modules {
            let mut owner: Option<(String, String)> = None;
            for sym in &module.symbols {
                let key = (module.module_name.clone(), sym.name.clone());
                match sym.kind {
                    SymbolKind::Record | SymbolKind::Enum => {
                        self.types.entry(key.clone()).or_insert_with(|| TypeDocs {
                            doc: sym.doc.clone(),
                            public: sym.public,
                            members: BTreeMap::new(),
                        });
                        owner = Some(key);
                    }
                    SymbolKind::Field | SymbolKind::Variant => {
                        if let Some(docs) = owner.as_ref().and_then(|o| self.types.get_mut(o)) {
                            docs.members
                                .entry(sym.name.clone())
                                .or_insert_with(|| sym.doc.clone());
                        }
                    }
                    SymbolKind::Function | SymbolKind::ExternFn => {
                        self.fns.entry(key).or_insert_with(|| FnDocs {
                            doc: sym.doc.clone(),
                            detail: sym.detail.clone(),
                        });
                        owner = None;
                    }
                    _ => owner = None,
                }
            }
        }
    }

    fn type_docs(&self, qualified: &str, root: &str) -> Option<&TypeDocs> {
        let (module, short) = split_qualified(qualified, root);
        self.types.get(&(module.to_owned(), short.to_owned()))
    }
}

/// `zdeck.Candidate` -> (`zdeck`, `Candidate`); a bare name belongs to `root`.
fn split_qualified<'a>(qualified: &'a str, root: &'a str) -> (&'a str, &'a str) {
    qualified.rsplit_once('.').unwrap_or((root, qualified))
}

/// Parameter names from an analysis detail such as `extern fn f(a: Int, b: Map<String, Int>)`.
pub fn param_names(detail: &str, count: usize) -> Option<Vec<String>> {
    let (_, rest) = detail.split_once('(')?;
    let mut names = Vec::new();
    let mut depth: u32 = 0;
    let mut segment = String::new();
    let mut chars = rest.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '-' if chars.peek() == Some(&'>') => {
                chars.next();
                segment.push_str("->");
                continue;
            }
            '(' | '<' | '[' => depth = depth.checked_add(1)?,
            ')' if depth == 0 => {
                if !segment.trim().is_empty() {
                    names.push(param_name(&segment)?);
                }
                return (names.len() == count).then_some(names);
            }
            ')' | '>' | ']' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                names.push(param_name(&segment)?);
                segment.clear();
                continue;
            }
            _ => {}
        }
        segment.push(c);
    }
    None
}

fn param_name(segment: &str) -> Option<String> {
    let (name, _) = segment.split_once(':')?;
    let name = name.trim();
    let mut chars = name.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then(|| name.to_owned())
}

fn function(
    types: &TypeTable,
    name: &str,
    short: &str,
    sig: &FnSig,
    docs: Option<&FnDocs>,
) -> Result<Function, Failure> {
    let names = docs
        .and_then(|d| param_names(&d.detail, sig.params.len()))
        .unwrap_or_else(|| (0..sig.params.len()).map(|i| format!("arg{i}")).collect());
    function_with_docs(
        types,
        name,
        short,
        sig,
        names,
        docs.and_then(|d| d.doc.clone()),
        None,
    )
}

fn function_with_docs(
    types: &TypeTable,
    name: &str,
    short: &str,
    sig: &FnSig,
    names: impl IntoIterator<Item = String>,
    doc: Option<String>,
    uses: Option<Vec<String>>,
) -> Result<Function, Failure> {
    let params = sig
        .params
        .iter()
        .zip(names)
        .map(|(ty, name)| {
            Ok(Param {
                name,
                ty: Ty::from_ref(types, ty)?,
            })
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    Ok(Function {
        name: name.to_owned(),
        short: short.to_owned(),
        params,
        ret: Ty::from_ref(types, &sig.ret)?,
        doc,
        contract: contract(types, sig),
        uses,
    })
}

// ----- model construction -----------------------------------------------------------------

fn build_model(args: &BindgenArgs) -> Result<Model, Failure> {
    let contract_name = args
        .exports
        .as_deref()
        .map(morrow_project::file_module_name);
    check_names(&args.interface, contract_name.as_deref(), &args.libs)?;

    let mut modules = vec![ModuleText::read(
        &args.interface.name,
        &args.interface.path,
    )?];
    for lib in &args.libs {
        modules.push(ModuleText::read(&lib.name, &lib.path)?);
    }
    let contract = match (&args.exports, contract_name) {
        (Some(path), Some(name)) => Some((ModuleText::read(&name, path)?, name)),
        _ => None,
    };
    model_from(&args.interface, &modules, contract)
}

/// Build the model from loaded modules: the interface first, then its libraries, plus an
/// optional contract root module and its name.
fn model_from(
    interface: &Lib,
    modules: &[ModuleText],
    contract: Option<(ModuleText, String)>,
) -> Result<Model, Failure> {
    let iface_name = interface.name.as_str();
    let interface_source = modules
        .first()
        .map(|module| module.text.clone())
        .unwrap_or_default();
    let synthetic = ModuleText {
        name: String::from(SYNTHETIC_ROOT),
        text: format!("import {iface_name}\n"),
        origin: String::from("<morrow bindgen>"),
    };
    let iface = compile(&synthetic, modules)?;
    let contract = contract
        .map(|(root, name)| compile(&root, modules).map(|compiled| (compiled, name)))
        .transpose()?;

    let mut index = Index::default();
    index.add(&iface.analysis);
    if let Some((compiled, _)) = &contract {
        index.add(&compiled.analysis);
    }

    let externs = interface_externs(&iface.program, iface_name, &index)?;
    let (mut exports, consts) = interface_contract(&iface.analysis, iface_name)?;
    if let Some((compiled, root)) = &contract {
        for export in contract_exports(&compiled.program, root, &index)? {
            if let Some(expected) = exports.iter().find(|f| f.name == export.name) {
                if expected.contract != export.contract {
                    return Err(Failure::Error(format!(
                        "export `{}` in --exports conflicts with the interface's `expect pub fn`: \
                         found `{}`, expected `{}` (signatures and referenced types must match)",
                        export.name, export.contract.signature, expected.contract.signature
                    )));
                }
            } else {
                exports.push(export);
            }
        }
    }
    let contract_root = contract
        .as_ref()
        .map_or(SYNTHETIC_ROOT, |(_, name)| name.as_str());
    let programs: Vec<&Program> = std::iter::once(&*iface.program)
        .chain(contract.as_ref().map(|(compiled, _)| &*compiled.program))
        .collect();
    let types = needed_types(
        &programs,
        iface_name,
        contract_root,
        &index,
        externs.iter().chain(&exports),
    )?;

    Ok(Model {
        interface: iface_name.to_owned(),
        interface_source,
        contract: contract.map(|(_, name)| name),
        types,
        externs,
        exports,
        consts,
    })
}

fn interface_contract(
    analysis: &Analysis,
    iface: &str,
) -> Result<(Vec<Function>, Vec<ExpectedConst>), Failure> {
    let module = analysis.module_named(iface).ok_or_else(|| {
        Failure::Error(format!(
            "interface module `{iface}` is missing from compiler analysis"
        ))
    })?;
    let exports = module
        .expect_exports
        .iter()
        .map(|export| {
            function_with_docs(
                &analysis.types,
                &export.name,
                &export.name,
                &export.sig(),
                export.params.iter().map(|(name, _)| name.clone()),
                export.doc.clone(),
                export.uses.clone(),
            )
        })
        .collect::<Result<_, _>>()?;
    let consts = module
        .expect_consts
        .iter()
        .map(|expected| {
            let ty = ConstTy::from_ref(&expected.ty).ok_or_else(|| {
                Failure::Error(format!(
                    "unsupported type of expected public constant `{}`",
                    expected.name
                ))
            })?;
            Ok(ExpectedConst {
                name: expected.name.clone(),
                optional: expected.optional,
                ty,
                doc: expected.doc.clone(),
            })
        })
        .collect::<Result<_, _>>()?;
    Ok((exports, consts))
}

/// Whether `name` is an item of module `iface` itself (`zdeck.x`, not `zdeck.sub.x`).
fn is_interface_item(iface: &str, name: &str) -> bool {
    name.strip_prefix(iface)
        .and_then(|rest| rest.strip_prefix('.'))
        .is_some_and(|short| !short.contains('.'))
}

/// Every extern the interface module declares, public or not: its own helper functions may
/// call private externs, and those still have to be linked.
fn interface_externs(
    program: &Program,
    iface: &str,
    index: &Index,
) -> Result<Vec<Function>, Failure> {
    let mut externs = Vec::new();
    for ext in &program.externs {
        if !is_interface_item(iface, &ext.qualified_name) {
            continue;
        }
        let (module, short) = split_qualified(&ext.qualified_name, iface);
        let docs = index.fns.get(&(module.to_owned(), short.to_owned()));
        externs.push(function(
            &program.types,
            &ext.qualified_name,
            short,
            &ext.sig,
            docs,
        )?);
    }
    Ok(externs)
}

fn contract_exports(
    program: &Program,
    root: &str,
    index: &Index,
) -> Result<Vec<Function>, Failure> {
    program
        .funcs
        .iter()
        .filter(|f| f.is_export)
        .map(|func| {
            let docs = index.fns.get(&(root.to_owned(), func.name.clone()));
            function(&program.types, &func.name, &func.name, &func.sig, docs)
        })
        .collect()
}

/// Public interface types plus every type a signature or another type reaches, in a stable
/// first-seen order across `programs`.
fn needed_types<'a>(
    programs: &[&Program],
    iface: &str,
    contract_root: &str,
    index: &Index,
    functions: impl Iterator<Item = &'a Function>,
) -> Result<Vec<Nominal>, Failure> {
    let mut known: BTreeMap<String, (Nominal, String)> = BTreeMap::new();
    let mut order = Vec::new();
    for program in programs {
        for def in program.types.defs() {
            let canonical = morrow::canonical_type_def(&program.types, def);
            if let Some((_, existing)) = known.get(def.name()) {
                if *existing != canonical {
                    return Err(Failure::Error(format!(
                        "type `{}` differs between the interface and the contract",
                        def.name()
                    )));
                }
                continue;
            }
            let docs = index.type_docs(def.name(), contract_root);
            let nominal = nominal(&program.types, def, docs)?;
            order.push(def.name().to_owned());
            known.insert(def.name().to_owned(), (nominal, canonical));
        }
    }

    let mut work: Vec<String> = order
        .iter()
        .filter(|name| {
            is_interface_item(iface, name)
                && index
                    .type_docs(name, contract_root)
                    .is_none_or(|docs| docs.public)
        })
        .cloned()
        .collect();
    for func in functions {
        for param in &func.params {
            param.ty.named(&mut work);
        }
        func.ret.named(&mut work);
    }
    let mut needed = BTreeSet::new();
    while let Some(name) = work.pop() {
        if !needed.insert(name.clone()) {
            continue;
        }
        if let Some((nominal, _)) = known.get(&name) {
            match &nominal.shape {
                Shape::Record(fields) => fields.iter().for_each(|f| f.ty.named(&mut work)),
                Shape::Enum(variants) => variants
                    .iter()
                    .flat_map(|v| &v.payload)
                    .for_each(|ty| ty.named(&mut work)),
            }
        }
    }
    Ok(order
        .iter()
        .filter(|name| needed.contains(*name))
        .filter_map(|name| known.remove(name).map(|(nominal, _)| nominal))
        .collect())
}

fn nominal(types: &TypeTable, def: &TypeDef, docs: Option<&TypeDocs>) -> Result<Nominal, Failure> {
    let member_doc = |name: &str| docs.and_then(|d| d.members.get(name).cloned().flatten());
    let shape = match def {
        TypeDef::Record { fields, .. } => Shape::Record(
            fields
                .iter()
                .map(|field| {
                    Ok(Field {
                        name: field.name.clone(),
                        ty: Ty::from_ref(types, &field.ty)?,
                        doc: member_doc(&field.name),
                    })
                })
                .collect::<Result<_, Failure>>()?,
        ),
        TypeDef::Enum { variants, .. } => Shape::Enum(
            variants
                .iter()
                .map(|variant| {
                    Ok(Variant {
                        name: variant.name.clone(),
                        payload: variant
                            .payload
                            .iter()
                            .map(|ty| Ty::from_ref(types, ty))
                            .collect::<Result<_, Failure>>()?,
                        doc: member_doc(&variant.name),
                    })
                })
                .collect::<Result<_, Failure>>()?,
        ),
    };
    Ok(Nominal {
        name: def.name().to_owned(),
        doc: docs.and_then(|d| d.doc.clone()),
        shape,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn parses_param_names_from_details() {
        assert_eq!(
            param_names("extern fn git_branches(cwd: String) -> List<String>", 1),
            Some(vec![String::from("cwd")])
        );
        assert_eq!(
            param_names(
                "fn f(a: Map<String, Int>, b: Result<List<Int>, String>, c: Int) -> Unit",
                3
            ),
            Some(vec![
                String::from("a"),
                String::from("b"),
                String::from("c")
            ])
        );
        assert_eq!(param_names("extern fn log()", 0), Some(Vec::new()));
        assert_eq!(param_names("fn f(a: Int)", 2), None);
        assert_eq!(param_names("fn f(1a: Int)", 1), None);
    }

    #[test]
    fn renders_canonical_contracts() {
        let program = morrow::compile_single(
            "demo",
            "pub enum Kind { A, B(Int, Map<String, Float>) }\n\
             pub record Row { kind: Kind, tags: List<String> }\n\
             pub fn rows(n: Int, k: Option<Kind>) -> Result<List<Row>, String> { Ok([]) }\n",
        )
        .unwrap();
        let (_, func) = program.find_export("rows").unwrap();
        let contract = contract(&program.types, &func.sig);
        assert_eq!(
            contract.signature,
            "(Int, Option<Kind>) -> Result<List<Row>, String>"
        );
        assert_eq!(
            contract.types.get("Kind").map(String::as_str),
            Some("enum { A, B(Int, Map<String, Float>) }")
        );
        assert_eq!(
            contract.types.get("Row").map(String::as_str),
            Some("record { kind: Kind, tags: List<String> }")
        );
    }
}
