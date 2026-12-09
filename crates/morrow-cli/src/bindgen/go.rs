//! Go back end of `morrow bindgen`, over the `github.com/morrow-lang/morrow/go` package.
//!
//! Values cross as owned `*morrow.Value` trees and borrowed `morrow.ValueRef`s. Every
//! constructor in that package takes ownership of its children, so generated encoders build
//! children first and hand them over; on a failure they `Close` what they still own. Guest
//! `Option` maps to a pointer (`*T`), or to `MorrowOption[T]` when the payload is itself an
//! `Option`; guest `Result` maps to `MorrowResult[T, E]`, never to a Go `error`, which is
//! reserved for traps and host failures.

use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode, Uses};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

const KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];

/// Identifiers a parameter must not shadow inside generated function bodies.
const LOCALS: &[&str] = &[
    "any", "append", "args", "b", "bool", "err", "errors", "error", "false", "float64", "fmt",
    "host", "instance", "int64", "len", "limits", "linker", "maps", "morrow", "nil", "out",
    "reply", "result", "slices", "stats", "string", "true", "value", "vm", "zero",
];

/// Package-level names the generated code itself declares.
const RESERVED: &[&str] = &[
    "Bind",
    "CONTRACT_JSON",
    "CONTRACT_SHA256",
    "Defer",
    "DecodePendingCall",
    "ExternCall",
    "ExternNames",
    "Host",
    "Instantiate",
    "InstantiateDeferred",
    "MorrowErr",
    "MorrowNone",
    "MorrowOk",
    "MorrowOption",
    "MorrowResult",
    "MorrowSome",
    "MorrowUnit",
    "Verify",
];

const HELPERS: &str = r#"// bindgenValues collects owned values for a record, variant, or argument list and frees
// them all when building fails.
type bindgenValues struct {
	items []*morrow.Value
	err   error
}

func (b *bindgenValues) add(v *morrow.Value, err error) {
	if b.err != nil {
		v.Close()
		return
	}
	if err != nil {
		b.err = err
		return
	}
	b.items = append(b.items, v)
}

func (b *bindgenValues) close() {
	for _, v := range b.items {
		v.Close()
	}
	b.items = nil
}

func (b *bindgenValues) refs() []morrow.ValueRef {
	refs := make([]morrow.ValueRef, len(b.items))
	for i, v := range b.items {
		refs[i] = v.Ref()
	}
	return refs
}

func (b *bindgenValues) record(typeName string) (*morrow.Value, error) {
	if b.err != nil {
		b.close()
		return nil, b.err
	}
	items := b.items
	b.items = nil
	return morrow.Record(typeName, items...)
}

func (b *bindgenValues) variant(typeName, variantName string) (*morrow.Value, error) {
	if b.err != nil {
		b.close()
		return nil, b.err
	}
	items := b.items
	b.items = nil
	return morrow.Variant(typeName, variantName, items...)
}

func bindgenWrap(err error, context string) error {
	return fmt.Errorf("%s: %w", context, err)
}

func bindgenShape(r morrow.ValueRef, kind morrow.Kind, typeName string) error {
	if r.Kind() != kind {
		return fmt.Errorf("expected %s, found %s", typeName, r)
	}
	found, err := r.TypeName()
	if err != nil {
		return err
	}
	if found != typeName {
		return fmt.Errorf("expected %s, found %s", typeName, found)
	}
	return nil
}

func bindgenRecord(r morrow.ValueRef, typeName string, fields int) error {
	if err := bindgenShape(r, morrow.KindRecord, typeName); err != nil {
		return err
	}
	if r.Len() != fields {
		return fmt.Errorf("%s has %d fields, expected %d", typeName, r.Len(), fields)
	}
	return nil
}

func bindgenVariant(r morrow.ValueRef, typeName string) (string, error) {
	if err := bindgenShape(r, morrow.KindVariant, typeName); err != nil {
		return "", err
	}
	return r.VariantName()
}

func bindgenPayload(r morrow.ValueRef, name string, fields int) error {
	if r.Len() != fields {
		return fmt.Errorf("%s has %d payload values, expected %d", name, r.Len(), fields)
	}
	return nil
}

func bindgenField[T any](r morrow.ValueRef, i int, dec func(morrow.ValueRef) (T, error)) (T, error) {
	f, ok := r.Field(i)
	if !ok {
		var zero T
		return zero, fmt.Errorf("missing field %d", i)
	}
	return dec(f)
}

func bindgenArgs(name string, args []morrow.ValueRef, want int) error {
	if len(args) != want {
		return fmt.Errorf("%s takes %d arguments, got %d", name, want, len(args))
	}
	return nil
}

func bindgenEncodeBool(v bool) (*morrow.Value, error) { return morrow.Bool(v), nil }

func bindgenEncodeInt(v int64) (*morrow.Value, error) { return morrow.Int(v), nil }
"#;

const UNIT: &str = r#"// MorrowUnit is Morrow's `Unit` value.
type MorrowUnit struct{}

func bindgenEncodeUnit(MorrowUnit) (*morrow.Value, error) { return morrow.Unit(), nil }

func bindgenDecodeUnit(r morrow.ValueRef) (MorrowUnit, error) {
	if r.Kind() != morrow.KindUnit {
		return MorrowUnit{}, fmt.Errorf("expected Unit, found %s", r)
	}
	return MorrowUnit{}, nil
}
"#;

const LIST: &str = r#"func bindgenEncodeList[T any](items []T, enc func(T) (*morrow.Value, error)) (*morrow.Value, error) {
	list := morrow.NewList()
	for _, item := range items {
		v, err := enc(item)
		if err != nil {
			list.Close()
			return nil, err
		}
		if err := list.Push(v); err != nil {
			list.Close()
			return nil, err
		}
	}
	return list, nil
}

func bindgenDecodeList[T any](r morrow.ValueRef, dec func(morrow.ValueRef) (T, error)) ([]T, error) {
	if r.Kind() != morrow.KindList {
		return nil, fmt.Errorf("expected a List, found %s", r)
	}
	out := make([]T, 0, r.Len())
	for i := 0; i < r.Len(); i++ {
		item, ok := r.Index(i)
		if !ok {
			return nil, fmt.Errorf("missing list element %d", i)
		}
		v, err := dec(item)
		if err != nil {
			return nil, bindgenWrap(err, fmt.Sprintf("list element %d", i))
		}
		out = append(out, v)
	}
	return out, nil
}
"#;

/// `{KEY}` is the Go key type, `{NAME}` the helper suffix, `{INSERT}` the insert method, and
/// `{IS_STRING}` the expected `MapKey.IsString`.
const MAP: &str = r#"func bindgenEncode{NAME}Map[V any](m map[{KEY}]V, enc func(V) (*morrow.Value, error)) (*morrow.Value, error) {
	out := morrow.NewMap()
	for _, k := range slices.Sorted(maps.Keys(m)) {
		v, err := enc(m[k])
		if err != nil {
			out.Close()
			return nil, err
		}
		if err := out.{INSERT}(k, v); err != nil {
			out.Close()
			return nil, err
		}
	}
	return out, nil
}

func bindgenDecode{NAME}Map[V any](r morrow.ValueRef, dec func(morrow.ValueRef) (V, error)) (map[{KEY}]V, error) {
	if r.Kind() != morrow.KindMap {
		return nil, fmt.Errorf("expected a Map, found %s", r)
	}
	out := make(map[{KEY}]V, r.Len())
	for i := 0; i < r.Len(); i++ {
		key, ref, err := r.MapEntry(i)
		if err != nil {
			return nil, err
		}
		if key.IsString != {IS_STRING} {
			return nil, fmt.Errorf("map key %d has the wrong type", i)
		}
		v, err := dec(ref)
		if err != nil {
			return nil, bindgenWrap(err, fmt.Sprintf("map entry %d", i))
		}
		out[key.{FIELD}] = v
	}
	return out, nil
}
"#;

const OPTION: &str = r#"func bindgenEncodePtr[T any](v *T, enc func(T) (*morrow.Value, error)) (*morrow.Value, error) {
	if v == nil {
		return morrow.Variant("Option", "None")
	}
	inner, err := enc(*v)
	if err != nil {
		return nil, err
	}
	return morrow.Variant("Option", "Some", inner)
}

func bindgenDecodePtr[T any](r morrow.ValueRef, dec func(morrow.ValueRef) (T, error)) (*T, error) {
	name, err := bindgenVariant(r, "Option")
	if err != nil {
		return nil, err
	}
	switch name {
	case "None":
		return nil, bindgenPayload(r, "None", 0)
	case "Some":
		if err := bindgenPayload(r, "Some", 1); err != nil {
			return nil, err
		}
		inner, err := bindgenField(r, 0, dec)
		if err != nil {
			return nil, bindgenWrap(err, "Some")
		}
		return &inner, nil
	}
	return nil, fmt.Errorf("unknown Option variant %s", name)
}
"#;

const NESTED_OPTION: &str = r"// MorrowOption is a Morrow `Option` whose payload is itself optional, so `None` and
// `Some(None)` stay distinct. The zero value is `None`.
type MorrowOption[T any] struct {
	Value T
	Valid bool
}

// MorrowSome wraps v as `Some(v)`.
func MorrowSome[T any](v T) MorrowOption[T] { return MorrowOption[T]{Value: v, Valid: true} }

// MorrowNone is `None`.
func MorrowNone[T any]() MorrowOption[T] { return MorrowOption[T]{} }

func bindgenEncodeOption[T any](v MorrowOption[T], enc func(T) (*morrow.Value, error)) (*morrow.Value, error) {
	if !v.Valid {
		return bindgenEncodePtr[T](nil, enc)
	}
	return bindgenEncodePtr(&v.Value, enc)
}

func bindgenDecodeOption[T any](r morrow.ValueRef, dec func(morrow.ValueRef) (T, error)) (MorrowOption[T], error) {
	v, err := bindgenDecodePtr(r, dec)
	if err != nil || v == nil {
		return MorrowOption[T]{}, err
	}
	return MorrowSome(*v), nil
}
";

const RESULT: &str = r#"// MorrowResult is a guest `Result`. A guest `Err` is a value here, never a Go error: Go
// errors are reserved for VM traps and host failures. The zero value is `Ok` of T's zero.
type MorrowResult[T, E any] struct {
	Ok    T
	Err   E
	IsErr bool
}

// MorrowOk wraps v as `Ok(v)`.
func MorrowOk[T, E any](v T) MorrowResult[T, E] { return MorrowResult[T, E]{Ok: v} }

// MorrowErr wraps e as `Err(e)`.
func MorrowErr[T, E any](e E) MorrowResult[T, E] { return MorrowResult[T, E]{Err: e, IsErr: true} }

func bindgenEncodeResult[T, E any](v MorrowResult[T, E], encOk func(T) (*morrow.Value, error), encErr func(E) (*morrow.Value, error)) (*morrow.Value, error) {
	if v.IsErr {
		inner, err := encErr(v.Err)
		if err != nil {
			return nil, err
		}
		return morrow.Variant("Result", "Err", inner)
	}
	inner, err := encOk(v.Ok)
	if err != nil {
		return nil, err
	}
	return morrow.Variant("Result", "Ok", inner)
}

func bindgenDecodeResult[T, E any](r morrow.ValueRef, decOk func(morrow.ValueRef) (T, error), decErr func(morrow.ValueRef) (E, error)) (MorrowResult[T, E], error) {
	var out MorrowResult[T, E]
	name, err := bindgenVariant(r, "Result")
	if err != nil {
		return out, err
	}
	if err := bindgenPayload(r, name, 1); err != nil {
		return out, err
	}
	switch name {
	case "Ok":
		out.Ok, err = bindgenField(r, 0, decOk)
	case "Err":
		out.IsErr = true
		out.Err, err = bindgenField(r, 0, decErr)
	default:
		err = fmt.Errorf("unknown Result variant %s", name)
	}
	return out, err
}
"#;

/// Render the Go bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode, package: Option<&str>) -> String {
    let mut namer = Namer::new(RESERVED);
    let types = common::type_names(model, &mut namer);
    for name in &types {
        namer.claim(&format!("Decode{name}"));
    }
    let mut g = Gen {
        model,
        mode,
        uses: Uses::of(model),
        types,
        namer,
        out: String::new(),
    };
    let package = package.map_or_else(
        || {
            common::escape_suffix(
                common::to_snake_case(&model.interface).replace('_', ""),
                KEYWORDS,
            )
        },
        str::to_owned,
    );
    g.header(&package);
    for (i, nominal) in model.types.iter().enumerate() {
        g.nominal(i, nominal);
    }
    if mode.blocking() {
        g.blocking();
    }
    if mode.stepped() {
        g.stepped();
    }
    g.composite_fns();
    g.helpers();
    common::finish(g.out)
}

struct Gen<'a> {
    model: &'a Model,
    mode: BindgenMode,
    uses: Uses,
    types: Vec<String>,
    namer: Namer,
    out: String,
}

impl Gen<'_> {
    fn header(&mut self, package: &str) {
        let mut out = String::from("// Code generated by morrow bindgen. DO NOT EDIT.\n//\n");
        for line in common::header_lines(self.model, "Go", self.mode) {
            let _ = writeln!(out, "// {line}");
        }
        let mut imports = vec!["\"fmt\""];
        if self.uses.string_map || self.uses.int_map {
            imports.extend(["\"maps\"", "\"slices\""]);
        }
        let _ = write!(
            out,
            "\npackage {package}\n\nimport (\n{}\n\tmorrow \"github.com/morrow-lang/morrow/go\"\n)\n\n",
            imports
                .iter()
                .map(|i| format!("\t{i}"))
                .collect::<Vec<_>>()
                .join("\n")
                + "\n"
        );
        let _ = write!(
            out,
            "// CONTRACT_SHA256 is the SHA-256 of CONTRACT_JSON.\nconst CONTRACT_SHA256 = \"{}\"\n\n\
             // CONTRACT_JSON is the canonical contract manifest checked by Verify.\nconst CONTRACT_JSON = {}\n\n\
             // Verify checks that program matches the contract: every required export and constant\n\
             // exists with the expected structural type, and every `{iface}` extern it imports is\n\
             // declared by the interface. The error wraps morrow.ErrLink and names the first mismatch.\n\
             func Verify(program *morrow.Program) error {{\n\treturn program.VerifyContract(CONTRACT_JSON)\n}}\n\n",
            common::contract_sha256(self.model),
            common::quote(&common::contract_json(self.model), Unicode::Fixed),
            iface = self.model.interface,
        );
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

    fn nominal_shape(&self, qualified: &str) -> Option<&Shape> {
        self.model
            .types
            .iter()
            .find(|t| t.name == qualified)
            .map(|t| &t.shape)
    }

    fn is_payload_enum(&self, qualified: &str) -> bool {
        matches!(self.nominal_shape(qualified), Some(Shape::Enum(v)) if !common::is_unit_enum(v))
    }

    // ----- types ----------------------------------------------------------------------

    fn go_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("MorrowUnit"),
            Ty::Bool => String::from("bool"),
            Ty::Int => String::from("int64"),
            Ty::Float => String::from("float64"),
            Ty::String => String::from("string"),
            Ty::List(inner) => format!("[]{}", self.go_ty(inner)),
            Ty::Map(MapKeyType::String, v) => format!("map[string]{}", self.go_ty(v)),
            Ty::Map(MapKeyType::Int, v) => format!("map[int64]{}", self.go_ty(v)),
            Ty::Option(inner) if matches!(**inner, Ty::Option(_)) => {
                format!("MorrowOption[{}]", self.go_ty(inner))
            }
            Ty::Option(inner) => format!("*{}", self.go_ty(inner)),
            Ty::Result(ok, err) => format!("MorrowResult[{}, {}]", self.go_ty(ok), self.go_ty(err)),
            Ty::Named(name) => self.type_name(name),
        }
    }

    /// Expression of type `(*morrow.Value, error)` encoding `expr`.
    fn enc_call(&self, ty: &Ty, expr: &str) -> String {
        match ty {
            Ty::Unit => format!("bindgenEncodeUnit({expr})"),
            Ty::Bool => format!("bindgenEncodeBool({expr})"),
            Ty::Int => format!("bindgenEncodeInt({expr})"),
            Ty::Float => format!("morrow.Float({expr})"),
            Ty::String => format!("morrow.String({expr})"),
            Ty::List(inner) => format!("bindgenEncodeList({expr}, {})", self.enc_fn(inner)),
            Ty::Map(MapKeyType::String, v) => {
                format!("bindgenEncodeStringMap({expr}, {})", self.enc_fn(v))
            }
            Ty::Map(MapKeyType::Int, v) => {
                format!("bindgenEncodeIntMap({expr}, {})", self.enc_fn(v))
            }
            Ty::Option(inner) if matches!(**inner, Ty::Option(_)) => {
                format!("bindgenEncodeOption({expr}, {})", self.enc_fn(inner))
            }
            Ty::Option(inner) => format!("bindgenEncodePtr({expr}, {})", self.enc_fn(inner)),
            Ty::Result(ok, err) => format!(
                "bindgenEncodeResult({expr}, {}, {})",
                self.enc_fn(ok),
                self.enc_fn(err)
            ),
            Ty::Named(name) if self.is_payload_enum(name) => {
                format!("bindgenEncode{}({expr})", self.type_name(name))
            }
            Ty::Named(_) => format!("{expr}.MorrowValue()"),
        }
    }

    /// Function value of type `func(T) (*morrow.Value, error)`.
    fn enc_fn(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("bindgenEncodeUnit"),
            Ty::Bool => String::from("bindgenEncodeBool"),
            Ty::Int => String::from("bindgenEncodeInt"),
            Ty::Float => String::from("morrow.Float"),
            Ty::String => String::from("morrow.String"),
            Ty::Named(name) if self.is_payload_enum(name) => {
                format!("bindgenEncode{}", self.type_name(name))
            }
            Ty::Named(name) => format!("{}.MorrowValue", self.type_name(name)),
            _ => format!(
                "bindgenEncode{}",
                common::mangle(ty, &|n| self.type_name(n))
            ),
        }
    }

    /// Expression of type `(T, error)` decoding the `morrow.ValueRef` `expr`.
    fn dec_call(&self, ty: &Ty, expr: &str) -> String {
        match ty {
            Ty::Unit => format!("bindgenDecodeUnit({expr})"),
            Ty::Bool => format!("{expr}.Bool()"),
            Ty::Int => format!("{expr}.Int()"),
            Ty::Float => format!("{expr}.Float()"),
            Ty::String => format!("{expr}.Str()"),
            Ty::List(inner) => format!("bindgenDecodeList({expr}, {})", self.dec_fn(inner)),
            Ty::Map(MapKeyType::String, v) => {
                format!("bindgenDecodeStringMap({expr}, {})", self.dec_fn(v))
            }
            Ty::Map(MapKeyType::Int, v) => {
                format!("bindgenDecodeIntMap({expr}, {})", self.dec_fn(v))
            }
            Ty::Option(inner) if matches!(**inner, Ty::Option(_)) => {
                format!("bindgenDecodeOption({expr}, {})", self.dec_fn(inner))
            }
            Ty::Option(inner) => format!("bindgenDecodePtr({expr}, {})", self.dec_fn(inner)),
            Ty::Result(ok, err) => format!(
                "bindgenDecodeResult({expr}, {}, {})",
                self.dec_fn(ok),
                self.dec_fn(err)
            ),
            Ty::Named(name) => format!("Decode{}({expr})", self.type_name(name)),
        }
    }

    /// Function value of type `func(morrow.ValueRef) (T, error)`.
    fn dec_fn(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("bindgenDecodeUnit"),
            Ty::Bool => String::from("morrow.ValueRef.Bool"),
            Ty::Int => String::from("morrow.ValueRef.Int"),
            Ty::Float => String::from("morrow.ValueRef.Float"),
            Ty::String => String::from("morrow.ValueRef.Str"),
            Ty::Named(name) => format!("Decode{}", self.type_name(name)),
            _ => format!(
                "bindgenDecode{}",
                common::mangle(ty, &|n| self.type_name(n))
            ),
        }
    }

    /// Named encode and decode functions for every composite type used as an element,
    /// payload, or field, so no function literal is nested inside another.
    fn composite_fns(&mut self) {
        let mut seen = std::collections::BTreeMap::new();
        let mut visit = |ty: &Ty| common::collect_composites(ty, &mut seen);
        for nominal in &self.model.types {
            match &nominal.shape {
                Shape::Record(fields) => fields.iter().for_each(|f| visit(&f.ty)),
                Shape::Enum(variants) => variants
                    .iter()
                    .flat_map(|v| &v.payload)
                    .for_each(&mut visit),
            }
        }
        for func in self.model.externs.iter().chain(&self.model.exports) {
            func.params.iter().for_each(|p| visit(&p.ty));
            visit(&func.ret);
        }
        let mut out = String::new();
        for ty in seen.values() {
            let name = common::mangle(ty, &|n| self.type_name(n));
            let go = self.go_ty(ty);
            let _ = write!(
                out,
                "func bindgenEncode{name}(v {go}) (*morrow.Value, error) {{\n\treturn {}\n}}\n\n\
                 func bindgenDecode{name}(r morrow.ValueRef) ({go}, error) {{\n\treturn {}\n}}\n\n",
                self.enc_call(ty, "v"),
                self.dec_call(ty, "r"),
            );
        }
        self.out.push_str(&out);
    }

    // ----- records and enums ----------------------------------------------------------

    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let mut out = String::new();
        match &nominal.shape {
            Shape::Record(fields) => {
                let mut scope = Namer::new(&["MorrowValue"]);
                let names: Vec<String> = fields
                    .iter()
                    .map(|f| scope.claim(&common::to_pascal_case(&f.name)))
                    .collect();
                let doc = nominal
                    .doc
                    .clone()
                    .unwrap_or_else(|| format!("{name} is the Morrow record `{}`.", nominal.name));
                common::doc_comment(&mut out, "", "//", Some(&doc));
                let _ = writeln!(out, "type {name} struct {{");
                let rows: Vec<_> = fields
                    .iter()
                    .zip(&names)
                    .map(|(f, go)| (go.clone(), self.go_ty(&f.ty), f.doc.clone()))
                    .collect();
                aligned(&mut out, "\t", &rows);
                let _ = write!(
                    out,
                    "}}\n\n// MorrowValue encodes v as an owned Morrow value.\n\
                     func (v {name}) MorrowValue() (*morrow.Value, error) {{\n\tvar b bindgenValues\n"
                );
                for (field, go) in fields.iter().zip(&names) {
                    let _ = writeln!(
                        out,
                        "\tb.add({})",
                        self.enc_call(&field.ty, &format!("v.{go}"))
                    );
                }
                let _ = write!(
                    out,
                    "\treturn b.record({})\n}}\n\n// Decode{name} decodes a borrowed Morrow value.\n\
                     func Decode{name}(r morrow.ValueRef) ({name}, error) {{\n\tvar out {name}\n\
                     \tif err := bindgenRecord(r, {q}, {n}); err != nil {{\n\t\treturn out, err\n\t}}\n{decl}",
                    common::quote(&nominal.name, Unicode::Fixed),
                    q = common::quote(&nominal.name, Unicode::Fixed),
                    n = fields.len(),
                    decl = if fields.is_empty() {
                        ""
                    } else {
                        "\tvar err error\n"
                    },
                );
                for (i, (field, go)) in fields.iter().zip(&names).enumerate() {
                    let _ = write!(
                        out,
                        "\tif out.{go}, err = bindgenField(r, {i}, {}); err != nil {{\n\t\treturn out, bindgenWrap(err, \"field {} of {}\")\n\t}}\n",
                        self.dec_fn(&field.ty),
                        field.name,
                        nominal.name
                    );
                }
                out.push_str("\treturn out, nil\n}\n\n");
            }
            Shape::Enum(variants) if common::is_unit_enum(variants) => {
                self.unit_enum(&mut out, &name, nominal, variants);
            }
            Shape::Enum(variants) => self.payload_enum(&mut out, &name, nominal, variants),
        }
        self.out.push_str(&out);
    }

    fn unit_enum(&mut self, out: &mut String, name: &str, nominal: &Nominal, variants: &[Variant]) {
        let q = common::quote(&nominal.name, Unicode::Fixed);
        let doc = nominal
            .doc
            .clone()
            .unwrap_or_else(|| format!("{name} is the Morrow enum `{}`.", nominal.name));
        common::doc_comment(out, "", "//", Some(&doc));
        let _ = writeln!(out, "type {name} string\n\nconst (");
        let consts: Vec<String> = variants
            .iter()
            .map(|v| {
                self.namer
                    .claim(&format!("{name}{}", common::to_pascal_case(&v.name)))
            })
            .collect();
        let rows: Vec<_> = variants
            .iter()
            .zip(&consts)
            .map(|(v, c)| {
                let value = format!("{name} = {}", common::quote(&v.name, Unicode::Fixed));
                (c.clone(), value, v.doc.clone())
            })
            .collect();
        aligned(out, "\t", &rows);
        let list = consts.join(", ");
        let _ = write!(
            out,
            ")\n\n// MorrowValue encodes v as an owned Morrow value.\n\
             func (v {name}) MorrowValue() (*morrow.Value, error) {{\n\tswitch v {{\n\tcase {list}:\n\
             \t\treturn morrow.Variant({q}, string(v))\n\t}}\n\treturn nil, fmt.Errorf(\"invalid %s variant %q\", {q}, string(v))\n}}\n\n\
             // Decode{name} decodes a borrowed Morrow value.\n\
             func Decode{name}(r morrow.ValueRef) ({name}, error) {{\n\tname, err := bindgenVariant(r, {q})\n\
             \tif err != nil {{\n\t\treturn \"\", err\n\t}}\n\tif err := bindgenPayload(r, name, 0); err != nil {{\n\t\treturn \"\", err\n\t}}\n\
             \tswitch v := {name}(name); v {{\n\tcase {list}:\n\t\treturn v, nil\n\t}}\n\
             \treturn \"\", fmt.Errorf(\"unknown %s variant %s\", {q}, name)\n}}\n\n"
        );
    }

    fn payload_enum(
        &mut self,
        out: &mut String,
        name: &str,
        nominal: &Nominal,
        variants: &[Variant],
    ) {
        let q = common::quote(&nominal.name, Unicode::Fixed);
        let marker = format!("is{name}");
        let doc = nominal.doc.clone().unwrap_or_else(|| {
            format!(
                "{name} is the Morrow enum `{}`; one {name}<Variant> type per variant.",
                nominal.name
            )
        });
        common::doc_comment(out, "", "//", Some(&doc));
        let _ = write!(
            out,
            "type {name} interface {{\n\tMorrowValue() (*morrow.Value, error)\n\t{marker}()\n}}\n\n\
             func bindgenEncode{name}(v {name}) (*morrow.Value, error) {{\n\tif v == nil {{\n\
             \t\treturn nil, fmt.Errorf(\"nil %s\", {q})\n\t}}\n\treturn v.MorrowValue()\n}}\n\n"
        );
        let mut decode = format!(
            "// Decode{name} decodes a borrowed Morrow value.\nfunc Decode{name}(r morrow.ValueRef) ({name}, error) {{\n\
             \tname, err := bindgenVariant(r, {q})\n\tif err != nil {{\n\t\treturn nil, err\n\t}}\n\tswitch name {{\n"
        );
        for variant in variants {
            let ty = self
                .namer
                .claim(&format!("{name}{}", common::to_pascal_case(&variant.name)));
            let fields: Vec<String> = if variant.payload.len() == 1 {
                vec![String::from("Value")]
            } else {
                (0..variant.payload.len())
                    .map(|i| format!("F{i}"))
                    .collect()
            };
            let doc = variant
                .doc
                .clone()
                .unwrap_or_else(|| format!("{ty} is `{}::{}`.", nominal.name, variant.name));
            common::doc_comment(out, "", "//", Some(&doc));
            let _ = writeln!(out, "type {ty} struct {{");
            let rows: Vec<_> = fields
                .iter()
                .zip(&variant.payload)
                .map(|(f, t)| (f.clone(), self.go_ty(t), None))
                .collect();
            aligned(out, "\t", &rows);
            let vq = common::quote(&variant.name, Unicode::Fixed);
            let _ = write!(
                out,
                "}}\n\nfunc ({ty}) {marker}() {{}}\n\n// MorrowValue encodes v as an owned Morrow value.\n\
                 func (v {ty}) MorrowValue() (*morrow.Value, error) {{\n\tvar b bindgenValues\n"
            );
            for (f, t) in fields.iter().zip(&variant.payload) {
                let _ = writeln!(out, "\tb.add({})", self.enc_call(t, &format!("v.{f}")));
            }
            let _ = write!(out, "\treturn b.variant({q}, {vq})\n}}\n\n");
            let _ = write!(
                decode,
                "\tcase {vq}:\n\t\tvar out {ty}\n\t\tif err := bindgenPayload(r, name, {}); err != nil {{\n\t\t\treturn nil, err\n\t\t}}\n",
                fields.len()
            );
            for (i, (f, t)) in fields.iter().zip(&variant.payload).enumerate() {
                let _ = write!(
                    decode,
                    "\t\tif out.{f}, err = bindgenField(r, {i}, {}); err != nil {{\n\t\t\treturn nil, bindgenWrap(err, name)\n\t\t}}\n",
                    self.dec_fn(t)
                );
            }
            decode.push_str("\t\treturn out, nil\n");
        }
        let _ = write!(
            decode,
            "\t}}\n\treturn nil, fmt.Errorf(\"unknown %s variant %s\", {q}, name)\n}}\n\n"
        );
        out.push_str(&decode);
    }

    // ----- externs and exports --------------------------------------------------------

    fn params(func: &Function) -> Vec<String> {
        let mut namer = Namer::new(LOCALS);
        func.params
            .iter()
            .map(|p| {
                namer.claim(&common::escape_suffix(
                    common::to_camel_case(&p.name),
                    KEYWORDS,
                ))
            })
            .collect()
    }

    fn signature(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!("{n} {}", self.go_ty(&p.ty)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Statements decoding `args[i]` into the locals `names`, returning `fail` on error.
    fn decode_args(&self, func: &Function, names: &[String], fail: &str, indent: &str) -> String {
        let mut out = String::new();
        for (i, (p, n)) in func.params.iter().zip(names).enumerate() {
            let _ = write!(
                out,
                "{indent}{n}, err := {}\n{indent}if err != nil {{\n{indent}\treturn {fail}bindgenWrap(err, \"argument {} of {}\")\n{indent}}}\n",
                self.dec_call(&p.ty, &format!("args[{i}]")),
                p.name,
                func.name
            );
        }
        out
    }

    fn method_names(&self) -> Vec<String> {
        let mut namer = Namer::new(&[]);
        self.model
            .externs
            .iter()
            .map(|f| namer.claim(&common::to_pascal_case(&f.short)))
            .collect()
    }

    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let methods = self.method_names();
        let mut out = format!(
            "// Host implements the `{iface}` externs. A returned error fails the call with a\n\
             // HostError trap; a guest `Result` is returned as a MorrowResult value instead.\ntype Host interface {{\n"
        );
        let mut bind = format!(
            "// Bind binds every `{iface}` extern on linker to host.\nfunc Bind(linker *morrow.Linker, host Host) error {{\n"
        );
        for (func, method) in self.model.externs.iter().zip(&methods) {
            let names = Self::params(func);
            let ret = if func.ret == Ty::Unit {
                String::from("error")
            } else {
                format!("({}, error)", self.go_ty(&func.ret))
            };
            common::doc_comment(&mut out, "\t", "//", func.doc.as_deref());
            let _ = writeln!(out, "\t{method}({}) {ret}", self.signature(func, &names));
            let q = common::quote(&func.name, Unicode::Fixed);
            let call = format!("host.{method}({})", names.join(", "));
            let reply = if func.ret == Ty::Unit {
                format!(
                    "\t\tif err := {call}; err != nil {{\n\t\t\treturn nil, err\n\t\t}}\n\t\treturn morrow.Unit(), nil\n"
                )
            } else {
                format!(
                    "\t\treply, err := {call}\n\t\tif err != nil {{\n\t\t\treturn nil, err\n\t\t}}\n\t\treturn {}\n",
                    self.enc_call(&func.ret, "reply")
                )
            };
            let _ = write!(
                bind,
                "\tif err := linker.Bind({q}, func(_ *morrow.Call, args []morrow.ValueRef) (*morrow.Value, error) {{\n\
                 \t\tif err := bindgenArgs({q}, args, {}); err != nil {{\n\t\t\treturn nil, err\n\t\t}}\n{}{reply}\
                 \t}}); err != nil {{\n\t\treturn err\n\t}}\n",
                func.params.len(),
                self.decode_args(func, &names, "nil, ", "\t\t"),
            );
        }
        let _ = write!(
            out,
            "}}\n\n{bind}\treturn nil\n}}\n\n\
             // Instantiate verifies program and links it to host.\n\
             func Instantiate(program *morrow.Program, host Host) (*morrow.Instance, error) {{\n\
             \tif err := Verify(program); err != nil {{\n\t\treturn nil, err\n\t}}\n\tlinker := morrow.NewLinker()\n\
             \tdefer linker.Close()\n\tif err := Bind(linker, host); err != nil {{\n\t\treturn nil, err\n\t}}\n\
             \treturn linker.Instantiate(program)\n}}\n\n"
        );
        for func in &self.model.exports {
            let name = self.namer.claim(&common::to_pascal_case(&func.short));
            let names = Self::params(func);
            let ret = self.go_ty(&func.ret);
            let doc = func
                .doc
                .clone()
                .unwrap_or_else(|| format!("{name} calls the `{}` export.", func.name));
            common::doc_comment(&mut out, "", "//", Some(&doc));
            let sep = if names.is_empty() { "" } else { ", " };
            let _ = write!(
                out,
                "//\n// A trap is returned as a *morrow.Trap error.\n\
                 func {name}(vm *morrow.VM, instance *morrow.Instance, limits *morrow.Limits{sep}{}) ({ret}, morrow.Stats, error) {{\n\
                 \tvar zero {ret}\n{}\tresult, stats, err := vm.Call(instance, {}, b.refs(), limits)\n\
                 \tif err != nil {{\n\t\treturn zero, stats, err\n\t}}\n\tdefer result.Close()\n\
                 \tout, err := {}\n\treturn out, stats, err\n}}\n\n",
                self.signature(func, &names),
                self.encode_args(func, &names, "zero, morrow.Stats{}, "),
                common::quote(&func.name, Unicode::Fixed),
                self.dec_call(&func.ret, "result.Ref()"),
            );
        }
        self.out.push_str(&out);
    }

    /// Statements encoding the arguments into `b` (closed on return).
    fn encode_args(&self, func: &Function, names: &[String], fail: &str) -> String {
        let mut out = String::from("\tvar b bindgenValues\n\tdefer b.close()\n");
        for (p, n) in func.params.iter().zip(names) {
            let _ = writeln!(out, "\tb.add({})", self.enc_call(&p.ty, n));
        }
        let _ = write!(out, "\tif b.err != nil {{\n\t\treturn {fail}b.err\n\t}}\n");
        out
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut out =
            format!("// ExternNames lists every `{iface}` extern.\nvar ExternNames = []string{{");
        out.push_str(
            &self
                .model
                .externs
                .iter()
                .map(|f| common::quote(&f.name, Unicode::Fixed))
                .collect::<Vec<_>>()
                .join(", "),
        );
        let _ = write!(
            out,
            "}}\n\n// Defer declares every `{iface}` extern deferred on linker, for stepped runs.\n\
             func Defer(linker *morrow.Linker) error {{\n\tfor _, name := range ExternNames {{\n\
             \t\tif err := linker.Defer(name); err != nil {{\n\t\t\treturn err\n\t\t}}\n\t}}\n\treturn nil\n}}\n\n\
             // InstantiateDeferred verifies program and links every extern as deferred.\n\
             func InstantiateDeferred(program *morrow.Program) (*morrow.Instance, error) {{\n\
             \tif err := Verify(program); err != nil {{\n\t\treturn nil, err\n\t}}\n\tlinker := morrow.NewLinker()\n\
             \tdefer linker.Close()\n\tif err := Defer(linker); err != nil {{\n\t\treturn nil, err\n\t}}\n\
             \treturn linker.Instantiate(program)\n}}\n\n\
             // ExternCall is a pending `{iface}` extern call of a stepped run, one <Extern>Call type\n\
             // per extern. Answer it with its Provide method or with vm.ProvideError.\n\
             type ExternCall interface {{\n\tExternName() string\n\tisExternCall()\n}}\n\n"
        );
        let mut decode = String::from(
            "// DecodePendingCall decodes the call a stepped run is waiting on.\n\
             func DecodePendingCall(vm *morrow.VM) (ExternCall, error) {\n\tname, args, err := vm.PendingCall()\n\
             \tif err != nil {\n\t\treturn nil, err\n\t}\n\tswitch name {\n",
        );
        for func in &self.model.externs {
            let ty = self
                .namer
                .claim(&format!("{}Call", common::to_pascal_case(&func.short)));
            let mut namer = Namer::new(&["ExternName", "Provide"]);
            let fields: Vec<String> = func
                .params
                .iter()
                .map(|p| namer.claim(&common::to_pascal_case(&p.name)))
                .collect();
            let q = common::quote(&func.name, Unicode::Fixed);
            let _ = writeln!(
                out,
                "// {ty} is a pending call of `{}`.\ntype {ty} struct {{",
                func.morrow()
            );
            let rows: Vec<_> = fields
                .iter()
                .zip(&func.params)
                .map(|(f, p)| (f.clone(), self.go_ty(&p.ty), None))
                .collect();
            aligned(&mut out, "\t", &rows);
            let provide = if func.ret == Ty::Unit {
                format!(
                    "// Provide completes the call.\nfunc ({ty}) Provide(vm *morrow.VM, hostFuel uint64) error {{\n\
                     \treturn vm.Provide(morrow.Unit(), hostFuel)\n}}\n\n"
                )
            } else {
                format!(
                    "// Provide answers the call with reply.\nfunc ({ty}) Provide(vm *morrow.VM, reply {}, hostFuel uint64) error {{\n\
                     \tvalue, err := {}\n\tif err != nil {{\n\t\treturn err\n\t}}\n\treturn vm.Provide(value, hostFuel)\n}}\n\n",
                    self.go_ty(&func.ret),
                    self.enc_call(&func.ret, "reply")
                )
            };
            let _ = write!(
                out,
                "}}\n\n// ExternName is {q}.\nfunc ({ty}) ExternName() string {{ return {q} }}\n\nfunc ({ty}) isExternCall() {{}}\n\n{provide}"
            );
            let _ = write!(
                decode,
                "\tcase {q}:\n\t\tif err := bindgenArgs(name, args, {}); err != nil {{\n\t\t\treturn nil, err\n\t\t}}\n\t\tvar call {ty}\n",
                func.params.len()
            );
            for (i, (f, p)) in fields.iter().zip(&func.params).enumerate() {
                let _ = write!(
                    decode,
                    "\t\tif call.{f}, err = {}; err != nil {{\n\t\t\treturn nil, bindgenWrap(err, \"argument {} of {}\")\n\t\t}}\n",
                    self.dec_call(&p.ty, &format!("args[{i}]")),
                    p.name,
                    func.name
                );
            }
            decode.push_str("\t\treturn call, nil\n");
        }
        let _ = write!(
            decode,
            "\t}}\n\treturn nil, fmt.Errorf(\"extern %s is not part of the {iface} interface\", name)\n}}\n\n"
        );
        out.push_str(&decode);
        for func in &self.model.exports {
            let pascal = common::to_pascal_case(&func.short);
            let start = self.namer.claim(&format!("Start{pascal}"));
            let decode_ret = self.namer.claim(&format!("Decode{pascal}Return"));
            let names = Self::params(func);
            let sep = if names.is_empty() { "" } else { ", " };
            let _ = write!(
                out,
                "// {start} begins a stepped run of the `{}` export.\n\
                 func {start}(vm *morrow.VM, instance *morrow.Instance, limits *morrow.Limits{sep}{}) error {{\n{}\
                 \treturn vm.Start(instance, {}, b.refs(), limits)\n}}\n\n\
                 // {decode_ret} decodes the value a finished `{}` run returned.\n\
                 func {decode_ret}(value *morrow.Value) ({}, error) {{\n\treturn {}\n}}\n\n",
                func.name,
                self.signature(func, &names),
                self.encode_args(func, &names, ""),
                common::quote(&func.name, Unicode::Fixed),
                func.name,
                self.go_ty(&func.ret),
                self.dec_call(&func.ret, "value.Ref()"),
            );
        }
        self.out.push_str(&out);
    }

    fn helpers(&mut self) {
        self.out.push_str(HELPERS);
        let u = self.uses;
        if u.unit {
            self.out.push('\n');
            self.out.push_str(UNIT);
        }
        if u.list {
            self.out.push('\n');
            self.out.push_str(LIST);
        }
        for (used, name, key, insert, is_string, field) in [
            (
                u.string_map,
                "String",
                "string",
                "InsertStr",
                "true",
                "String",
            ),
            (u.int_map, "Int", "int64", "InsertInt", "false", "Int"),
        ] {
            if used {
                self.out.push('\n');
                self.out.push_str(
                    &MAP.replace("{NAME}", name)
                        .replace("{KEY}", key)
                        .replace("{INSERT}", insert)
                        .replace("{IS_STRING}", is_string)
                        .replace("{FIELD}", field),
                );
            }
        }
        if u.option {
            self.out.push('\n');
            self.out.push_str(OPTION);
        }
        if u.nested_option {
            self.out.push('\n');
            self.out.push_str(NESTED_OPTION);
        }
        if u.result {
            self.out.push('\n');
            self.out.push_str(RESULT);
        }
    }
}

/// gofmt column alignment: `rows` of (name, rest) become `{indent}{name padded} {rest}`,
/// with doc comments kept above their row.
fn aligned(out: &mut String, indent: &str, rows: &[(String, String, Option<String>)]) {
    let width = rows
        .iter()
        .map(|(name, _, _)| name.len())
        .max()
        .unwrap_or(0);
    for (name, rest, doc) in rows {
        common::doc_comment(out, indent, "//", doc.as_deref());
        let _ = writeln!(out, "{indent}{name:<width$} {rest}");
    }
}
