//! TypeScript back end of `morrow bindgen`, over the `@morrow-lang/morrow` package in `js/`.
//!
//! `Int` is `bigint` (calls always run with `bigInt: true`), `Float` is `number`, and `Unit` is
//! `null`. `Option<T>` is `T | undefined`, or `MorrowOption<T>` when `T` is itself an
//! `Option` or `Unit`, so `None` and `Some(None)` never collapse. A guest `Result` is a
//! `MorrowResult<T, E>` value; JavaScript exceptions are reserved for traps and host failures.

use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode, Uses};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

/// Value-level names the generated module itself declares or imports.
const RESERVED: &[&str] = &[
    "CONTRACT_JSON",
    "CONTRACT_SHA256",
    "CallOptions",
    "Done",
    "ExternCall",
    "HostCall",
    "HostFunction",
    "Morrow",
    "MorrowOption",
    "MorrowResult",
    "MorrowValue",
    "Program",
    "RecordValue",
    "Session",
    "StartOptions",
    "Variant",
    "decodeBool",
    "decodeFloat",
    "decodeInt",
    "decodePendingCall",
    "decodeString",
    "decodeUnit",
    "encodeUnit",
    "hosts",
    "morrowErr",
    "morrowNone",
    "morrowOk",
    "morrowSome",
    "verify",
];

/// Parameter names the generated function bodies use.
const LOCALS: &[&str] = &[
    "arguments",
    "done",
    "eval",
    "host",
    "options",
    "program",
    "step",
    "v",
];

const PRELUDE: &str = r#"function bindgenFail(expected: string, found: unknown): never {
  throw new TypeError(`expected ${expected}, found ${String(found)}`);
}

function bindgenTag(v: MorrowValue): string | undefined {
  return typeof v === "object" && v !== null && !Array.isArray(v) && !(v instanceof Map)
    ? (v as { readonly $t: string }).$t
    : undefined;
}

function bindgenArg(args: readonly MorrowValue[], i: number, name: string): MorrowValue {
  const arg = args[i];
  if (arg === undefined) throw new TypeError(`${name} is missing argument ${i}`);
  return arg;
}

function bindgenArity(args: readonly MorrowValue[], n: number, name: string): void {
  if (args.length !== n) throw new TypeError(`${name} takes ${n} arguments, got ${args.length}`);
}

function bindgenRecord(v: MorrowValue, name: string, fields: number): readonly MorrowValue[] {
  if (bindgenTag(v) !== "record" || (v as RecordValue).name !== name) bindgenFail(name, v);
  const found = (v as RecordValue).fields;
  if (found.length !== fields) bindgenFail(`${fields} fields of ${name}`, found.length);
  return found;
}

function bindgenVariant(v: MorrowValue, type: string): Variant {
  if (bindgenTag(v) !== "variant" || (v as Variant).type !== type) bindgenFail(type, v);
  return v as Variant;
}

function bindgenPayload(v: Variant, n: number): readonly MorrowValue[] {
  if (v.payload.length !== n) bindgenFail(`${n} payload values of ${v.name}`, v.payload.length);
  return v.payload;
}

function bindgenField(fields: readonly MorrowValue[], i: number): MorrowValue {
  const field = fields[i];
  if (field === undefined) bindgenFail(`field ${i}`, field);
  return field;
}

/** Encode Morrow `Unit`. */
export function encodeUnit(_unit: null): MorrowValue {
  return Morrow.unit;
}

/** Decode Morrow `Unit`. */
export function decodeUnit(v: MorrowValue): null {
  if (bindgenTag(v) !== "unit") bindgenFail("Unit", v);
  return null;
}

/** Decode Morrow `Bool`. */
export function decodeBool(v: MorrowValue): boolean {
  return typeof v === "boolean" ? v : bindgenFail("Bool", v);
}

/** Decode Morrow `Int` as a `bigint`. */
export function decodeInt(v: MorrowValue): bigint {
  if (typeof v === "bigint") return v;
  return typeof v === "number" && Number.isSafeInteger(v) ? BigInt(v) : bindgenFail("Int", v);
}

/** Decode Morrow `Float`. */
export function decodeFloat(v: MorrowValue): number {
  return typeof v === "number" ? v : bindgenFail("Float", v);
}

/** Decode Morrow `String`. */
export function decodeString(v: MorrowValue): string {
  return typeof v === "string" ? v : bindgenFail("String", v);
}
"#;

const LIST: &str = r#"
function bindgenDecodeList<T>(v: MorrowValue, dec: (v: MorrowValue) => T): readonly T[] {
  return Array.isArray(v) ? (v as readonly MorrowValue[]).map((item) => dec(item)) : bindgenFail("List", v);
}
"#;

const MAP: &str = r#"
function bindgenEncodeMap<K, V>(v: ReadonlyMap<K, V>, enc: (v: V) => MorrowValue): MorrowValue {
  return new Map(Array.from(v, ([key, item]) => [key as bigint | string, enc(item)]));
}

function bindgenDecodeMap<K, V>(
  v: MorrowValue,
  key: (v: MorrowValue) => K,
  dec: (v: MorrowValue) => V,
): ReadonlyMap<K, V> {
  if (!(v instanceof Map)) bindgenFail("Map", v);
  return new Map(Array.from(v as ReadonlyMap<MorrowValue, MorrowValue>, ([k, item]) => [key(k), dec(item)]));
}
"#;

const OPTION: &str = r#"
function bindgenDecodeSome<T>(v: MorrowValue, dec: (v: MorrowValue) => T): { readonly value: T } | undefined {
  const tag = bindgenTag(v);
  if (tag === "none") return undefined;
  if (tag === "some") return { value: dec((v as { readonly v: MorrowValue }).v) };
  return bindgenFail("Option", v);
}

function bindgenEncodeOptional<T>(v: T | undefined, enc: (v: T) => MorrowValue): MorrowValue {
  return v === undefined ? Morrow.none : Morrow.some(enc(v));
}
"#;

const MORROW_OPTION: &str = r"
/** A Morrow `Option` whose payload can itself be empty, so `None` and `Some(None)` stay distinct. */
export type MorrowOption<T> = { readonly some: true; readonly value: T } | { readonly some: false };

/** `Some(value)`. */
export function morrowSome<T>(value: T): MorrowOption<T> {
  return { some: true, value };
}

/** `None`. */
export const morrowNone: MorrowOption<never> = { some: false };

function bindgenEncodeOption<T>(v: MorrowOption<T>, enc: (v: T) => MorrowValue): MorrowValue {
  return v.some ? Morrow.some(enc(v.value)) : Morrow.none;
}

function bindgenDecodeOption<T>(v: MorrowValue, dec: (v: MorrowValue) => T): MorrowOption<T> {
  const some = bindgenDecodeSome(v, dec);
  return some ? { some: true, value: some.value } : { some: false };
}
";

const RESULT: &str = r#"
/** A guest `Result`. A guest `Err` is a value here; exceptions are reserved for traps. */
export type MorrowResult<T, E> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: E };

/** `Ok(value)`. */
export function morrowOk<T>(value: T): MorrowResult<T, never> {
  return { ok: true, value };
}

/** `Err(error)`. */
export function morrowErr<E>(error: E): MorrowResult<never, E> {
  return { ok: false, error };
}

function bindgenEncodeResult<T, E>(
  v: MorrowResult<T, E>,
  ok: (v: T) => MorrowValue,
  err: (v: E) => MorrowValue,
): MorrowValue {
  return v.ok ? Morrow.ok(ok(v.value)) : Morrow.err(err(v.error));
}

function bindgenDecodeResult<T, E>(
  v: MorrowValue,
  ok: (v: MorrowValue) => T,
  err: (v: MorrowValue) => E,
): MorrowResult<T, E> {
  const tag = bindgenTag(v);
  if (tag === "ok") return { ok: true, value: ok((v as { readonly v: MorrowValue }).v) };
  if (tag === "err") return { ok: false, error: err((v as { readonly v: MorrowValue }).v) };
  return bindgenFail("Result", v);
}
"#;

/// Render the TypeScript bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode) -> String {
    let mut namer = Namer::new(RESERVED);
    let types = common::type_names(model, &mut namer);
    for name in &types {
        namer.claim(&format!("encode{name}"));
        namer.claim(&format!("decode{name}"));
    }
    let mut g = Gen {
        model,
        types,
        namer,
        out: String::new(),
    };
    g.header(mode);
    for (i, nominal) in model.types.iter().enumerate() {
        g.nominal(i, nominal);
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
    namer: Namer,
    out: String,
}

const fn wraps(inner: &Ty) -> bool {
    matches!(inner, Ty::Option(_) | Ty::Unit)
}

fn lit(text: &str) -> String {
    common::quote(text, Unicode::Braced)
}

/// A property name: plain when it is an identifier other than `__proto__`, else quoted.
fn prop(name: &str) -> String {
    let ident = name
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$');
    if ident && name != "__proto__" {
        name.to_owned()
    } else {
        lit(name)
    }
}

impl Gen<'_> {
    fn header(&mut self, mode: BindgenMode) {
        let mut out = String::from("// Generated by morrow bindgen. Do not edit.\n//\n");
        for line in common::header_lines(self.model, "TypeScript", mode) {
            let _ = writeln!(out, "// {line}");
        }
        let mut imports = vec!["MorrowValue", "Program", "RecordValue", "Variant"];
        if mode.blocking() {
            imports.extend(["CallOptions", "HostFunction"]);
        }
        if mode.stepped() {
            imports.extend(["Done", "HostCall", "Session", "StartOptions"]);
        }
        imports.sort_unstable();
        let _ = write!(
            out,
            "\nimport {{ Morrow }} from \"@morrow-lang/morrow\";\nimport type {{ {} }} from \"@morrow-lang/morrow\";\n\n\
             /** SHA-256 of {{@link CONTRACT_JSON}}. */\nexport const CONTRACT_SHA256 = {};\n\n\
             /** Canonical contract manifest checked by {{@link verify}}. */\nexport const CONTRACT_JSON = {};\n\n\
             /**\n * Check that `program` matches the contract: every required export and constant exists with\n \
             * the expected structural type, and every `{}` extern it imports is declared. Throws on a\n * mismatch.\n */\n\
             export function verify(program: Program): void {{\n  program.verifyContract(CONTRACT_JSON);\n}}\n\n{PRELUDE}",
            imports.join(", "),
            lit(&common::contract_sha256(self.model)),
            lit(&common::contract_json(self.model)),
            self.model.interface,
        );
        let u = Uses::of(self.model);
        for (used, text) in [
            (u.list, LIST),
            (u.string_map || u.int_map, MAP),
            (u.option, OPTION),
            (u.nested_option || u.option_unit, MORROW_OPTION),
            (u.result, RESULT),
        ] {
            if used {
                out.push_str(text);
            }
        }
        out.push('\n');
        self.out.push_str(&out);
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

    fn ts_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("null"),
            Ty::Bool => String::from("boolean"),
            Ty::Int => String::from("bigint"),
            Ty::Float => String::from("number"),
            Ty::String => String::from("string"),
            Ty::List(inner) => format!("ReadonlyArray<{}>", self.ts_ty(inner)),
            Ty::Map(MapKeyType::String, v) => format!("ReadonlyMap<string, {}>", self.ts_ty(v)),
            Ty::Map(MapKeyType::Int, v) => format!("ReadonlyMap<bigint, {}>", self.ts_ty(v)),
            Ty::Option(inner) if wraps(inner) => format!("MorrowOption<{}>", self.ts_ty(inner)),
            Ty::Option(inner) => format!("{} | undefined", self.ts_ty(inner)),
            Ty::Result(ok, err) => format!("MorrowResult<{}, {}>", self.ts_ty(ok), self.ts_ty(err)),
            Ty::Named(name) => self.type_name(name),
        }
    }

    /// Expression encoding the typed `expr` as a `MorrowValue`.
    fn enc(&self, ty: &Ty, expr: &str, depth: usize) -> String {
        let v = format!("v{depth}");
        let next = depth.saturating_add(1);
        match ty {
            Ty::Unit => format!("encodeUnit({expr})"),
            Ty::Bool | Ty::Int | Ty::Float | Ty::String => expr.to_owned(),
            Ty::List(inner) => format!("{expr}.map(({v}) => {})", self.enc(inner, &v, next)),
            Ty::Map(_, value) => format!(
                "bindgenEncodeMap({expr}, ({v}: {}) => {})",
                self.ts_ty(value),
                self.enc(value, &v, next)
            ),
            Ty::Option(inner) => format!(
                "bindgenEncode{}({expr}, ({v}: {}) => {})",
                if wraps(inner) { "Option" } else { "Optional" },
                self.ts_ty(inner),
                self.enc(inner, &v, next)
            ),
            Ty::Result(ok, err) => format!(
                "bindgenEncodeResult({expr}, ({v}: {}) => {}, ({v}: {}) => {})",
                self.ts_ty(ok),
                self.enc(ok, &v, next),
                self.ts_ty(err),
                self.enc(err, &v, next)
            ),
            Ty::Named(name) => format!("encode{}({expr})", self.type_name(name)),
        }
    }

    /// A function value decoding one `MorrowValue`.
    fn dec(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("decodeUnit"),
            Ty::Bool => String::from("decodeBool"),
            Ty::Int => String::from("decodeInt"),
            Ty::Float => String::from("decodeFloat"),
            Ty::String => String::from("decodeString"),
            Ty::Named(name) => format!("decode{}", self.type_name(name)),
            _ => format!("(v: MorrowValue) => {}", self.dec_call(ty, "v")),
        }
    }

    fn dec_call(&self, ty: &Ty, expr: &str) -> String {
        match ty {
            Ty::List(inner) => format!("bindgenDecodeList({expr}, {})", self.dec(inner)),
            Ty::Map(MapKeyType::String, v) => {
                format!("bindgenDecodeMap({expr}, decodeString, {})", self.dec(v))
            }
            Ty::Map(MapKeyType::Int, v) => {
                format!("bindgenDecodeMap({expr}, decodeInt, {})", self.dec(v))
            }
            Ty::Option(inner) if wraps(inner) => {
                format!("bindgenDecodeOption({expr}, {})", self.dec(inner))
            }
            Ty::Option(inner) => format!("bindgenDecodeSome({expr}, {})?.value", self.dec(inner)),
            Ty::Result(ok, err) => {
                format!(
                    "bindgenDecodeResult({expr}, {}, {})",
                    self.dec(ok),
                    self.dec(err)
                )
            }
            _ => format!("{}({expr})", self.dec(ty)),
        }
    }

    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let q = lit(&nominal.name);
        let mut out = String::new();
        let doc = nominal
            .doc
            .clone()
            .unwrap_or_else(|| format!("The Morrow type `{}`.", nominal.name));
        jsdoc(&mut out, "", &doc);
        match &nominal.shape {
            Shape::Record(fields) => {
                let mut namer = Namer::new(&[]);
                let props: Vec<String> = fields
                    .iter()
                    .map(|f| prop(&namer.claim(&common::to_camel_case(&f.name))))
                    .collect();
                let _ = writeln!(out, "export interface {name} {{");
                for (field, p) in fields.iter().zip(&props) {
                    if let Some(doc) = &field.doc {
                        jsdoc(&mut out, "  ", doc);
                    }
                    let _ = writeln!(out, "  readonly {p}: {};", self.ts_ty(&field.ty));
                }
                let access = |p: &str| {
                    if p.starts_with('"') {
                        format!("v[{p}]")
                    } else {
                        format!("v.{p}")
                    }
                };
                let encoded: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .map(|(f, p)| self.enc(&f.ty, &access(p), 0))
                    .collect();
                let decoded: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .enumerate()
                    .map(|(i, (f, p))| {
                        format!(
                            "    {p}: {},\n",
                            self.dec_call(&f.ty, &format!("bindgenField(fields, {i})"))
                        )
                    })
                    .collect();
                let _ = write!(
                    out,
                    "}}\n\n/** Encode {{@link {name}}} as a Morrow value. */\nexport function encode{name}(v: {name}): MorrowValue {{\n  \
                     return Morrow.record({q}, [{}]);\n}}\n\n/** Decode a Morrow value as {{@link {name}}}. */\n\
                     export function decode{name}(v: MorrowValue): {name} {{\n  const fields = bindgenRecord(v, {q}, {});\n  \
                     return {{\n{}  }};\n}}\n\n",
                    encoded.join(", "),
                    fields.len(),
                    decoded.concat()
                );
            }
            Shape::Enum(variants) if common::is_unit_enum(variants) => {
                let names: Vec<String> = variants.iter().map(|v| lit(&v.name)).collect();
                let _ = write!(
                    out,
                    "export type {name} = {};\n\n/** Encode {{@link {name}}} as a Morrow value. */\n\
                     export function encode{name}(v: {name}): MorrowValue {{\n  return Morrow.variant({q}, v);\n}}\n\n\
                     /** Decode a Morrow value as {{@link {name}}}. */\nexport function decode{name}(v: MorrowValue): {name} {{\n  \
                     const variant = bindgenVariant(v, {q});\n  bindgenPayload(variant, 0);\n  switch (variant.name) {{\n",
                    names.join(" | ")
                );
                for n in &names {
                    let _ = writeln!(out, "    case {n}:");
                }
                let _ = write!(
                    out,
                    "      return variant.name;\n  }}\n  return bindgenFail({q}, variant.name);\n}}\n\n"
                );
            }
            Shape::Enum(variants) => self.payload_enum(&mut out, &name, nominal, variants),
        }
        self.out.push_str(&out);
    }

    fn payload_enum(&self, out: &mut String, name: &str, nominal: &Nominal, variants: &[Variant]) {
        let q = lit(&nominal.name);
        let _ = writeln!(out, "export type {name} =");
        let mut enc = format!(
            "/** Encode {{@link {name}}} as a Morrow value. */\nexport function encode{name}(v: {name}): MorrowValue {{\n  switch (v.tag) {{\n"
        );
        let mut dec = format!(
            "/** Decode a Morrow value as {{@link {name}}}. */\nexport function decode{name}(v: MorrowValue): {name} {{\n  \
             const variant = bindgenVariant(v, {q});\n  switch (variant.name) {{\n"
        );
        for (i, variant) in variants.iter().enumerate() {
            let tag = lit(&variant.name);
            let end = if i.saturating_add(1) == variants.len() {
                ";"
            } else {
                ""
            };
            let n = variant.payload.len();
            let (shape, encoded, decoded) = match variant.payload.as_slice() {
                [] => (String::new(), String::new(), String::new()),
                [ty] => (
                    format!("; readonly value: {}", self.ts_ty(ty)),
                    self.enc(ty, "v.value", 0),
                    format!(", value: {}", self.dec_call(ty, "bindgenField(payload, 0)")),
                ),
                many => (
                    format!(
                        "; readonly values: readonly [{}]",
                        many.iter()
                            .map(|t| self.ts_ty(t))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    many.iter()
                        .enumerate()
                        .map(|(j, t)| self.enc(t, &format!("v.values[{j}]"), 0))
                        .collect::<Vec<_>>()
                        .join(", "),
                    format!(
                        ", values: [{}]",
                        many.iter()
                            .enumerate()
                            .map(|(j, t)| self.dec_call(t, &format!("bindgenField(payload, {j})")))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ),
            };
            if let Some(doc) = &variant.doc {
                jsdoc(out, "  ", doc);
            }
            let _ = writeln!(out, "  | {{ readonly tag: {tag}{shape} }}{end}");
            let _ = writeln!(
                enc,
                "    case {tag}:\n      return Morrow.variant({q}, {tag}, [{encoded}]);"
            );
            let payload = if n == 0 { "" } else { "const payload = " };
            let _ = write!(
                dec,
                "    case {tag}: {{\n      {payload}bindgenPayload(variant, {n});\n      return {{ tag: {tag}{decoded} }};\n    }}\n"
            );
        }
        let _ = write!(
            out,
            "\n{enc}  }}\n}}\n\n{dec}  }}\n  return bindgenFail({q}, variant.name);\n}}\n\n"
        );
    }

    fn params(func: &Function) -> Vec<String> {
        let mut namer = Namer::new(LOCALS);
        func.params
            .iter()
            .map(|p| namer.claim(&escape(common::to_camel_case(&p.name))))
            .collect()
    }

    fn typed_params(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!("{n}: {}, ", self.ts_ty(&p.ty)))
            .collect::<Vec<_>>()
            .concat()
    }

    fn encoded_args(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| self.enc(&p.ty, n, 0))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn decoded_args(&self, func: &Function, args: &str) -> String {
        func.params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                self.dec_call(
                    &p.ty,
                    &format!("bindgenArg({args}, {i}, {})", lit(&func.name)),
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let host = self
            .namer
            .claim(&format!("{}Host", common::to_pascal_case(&iface)));
        let mut out = format!(
            "/**\n * Implements the `{iface}` externs. A method may return a promise. A thrown error fails the\n \
             * call with a HostError trap; return `morrowErr(...)` for a guest `Err`.\n */\nexport interface {host} {{\n"
        );
        let mut table = format!(
            "/** Host functions for `Program.call`, decoding arguments and encoding replies for `host`. */\n\
             export function hosts(host: {host}): Readonly<Record<string, HostFunction>> {{\n  return {{\n"
        );
        let mut methods = Namer::new(&[]);
        for func in &self.model.externs {
            let method = methods.claim(&common::to_camel_case(&func.short));
            let names = Self::params(func);
            let ret = self.ts_ty(&func.ret);
            if let Some(doc) = &func.doc {
                jsdoc(&mut out, "  ", doc);
            }
            let sig = self.typed_params(func, &names);
            let _ = writeln!(
                out,
                "  {method}({}): {ret} | PromiseLike<{ret}>;",
                sig.trim_end_matches(", ")
            );
            let q = lit(&func.name);
            let _ = write!(
                table,
                "    {q}: async (...args: MorrowValue[]) => {{\n      bindgenArity(args, {}, {q});\n      \
                 const reply = await host.{method}({});\n      return {};\n    }},\n",
                func.params.len(),
                self.decoded_args(func, "args"),
                self.enc(&func.ret, "reply", 0)
            );
        }
        let _ = write!(out, "}}\n\n{table}  }};\n}}\n\n");
        for func in &self.model.exports {
            let name = self
                .namer
                .claim(&escape(common::to_camel_case(&func.short)));
            let names = Self::params(func);
            let ret = self.ts_ty(&func.ret);
            let doc = func
                .doc
                .clone()
                .unwrap_or_else(|| format!("Call the `{}` export.", func.name));
            jsdoc(
                &mut out,
                "",
                &format!("{doc}\n\nA trap rejects with `MorrowTrapError`."),
            );
            let _ = write!(
                out,
                "export async function {name}(\n  program: Program,\n  host: {host},\n  {}options: CallOptions = {{}},\n): Promise<{ret}> {{\n  \
                 const done = await program.call({}, [{}], {{ ...options, bigInt: true, hosts: hosts(host) }});\n  \
                 return {};\n}}\n\n",
                self.typed_params(func, &names),
                lit(&func.name),
                self.encoded_args(func, &names),
                self.dec_call(&func.ret, "done.value")
            );
        }
        self.out.push_str(&out);
    }

    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut out = format!(
            "/** A pending `{iface}` extern call of a stepped run. */\nexport type ExternCall =\n"
        );
        let mut decode = String::from(
            "/** Decode the host call a stepped run stopped at. */\nexport function decodePendingCall(step: HostCall): ExternCall {\n  \
             switch (step.name) {\n",
        );
        let mut replies = String::new();
        if self.model.externs.is_empty() {
            out.push_str("  never;\n");
        }
        for (i, func) in self.model.externs.iter().enumerate() {
            let q = lit(&func.name);
            let mut namer = Namer::new(&[]);
            let props: Vec<String> = func
                .params
                .iter()
                .map(|p| prop(&namer.claim(&common::to_camel_case(&p.name))))
                .collect();
            let fields: Vec<String> = func
                .params
                .iter()
                .zip(&props)
                .map(|(p, n)| format!("readonly {n}: {}", self.ts_ty(&p.ty)))
                .collect();
            let end = if i.saturating_add(1) == self.model.externs.len() {
                ";"
            } else {
                ""
            };
            let _ = writeln!(
                out,
                "  | {{ readonly extern: {q}; readonly args: {{ {} }} }}{end}",
                fields.join("; ")
            );
            let decoded: Vec<String> = func
                .params
                .iter()
                .zip(&props)
                .enumerate()
                .map(|(j, (p, n))| {
                    format!(
                        "{n}: {}",
                        self.dec_call(&p.ty, &format!("bindgenArg(step.args, {j}, {q})"))
                    )
                })
                .collect();
            let _ = write!(
                decode,
                "    case {q}:\n      bindgenArity(step.args, {}, {q});\n      return {{ extern: {q}, args: {{ {} }} }};\n",
                func.params.len(),
                decoded.join(", ")
            );
            let reply = self.namer.claim(&format!(
                "encode{}Reply",
                common::to_pascal_case(&func.short)
            ));
            let _ = write!(
                replies,
                "/** Encode the reply to a `{}` call for `Session.provide`. */\nexport function {reply}(reply: {}): MorrowValue {{\n  \
                 return {};\n}}\n\n",
                func.name,
                self.ts_ty(&func.ret),
                self.enc(&func.ret, "reply", 0)
            );
        }
        let _ = write!(
            out,
            "\n{decode}  }}\n  throw new TypeError(`extern ${{step.name}} is not part of the {iface} interface`);\n}}\n\n{replies}"
        );
        for func in &self.model.exports {
            let pascal = common::to_pascal_case(&func.short);
            let start = self.namer.claim(&format!("start{pascal}"));
            let decode_ret = self.namer.claim(&format!("decode{pascal}Return"));
            let names = Self::params(func);
            let _ = write!(
                out,
                "/** Begin a stepped run of the `{}` export (with `bigInt: true`). */\n\
                 export function {start}(program: Program, {}options: StartOptions = {{}}): Session {{\n  \
                 return program.start({}, [{}], {{ ...options, bigInt: true }});\n}}\n\n\
                 /** Decode the value a finished `{}` run returned. */\nexport function {decode_ret}(done: Done): {} {{\n  return {};\n}}\n\n",
                func.name,
                self.typed_params(func, &names),
                lit(&func.name),
                self.encoded_args(func, &names),
                func.name,
                self.ts_ty(&func.ret),
                self.dec_call(&func.ret, "done.value")
            );
        }
        self.out.push_str(&out);
    }
}

/// Reserved words that cannot name a parameter or function.
fn escape(name: String) -> String {
    const WORDS: &[&str] = &[
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "package",
        "private",
        "protected",
        "public",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "typeof",
        "var",
        "void",
        "while",
        "with",
        "yield",
    ];
    common::escape_suffix(name, WORDS)
}

fn jsdoc(out: &mut String, indent: &str, doc: &str) {
    let doc = doc.replace("*/", "*\\/");
    let lines: Vec<&str> = doc.lines().collect();
    if let [line] = lines.as_slice() {
        let _ = writeln!(out, "{indent}/** {} */", line.trim_end());
        return;
    }
    let _ = writeln!(out, "{indent}/**");
    for line in lines {
        let line = line.trim_end();
        if line.is_empty() {
            let _ = writeln!(out, "{indent} *");
        } else {
            let _ = writeln!(out, "{indent} * {line}");
        }
    }
    let _ = writeln!(out, "{indent} */");
}
