//! Swift back end of `morrow bindgen`, over the `Morrow` package in `swift/`.
//!
//! Guest `Option<T>` is native `T?`, so `Option<Option<Int>>` is `Int64??` and `Some(None)`
//! survives. Guest `Result` is `MorrowResult<T, E>` (Swift's `Result` requires `E: Error`),
//! and Swift errors are reserved for traps and host failures. Library types are spelled
//! `Morrow.*` so generated type names never shadow them.

use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

const KEYWORDS: &[&str] = &[
    "Any",
    "Self",
    "Type",
    "_",
    "actor",
    "any",
    "as",
    "associatedtype",
    "async",
    "await",
    "borrowing",
    "break",
    "case",
    "catch",
    "class",
    "consume",
    "consuming",
    "continue",
    "default",
    "defer",
    "deinit",
    "do",
    "else",
    "enum",
    "extension",
    "fallthrough",
    "false",
    "fileprivate",
    "for",
    "func",
    "guard",
    "if",
    "import",
    "in",
    "init",
    "inout",
    "internal",
    "is",
    "let",
    "nil",
    "open",
    "operator",
    "package",
    "precedencegroup",
    "private",
    "protocol",
    "public",
    "repeat",
    "rethrows",
    "return",
    "self",
    "some",
    "static",
    "struct",
    "subscript",
    "super",
    "switch",
    "throw",
    "throws",
    "true",
    "try",
    "typealias",
    "var",
    "where",
    "while",
];

/// Module-level names the generated file declares or uses unqualified.
const RESERVED: &[&str] = &[
    "Any",
    "AnyObject",
    "Array",
    "Bool",
    "CaseIterable",
    "Dictionary",
    "Double",
    "Equatable",
    "Error",
    "Hashable",
    "Int",
    "Int64",
    "Morrow",
    "MorrowBindgenError",
    "MorrowResult",
    "MorrowUnit",
    "Never",
    "Optional",
    "Self",
    "Sendable",
    "String",
    "Swift",
    "Task",
    "UInt64",
    "Void",
];

/// Static members of the bindings enum.
const MEMBERS: &[&str] = &[
    "CONTRACT_JSON",
    "CONTRACT_SHA256",
    "ExternCall",
    "arity",
    "bind",
    "bindAsync",
    "decodeBool",
    "decodeFloat",
    "decodeInt",
    "decodeIntMap",
    "decodeList",
    "decodeOption",
    "decodePendingCall",
    "decodeRecord",
    "decodeResult",
    "decodeString",
    "decodeStringMap",
    "decodeUnit",
    "decodeVariant",
    "deferExterns",
    "encodeIntMap",
    "encodeList",
    "encodeOption",
    "encodeResult",
    "encodeStringMap",
    "instantiate",
    "instantiateDeferred",
    "mismatch",
    "verify",
];

/// Parameter names the generated export functions use.
const LOCALS: &[&str] = &[
    "host", "hostFuel", "instance", "limits", "linker", "outcome", "program", "reply", "vm",
];

const RUNTIME: &str = r"/// Morrow's `Unit` value, for `Unit` inside lists, options, and other types.
public struct MorrowUnit: Equatable, Hashable, Sendable {
    public init() {}
}

/// A guest `Result`. A guest `Err` is a value, never a thrown error: Swift errors are
/// reserved for traps and host failures.
public enum MorrowResult<T, E> {
    case ok(T)
    case err(E)
}

extension MorrowResult: Equatable where T: Equatable, E: Equatable {}
extension MorrowResult: Sendable where T: Sendable, E: Sendable {}

/// A Morrow value did not have the shape the contract describes.
public struct MorrowBindgenError: Swift.Error, Equatable, Sendable {
    public let message: String

    public init(_ message: String) {
        self.message = message
    }
}
";

const HELPERS: &str = r#"
    static func mismatch(_ expected: String, _ found: Morrow.Value) -> MorrowBindgenError {
        MorrowBindgenError("expected \(expected), found \(found)")
    }

    static func arity(_ args: [Morrow.Value], _ count: Int, _ name: String) throws {
        guard args.count == count else {
            throw MorrowBindgenError("\(name) takes \(count) arguments, got \(args.count)")
        }
    }

    static func decodeRecord(_ value: Morrow.Value, _ typeName: String, _ count: Int) throws -> [Morrow.Value] {
        guard case let .record(name, fields) = value, name == typeName, fields.count == count else {
            throw mismatch("\(typeName) with \(count) fields", value)
        }
        return fields
    }

    static func decodeVariant(_ value: Morrow.Value, _ typeName: String) throws -> (String, [Morrow.Value]) {
        guard case let .variant(name, variant, fields) = value, name == typeName else {
            throw mismatch(typeName, value)
        }
        return (variant, fields)
    }

    static func decodeUnit(_ value: Morrow.Value) throws -> MorrowUnit {
        guard case .unit = value else { throw mismatch("Unit", value) }
        return MorrowUnit()
    }

    static func decodeBool(_ value: Morrow.Value) throws -> Bool {
        guard case let .bool(decoded) = value else { throw mismatch("Bool", value) }
        return decoded
    }

    static func decodeInt(_ value: Morrow.Value) throws -> Int64 {
        guard case let .int(decoded) = value else { throw mismatch("Int", value) }
        return decoded
    }

    static func decodeFloat(_ value: Morrow.Value) throws -> Double {
        guard case let .float(decoded) = value else { throw mismatch("Float", value) }
        return decoded
    }

    static func decodeString(_ value: Morrow.Value) throws -> String {
        guard case let .string(decoded) = value else { throw mismatch("String", value) }
        return decoded
    }

    static func decodeList<T>(_ value: Morrow.Value, _ decode: (Morrow.Value) throws -> T) throws -> [T] {
        guard case let .list(items) = value else { throw mismatch("List", value) }
        return try items.map(decode)
    }

    static func decodeStringMap<T>(_ value: Morrow.Value, _ decode: (Morrow.Value) throws -> T) throws -> [String: T] {
        guard case let .map(entries) = value else { throw mismatch("Map", value) }
        var decoded: [String: T] = [:]
        for (key, item) in entries {
            guard case let .string(text) = key else { throw mismatch("a String key", value) }
            // updateValue keeps a `nil` element, where subscript assignment would remove the key.
            decoded.updateValue(try decode(item), forKey: text)
        }
        return decoded
    }

    static func decodeIntMap<T>(_ value: Morrow.Value, _ decode: (Morrow.Value) throws -> T) throws -> [Int64: T] {
        guard case let .map(entries) = value else { throw mismatch("Map", value) }
        var decoded: [Int64: T] = [:]
        for (key, item) in entries {
            guard case let .int(number) = key else { throw mismatch("an Int key", value) }
            decoded.updateValue(try decode(item), forKey: number)
        }
        return decoded
    }

    static func decodeOption<T>(_ value: Morrow.Value, _ decode: (Morrow.Value) throws -> T) throws -> T? {
        let (name, fields) = try decodeVariant(value, "Option")
        switch (name, fields.count) {
        case ("None", 0):
            return nil
        case ("Some", 1):
            return .some(try decode(fields[0]))
        default:
            throw mismatch("Option", value)
        }
    }

    static func decodeResult<T, E>(
        _ value: Morrow.Value, _ ok: (Morrow.Value) throws -> T, _ err: (Morrow.Value) throws -> E
    ) throws -> MorrowResult<T, E> {
        let (name, fields) = try decodeVariant(value, "Result")
        switch (name, fields.count) {
        case ("Ok", 1):
            return .ok(try ok(fields[0]))
        case ("Err", 1):
            return .err(try err(fields[0]))
        default:
            throw mismatch("Result", value)
        }
    }

    static func encodeList<T>(_ items: [T], _ encode: (T) -> Morrow.Value) -> Morrow.Value {
        .list(items.map(encode))
    }

    static func encodeStringMap<T>(_ entries: [String: T], _ encode: (T) -> Morrow.Value) -> Morrow.Value {
        .map(entries.sorted { $0.key < $1.key }.map { (Morrow.MapKey.string($0.key), encode($0.value)) })
    }

    static func encodeIntMap<T>(_ entries: [Int64: T], _ encode: (T) -> Morrow.Value) -> Morrow.Value {
        .map(entries.sorted { $0.key < $1.key }.map { (Morrow.MapKey.int($0.key), encode($0.value)) })
    }

    static func encodeOption<T>(_ option: T?, _ encode: (T) -> Morrow.Value) -> Morrow.Value {
        if let inner = option {
            return Morrow.Value.some(encode(inner))
        }
        return Morrow.Value.none
    }

    static func encodeResult<T, E>(
        _ result: MorrowResult<T, E>, _ ok: (T) -> Morrow.Value, _ err: (E) -> Morrow.Value
    ) -> Morrow.Value {
        switch result {
        case let .ok(value):
            return Morrow.Value.ok(ok(value))
        case let .err(error):
            return Morrow.Value.err(err(error))
        }
    }
"#;

/// Render the Swift bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode) -> String {
    let mut namer = Namer::new(RESERVED);
    let types = common::type_names(model, &mut namer);
    let ns = namer.claim(&format!(
        "{}Bindings",
        common::to_pascal_case(&model.interface)
    ));
    let mut g = Gen {
        model,
        types,
        namer,
        members: Namer::new(MEMBERS),
        ns,
        out: String::new(),
        statics: String::new(),
    };
    let mut head = String::from("// Generated by morrow bindgen. Do not edit.\n//\n");
    for line in common::header_lines(model, "Swift", mode) {
        let _ = writeln!(head, "// {line}");
    }
    head.push_str(
        "//\n// The file declares MorrowUnit, MorrowResult, and MorrowBindgenError at module level,\n\
         // so give each generated interface its own Swift module.\n\nimport Morrow\n\n",
    );
    head.push_str(RUNTIME);
    head.push('\n');
    for (i, nominal) in model.types.iter().enumerate() {
        g.nominal(i, nominal);
    }
    if mode.blocking() {
        g.blocking();
    }
    if mode.stepped() {
        g.stepped();
    }
    let _ = write!(
        head,
        "{}\n/// Contract, host binding, and export helpers for the Morrow interface `{}`.\npublic enum {} {{\n    \
         /// SHA-256 of `CONTRACT_JSON`.\n    public static let CONTRACT_SHA256 = \"{}\"\n\n    \
         /// Canonical contract manifest checked by `verify`.\n    public static let CONTRACT_JSON = {}\n\n    \
         /// Check that `program` matches the contract: every required export and constant exists\n    \
         /// with the expected structural type, and every `{}` extern it imports is declared.\n    \
         /// Throws `MorrowError.status(.link, _)` naming the first mismatch.\n    \
         public static func verify(_ program: Morrow.Program) throws {{\n        try program.verifyContract(CONTRACT_JSON)\n    }}\n{HELPERS}{}}}\n",
        g.out,
        model.interface,
        g.ns,
        common::contract_sha256(model),
        common::quote(&common::contract_json(model), Unicode::Braced),
        model.interface,
        g.statics,
    );
    common::finish(head)
}

struct Gen<'a> {
    model: &'a Model,
    types: Vec<String>,
    namer: Namer,
    /// Static members of the bindings enum.
    members: Namer,
    /// The bindings enum.
    ns: String,
    out: String,
    statics: String,
}

fn escape(name: String) -> String {
    if KEYWORDS.contains(&name.as_str()) {
        format!("`{name}`")
    } else {
        name
    }
}

fn doc(out: &mut String, indent: &str, text: Option<&str>) {
    common::doc_comment(out, indent, "///", text);
}

impl Gen<'_> {
    fn type_name(&self, qualified: &str) -> String {
        self.model
            .types
            .iter()
            .position(|t| t.name == qualified)
            .and_then(|i| self.types.get(i))
            .cloned()
            .unwrap_or_else(|| common::to_pascal_case(common::short_name(qualified)))
    }

    fn swift_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("MorrowUnit"),
            Ty::Bool => String::from("Bool"),
            Ty::Int => String::from("Int64"),
            Ty::Float => String::from("Double"),
            Ty::String => String::from("String"),
            Ty::List(inner) => format!("[{}]", self.swift_ty(inner)),
            Ty::Map(MapKeyType::String, v) => format!("[String: {}]", self.swift_ty(v)),
            Ty::Map(MapKeyType::Int, v) => format!("[Int64: {}]", self.swift_ty(v)),
            Ty::Option(inner) => format!("{}?", self.swift_ty(inner)),
            Ty::Result(ok, err) => format!(
                "MorrowResult<{}, {}>",
                self.swift_ty(ok),
                self.swift_ty(err)
            ),
            Ty::Named(name) => self.type_name(name),
        }
    }

    /// An expression of type `Morrow.Value` encoding `expr`.
    fn enc(&self, ty: &Ty, expr: &str, depth: usize) -> String {
        let ns = &self.ns;
        let v = format!("v{depth}");
        let next = depth.saturating_add(1);
        let lambda = |inner: &Ty| {
            format!(
                "{{ ({v}: {}) in {} }}",
                self.swift_ty(inner),
                self.enc(inner, &v, next)
            )
        };
        match ty {
            Ty::Unit => String::from("Morrow.Value.unit"),
            Ty::Bool => format!("Morrow.Value.bool({expr})"),
            Ty::Int => format!("Morrow.Value.int({expr})"),
            Ty::Float => format!("Morrow.Value.float({expr})"),
            Ty::String => format!("Morrow.Value.string({expr})"),
            Ty::List(inner) => format!("{ns}.encodeList({expr}, {})", lambda(inner)),
            Ty::Map(MapKeyType::String, inner) => {
                format!("{ns}.encodeStringMap({expr}, {})", lambda(inner))
            }
            Ty::Map(MapKeyType::Int, inner) => {
                format!("{ns}.encodeIntMap({expr}, {})", lambda(inner))
            }
            Ty::Option(inner) => format!("{ns}.encodeOption({expr}, {})", lambda(inner)),
            Ty::Result(ok, err) => {
                format!("{ns}.encodeResult({expr}, {}, {})", lambda(ok), lambda(err))
            }
            Ty::Named(_) => format!("{expr}.toMorrow()"),
        }
    }

    /// A throwing expression (without `try`) decoding the `Morrow.Value` `expr`.
    fn dec(&self, ty: &Ty, expr: &str, depth: usize) -> String {
        let ns = &self.ns;
        let v = format!("v{depth}");
        let next = depth.saturating_add(1);
        let lambda = |inner: &Ty| {
            format!(
                "{{ ({v}: Morrow.Value) -> {} in try {} }}",
                self.swift_ty(inner),
                self.dec(inner, &v, next)
            )
        };
        match ty {
            Ty::Unit => format!("{ns}.decodeUnit({expr})"),
            Ty::Bool => format!("{ns}.decodeBool({expr})"),
            Ty::Int => format!("{ns}.decodeInt({expr})"),
            Ty::Float => format!("{ns}.decodeFloat({expr})"),
            Ty::String => format!("{ns}.decodeString({expr})"),
            Ty::List(inner) => format!("{ns}.decodeList({expr}, {})", lambda(inner)),
            Ty::Map(MapKeyType::String, inner) => {
                format!("{ns}.decodeStringMap({expr}, {})", lambda(inner))
            }
            Ty::Map(MapKeyType::Int, inner) => {
                format!("{ns}.decodeIntMap({expr}, {})", lambda(inner))
            }
            Ty::Option(inner) => format!("{ns}.decodeOption({expr}, {})", lambda(inner)),
            Ty::Result(ok, err) => {
                format!("{ns}.decodeResult({expr}, {}, {})", lambda(ok), lambda(err))
            }
            Ty::Named(name) => format!("{}.fromMorrow({expr})", self.type_name(name)),
        }
    }

    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let q = common::quote(&nominal.name, Unicode::Braced);
        let ns = self.ns.clone();
        let mut out = String::new();
        doc(
            &mut out,
            "",
            Some(
                nominal
                    .doc
                    .as_deref()
                    .unwrap_or(&format!("The Morrow type `{}`.", nominal.name)),
            ),
        );
        match &nominal.shape {
            Shape::Record(fields) => {
                let mut namer = Namer::new(&["fromMorrow", "init", "toMorrow"]);
                let props: Vec<String> = fields
                    .iter()
                    .map(|f| escape(namer.claim(&common::to_camel_case(&f.name))))
                    .collect();
                let _ = writeln!(out, "public struct {name}: Equatable, Sendable {{");
                for (field, p) in fields.iter().zip(&props) {
                    doc(&mut out, "    ", field.doc.as_deref());
                    let _ = writeln!(out, "    public var {p}: {}", self.swift_ty(&field.ty));
                }
                let params: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .map(|(f, p)| format!("{p}: {}", self.swift_ty(&f.ty)))
                    .collect();
                let _ = write!(out, "\n    public init({}) {{\n", params.join(", "));
                for p in &props {
                    let _ = writeln!(out, "        self.{p} = {p}");
                }
                let encoded: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .map(|(f, p)| format!("            {},\n", self.enc(&f.ty, p, 0)))
                    .collect();
                let decoded: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .enumerate()
                    .map(|(i, (f, p))| {
                        format!(
                            "            {}: {}",
                            p.trim_matches('`'),
                            self.dec(&f.ty, &format!("fields[{i}]"), 0)
                        )
                    })
                    .collect();
                let fields_binding = if fields.is_empty() { "_" } else { "let fields" };
                let decoded = if decoded.is_empty() {
                    String::from("()")
                } else {
                    format!("(\n{}\n        )", decoded.join(",\n"))
                };
                let _ = write!(
                    out,
                    "    }}\n\n    /// Encode as a Morrow value.\n    public func toMorrow() -> Morrow.Value {{\n        \
                     Morrow.Value.record(typeName: {q}, fields: [\n{}        ])\n    }}\n\n    \
                     /// Decode a Morrow value.\n    public static func fromMorrow(_ value: Morrow.Value) throws -> {name} {{\n        \
                     {fields_binding} = try {ns}.decodeRecord(value, {q}, {})\n        return try {name}{decoded}\n    }}\n}}\n\n",
                    encoded.concat(),
                    fields.len()
                );
            }
            Shape::Enum(variants) if common::is_unit_enum(variants) => {
                let mut namer =
                    Namer::new(&["allCases", "fromMorrow", "init", "rawValue", "toMorrow"]);
                let _ = writeln!(
                    out,
                    "public enum {name}: String, CaseIterable, Equatable, Sendable {{"
                );
                for variant in variants {
                    doc(&mut out, "    ", variant.doc.as_deref());
                    let case = escape(namer.claim(&common::to_camel_case(&variant.name)));
                    let _ = writeln!(
                        out,
                        "    case {case} = {}",
                        common::quote(&variant.name, Unicode::Braced)
                    );
                }
                let _ = write!(
                    out,
                    "\n    /// Encode as a Morrow value.\n    public func toMorrow() -> Morrow.Value {{\n        \
                     Morrow.Value.variant(typeName: {q}, variantName: rawValue, fields: [])\n    }}\n\n    \
                     /// Decode a Morrow value.\n    public static func fromMorrow(_ value: Morrow.Value) throws -> {name} {{\n        \
                     let (name, fields) = try {ns}.decodeVariant(value, {q})\n        \
                     guard fields.isEmpty, let decoded = {name}(rawValue: name) else {{\n            \
                     throw {ns}.mismatch({q}, value)\n        }}\n        return decoded\n    }}\n}}\n\n"
                );
            }
            Shape::Enum(variants) => self.payload_enum(&mut out, &name, &q, variants),
        }
        self.out.push_str(&out);
    }

    fn payload_enum(&self, out: &mut String, name: &str, q: &str, variants: &[Variant]) {
        let ns = &self.ns;
        let mut namer = Namer::new(&["fromMorrow", "init", "toMorrow"]);
        let cases: Vec<String> = variants
            .iter()
            .map(|v| escape(namer.claim(&common::to_camel_case(&v.name))))
            .collect();
        let _ = writeln!(out, "public enum {name}: Equatable, Sendable {{");
        for (variant, case) in variants.iter().zip(&cases) {
            doc(out, "    ", variant.doc.as_deref());
            if variant.payload.is_empty() {
                let _ = writeln!(out, "    case {case}");
            } else {
                let tys: Vec<String> = variant.payload.iter().map(|t| self.swift_ty(t)).collect();
                let _ = writeln!(out, "    case {case}({})", tys.join(", "));
            }
        }
        let mut enc = String::from(
            "\n    /// Encode as a Morrow value.\n    public func toMorrow() -> Morrow.Value {\n        switch self {\n",
        );
        let mut dec = format!(
            "\n    /// Decode a Morrow value.\n    public static func fromMorrow(_ value: Morrow.Value) throws -> {name} {{\n        \
             let (name, fields) = try {ns}.decodeVariant(value, {q})\n        switch (name, fields.count) {{\n"
        );
        for (variant, case) in variants.iter().zip(&cases) {
            let vq = common::quote(&variant.name, Unicode::Braced);
            let n = variant.payload.len();
            let binds: Vec<String> = (0..n).map(|i| format!("p{i}")).collect();
            let encoded: Vec<String> = variant
                .payload
                .iter()
                .zip(&binds)
                .map(|(t, b)| self.enc(t, b, 0))
                .collect();
            let pattern = if n == 0 {
                format!(".{case}")
            } else {
                format!("let .{case}({})", binds.join(", "))
            };
            let _ = write!(
                enc,
                "        case {pattern}:\n            return Morrow.Value.variant(typeName: {q}, variantName: {vq}, fields: [{}])\n",
                encoded.join(", ")
            );
            let decoded: Vec<String> = variant
                .payload
                .iter()
                .enumerate()
                .map(|(i, t)| self.dec(t, &format!("fields[{i}]"), 0))
                .collect();
            let built = if n == 0 {
                format!(".{case}")
            } else {
                format!("try .{case}({})", decoded.join(", "))
            };
            let _ = write!(
                dec,
                "        case ({vq}, {n}):\n            return {built}\n"
            );
        }
        if variants.is_empty() {
            enc = String::from(
                "\n    /// Encode as a Morrow value.\n    public func toMorrow() -> Morrow.Value {\n        switch self {}\n    }\n",
            );
        } else {
            enc.push_str("        }\n    }\n");
        }
        let _ = write!(
            out,
            "{enc}{dec}        default:\n            throw {ns}.mismatch({q}, value)\n        }}\n    }}\n}}\n\n"
        );
    }

    /// Escaped camelCase parameter names of `func`, avoiding the generated locals.
    fn params(func: &Function) -> Vec<String> {
        let mut namer = Namer::new(LOCALS);
        func.params
            .iter()
            .map(|p| escape(namer.claim(&common::to_camel_case(&p.name))))
            .collect()
    }

    /// `name: Type` declarations; Swift uses each name as the argument label too.
    fn decls(&self, func: &Function, names: &[String]) -> Vec<String> {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!("{n}: {}", self.swift_ty(&p.ty)))
            .collect()
    }

    fn arg_array(&self, func: &Function, names: &[String]) -> String {
        let items: Vec<String> = func
            .params
            .iter()
            .zip(names)
            .map(|(p, n)| self.enc(&p.ty, n, 0))
            .collect();
        format!("[{}]", items.join(", "))
    }

    /// The host-call arguments `args` decoded as labeled call arguments.
    fn decoded_args(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .enumerate()
            .map(|(i, (p, n))| {
                format!(
                    "{}: {}",
                    n.trim_matches('`'),
                    self.dec(&p.ty, &format!("args[{i}]"), 0)
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The Swift return type of `func`, with `Unit` as `Void`.
    fn ret(&self, func: &Function) -> Option<String> {
        (func.ret != Ty::Unit).then(|| self.swift_ty(&func.ret))
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let pascal = common::to_pascal_case(&iface);
        let host = self.namer.claim(&format!("{pascal}Host"));
        let async_host = self.namer.claim(&format!("{pascal}AsyncHost"));
        let mut sync = String::new();
        let mut asynchronous = String::new();
        let mut bind = String::new();
        let mut bind_async = String::new();
        let mut methods = Namer::new(&[]);
        for func in &self.model.externs {
            let method = escape(methods.claim(&common::to_camel_case(&func.short)));
            let names = Self::params(func);
            let sig = self.decls(func, &names).join(", ");
            let arrow = self
                .ret(func)
                .map_or_else(String::new, |r| format!(" -> {r}"));
            doc(&mut sync, "    ", func.doc.as_deref());
            doc(&mut asynchronous, "    ", func.doc.as_deref());
            let _ = writeln!(sync, "    func {method}({sig}) throws{arrow}");
            let _ = writeln!(asynchronous, "    func {method}({sig}) async throws{arrow}");
            let q = common::quote(&func.name, Unicode::Braced);
            let n = func.params.len();
            let call = format!("host.{method}({})", self.decoded_args(func, &names));
            let (sync_body, async_body) = if func.ret == Ty::Unit {
                (
                    format!("try {call}\n            return Morrow.Value.unit"),
                    format!("try await {call}\n            return Morrow.Value.unit"),
                )
            } else {
                let reply = self.enc(&func.ret, "reply", 0);
                (
                    format!("let reply = try {call}\n            return {reply}"),
                    format!("let reply = try await {call}\n            return {reply}"),
                )
            };
            let _ = write!(
                bind,
                "        try linker.bind({q}) {{ args in\n            try arity(args, {n}, {q})\n            {sync_body}\n        }}\n"
            );
            let _ = write!(
                bind_async,
                "        try linker.bindAsync({q}) {{ args in\n            try arity(args, {n}, {q})\n            {async_body}\n        }}\n"
            );
        }
        let _ = write!(
            self.out,
            "/// Implements the `{iface}` externs. A thrown `MorrowError.host` fails the call with a\n\
             /// HostError trap; any other thrown error cancels the run. Return `MorrowResult.err` for a guest `Err`.\n\
             public protocol {host} {{\n{sync}}}\n\n\
             /// Implements the `{iface}` externs asynchronously, for the `Async` export calls.\n\
             public protocol {async_host}: Sendable {{\n{asynchronous}}}\n\n"
        );
        let _ = write!(
            self.statics,
            "\n    /// Bind every `{iface}` extern on `linker` to `host`.\n    \
             public static func bind<H: {host}>(_ linker: Morrow.Linker, host: H) throws {{\n{bind}    }}\n\n    \
             /// Bind every `{iface}` extern to an asynchronous host; run exports with the `Async` calls.\n    \
             public static func bindAsync<H: {async_host}>(_ linker: Morrow.Linker, host: H) throws {{\n{bind_async}    }}\n\n    \
             /// Verify `program`, then link it to `host`.\n    \
             public static func instantiate<H: {host}>(_ program: Morrow.Program, host: H) throws -> Morrow.Instance {{\n        \
             try verify(program)\n        let linker = try Morrow.Linker()\n        try bind(linker, host: host)\n        \
             return try linker.instantiate(program)\n    }}\n\n    \
             /// Verify `program`, then link it to an asynchronous host.\n    \
             public static func instantiate<H: {async_host}>(_ program: Morrow.Program, asyncHost: H) throws -> Morrow.Instance {{\n        \
             try verify(program)\n        let linker = try Morrow.Linker()\n        try bindAsync(linker, host: asyncHost)\n        \
             return try linker.instantiate(program)\n    }}\n"
        );
        for func in &self.model.exports {
            let name = escape(self.members.claim(&common::to_camel_case(&func.short)));
            let async_name = self
                .members
                .claim(&format!("{}Async", common::to_camel_case(&func.short)));
            let names = Self::params(func);
            let mut sig = vec![
                String::from("_ vm: Morrow.Vm"),
                String::from("_ instance: Morrow.Instance"),
            ];
            sig.extend(self.decls(func, &names));
            sig.push(String::from("limits: Morrow.Limits? = nil"));
            let sig = sig.join(", ");
            let args = self.arg_array(func, &names);
            let q = common::quote(&func.name, Unicode::Braced);
            let (arrow, ret) = self.ret(func).map_or_else(
                || {
                    (
                        String::new(),
                        format!("_ = try {}", self.dec(&func.ret, "outcome.value", 0)),
                    )
                },
                |r| {
                    (
                        format!(" -> {r}"),
                        format!("return try {}", self.dec(&func.ret, "outcome.value", 0)),
                    )
                },
            );
            let fallback = format!(
                "Call the `{}` export. A trap throws `MorrowError.trap`.",
                func.name
            );
            let summary = func.doc.as_deref().unwrap_or(&fallback);
            self.statics.push('\n');
            doc(&mut self.statics, "    ", Some(summary));
            let _ = write!(
                self.statics,
                "    public static func {name}({sig}) throws{arrow} {{\n        \
                 let outcome = try vm.call(instance, {q}, {args}, limits: limits)\n        {ret}\n    }}\n\n"
            );
            doc(
                &mut self.statics,
                "    ",
                Some(&format!("{summary}\nAwaits asynchronous host functions.")),
            );
            let _ = write!(
                self.statics,
                "    public static func {async_name}({sig}) async throws{arrow} {{\n        \
                 let outcome = try await vm.callAsync(instance, {q}, {args}, limits: limits)\n        {ret}\n    }}\n"
            );
        }
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut cases = String::new();
        let mut decode = String::new();
        let mut defers = String::new();
        let mut provides = String::new();
        let mut scope = Namer::new(&[]);
        for func in &self.model.externs {
            let case = escape(scope.claim(&common::to_camel_case(&func.short)));
            let q = common::quote(&func.name, Unicode::Braced);
            let _ = writeln!(defers, "        try linker.deferExtern({q})");
            let mut labels = Namer::new(&[]);
            let names: Vec<String> = func
                .params
                .iter()
                .map(|p| escape(labels.claim(&common::to_camel_case(&p.name))))
                .collect();
            let _ = writeln!(cases, "        /// A pending `{}` call.", func.name);
            if func.params.is_empty() {
                let _ = writeln!(cases, "        case {case}");
                let _ = write!(
                    decode,
                    "        case {q}:\n            try arity(args, 0, {q})\n            return .{case}\n"
                );
            } else {
                let _ = writeln!(
                    cases,
                    "        case {case}({})",
                    self.decls(func, &names).join(", ")
                );
                let _ = write!(
                    decode,
                    "        case {q}:\n            try arity(args, {}, {q})\n            return try .{case}({})\n",
                    func.params.len(),
                    self.decoded_args(func, &names)
                );
            }
            let provide = self
                .members
                .claim(&format!("provide{}", common::to_pascal_case(&func.short)));
            let (param, reply) = self.ret(func).map_or_else(
                || (String::new(), String::from("Morrow.Value.unit")),
                |r| (format!(", _ reply: {r}"), self.enc(&func.ret, "reply", 0)),
            );
            let _ = write!(
                provides,
                "\n    /// Answer a pending `{}` call. Returns `false` when the reply traps the run;\n    \
                 /// the next `resume` throws that trap.\n    @discardableResult\n    \
                 public static func {provide}(_ vm: Morrow.Vm{param}, hostFuel: UInt64 = 0) throws -> Bool {{\n        \
                 try vm.provide({reply}, hostFuel: hostFuel)\n    }}\n",
                func.name
            );
        }
        let _ = write!(
            self.statics,
            "\n    /// A pending deferred `{iface}` extern call of a stepped run.\n    public enum ExternCall: Equatable, Sendable {{\n{cases}    }}\n\n    \
             /// Decode the host call a stepped run stopped at.\n    \
             public static func decodePendingCall(_ call: Morrow.HostCall) throws -> ExternCall {{\n        let args = call.args\n        \
             switch call.name {{\n{decode}        default:\n            throw MorrowBindgenError(\"\\(call.name) is not part of the {iface} interface\")\n        }}\n    }}\n\
             {provides}\n    /// Declare every `{iface}` extern deferred, for stepped runs.\n    \
             public static func deferExterns(_ linker: Morrow.Linker) throws {{\n{defers}    }}\n\n    \
             /// Verify `program`, then link every extern as deferred.\n    \
             public static func instantiateDeferred(_ program: Morrow.Program) throws -> Morrow.Instance {{\n        \
             try verify(program)\n        let linker = try Morrow.Linker()\n        try deferExterns(linker)\n        \
             return try linker.instantiate(program)\n    }}\n"
        );
        if self.model.externs.is_empty() {
            self.statics = self.statics.replace("        let args = call.args\n", "");
        }
        for func in &self.model.exports {
            let pascal = common::to_pascal_case(&func.short);
            let start = self.members.claim(&format!("start{pascal}"));
            let decode_ret = self.members.claim(&format!("decode{pascal}Return"));
            let names = Self::params(func);
            let mut sig = vec![
                String::from("_ vm: Morrow.Vm"),
                String::from("_ instance: Morrow.Instance"),
            ];
            sig.extend(self.decls(func, &names));
            sig.push(String::from("limits: Morrow.Limits? = nil"));
            let (arrow, body) = self.ret(func).map_or_else(
                || {
                    (
                        String::new(),
                        format!("_ = try {}", self.dec(&func.ret, "value", 0)),
                    )
                },
                |r| {
                    (
                        format!(" -> {r}"),
                        format!("try {}", self.dec(&func.ret, "value", 0)),
                    )
                },
            );
            let _ = write!(
                self.statics,
                "\n    /// Begin a stepped run of the `{name}` export; drive it with `vm.resume`.\n    \
                 public static func {start}({}) throws {{\n        try vm.start(instance, {q}, {}, limits: limits)\n    }}\n\n    \
                 /// Decode the value a finished `{name}` run returned.\n    \
                 public static func {decode_ret}(_ value: Morrow.Value) throws{arrow} {{\n        {body}\n    }}\n",
                sig.join(", "),
                self.arg_array(func, &names),
                name = func.name,
                q = common::quote(&func.name, Unicode::Braced),
            );
        }
    }
}
