//! Python back end of `morrow bindgen`, over the `morrow` package in `python/`.
//!
//! The `morrow` package maps `Unit` to `None` and `Option` to `morrow.Variant`, so the typed
//! layer keeps every case apart: `Option<T>` is `Optional[T]` only when `T` can never be
//! `None` itself; `Option<Option<T>>` and `Option<Unit>` use `MorrowOption`, and a guest
//! `Result` is `MorrowOk` or `MorrowErr`, never a Python exception.

use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode, Uses};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

const KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case", "class",
    "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if",
    "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise", "return",
    "try", "type", "while", "with", "yield",
];

/// Parameter names the generated function bodies use.
const LOCALS: &[&str] = &["instance", "limits", "morrow", "result", "self", "vm"];

/// Module-level names the generated code itself defines.
const RESERVED: &[&str] = &[
    "Any",
    "Awaitable",
    "BindgenError",
    "CONTRACT_JSON",
    "CONTRACT_SHA256",
    "Callable",
    "ExternCall",
    "Generic",
    "MorrowErr",
    "MorrowOk",
    "MorrowOption",
    "MorrowResult",
    "Optional",
    "Protocol",
    "TypeVar",
    "Union",
    "annotations",
    "bind",
    "dataclass",
    "decode_pending_call",
    "defer_all",
    "enum",
    "inspect",
    "instantiate",
    "instantiate_deferred",
    "morrow",
    "verify",
];

const PRELUDE: &str = r#"_T = TypeVar("_T")
_E = TypeVar("_E")


class BindgenError(TypeError):
    """A Morrow value does not have the shape the interface declares."""


def _check(value: Any, kind: type, name: str) -> Any:
    if not isinstance(value, kind) or (kind is int and isinstance(value, bool)):
        raise BindgenError(f"expected {name}, found {value!r}")
    return value


def _dec_unit(value: Any) -> None:
    if value is not None:
        raise BindgenError(f"expected Unit, found {value!r}")


def _dec_bool(value: Any) -> bool:
    return bool(_check(value, bool, "Bool"))


def _dec_int(value: Any) -> int:
    return int(_check(value, int, "Int"))


def _dec_float(value: Any) -> float:
    return float(_check(value, float, "Float"))


def _dec_str(value: Any) -> str:
    return str(_check(value, str, "String"))


def _enc_float(value: float) -> float:
    return float(value)


def _enc_named(value: Any) -> Any:
    return value.to_morrow()


def _same(value: Any) -> Any:
    return value


def _record(value: Any, type_name: str, fields: int) -> list[Any]:
    if not isinstance(value, morrow.Record) or value.type_name != type_name:
        raise BindgenError(f"expected record {type_name}, found {value!r}")
    if len(value.fields) != fields:
        raise BindgenError(f"{type_name} has {len(value.fields)} fields, expected {fields}")
    return list(value.fields)


def _variant(value: Any, type_name: str) -> str:
    if not isinstance(value, morrow.Variant) or value.type_name != type_name:
        raise BindgenError(f"expected {type_name}, found {value!r}")
    return value.variant_name


def _payload(value: Any, fields: int) -> list[Any]:
    if len(value.fields) != fields:
        raise BindgenError(
            f"{value.variant_name} has {len(value.fields)} payload values, expected {fields}"
        )
    return list(value.fields)


def _host_fn(
    name: str,
    method: Callable[..., Any],
    decoders: tuple[Callable[[Any], Any], ...],
    encode: Callable[[Any], Any],
) -> Callable[..., Any]:
    def call(*args: Any) -> Any:
        if len(args) != len(decoders):
            raise BindgenError(f"{name} takes {len(decoders)} arguments, got {len(args)}")
        reply = method(*(decode(arg) for decode, arg in zip(decoders, args)))
        if inspect.isawaitable(reply):
            return _AsyncReply(reply, encode)
        return encode(reply)

    return call


class _AsyncReply:
    """An async host reply, encoded once awaited. ``close`` closes the host's coroutine
    when a synchronous run refuses it."""

    def __init__(self, pending: Awaitable[Any], encode: Callable[[Any], Any]) -> None:
        self._pending = pending
        self._encode = encode

    def __await__(self) -> Any:
        return self._finish().__await__()

    async def _finish(self) -> Any:
        return self._encode(await self._pending)

    def close(self) -> None:
        close = getattr(self._pending, "close", None)
        if close is not None:
            close()
"#;

const LIST: &str = r#"

def _enc_list(value: list[Any], enc: Callable[[Any], Any]) -> list[Any]:
    return [enc(item) for item in value]


def _dec_list(value: Any, dec: Callable[[Any], _T]) -> list[_T]:
    if not isinstance(value, list):
        raise BindgenError(f"expected a List, found {value!r}")
    return [dec(item) for item in value]
"#;

const MAP: &str = r#"

def _enc_map(value: dict[Any, Any], enc: Callable[[Any], Any]) -> dict[Any, Any]:
    return {key: enc(item) for key, item in value.items()}


def _dec_map(value: Any, key: type, dec: Callable[[Any], _T]) -> dict[Any, _T]:
    if not isinstance(value, dict):
        raise BindgenError(f"expected a Map, found {value!r}")
    return {_check(k, key, key.__name__): dec(item) for k, item in value.items()}
"#;

const OPTION: &str = r#"

def _enc_optional(value: Any, enc: Callable[[Any], Any]) -> morrow.Variant:
    return morrow.Option.none() if value is None else morrow.Option.some(enc(value))


def _dec_some(value: Any, dec: Callable[[Any], _T]) -> tuple[bool, _T | None]:
    name = _variant(value, "Option")
    if name == "None":
        _payload(value, 0)
        return False, None
    if name == "Some":
        return True, dec(_payload(value, 1)[0])
    raise BindgenError(f"unknown Option variant {name}")


def _dec_optional(value: Any, dec: Callable[[Any], _T]) -> _T | None:
    return _dec_some(value, dec)[1]
"#;

const MORROW_OPTION: &str = r#"

@dataclass(frozen=True)
class MorrowOption(Generic[_T]):
    """A Morrow ``Option`` whose payload can itself be ``None`` (``Option<Option<T>>`` or
    ``Option<Unit>``), so ``None`` and ``Some(None)`` stay distinct."""

    is_some: bool
    value: _T | None = None

    @staticmethod
    def some(value: _T) -> MorrowOption[_T]:
        return MorrowOption(True, value)

    @staticmethod
    def none() -> MorrowOption[Any]:
        return MorrowOption(False)


def _enc_option(value: MorrowOption[Any], enc: Callable[[Any], Any]) -> morrow.Variant:
    return morrow.Option.some(enc(value.value)) if value.is_some else morrow.Option.none()


def _dec_option(value: Any, dec: Callable[[Any], _T]) -> MorrowOption[_T]:
    is_some, inner = _dec_some(value, dec)
    return MorrowOption(is_some, inner)
"#;

const RESULT: &str = r#"

@dataclass(frozen=True)
class MorrowOk(Generic[_T]):
    """A guest ``Ok`` value."""

    value: _T


@dataclass(frozen=True)
class MorrowErr(Generic[_E]):
    """A guest ``Err`` value. It is data, never a raised exception: exceptions are
    reserved for traps (``morrow.TrapError``) and host failures."""

    error: _E


MorrowResult = Union[MorrowOk[_T], MorrowErr[_E]]


def _enc_result(value: Any, enc_ok: Callable[[Any], Any], enc_err: Callable[[Any], Any]) -> Any:
    if isinstance(value, MorrowOk):
        return morrow.MorrowResult.ok(enc_ok(value.value))
    if isinstance(value, MorrowErr):
        return morrow.MorrowResult.err(enc_err(value.error))
    raise BindgenError(f"expected MorrowOk or MorrowErr, found {value!r}")


def _dec_result(value: Any, dec_ok: Callable[[Any], _T], dec_err: Callable[[Any], _E]) -> Any:
    name = _variant(value, "Result")
    inner = _payload(value, 1)[0]
    if name == "Ok":
        return MorrowOk(dec_ok(inner))
    if name == "Err":
        return MorrowErr(dec_err(inner))
    raise BindgenError(f"unknown Result variant {name}")
"#;

/// Render the Python bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode) -> String {
    let mut namer = Namer::new(RESERVED);
    let types = common::type_names(model, &mut namer);
    let mut g = Gen {
        model,
        uses: Uses::of(model),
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
    uses: Uses,
    types: Vec<String>,
    namer: Namer,
    out: String,
}

/// Whether `Option<inner>` needs `MorrowOption` because `inner` can itself be `None`.
const fn wraps(inner: &Ty) -> bool {
    matches!(inner, Ty::Option(_) | Ty::Unit)
}

impl Gen<'_> {
    fn header(&mut self, mode: BindgenMode) {
        let mut out = String::from("# Generated by morrow bindgen. Do not edit.\n#\n");
        for line in common::header_lines(self.model, "Python", mode) {
            let _ = writeln!(out, "# {line}");
        }
        let _ = write!(
            out,
            "\nfrom __future__ import annotations\n\nimport enum\nimport inspect\n\
             from dataclasses import dataclass\n\
             from typing import Any, Awaitable, Callable, Generic, Optional, Protocol, TypeVar, Union\n\n\
             import morrow\n\n\
             # SHA-256 of CONTRACT_JSON.\nCONTRACT_SHA256 = \"{}\"\n\n\
             # Canonical contract manifest checked by verify().\nCONTRACT_JSON = {}\n\n\
             __all__ = [\"CONTRACT_JSON\", \"CONTRACT_SHA256\", \"verify\"]\n\n\n\
             def verify(program: morrow.Program) -> None:\n    \
             \"\"\"Check that ``program`` matches the contract: every required export and constant\n    \
             exists with the expected structural type, and every `{}` extern it imports is\n    \
             declared. Raises ``morrow.MorrowError`` naming the first mismatch.\"\"\"\n    \
             program.verify_contract(CONTRACT_JSON)\n\n\n{PRELUDE}",
            common::contract_sha256(self.model),
            common::quote(&common::contract_json(self.model), Unicode::Fixed),
            self.model.interface,
        );
        let u = self.uses;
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
        out.push_str("\n\n");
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

    fn is_payload_enum(&self, qualified: &str) -> bool {
        self.model.types.iter().any(|t| {
            t.name == qualified && matches!(&t.shape, Shape::Enum(v) if !common::is_unit_enum(v))
        })
    }

    fn py_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("None"),
            Ty::Bool => String::from("bool"),
            Ty::Int => String::from("int"),
            Ty::Float => String::from("float"),
            Ty::String => String::from("str"),
            Ty::List(inner) => format!("list[{}]", self.py_ty(inner)),
            Ty::Map(MapKeyType::String, v) => format!("dict[str, {}]", self.py_ty(v)),
            Ty::Map(MapKeyType::Int, v) => format!("dict[int, {}]", self.py_ty(v)),
            Ty::Option(inner) if wraps(inner) => format!("MorrowOption[{}]", self.py_ty(inner)),
            Ty::Option(inner) => format!("Optional[{}]", self.py_ty(inner)),
            Ty::Result(ok, err) => {
                format!("MorrowResult[{}, {}]", self.py_ty(ok), self.py_ty(err))
            }
            Ty::Named(name) => self.type_name(name),
        }
    }

    /// A callable encoding one typed value into a `morrow` package value.
    fn enc(ty: &Ty) -> String {
        match ty {
            Ty::Unit | Ty::Bool | Ty::Int | Ty::String => String::from("_same"),
            Ty::Float => String::from("_enc_float"),
            Ty::List(inner) => format!("lambda v: _enc_list(v, {})", Self::enc(inner)),
            Ty::Map(_, v) => format!("lambda v: _enc_map(v, {})", Self::enc(v)),
            Ty::Option(inner) if wraps(inner) => {
                format!("lambda v: _enc_option(v, {})", Self::enc(inner))
            }
            Ty::Option(inner) => format!("lambda v: _enc_optional(v, {})", Self::enc(inner)),
            Ty::Result(ok, err) => {
                format!(
                    "lambda v: _enc_result(v, {}, {})",
                    Self::enc(ok),
                    Self::enc(err)
                )
            }
            Ty::Named(_) => String::from("_enc_named"),
        }
    }

    /// A callable decoding one `morrow` package value.
    fn dec(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("_dec_unit"),
            Ty::Bool => String::from("_dec_bool"),
            Ty::Int => String::from("_dec_int"),
            Ty::Float => String::from("_dec_float"),
            Ty::String => String::from("_dec_str"),
            Ty::List(inner) => format!("lambda v: _dec_list(v, {})", self.dec(inner)),
            Ty::Map(MapKeyType::String, v) => {
                format!("lambda v: _dec_map(v, str, {})", self.dec(v))
            }
            Ty::Map(MapKeyType::Int, v) => format!("lambda v: _dec_map(v, int, {})", self.dec(v)),
            Ty::Option(inner) if wraps(inner) => {
                format!("lambda v: _dec_option(v, {})", self.dec(inner))
            }
            Ty::Option(inner) => format!("lambda v: _dec_optional(v, {})", self.dec(inner)),
            Ty::Result(ok, err) => {
                format!(
                    "lambda v: _dec_result(v, {}, {})",
                    self.dec(ok),
                    self.dec(err)
                )
            }
            Ty::Named(name) if self.is_payload_enum(name) => {
                format!("decode_{}", common::to_snake_case(&self.type_name(name)))
            }
            Ty::Named(name) => format!("{}.from_morrow", self.type_name(name)),
        }
    }

    /// `enc` applied to `expr`, with the identity spelled as `expr`.
    fn enc_call(ty: &Ty, expr: &str) -> String {
        match Self::enc(ty).as_str() {
            "_same" => expr.to_owned(),
            "_enc_named" => format!("{expr}.to_morrow()"),
            f if f.starts_with("lambda") => format!("({f})({expr})"),
            f => format!("{f}({expr})"),
        }
    }

    fn dec_call(&self, ty: &Ty, expr: &str) -> String {
        let f = self.dec(ty);
        if f.starts_with("lambda") {
            format!("({f})({expr})")
        } else {
            format!("{f}({expr})")
        }
    }

    fn field_names(names: impl Iterator<Item = String>, reserved: &[&str]) -> Vec<String> {
        let mut scope = Namer::new(reserved);
        names
            .map(|n| scope.claim(&common::escape_suffix(common::to_snake_case(&n), KEYWORDS)))
            .collect()
    }

    fn docstring(out: &mut String, indent: &str, doc: Option<&str>) {
        if let Some(doc) = doc {
            let doc = doc.replace('\\', "\\\\").replace("\"\"\"", "\\\"\\\"\\\"");
            let body = doc.lines().collect::<Vec<_>>().join(&format!("\n{indent}"));
            let _ = write!(out, "{indent}\"\"\"{}\"\"\"\n\n", body.trim_end());
        }
    }

    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let q = common::quote(&nominal.name, Unicode::Fixed);
        let mut out = String::new();
        match &nominal.shape {
            Shape::Record(fields) => {
                let names = Self::field_names(
                    fields.iter().map(|f| f.name.clone()),
                    &["from_morrow", "to_morrow"],
                );
                let _ = writeln!(out, "@dataclass(frozen=True)\nclass {name}:");
                let doc = nominal
                    .doc
                    .clone()
                    .unwrap_or_else(|| format!("The Morrow record ``{}``.", nominal.name));
                Self::docstring(&mut out, "    ", Some(&doc));
                for (field, py) in fields.iter().zip(&names) {
                    common::doc_comment(&mut out, "    ", "#", field.doc.as_deref());
                    let _ = writeln!(out, "    {py}: {}", self.py_ty(&field.ty));
                }
                let encoded: Vec<String> = fields
                    .iter()
                    .zip(&names)
                    .map(|(f, py)| Self::enc_call(&f.ty, &format!("self.{py}")))
                    .collect();
                let decoded: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| self.dec_call(&f.ty, &format!("fields[{i}]")))
                    .collect();
                let _ = write!(
                    out,
                    "\n    def to_morrow(self) -> morrow.Record:\n        return morrow.Record({q}, [{}])\n\n    \
                     @staticmethod\n    def from_morrow(value: Any) -> {name}:\n        \
                     fields = _record(value, {q}, {})\n        return {name}({})\n\n\n",
                    encoded.join(", "),
                    fields.len(),
                    decoded.join(", ")
                );
            }
            Shape::Enum(variants) if common::is_unit_enum(variants) => {
                let _ = writeln!(out, "class {name}(enum.Enum):");
                let doc = nominal
                    .doc
                    .clone()
                    .unwrap_or_else(|| format!("The Morrow enum ``{}``.", nominal.name));
                Self::docstring(&mut out, "    ", Some(&doc));
                let members = Self::field_names(variants.iter().map(|v| v.name.clone()), &[]);
                for (variant, member) in variants.iter().zip(&members) {
                    common::doc_comment(&mut out, "    ", "#", variant.doc.as_deref());
                    let _ = writeln!(
                        out,
                        "    {} = {}",
                        member.to_ascii_uppercase(),
                        common::quote(&variant.name, Unicode::Fixed)
                    );
                }
                let _ = write!(
                    out,
                    "\n    def to_morrow(self) -> morrow.Variant:\n        return morrow.Variant({q}, self.value, [])\n\n    \
                     @staticmethod\n    def from_morrow(value: Any) -> {name}:\n        name = _variant(value, {q})\n        \
                     _payload(value, 0)\n        return {name}(name)\n\n\n"
                );
            }
            Shape::Enum(variants) => self.payload_enum(&mut out, &name, nominal, variants),
        }
        self.out.push_str(&out);
    }

    fn payload_enum(
        &mut self,
        out: &mut String,
        name: &str,
        nominal: &Nominal,
        variants: &[Variant],
    ) {
        let q = common::quote(&nominal.name, Unicode::Fixed);
        let mut classes = Vec::new();
        let decode_fn = format!("decode_{}", common::to_snake_case(name));
        let mut decode = format!(
            "def {decode_fn}(value: Any) -> {name}:\n    \"\"\"Decode a ``{}`` value.\"\"\"\n    name = _variant(value, {q})\n",
            nominal.name
        );
        for variant in variants {
            let class = self
                .namer
                .claim(&format!("{name}{}", common::to_pascal_case(&variant.name)));
            let fields: Vec<String> = if variant.payload.len() == 1 {
                vec![String::from("value")]
            } else {
                (0..variant.payload.len())
                    .map(|i| format!("f{i}"))
                    .collect()
            };
            let _ = writeln!(out, "@dataclass(frozen=True)\nclass {class}:");
            let doc = variant
                .doc
                .clone()
                .unwrap_or_else(|| format!("``{}::{}``.", nominal.name, variant.name));
            Self::docstring(out, "    ", Some(&doc));
            for (f, t) in fields.iter().zip(&variant.payload) {
                let _ = writeln!(out, "    {f}: {}", self.py_ty(t));
            }
            let encoded: Vec<String> = fields
                .iter()
                .zip(&variant.payload)
                .map(|(f, t)| Self::enc_call(t, &format!("self.{f}")))
                .collect();
            let vq = common::quote(&variant.name, Unicode::Fixed);
            let _ = write!(
                out,
                "\n    def to_morrow(self) -> morrow.Variant:\n        return morrow.Variant({q}, {vq}, [{}])\n\n\n",
                encoded.join(", ")
            );
            let decoded: Vec<String> = variant
                .payload
                .iter()
                .enumerate()
                .map(|(i, t)| self.dec_call(t, &format!("fields[{i}]")))
                .collect();
            let _ = write!(
                decode,
                "    if name == {vq}:\n        fields = _payload(value, {})\n        return {class}({})\n",
                variant.payload.len(),
                decoded.join(", ")
            );
            classes.push(class);
        }
        common::doc_comment(out, "", "#", nominal.doc.as_deref());
        let _ = write!(
            out,
            "{name} = Union[{}]\n\n\n{decode}    raise BindgenError(f\"unknown {} variant {{name}}\")\n\n\n",
            classes.join(", "),
            nominal.name
        );
    }

    fn params(func: &Function) -> Vec<String> {
        Self::field_names(func.params.iter().map(|p| p.name.clone()), LOCALS)
    }

    fn typed_params(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!(", {n}: {}", self.py_ty(&p.ty)))
            .collect::<Vec<_>>()
            .concat()
    }

    fn encoded_args(func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!(", {}", Self::enc_call(&p.ty, n)))
            .collect::<Vec<_>>()
            .concat()
    }

    fn methods(&self) -> Vec<String> {
        let mut namer = Namer::new(&[]);
        self.model
            .externs
            .iter()
            .map(|f| {
                namer.claim(&common::escape_suffix(
                    common::to_snake_case(&f.short),
                    KEYWORDS,
                ))
            })
            .collect()
    }

    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let host = self
            .namer
            .claim(&format!("{}Host", common::to_pascal_case(&iface)));
        let mut out = format!(
            "class {host}(Protocol):\n    \"\"\"Implements the ``{iface}`` externs. A method may be ``async``\n    \
             when the program runs with ``call_async``. Raise ``morrow.HostCallError`` to fail a\n    \
             call with a HostError trap; return ``MorrowErr`` for a guest ``Err``.\"\"\"\n"
        );
        let mut bind = format!(
            "def bind(linker: morrow.Linker, host: {host}) -> None:\n    \"\"\"Bind every ``{iface}`` extern on ``linker`` to ``host``.\"\"\"\n"
        );
        for (func, method) in self.model.externs.iter().zip(self.methods()) {
            let names = Self::params(func);
            let ret = self.py_ty(&func.ret);
            let _ = write!(
                out,
                "\n    def {method}(self{}) -> Union[{ret}, Awaitable[{ret}]]:\n",
                self.typed_params(func, &names)
            );
            Self::docstring(&mut out, "        ", func.doc.as_deref());
            out.push_str("        ...\n");
            let decoders: Vec<String> = func.params.iter().map(|p| self.dec(&p.ty)).collect();
            let tuple = match decoders.len() {
                0 => String::from("()"),
                1 => format!("({},)", decoders.join("")),
                _ => format!("({})", decoders.join(", ")),
            };
            let _ = writeln!(
                bind,
                "    linker.bind({q}, _host_fn({q}, host.{method}, {tuple}, {}))",
                Self::enc(&func.ret),
                q = common::quote(&func.name, Unicode::Fixed)
            );
        }
        if self.model.externs.is_empty() {
            out.push_str("    pass\n");
            bind.push_str("    del linker, host\n");
        }
        let _ = write!(
            out,
            "\n\n{bind}\n\ndef instantiate(program: morrow.Program, host: {host}) -> morrow.Instance:\n    \
             \"\"\"``verify`` the program, then link it to ``host``.\"\"\"\n    verify(program)\n    \
             with morrow.Linker() as linker:\n        bind(linker, host)\n        return linker.instantiate(program)\n\n\n"
        );
        for func in &self.model.exports {
            let name = self.namer.claim(&common::escape_suffix(
                common::to_snake_case(&func.short),
                KEYWORDS,
            ));
            let names = Self::params(func);
            let ret = self.py_ty(&func.ret);
            let sig = self.typed_params(func, &names);
            let args = Self::encoded_args(func, &names);
            let q = common::quote(&func.name, Unicode::Fixed);
            let doc = func
                .doc
                .clone()
                .unwrap_or_else(|| format!("Call the ``{}`` export.", func.name));
            for (suffix, prefix, call) in [
                ("", "", "instance.call"),
                ("_async", "async ", "await instance.call_async"),
            ] {
                let _ = write!(
                    out,
                    "{prefix}def {name}{suffix}(\n    instance: morrow.Instance{sig}, *, limits: Optional[morrow.Limits] = None\n) -> {ret}:\n"
                );
                Self::docstring(
                    &mut out,
                    "    ",
                    Some(&format!("{doc}\n\nA trap raises ``morrow.TrapError``.")),
                );
                let _ = write!(
                    out,
                    "    result = {call}({q}{args}, limits=limits)\n    return {}\n\n\n",
                    self.dec_call(&func.ret, "result.value")
                );
            }
        }
        self.out.push_str(&out);
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut out = format!(
            "def defer_all(linker: morrow.Linker) -> None:\n    \"\"\"Declare every ``{iface}`` extern deferred, for stepped runs.\"\"\"\n"
        );
        for func in &self.model.externs {
            let _ = writeln!(
                out,
                "    linker.defer({})",
                common::quote(&func.name, Unicode::Fixed)
            );
        }
        if self.model.externs.is_empty() {
            out.push_str("    del linker\n");
        }
        let _ = write!(
            out,
            "\n\ndef instantiate_deferred(program: morrow.Program) -> morrow.Instance:\n    \
             \"\"\"``verify`` the program, then link every extern as deferred.\"\"\"\n    verify(program)\n    \
             with morrow.Linker() as linker:\n        defer_all(linker)\n        return linker.instantiate(program)\n\n\n"
        );
        let mut classes = Vec::new();
        let mut decode = String::from(
            "def decode_pending_call(call: morrow.StepHostCall) -> ExternCall:\n    \
             \"\"\"Decode the deferred call a stepped run is waiting on.\"\"\"\n",
        );
        for func in &self.model.externs {
            let class = self
                .namer
                .claim(&format!("{}Call", common::to_pascal_case(&func.short)));
            let names = Self::field_names(
                func.params.iter().map(|p| p.name.clone()),
                &["extern_name", "provide"],
            );
            let q = common::quote(&func.name, Unicode::Fixed);
            let _ = write!(
                out,
                "@dataclass(frozen=True)\nclass {class}:\n    \"\"\"A pending call of ``{}``.\"\"\"\n\n    extern_name = {q}\n",
                func.morrow()
            );
            for (n, p) in names.iter().zip(&func.params) {
                let _ = writeln!(out, "    {n}: {}", self.py_ty(&p.ty));
            }
            let (param, reply) = if func.ret == Ty::Unit {
                (String::new(), String::from("None"))
            } else {
                (
                    format!(", reply: {}", self.py_ty(&func.ret)),
                    Self::enc_call(&func.ret, "reply"),
                )
            };
            let _ = write!(
                out,
                "\n    def provide(self, vm: morrow.Vm{param}, host_fuel: int = 0) -> bool:\n        \
                 \"\"\"Answer the call. Returns ``False`` when the reply made the run trap.\"\"\"\n        \
                 return vm.provide({reply}, host_fuel)\n\n\n"
            );
            let decoded: Vec<String> = func
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| self.dec_call(&p.ty, &format!("call.args[{i}]")))
                .collect();
            let _ = write!(
                decode,
                "    if call.name == {q}:\n        if len(call.args) != {}:\n            \
                 raise BindgenError(f\"{{call.name}} takes {} arguments, got {{len(call.args)}}\")\n        \
                 return {class}({})\n",
                func.params.len(),
                func.params.len(),
                decoded.join(", ")
            );
            classes.push(class);
        }
        let union = match classes.len() {
            0 => String::from("ExternCall = Any"),
            1 => format!("ExternCall = {}", classes.join("")),
            _ => format!("ExternCall = Union[{}]", classes.join(", ")),
        };
        let _ = write!(
            out,
            "{union}\n\n\n{decode}    raise BindgenError(f\"extern {{call.name}} is not part of the {iface} interface\")\n\n\n"
        );
        for func in &self.model.exports {
            let snake = common::to_snake_case(&func.short);
            let start = self.namer.claim(&format!("start_{snake}"));
            let decode_ret = self.namer.claim(&format!("decode_{snake}_return"));
            let names = Self::params(func);
            let _ = write!(
                out,
                "def {start}(\n    vm: morrow.Vm, instance: morrow.Instance{}, *, limits: Optional[morrow.Limits] = None\n) -> None:\n    \
                 \"\"\"Begin a stepped run of the ``{}`` export.\"\"\"\n    vm.start(instance, {}{}, limits=limits)\n\n\n\
                 def {decode_ret}(value: Any) -> {}:\n    \"\"\"Decode the value a finished ``{}`` run returned.\"\"\"\n    return {}\n\n\n",
                self.typed_params(func, &names),
                func.name,
                common::quote(&func.name, Unicode::Fixed),
                Self::encoded_args(func, &names),
                self.py_ty(&func.ret),
                func.name,
                self.dec_call(&func.ret, "value"),
            );
        }
        self.out.push_str(&out);
    }
}
