//! Zig back end of `morrow bindgen`, over the `morrow` module in `zig/`.
//!
//! Guest `Option<T>` is native `?T` (so `Option<Option<Int>>` is `??i64`), guest `Result`
//! is the tagged union `MorrowResult(T, E)`, kept apart from Zig error unions, and maps are
//! key-ordered `[]const MapEntry(K, V)` slices. Decoding copies strings and slices into a
//! caller-visible allocator: export results own an arena released with `deinit`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

const KEYWORDS: &[&str] = &[
    "addrspace",
    "align",
    "allowzero",
    "and",
    "anyerror",
    "anyframe",
    "anyopaque",
    "anytype",
    "asm",
    "bool",
    "break",
    "callconv",
    "catch",
    "comptime",
    "comptime_float",
    "comptime_int",
    "const",
    "continue",
    "defer",
    "else",
    "enum",
    "errdefer",
    "error",
    "export",
    "extern",
    "f16",
    "f32",
    "f64",
    "f80",
    "f128",
    "false",
    "fn",
    "for",
    "if",
    "inline",
    "isize",
    "linksection",
    "noalias",
    "noinline",
    "noreturn",
    "nosuspend",
    "null",
    "opaque",
    "or",
    "orelse",
    "packed",
    "pub",
    "resume",
    "return",
    "struct",
    "suspend",
    "switch",
    "test",
    "threadlocal",
    "true",
    "try",
    "type",
    "undefined",
    "union",
    "unreachable",
    "usize",
    "var",
    "void",
    "volatile",
    "while",
];

/// Top-level declarations of the runtime part of the generated file.
const DECLS: &[&str] = &[
    "Binding",
    "CONTRACT_JSON",
    "CONTRACT_SHA256",
    "Error",
    "ExternCall",
    "MapEntry",
    "MorrowResult",
    "Outcome",
    "Returned",
    "Values",
    "bind",
    "bindOne",
    "bindgenBool",
    "bindgenField",
    "bindgenFloat",
    "bindgenInt",
    "bindgenPayload",
    "bindgenRecord",
    "bindgenReturn",
    "bindgenString",
    "bindgenUnit",
    "bindgenVariant",
    "decodePendingCall",
    "deferExterns",
    "encodeUnit",
    "instantiate",
    "instantiateDeferred",
    "morrow",
    "std",
    "verify",
];

/// Every parameter and local name the generated functions use: no top-level name may equal
/// one, since Zig forbids shadowing.
const LOCALS: &[&str] = &[
    "E",
    "Host",
    "K",
    "T",
    "V",
    "a",
    "allocator",
    "arena",
    "args",
    "binding",
    "call",
    "child",
    "decode",
    "entries",
    "entry",
    "err",
    "fields",
    "func",
    "host",
    "host_fuel",
    "i",
    "inner",
    "instance",
    "item",
    "items",
    "key",
    "limits",
    "linker",
    "list",
    "map",
    "n",
    "name",
    "ok",
    "out",
    "outcome",
    "payload",
    "program",
    "raw",
    "ref",
    "refs",
    "reply",
    "self",
    "taken",
    "trap",
    "value",
    "vm",
];

/// Locals of the export, start, and provide functions, which their parameters must avoid.
const CALL_LOCALS: &[&str] = &[
    "allocator",
    "args",
    "host_fuel",
    "instance",
    "limits",
    "outcome",
    "refs",
    "reply",
    "vm",
];

const RUNTIME: &str = r"/// Errors of the generated helpers: wrapper failures, allocation failures, and values whose
/// shape does not match the contract (`error.BindgenMismatch`).
pub const Error = morrow.Error || std.mem.Allocator.Error || error{BindgenMismatch};

/// A guest `Result`. Distinct from Zig error unions: a guest `Err` is a value, while Zig
/// errors report traps and host failures.
pub fn MorrowResult(comptime T: type, comptime E: type) type {
    return union(enum) { ok: T, err: E };
}

/// One entry of a guest `Map`. Decoded maps are slices in key order.
pub fn MapEntry(comptime K: type, comptime V: type) type {
    return struct { key: K, value: V };
}

/// A decoded export result. Its strings and slices live in `arena`; release them with `deinit`.
pub fn Returned(comptime T: type) type {
    return struct {
        value: T,
        stats: morrow.Stats,
        arena: *std.heap.ArenaAllocator,

        pub fn deinit(self: @This()) void {
            const child = self.arena.child_allocator;
            self.arena.deinit();
            child.destroy(self.arena);
        }
    };
}

/// The outcome of an export call: a decoded value or a trap. Release it with `deinit`.
pub fn Outcome(comptime T: type) type {
    return union(enum) {
        ok: Returned(T),
        trap: morrow.Trap,

        pub fn deinit(self: @This()) void {
            switch (self) {
                .ok => |ok| ok.deinit(),
                .trap => |trap| trap.deinit(),
            }
        }
    };
}

/// Owned values that are freed on failure until a constructor takes them.
fn Values(comptime n: usize) type {
    return struct {
        items: [n]morrow.Value = undefined,
        len: usize = 0,

        fn add(self: *@This(), value: morrow.Error!morrow.Value) morrow.Error!void {
            self.items[self.len] = try value;
            self.len += 1;
        }

        /// Hand the values to a constructor that takes ownership, also on failure.
        fn take(self: *@This()) []const morrow.Value {
            const taken = self.items[0..self.len];
            self.len = 0;
            return taken;
        }

        fn refs(self: *const @This()) [n]morrow.ValueRef {
            var out: [n]morrow.ValueRef = undefined;
            for (&out, self.items) |*ref, value| ref.* = value.ref();
            return out;
        }

        fn deinit(self: *@This()) void {
            for (self.items[0..self.len]) |value| value.deinit();
            self.len = 0;
        }
    };
}

fn encodeUnit(_: void) morrow.Error!morrow.Value {
    return morrow.Value.unit();
}

fn bindgenUnit(_: std.mem.Allocator, value: morrow.ValueRef) Error!void {
    if (value.kind() != .unit) return error.BindgenMismatch;
}

fn bindgenBool(_: std.mem.Allocator, value: morrow.ValueRef) Error!bool {
    return value.asBool();
}

fn bindgenInt(_: std.mem.Allocator, value: morrow.ValueRef) Error!i64 {
    return value.asInt();
}

fn bindgenFloat(_: std.mem.Allocator, value: morrow.ValueRef) Error!f64 {
    return value.asFloat();
}

fn bindgenString(allocator: std.mem.Allocator, value: morrow.ValueRef) Error![]const u8 {
    return allocator.dupe(u8, try value.asStr());
}

fn bindgenField(value: morrow.ValueRef, index: usize) Error!morrow.ValueRef {
    return value.field(index) orelse error.BindgenMismatch;
}

fn bindgenRecord(value: morrow.ValueRef, type_name: []const u8, len: usize) Error!void {
    if (value.kind() != .record or !std.mem.eql(u8, try value.typeName(), type_name) or value.len() != len) {
        return error.BindgenMismatch;
    }
}

fn bindgenVariant(value: morrow.ValueRef, type_name: []const u8) Error![]const u8 {
    if (value.kind() != .variant or !std.mem.eql(u8, try value.typeName(), type_name)) return error.BindgenMismatch;
    return value.variantName();
}

fn bindgenPayload(value: morrow.ValueRef, len: usize) Error!void {
    if (value.len() != len) return error.BindgenMismatch;
}

fn bindgenReturn(
    comptime T: type,
    allocator: std.mem.Allocator,
    outcome: morrow.Outcome,
    comptime decode: fn (std.mem.Allocator, morrow.ValueRef) Error!T,
) Error!Outcome(T) {
    switch (outcome) {
        .trap => |trap| return .{ .trap = trap },
        .ok => |ok| {
            defer ok.value.deinit();
            const arena = try allocator.create(std.heap.ArenaAllocator);
            arena.* = std.heap.ArenaAllocator.init(allocator);
            errdefer {
                arena.deinit();
                allocator.destroy(arena);
            }
            const value = try decode(arena.allocator(), ok.value.ref());
            return .{ .ok = .{ .value = value, .stats = ok.stats, .arena = arena } };
        },
    }
}
";

/// Render the Zig bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode) -> String {
    let mut top = Namer::new(&[DECLS, LOCALS].concat());
    let types = common::type_names(model, &mut top);
    let mut g = Gen {
        model,
        decls: types.clone(),
        types,
        top,
        fns: BTreeMap::new(),
        composites: BTreeMap::new(),
        out: String::new(),
    };
    g.claim_codecs();
    g.claim_functions(mode);
    let _ = writeln!(g.out, "//! Generated by morrow bindgen. Do not edit.\n//!");
    for line in common::header_lines(model, "Zig", mode) {
        let _ = writeln!(g.out, "//! {line}");
    }
    let _ = write!(
        g.out,
        "\nconst std = @import(\"std\");\nconst morrow = @import(\"morrow\");\n\n\
         /// SHA-256 of `CONTRACT_JSON`.\npub const CONTRACT_SHA256 = \"{}\";\n\n\
         /// Canonical contract manifest checked by `verify`.\npub const CONTRACT_JSON = {};\n\n\
         /// Check that `program` matches the contract: every required export and constant exists\n\
         /// with the expected structural type, and every `{}` extern it imports is declared.\n\
         /// Returns `error.Link` on a mismatch; `morrow.lastError()` names it.\n\
         pub fn verify(program: morrow.Program) morrow.Error!void {{\n    return program.verifyContract(CONTRACT_JSON);\n}}\n\n{RUNTIME}",
        common::contract_sha256(model),
        common::quote(&common::contract_json(model), Unicode::Braced),
        model.interface,
    );
    for (i, nominal) in model.types.iter().enumerate() {
        g.nominal(i, nominal);
    }
    let composites: Vec<(String, Ty)> = g.composites.values().cloned().collect();
    for (name, ty) in &composites {
        g.composite(name, ty);
    }
    if mode.blocking() {
        g.blocking();
    }
    if mode.stepped() {
        g.stepped();
    }
    common::finish(g.out)
}

struct Gen<'a> {
    model: &'a Model,
    types: Vec<String>,
    /// Claims top-level names, avoiding runtime declarations and every local name.
    top: Namer,
    /// Top-level names claimed so far, which parameters must not shadow.
    decls: Vec<String>,
    /// Top-level function and type names by role and Morrow name, such as `("start", "run")`.
    fns: BTreeMap<(&'static str, String), String>,
    /// Composite types by Morrow spelling: (helper suffix, type).
    composites: BTreeMap<String, (String, Ty)>,
    out: String,
}

/// `name`, or `@"name"` when it is a Zig keyword or primitive type.
fn ident(name: String) -> String {
    let int_type = name.len() > 1
        && (name.starts_with('i') || name.starts_with('u'))
        && name.bytes().skip(1).all(|b| b.is_ascii_digit());
    if KEYWORDS.contains(&name.as_str()) || int_type || name.starts_with("c_") {
        format!("@\"{name}\"")
    } else {
        name
    }
}

fn doc(out: &mut String, indent: &str, text: Option<&str>) {
    common::doc_comment(out, indent, "///", text);
}

/// Whether a value of `ty` is decoded through a helper that takes the allocator.
const fn decodes_with_allocator(payload: &[Ty]) -> bool {
    !payload.is_empty()
}

impl Gen<'_> {
    fn claim_top(&mut self, base: &str) -> String {
        let name = self.top.claim(base);
        self.decls.push(name.clone());
        name
    }

    fn type_name(&self, qualified: &str) -> String {
        self.model
            .types
            .iter()
            .position(|t| t.name == qualified)
            .and_then(|i| self.types.get(i))
            .cloned()
            .unwrap_or_else(|| common::to_pascal_case(common::short_name(qualified)))
    }

    /// Claim `encode<Type>`/`decode<Type>` and the helper names of every composite type.
    fn claim_codecs(&mut self) {
        for name in self.types.clone() {
            self.claim_top(&format!("encode{name}"));
            self.claim_top(&format!("decode{name}"));
        }
        let mut seen = BTreeMap::new();
        let model = self.model;
        for nominal in &model.types {
            match &nominal.shape {
                Shape::Record(fields) => fields
                    .iter()
                    .for_each(|f| common::collect_composites(&f.ty, &mut seen)),
                Shape::Enum(variants) => variants
                    .iter()
                    .flat_map(|v| &v.payload)
                    .for_each(|t| common::collect_composites(t, &mut seen)),
            }
        }
        for func in model.externs.iter().chain(&model.exports) {
            func.params
                .iter()
                .for_each(|p| common::collect_composites(&p.ty, &mut seen));
            common::collect_composites(&func.ret, &mut seen);
        }
        let mut suffixes = Namer::new(&self.types.iter().map(String::as_str).collect::<Vec<_>>());
        for (key, ty) in seen {
            let base = common::mangle(&ty, &|q| self.type_name(q));
            let mut suffix = suffixes.claim(&base);
            while self.top.is_taken(&format!("encode{suffix}"))
                || self.top.is_taken(&format!("decode{suffix}"))
            {
                suffix = suffixes.claim(&base);
            }
            self.claim_top(&format!("encode{suffix}"));
            self.claim_top(&format!("decode{suffix}"));
            self.composites.insert(key, (suffix, ty));
        }
    }

    /// Claim every top-level function and type name up front, so no parameter shadows one.
    fn claim_functions(&mut self, mode: BindgenMode) {
        let model = self.model;
        for func in &model.exports {
            let pascal = common::to_pascal_case(&func.short);
            if mode.blocking() {
                let name = ident(self.claim_top(&common::to_camel_case(&func.short)));
                self.fns.insert(("export", func.name.clone()), name);
            }
            if mode.stepped() {
                let start = self.claim_top(&format!("start{pascal}"));
                let decode = self.claim_top(&format!("decode{pascal}Return"));
                self.fns.insert(("start", func.name.clone()), start);
                self.fns.insert(("return", func.name.clone()), decode);
            }
        }
        if mode.stepped() {
            for func in &model.externs {
                let pascal = common::to_pascal_case(&func.short);
                let call = self.claim_top(&format!("{pascal}Call"));
                let provide = self.claim_top(&format!("provide{pascal}"));
                self.fns.insert(("call", func.name.clone()), call);
                self.fns.insert(("provide", func.name.clone()), provide);
            }
        }
    }

    fn fn_name(&self, role: &'static str, func: &Function) -> String {
        self.fns
            .get(&(role, func.name.clone()))
            .cloned()
            .unwrap_or_default()
    }

    fn zig_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("void"),
            Ty::Bool => String::from("bool"),
            Ty::Int => String::from("i64"),
            Ty::Float => String::from("f64"),
            Ty::String => String::from("[]const u8"),
            Ty::List(inner) => format!("[]const {}", self.zig_ty(inner)),
            Ty::Map(MapKeyType::String, v) => {
                format!("[]const MapEntry([]const u8, {})", self.zig_ty(v))
            }
            Ty::Map(MapKeyType::Int, v) => format!("[]const MapEntry(i64, {})", self.zig_ty(v)),
            Ty::Option(inner) => format!("?{}", self.zig_ty(inner)),
            Ty::Result(ok, err) => {
                format!("MorrowResult({}, {})", self.zig_ty(ok), self.zig_ty(err))
            }
            Ty::Named(name) => self.type_name(name),
        }
    }

    fn suffix(&self, ty: &Ty) -> String {
        match ty {
            Ty::Named(name) => self.type_name(name),
            _ => self
                .composites
                .get(&ty.morrow())
                .map_or_else(String::new, |(suffix, _)| suffix.clone()),
        }
    }

    /// An expression of type `morrow.Error!morrow.Value` encoding `expr`.
    fn enc(&self, ty: &Ty, expr: &str) -> String {
        match ty {
            Ty::Unit => format!("encodeUnit({expr})"),
            Ty::Bool => format!("morrow.Value.boolean({expr})"),
            Ty::Int => format!("morrow.Value.int({expr})"),
            Ty::Float => format!("morrow.Value.float({expr})"),
            Ty::String => format!("morrow.Value.string({expr})"),
            _ => format!("encode{}({expr})", self.suffix(ty)),
        }
    }

    /// The decoder function for `ty`: `fn (std.mem.Allocator, morrow.ValueRef) Error!T`.
    fn dec_fn(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("bindgenUnit"),
            Ty::Bool => String::from("bindgenBool"),
            Ty::Int => String::from("bindgenInt"),
            Ty::Float => String::from("bindgenFloat"),
            Ty::String => String::from("bindgenString"),
            _ => format!("decode{}", self.suffix(ty)),
        }
    }

    fn dec(&self, ty: &Ty, alloc: &str, expr: &str) -> String {
        format!("try {}({alloc}, {expr})", self.dec_fn(ty))
    }

    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let q = common::quote(&nominal.name, Unicode::Braced);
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
                let mut scope = Namer::new(&[]);
                let names: Vec<String> = fields
                    .iter()
                    .map(|f| ident(scope.claim(&common::to_snake_case(&f.name))))
                    .collect();
                let _ = writeln!(out, "pub const {name} = struct {{");
                for (field, f) in fields.iter().zip(&names) {
                    doc(&mut out, "    ", field.doc.as_deref());
                    let _ = writeln!(out, "    {f}: {},", self.zig_ty(&field.ty));
                }
                let param = if fields.is_empty() { "_" } else { "value" };
                let _ = write!(
                    out,
                    "}};\n\npub fn encode{name}({param}: {name}) morrow.Error!morrow.Value {{\n"
                );
                if !fields.is_empty() {
                    let _ = write!(
                        out,
                        "    var fields: Values({}) = .{{}};\n    errdefer fields.deinit();\n",
                        fields.len()
                    );
                }
                for (field, f) in fields.iter().zip(&names) {
                    let _ = writeln!(
                        out,
                        "    try fields.add({});",
                        self.enc(&field.ty, &format!("value.{f}"))
                    );
                }
                let taken = if fields.is_empty() {
                    "&.{}"
                } else {
                    "fields.take()"
                };
                let alloc = if decodes_with_allocator(
                    &fields.iter().map(|f| f.ty.clone()).collect::<Vec<_>>(),
                ) {
                    "allocator"
                } else {
                    "_"
                };
                let _ = write!(
                    out,
                    "    return morrow.Value.record({q}, {taken});\n}}\n\n\
                     pub fn decode{name}({alloc}: std.mem.Allocator, value: morrow.ValueRef) Error!{name} {{\n    \
                     try bindgenRecord(value, {q}, {});\n    return .{{",
                    fields.len()
                );
                if fields.is_empty() {
                    out.push_str("};\n}\n\n");
                } else {
                    out.push('\n');
                    for (i, (field, f)) in fields.iter().zip(&names).enumerate() {
                        let _ = writeln!(
                            out,
                            "        .{f} = {},",
                            self.dec(
                                &field.ty,
                                "allocator",
                                &format!("try bindgenField(value, {i})")
                            )
                        );
                    }
                    out.push_str("    };\n}\n\n");
                }
            }
            Shape::Enum(variants) => self.enumeration(&mut out, &name, &q, variants),
        }
        self.out.push_str(&out);
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn enumeration(&self, out: &mut String, name: &str, q: &str, variants: &[Variant]) {
        let unit = common::is_unit_enum(variants);
        let mut namer = Namer::new(&[]);
        let tags: Vec<String> = variants
            .iter()
            .map(|v| ident(namer.claim(&common::to_snake_case(&v.name))))
            .collect();
        let _ = writeln!(
            out,
            "pub const {name} = {} {{",
            if unit { "enum" } else { "union(enum)" }
        );
        for (variant, tag) in variants.iter().zip(&tags) {
            doc(out, "    ", variant.doc.as_deref());
            match variant.payload.as_slice() {
                [] => {
                    let _ = writeln!(out, "    {tag},");
                }
                [one] => {
                    let _ = writeln!(out, "    {tag}: {},", self.zig_ty(one));
                }
                many => {
                    let tys: Vec<String> = many.iter().map(|t| self.zig_ty(t)).collect();
                    let _ = writeln!(out, "    {tag}: struct {{ {} }},", tys.join(", "));
                }
            }
        }
        let param = if variants.is_empty() { "_" } else { "value" };
        let _ = write!(
            out,
            "}};\n\npub fn encode{name}({param}: {name}) morrow.Error!morrow.Value {{\n"
        );
        if !variants.is_empty() {
            out.push_str("    switch (value) {\n");
        }
        for (variant, tag) in variants.iter().zip(&tags) {
            let vq = common::quote(&variant.name, Unicode::Braced);
            match variant.payload.as_slice() {
                [] => {
                    let _ = writeln!(
                        out,
                        "        .{tag} => return morrow.Value.variant({q}, {vq}, &.{{}}),"
                    );
                }
                [one] => {
                    let _ = writeln!(
                        out,
                        "        .{tag} => |payload| return morrow.Value.variant({q}, {vq}, &.{{try {}}}),",
                        self.enc(one, "payload")
                    );
                }
                many => {
                    let _ = write!(
                        out,
                        "        .{tag} => |payload| {{\n            var fields: Values({}) = .{{}};\n            errdefer fields.deinit();\n",
                        many.len()
                    );
                    for (i, t) in many.iter().enumerate() {
                        let _ = writeln!(
                            out,
                            "            try fields.add({});",
                            self.enc(t, &format!("payload[{i}]"))
                        );
                    }
                    let _ = writeln!(
                        out,
                        "            return morrow.Value.variant({q}, {vq}, fields.take());\n        }},"
                    );
                }
            }
        }
        if variants.is_empty() {
            out.push_str("    return error.BindgenMismatch;\n}\n\n");
        } else {
            out.push_str("    }\n}\n\n");
        }
        let payloads: Vec<Ty> = variants.iter().flat_map(|v| v.payload.clone()).collect();
        let alloc = if decodes_with_allocator(&payloads) {
            "allocator"
        } else {
            "_"
        };
        let _ = write!(
            out,
            "pub fn decode{name}({alloc}: std.mem.Allocator, value: morrow.ValueRef) Error!{name} {{\n    \
             const name = try bindgenVariant(value, {q});\n"
        );
        for (variant, tag) in variants.iter().zip(&tags) {
            let vq = common::quote(&variant.name, Unicode::Braced);
            let n = variant.payload.len();
            let built = match variant.payload.as_slice() {
                [] => format!(".{tag}"),
                [one] => format!(
                    ".{{ .{tag} = {} }}",
                    self.dec(one, "allocator", "try bindgenField(value, 0)")
                ),
                many => {
                    let items: Vec<String> = many
                        .iter()
                        .enumerate()
                        .map(|(i, t)| {
                            self.dec(t, "allocator", &format!("try bindgenField(value, {i})"))
                        })
                        .collect();
                    format!(".{{ .{tag} = .{{ {} }} }}", items.join(", "))
                }
            };
            let _ = write!(
                out,
                "    if (std.mem.eql(u8, name, {vq})) {{\n        try bindgenPayload(value, {n});\n        return {built};\n    }}\n"
            );
        }
        out.push_str("    return error.BindgenMismatch;\n}\n\n");
    }

    fn composite(&mut self, suffix: &str, ty: &Ty) {
        let t = self.zig_ty(ty);
        let mut out = String::new();
        match ty {
            Ty::List(inner) => {
                let _ = write!(
                    out,
                    "fn encode{suffix}(items: {t}) morrow.Error!morrow.Value {{\n    const list = try morrow.Value.list();\n    \
                     errdefer list.deinit();\n    for (items) |item| try list.push(try {});\n    return list;\n}}\n\n\
                     fn decode{suffix}(allocator: std.mem.Allocator, value: morrow.ValueRef) Error!{t} {{\n    \
                     if (value.kind() != .list) return error.BindgenMismatch;\n    \
                     const items = try allocator.alloc({}, value.len());\n    \
                     for (items, 0..) |*item, i| item.* = {};\n    return items;\n}}\n\n",
                    self.enc(inner, "item"),
                    self.zig_ty(inner),
                    self.dec(
                        inner,
                        "allocator",
                        "value.listGet(i) orelse return error.BindgenMismatch"
                    )
                );
            }
            Ty::Map(key, inner) => {
                let (insert, k, wrong, key_expr) = match key {
                    MapKeyType::String => (
                        "insertStr",
                        "[]const u8",
                        "int",
                        "try allocator.dupe(u8, key)",
                    ),
                    MapKeyType::Int => ("insertInt", "i64", "string", "key"),
                };
                let right = if *key == MapKeyType::String {
                    "string"
                } else {
                    "int"
                };
                let _ = write!(
                    out,
                    "fn encode{suffix}(entries: {t}) morrow.Error!morrow.Value {{\n    const map = try morrow.Value.map();\n    \
                     errdefer map.deinit();\n    for (entries) |entry| try map.{insert}(entry.key, try {});\n    return map;\n}}\n\n\
                     fn decode{suffix}(allocator: std.mem.Allocator, value: morrow.ValueRef) Error!{t} {{\n    \
                     if (value.kind() != .map) return error.BindgenMismatch;\n    \
                     const entries = try allocator.alloc(MapEntry({k}, {}), value.len());\n    \
                     for (entries, 0..) |*entry, i| {{\n        const raw = try value.mapEntry(i);\n        entry.* = .{{\n            \
                     .key = switch (raw.key) {{\n                .{right} => |key| {key_expr},\n                .{wrong} => return error.BindgenMismatch,\n            }},\n            \
                     .value = {},\n        }};\n    }}\n    return entries;\n}}\n\n",
                    self.enc(inner, "entry.value"),
                    self.zig_ty(inner),
                    self.dec(inner, "allocator", "raw.value")
                );
            }
            Ty::Option(inner) => {
                let _ = write!(
                    out,
                    "fn encode{suffix}(value: {t}) morrow.Error!morrow.Value {{\n    \
                     const inner = value orelse return morrow.Value.variant(\"Option\", \"None\", &.{{}});\n    \
                     return morrow.Value.variant(\"Option\", \"Some\", &.{{try {}}});\n}}\n\n\
                     fn decode{suffix}(allocator: std.mem.Allocator, value: morrow.ValueRef) Error!{t} {{\n    \
                     const name = try bindgenVariant(value, \"Option\");\n    if (std.mem.eql(u8, name, \"None\")) {{\n        \
                     try bindgenPayload(value, 0);\n        return null;\n    }}\n    \
                     if (!std.mem.eql(u8, name, \"Some\")) return error.BindgenMismatch;\n    \
                     try bindgenPayload(value, 1);\n    return {};\n}}\n\n",
                    self.enc(inner, "inner"),
                    self.dec(inner, "allocator", "try bindgenField(value, 0)")
                );
            }
            Ty::Result(ok, err) => {
                let _ = write!(
                    out,
                    "fn encode{suffix}(value: {t}) morrow.Error!morrow.Value {{\n    return switch (value) {{\n        \
                     .ok => |ok| morrow.Value.variant(\"Result\", \"Ok\", &.{{try {}}}),\n        \
                     .err => |err| morrow.Value.variant(\"Result\", \"Err\", &.{{try {}}}),\n    }};\n}}\n\n\
                     fn decode{suffix}(allocator: std.mem.Allocator, value: morrow.ValueRef) Error!{t} {{\n    \
                     const name = try bindgenVariant(value, \"Result\");\n    try bindgenPayload(value, 1);\n    \
                     const inner = try bindgenField(value, 0);\n    \
                     if (std.mem.eql(u8, name, \"Ok\")) return .{{ .ok = {} }};\n    \
                     if (std.mem.eql(u8, name, \"Err\")) return .{{ .err = {} }};\n    return error.BindgenMismatch;\n}}\n\n",
                    self.enc(ok, "ok"),
                    self.enc(err, "err"),
                    self.dec(ok, "allocator", "inner"),
                    self.dec(err, "allocator", "inner")
                );
            }
            Ty::Unit | Ty::Bool | Ty::Int | Ty::Float | Ty::String | Ty::Named(_) => {}
        }
        self.out.push_str(&out);
    }

    /// Parameter names and `, name: Type` declarations of `func`.
    fn params(&self, func: &Function) -> (Vec<String>, String) {
        let mut reserved: Vec<&str> = DECLS.iter().chain(CALL_LOCALS).copied().collect();
        reserved.extend(self.decls.iter().map(String::as_str));
        let mut scope = Namer::new(&reserved);
        let names: Vec<String> = func
            .params
            .iter()
            .map(|p| ident(scope.claim(&common::to_snake_case(&p.name))))
            .collect();
        let decls = func
            .params
            .iter()
            .zip(&names)
            .map(|(p, n)| format!(", {n}: {}", self.zig_ty(&p.ty)))
            .collect::<Vec<_>>()
            .concat();
        (names, decls)
    }

    /// Statements that encode the arguments of `func` into `refs`, and the slice to pass.
    fn encode_args(&self, func: &Function, names: &[String]) -> (String, &'static str) {
        if func.params.is_empty() {
            return (String::new(), "&.{}");
        }
        let mut out = format!(
            "    var args: Values({}) = .{{}};\n    defer args.deinit();\n",
            func.params.len()
        );
        for (p, n) in func.params.iter().zip(names) {
            let _ = writeln!(out, "    try args.add({});", self.enc(&p.ty, n));
        }
        out.push_str("    const refs = args.refs();\n");
        (out, "&refs")
    }

    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let mut methods = Namer::new(&[]);
        let mut thunks = Namer::new(&["allocator", "destroy", "host"]);
        let mut contract = String::new();
        let mut binding = String::from(
            "fn Binding(comptime Host: type) type {\n    return struct {\n        host: *Host,\n        allocator: std.mem.Allocator,\n\n        \
             fn destroy(self: *@This()) void {\n            self.allocator.destroy(self);\n        }\n",
        );
        let mut binds = String::new();
        for func in &self.model.externs {
            let method = ident(methods.claim(&common::to_camel_case(&func.short)));
            let thunk = thunks.claim(&format!("call{}", common::to_pascal_case(&func.short)));
            let (_, decls) = self.params(func);
            let ret = if func.ret == Ty::Unit {
                String::from("void")
            } else {
                self.zig_ty(&func.ret)
            };
            let _ = writeln!(
                contract,
                "/// - `fn {method}(self: *Host, arena: std.mem.Allocator{decls}) !{ret}`"
            );
            let args: Vec<String> = func
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| format!(", {}", self.dec(&p.ty, "a", &format!("args[{i}]"))))
                .collect();
            let call = format!("self.host.{method}(a{})", args.concat());
            let reply = if func.ret == Ty::Unit {
                format!("            try {call};\n            return morrow.Value.unit();\n")
            } else {
                format!(
                    "            const reply = try {call};\n            return {};\n",
                    self.enc(&func.ret, "reply")
                )
            };
            let _ = write!(
                binding,
                "\n        fn {thunk}(self: *@This(), _: morrow.Call, args: []const morrow.ValueRef) anyerror!morrow.Value {{\n            \
                 if (args.len != {}) return error.BindgenMismatch;\n            var arena = std.heap.ArenaAllocator.init(self.allocator);\n            \
                 defer arena.deinit();\n            const a = arena.allocator();\n{reply}        }}\n",
                func.params.len()
            );
            let _ = writeln!(
                binds,
                "    try bindOne(allocator, linker, {}, Host, host, Binding(Host).{thunk});",
                common::quote(&func.name, Unicode::Braced)
            );
        }
        binding.push_str("    };\n}\n\n");
        self.out.push_str(&binding);
        let _ = write!(
            self.out,
            "fn bindOne(\n    allocator: std.mem.Allocator,\n    linker: morrow.Linker,\n    name: []const u8,\n    comptime Host: type,\n    host: *Host,\n    \
             comptime func: morrow.HostFn(Binding(Host)),\n) Error!void {{\n    const binding = try allocator.create(Binding(Host));\n    \
             binding.* = .{{ .host = host, .allocator = allocator }};\n    // The linker owns `binding` from here on, also on failure, and frees it with `destroy`.\n    \
             try linker.bind(name, Binding(Host), binding, func, Binding(Host).destroy);\n}}\n\n\
             /// Bind every `{iface}` extern on `linker` to `host`, which must outlive the linker and its\n\
             /// instances. `Host` must declare these methods; each gets an arena that lives for one call,\n\
             /// and a returned Zig error fails the call with a `HostError` trap:\n///\n{contract}\
             pub fn bind(allocator: std.mem.Allocator, linker: morrow.Linker, comptime Host: type, host: *Host) Error!void {{\n{binds}}}\n\n\
             /// Verify `program`, then link it to `host` (see `bind`).\n\
             pub fn instantiate(allocator: std.mem.Allocator, program: morrow.Program, comptime Host: type, host: *Host) Error!morrow.Instance {{\n    \
             try verify(program);\n    const linker = try morrow.Linker.init();\n    defer linker.deinit();\n    \
             try bind(allocator, linker, Host, host);\n    return linker.instantiate(program);\n}}\n\n"
        );
        if self.model.externs.is_empty() {
            self.out = self.out.replace(
                "pub fn bind(allocator: std.mem.Allocator, linker: morrow.Linker, comptime Host: type, host: *Host) Error!void {\n}",
                "pub fn bind(_: std.mem.Allocator, _: morrow.Linker, comptime Host: type, _: *Host) Error!void {}",
            );
        }
        for func in &self.model.exports {
            let name = self.fn_name("export", func);
            let (names, decls) = self.params(func);
            let (setup, refs) = self.encode_args(func, &names);
            let fallback = format!(
                "Call the `{}` export. A trap comes back as `.trap`.",
                func.name
            );
            doc(
                &mut self.out,
                "",
                Some(func.doc.as_deref().unwrap_or(&fallback)),
            );
            let _ = write!(
                self.out,
                "pub fn {name}(allocator: std.mem.Allocator, vm: morrow.Vm, instance: morrow.Instance, limits: ?morrow.Limits{decls}) Error!Outcome({ret}) {{\n\
                 {setup}    const outcome = try vm.call(instance, {q}, {refs}, limits);\n    \
                 return bindgenReturn({ret}, allocator, outcome, {dec});\n}}\n\n",
                ret = self.zig_ty(&func.ret),
                q = common::quote(&func.name, Unicode::Braced),
                dec = self.dec_fn(&func.ret),
            );
        }
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut defers = String::new();
        let mut union = String::new();
        let mut decode = String::new();
        let mut provides = String::new();
        let mut tags = Namer::new(&[]);
        let mut any_args = false;
        for func in &self.model.externs {
            let call_ty = self.fn_name("call", func);
            let provide = self.fn_name("provide", func);
            let tag = ident(tags.claim(&common::to_snake_case(&func.short)));
            let q = common::quote(&func.name, Unicode::Braced);
            let _ = writeln!(defers, "    try linker.deferExtern({q});");
            let mut fields = Namer::new(&[]);
            let names: Vec<String> = func
                .params
                .iter()
                .map(|p| ident(fields.claim(&common::to_snake_case(&p.name))))
                .collect();
            let _ = writeln!(
                self.out,
                "/// The arguments of a pending `{}` call.",
                func.name
            );
            if func.params.is_empty() {
                let _ = writeln!(self.out, "pub const {call_ty} = struct {{}};\n");
            } else {
                let _ = writeln!(self.out, "pub const {call_ty} = struct {{");
                for (p, n) in func.params.iter().zip(&names) {
                    let _ = writeln!(self.out, "    {n}: {},", self.zig_ty(&p.ty));
                }
                self.out.push_str("};\n\n");
            }
            let _ = writeln!(union, "    {tag}: {call_ty},");
            any_args |= !func.params.is_empty();
            let inits: Vec<String> = func
                .params
                .iter()
                .zip(&names)
                .enumerate()
                .map(|(i, (p, n))| {
                    format!(
                        ".{n} = {}",
                        self.dec(&p.ty, "allocator", &format!("call.args[{i}]"))
                    )
                })
                .collect();
            let built = if inits.is_empty() {
                String::from(".{}")
            } else {
                format!(".{{ {} }}", inits.join(", "))
            };
            let _ = write!(
                decode,
                "    if (std.mem.eql(u8, call.name, {q})) {{\n        if (call.args.len != {}) return error.BindgenMismatch;\n        \
                 return .{{ .{tag} = {built} }};\n    }}\n",
                func.params.len()
            );
            let (param, reply) = if func.ret == Ty::Unit {
                (String::new(), String::from("morrow.Value.unit()"))
            } else {
                (
                    format!(", reply: {}", self.zig_ty(&func.ret)),
                    self.enc(&func.ret, "reply"),
                )
            };
            let _ = write!(
                provides,
                "/// Answer a pending `{}` call; `host_fuel` is charged to the run.\n\
                 pub fn {provide}(vm: morrow.Vm{param}, host_fuel: u64) morrow.Error!void {{\n    \
                 return vm.provide(try {reply}, host_fuel);\n}}\n\n",
                func.name
            );
        }
        let alloc = if any_args { "allocator" } else { "_" };
        let body = if self.model.externs.is_empty() {
            String::from("    _ = try vm.pendingCall();\n")
        } else {
            format!("    const call = try vm.pendingCall();\n{decode}")
        };
        let _ = write!(
            self.out,
            "/// A pending deferred `{iface}` extern call of a stepped run.\npub const ExternCall = union(enum) {{\n{union}}};\n\n\
             /// Decode the deferred call `vm` is waiting on. Strings and slices are copied into `allocator`.\n\
             pub fn decodePendingCall({alloc}: std.mem.Allocator, vm: morrow.Vm) Error!ExternCall {{\n{body}    return error.BindgenMismatch;\n}}\n\n\
             {provides}/// Declare every `{iface}` extern deferred, for stepped runs.\n\
             pub fn deferExterns(linker: morrow.Linker) morrow.Error!void {{\n{defers}}}\n\n\
             /// Verify `program`, then link every extern as deferred.\n\
             pub fn instantiateDeferred(program: morrow.Program) morrow.Error!morrow.Instance {{\n    try verify(program);\n    \
             const linker = try morrow.Linker.init();\n    defer linker.deinit();\n    try deferExterns(linker);\n    \
             return linker.instantiate(program);\n}}\n\n"
        );
        if self.model.externs.is_empty() {
            self.out = self.out.replace(
                "pub fn deferExterns(linker: morrow.Linker) morrow.Error!void {\n}",
                "pub fn deferExterns(_: morrow.Linker) morrow.Error!void {}",
            );
        }
        for func in &self.model.exports {
            let start = self.fn_name("start", func);
            let decode_ret = self.fn_name("return", func);
            let (names, decls) = self.params(func);
            let (setup, refs) = self.encode_args(func, &names);
            let _ = write!(
                self.out,
                "/// Begin a stepped run of the `{name}` export; drive it with `vm.step`.\n\
                 pub fn {start}(vm: morrow.Vm, instance: morrow.Instance, limits: ?morrow.Limits{decls}) morrow.Error!morrow.Start {{\n\
                 {setup}    return vm.start(instance, {q}, {refs}, limits);\n}}\n\n\
                 /// Decode the value a finished `{name}` run returned. Strings and slices are copied into `allocator`.\n\
                 pub fn {decode_ret}(allocator: std.mem.Allocator, value: morrow.ValueRef) Error!{ret} {{\n    \
                 return {dec}(allocator, value);\n}}\n\n",
                name = func.name,
                q = common::quote(&func.name, Unicode::Braced),
                ret = self.zig_ty(&func.ret),
                dec = self.dec_fn(&func.ret),
            );
        }
    }
}
