//! C# back end of `morrow bindgen`, over the `Morrow` library in `csharp/`.
//!
//! The output targets both `net8.0` and `netstandard2.1`: records are sealed classes with
//! get-only properties (no `init` accessors or `record` types, which need `IsExternalInit`),
//! and every library type is spelled `global::Morrow.*` so user type names never shadow it.
//! Guest `Option` is always `MorrowOption<T>` and guest `Result` is `MorrowResult<T, E>`;
//! C# exceptions are reserved for traps and host failures.

use std::fmt::Write as _;

use morrow::MapKeyType;

use super::common::{self, Namer, Unicode};
use super::{Function, Model, Nominal, Shape, Ty, Variant};
use crate::args::BindgenMode;

const KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "base",
    "bool",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "decimal",
    "default",
    "delegate",
    "do",
    "double",
    "else",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "finally",
    "fixed",
    "float",
    "for",
    "foreach",
    "goto",
    "if",
    "implicit",
    "in",
    "int",
    "interface",
    "internal",
    "is",
    "lock",
    "long",
    "namespace",
    "new",
    "null",
    "object",
    "operator",
    "out",
    "override",
    "params",
    "private",
    "protected",
    "public",
    "readonly",
    "ref",
    "return",
    "sbyte",
    "sealed",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "virtual",
    "void",
    "volatile",
    "while",
];

const V: &str = "global::Morrow.MorrowValue";
const LIST: &str = "global::System.Collections.Generic.IReadOnlyList";
const DICT: &str = "global::System.Collections.Generic.IReadOnlyDictionary";
const TASK: &str = "global::System.Threading.Tasks.Task";
const CT: &str = "global::System.Threading.CancellationToken";

/// Parameter names the generated method bodies use.
const LOCALS: &[&str] = &["ct", "instance", "limits", "outcome", "vm"];

const RESERVED: &[&str] = &[
    "BindgenRuntime",
    "ExternCall",
    "MorrowOption",
    "MorrowResult",
    "MorrowUnit",
];

const RUNTIME: &str = r#"/// <summary>Morrow's <c>Unit</c> value.</summary>
public readonly struct MorrowUnit : global::System.IEquatable<MorrowUnit>
{
    public bool Equals(MorrowUnit other) => true;
    public override bool Equals(object? obj) => obj is MorrowUnit;
    public override int GetHashCode() => 0;
    public override string ToString() => "()";
}

/// <summary>A guest <c>Option</c>. <c>default</c> is <c>None</c>; nesting keeps <c>None</c> and <c>Some(None)</c> apart.</summary>
public readonly struct MorrowOption<T>
{
    private readonly T value;

    private MorrowOption(T value)
    {
        this.value = value;
        IsSome = true;
    }

    public bool IsSome { get; }
    public T Value => IsSome ? value : throw new global::System.InvalidOperationException("None has no value.");
    public static MorrowOption<T> None => default;
    public static MorrowOption<T> Some(T value) => new MorrowOption<T>(value);
    public override string ToString() => IsSome ? $"Some({value})" : "None";
}

/// <summary>A guest <c>Result</c>. A guest <c>Err</c> is a value, never an exception: exceptions are reserved for traps and host failures.</summary>
public readonly struct MorrowResult<T, E>
{
    private readonly T ok;
    private readonly E error;

    private MorrowResult(bool isOk, T ok, E error)
    {
        IsOk = isOk;
        this.ok = ok;
        this.error = error;
    }

    public bool IsOk { get; }
    public T Value => IsOk ? ok : throw new global::System.InvalidOperationException("Err has no value.");
    public E Error => IsOk ? throw new global::System.InvalidOperationException("Ok has no error.") : error;
    public static MorrowResult<T, E> Ok(T value) => new MorrowResult<T, E>(true, value, default!);
    public static MorrowResult<T, E> Err(E error) => new MorrowResult<T, E>(false, default!, error);
    public override string ToString() => IsOk ? $"Ok({ok})" : $"Err({error})";
}

/// <summary>Conversion helpers used by the generated code.</summary>
public static class BindgenRuntime
{
    public static global::System.InvalidOperationException Mismatch(string expected, global::Morrow.MorrowValue found) =>
        new global::System.InvalidOperationException($"Expected {expected}, found {found}.");

    public static global::System.Collections.Generic.IReadOnlyList<global::Morrow.MorrowValue> Record(global::Morrow.MorrowValue value, string typeName, int fields)
    {
        if (value.Kind != global::Morrow.MorrowValueKind.Record || value.TypeName != typeName || value.Fields.Count != fields)
            throw Mismatch($"{typeName} with {fields} fields", value);
        return value.Fields;
    }

    public static string Variant(global::Morrow.MorrowValue value, string typeName)
    {
        if (value.Kind != global::Morrow.MorrowValueKind.Variant || value.TypeName != typeName)
            throw Mismatch(typeName, value);
        return value.VariantName;
    }

    public static global::System.Collections.Generic.IReadOnlyList<global::Morrow.MorrowValue> Payload(global::Morrow.MorrowValue value, int fields)
    {
        if (value.Fields.Count != fields)
            throw Mismatch($"{value.VariantName} with {fields} payload values", value);
        return value.Fields;
    }

    public static void Arity(global::System.Collections.Generic.IReadOnlyList<global::Morrow.MorrowValue> args, int count, string name)
    {
        if (args.Count != count)
            throw new global::System.ArgumentException($"{name} takes {count} arguments, got {args.Count}.");
    }

    public static MorrowUnit Unit(global::Morrow.MorrowValue value) =>
        value.Kind == global::Morrow.MorrowValueKind.Unit ? default : throw Mismatch("Unit", value);

    public static global::Morrow.MorrowValue EncodeList<T>(global::System.Collections.Generic.IReadOnlyList<T> items, global::System.Func<T, global::Morrow.MorrowValue> encode)
    {
        var values = new global::Morrow.MorrowValue[items.Count];
        for (var i = 0; i < values.Length; i++)
            values[i] = encode(items[i]);
        return global::Morrow.MorrowValue.List(values);
    }

    public static global::System.Collections.Generic.IReadOnlyList<T> DecodeList<T>(global::Morrow.MorrowValue value, global::System.Func<global::Morrow.MorrowValue, T> decode)
    {
        var items = value.AsList();
        var result = new T[items.Count];
        for (var i = 0; i < result.Length; i++)
            result[i] = decode(items[i]);
        return result;
    }

    public static global::Morrow.MorrowValue EncodeMap<K, T>(global::System.Collections.Generic.IReadOnlyDictionary<K, T> map, global::System.Func<K, global::Morrow.MorrowMapKey> key, global::System.Func<T, global::Morrow.MorrowValue> encode)
    {
        var entries = new global::System.Collections.Generic.List<global::System.Collections.Generic.KeyValuePair<global::Morrow.MorrowMapKey, global::Morrow.MorrowValue>>(map.Count);
        foreach (var entry in map)
            entries.Add(new global::System.Collections.Generic.KeyValuePair<global::Morrow.MorrowMapKey, global::Morrow.MorrowValue>(key(entry.Key), encode(entry.Value)));
        return global::Morrow.MorrowValue.Map(entries);
    }

    public static global::System.Collections.Generic.IReadOnlyDictionary<K, T> DecodeMap<K, T>(global::Morrow.MorrowValue value, global::System.Func<global::Morrow.MorrowMapKey, K> key, global::System.Func<global::Morrow.MorrowValue, T> decode)
        where K : notnull
    {
        var result = new global::System.Collections.Generic.Dictionary<K, T>();
        foreach (var entry in value.AsMap())
            result.Add(key(entry.Key), decode(entry.Value));
        return result;
    }

    public static global::Morrow.MorrowValue EncodeOption<T>(MorrowOption<T> option, global::System.Func<T, global::Morrow.MorrowValue> encode) =>
        option.IsSome ? global::Morrow.MorrowValue.Some(encode(option.Value)) : global::Morrow.MorrowValue.None;

    public static MorrowOption<T> DecodeOption<T>(global::Morrow.MorrowValue value, global::System.Func<global::Morrow.MorrowValue, T> decode)
    {
        switch (Variant(value, "Option"))
        {
            case "None":
                Payload(value, 0);
                return MorrowOption<T>.None;
            case "Some":
                return MorrowOption<T>.Some(decode(Payload(value, 1)[0]));
            default:
                throw Mismatch("Option", value);
        }
    }

    public static global::Morrow.MorrowValue EncodeResult<T, E>(MorrowResult<T, E> result, global::System.Func<T, global::Morrow.MorrowValue> ok, global::System.Func<E, global::Morrow.MorrowValue> err) =>
        result.IsOk ? global::Morrow.MorrowValue.Ok(ok(result.Value)) : global::Morrow.MorrowValue.Err(err(result.Error));

    public static MorrowResult<T, E> DecodeResult<T, E>(global::Morrow.MorrowValue value, global::System.Func<global::Morrow.MorrowValue, T> ok, global::System.Func<global::Morrow.MorrowValue, E> err)
    {
        var name = Variant(value, "Result");
        var inner = Payload(value, 1)[0];
        return name switch
        {
            "Ok" => MorrowResult<T, E>.Ok(ok(inner)),
            "Err" => MorrowResult<T, E>.Err(err(inner)),
            _ => throw Mismatch("Result", value),
        };
    }
}
"#;

/// Render the C# bindings for `model`.
pub fn render(model: &Model, mode: BindgenMode, namespace: Option<&str>) -> String {
    let mut namer = Namer::new(RESERVED);
    let types = common::type_names(model, &mut namer);
    let class = namer.claim(&format!(
        "{}Bindings",
        common::to_pascal_case(&model.interface)
    ));
    let namespace =
        namespace.map_or_else(|| common::to_pascal_case(&model.interface), str::to_owned);
    let mut g = Gen {
        model,
        types,
        namer,
        prefix: format!("global::{namespace}."),
        class,
        out: String::new(),
        statics: String::new(),
    };
    let mut head = String::from("// Generated by morrow bindgen. Do not edit.\n//\n");
    for line in common::header_lines(model, "C#", mode) {
        let _ = writeln!(head, "// {line}");
    }
    let _ = write!(head, "\n#nullable enable\n\nnamespace {namespace}\n{{\n");
    let mut inner = String::new();
    for (i, nominal) in model.types.iter().enumerate() {
        g.nominal(i, nominal);
    }
    if mode.blocking() {
        g.blocking();
    }
    if mode.stepped() {
        g.stepped();
    }
    let iface = &model.interface;
    let _ = write!(
        inner,
        "/// <summary>Contract, host binding, and export helpers for the Morrow interface <c>{iface}</c>.</summary>\n\
         public static class {}\n{{\n    /// <summary>SHA-256 of <see cref=\"CONTRACT_JSON\"/>.</summary>\n    \
         public const string CONTRACT_SHA256 = \"{}\";\n\n    /// <summary>Canonical contract manifest checked by <see cref=\"Verify\"/>.</summary>\n    \
         public const string CONTRACT_JSON = {};\n\n    /// <summary>\n    /// Check that <paramref name=\"program\"/> matches the contract: every required export and\n    \
         /// constant exists with the expected structural type, and every <c>{iface}</c> extern it imports is\n    \
         /// declared. Throws a <see cref=\"global::Morrow.MorrowException\"/> naming the first mismatch.\n    /// </summary>\n    \
         public static void Verify(global::Morrow.Program program) => program.VerifyContract(CONTRACT_JSON);\n{}}}\n\n",
        g.class,
        common::contract_sha256(model),
        common::quote(&common::contract_json(model), Unicode::Fixed),
        g.statics
    );
    inner.push_str(&g.out);
    inner.push_str(RUNTIME);
    for line in inner.lines() {
        if line.is_empty() {
            head.push('\n');
        } else {
            let _ = writeln!(head, "    {line}");
        }
    }
    head.push_str("}\n");
    common::finish(head)
}

struct Gen<'a> {
    model: &'a Model,
    types: Vec<String>,
    namer: Namer,
    /// `global::<namespace>.`, so nested classes never shadow a generated type.
    prefix: String,
    class: String,
    out: String,
    /// Members of the static bindings class.
    statics: String,
}

fn summary(out: &mut String, indent: &str, doc: &str) {
    let doc = doc
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let _ = writeln!(out, "{indent}/// <summary>");
    for line in doc.lines() {
        let _ = writeln!(out, "{indent}/// {}", line.trim_end());
    }
    let _ = writeln!(out, "{indent}/// </summary>");
}

fn escape(name: String) -> String {
    if KEYWORDS.contains(&name.as_str()) {
        format!("@{name}")
    } else {
        name
    }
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

    fn is_unit_enum(&self, qualified: &str) -> bool {
        self.model.types.iter().any(|t| {
            t.name == qualified && matches!(&t.shape, Shape::Enum(v) if common::is_unit_enum(v))
        })
    }

    fn cs_ty(&self, ty: &Ty) -> String {
        match ty {
            Ty::Unit => String::from("MorrowUnit"),
            Ty::Bool => String::from("bool"),
            Ty::Int => String::from("long"),
            Ty::Float => String::from("double"),
            Ty::String => String::from("string"),
            Ty::List(inner) => format!("{LIST}<{}>", self.cs_ty(inner)),
            Ty::Map(MapKeyType::String, v) => format!("{DICT}<string, {}>", self.cs_ty(v)),
            Ty::Map(MapKeyType::Int, v) => format!("{DICT}<long, {}>", self.cs_ty(v)),
            Ty::Option(inner) => format!("MorrowOption<{}>", self.cs_ty(inner)),
            Ty::Result(ok, err) => format!("MorrowResult<{}, {}>", self.cs_ty(ok), self.cs_ty(err)),
            Ty::Named(name) => format!("{}{}", self.prefix, self.type_name(name)),
        }
    }

    fn enc(&self, ty: &Ty, expr: &str, depth: usize) -> String {
        let v = format!("v{depth}");
        let next = depth.saturating_add(1);
        match ty {
            Ty::Unit => format!("{V}.Unit"),
            Ty::Bool => format!("{V}.Bool({expr})"),
            Ty::Int => format!("{V}.Int({expr})"),
            Ty::Float => format!("{V}.Float({expr})"),
            Ty::String => format!("{V}.String({expr})"),
            Ty::List(inner) => format!(
                "BindgenRuntime.EncodeList({expr}, ({} {v}) => {})",
                self.cs_ty(inner),
                self.enc(inner, &v, next)
            ),
            Ty::Map(_, value) => format!(
                "BindgenRuntime.EncodeMap({expr}, k => new global::Morrow.MorrowMapKey(k), ({} {v}) => {})",
                self.cs_ty(value),
                self.enc(value, &v, next)
            ),
            Ty::Option(inner) => format!(
                "BindgenRuntime.EncodeOption({expr}, ({} {v}) => {})",
                self.cs_ty(inner),
                self.enc(inner, &v, next)
            ),
            Ty::Result(ok, err) => format!(
                "BindgenRuntime.EncodeResult({expr}, ({} {v}) => {}, ({} {v}) => {})",
                self.cs_ty(ok),
                self.enc(ok, &v, next),
                self.cs_ty(err),
                self.enc(err, &v, next)
            ),
            Ty::Named(name) if self.is_unit_enum(name) => {
                format!(
                    "{}{}.Encode{}({expr})",
                    self.prefix,
                    self.class,
                    self.type_name(name)
                )
            }
            Ty::Named(_) => format!("{expr}.ToMorrow()"),
        }
    }

    fn dec(&self, ty: &Ty, expr: &str, depth: usize) -> String {
        let v = format!("v{depth}");
        let next = depth.saturating_add(1);
        match ty {
            Ty::Unit => format!("BindgenRuntime.Unit({expr})"),
            Ty::Bool => format!("{expr}.AsBool()"),
            Ty::Int => format!("{expr}.AsInt()"),
            Ty::Float => format!("{expr}.AsFloat()"),
            Ty::String => format!("{expr}.AsString()"),
            Ty::List(inner) => format!(
                "BindgenRuntime.DecodeList({expr}, {v} => {})",
                self.dec(inner, &v, next)
            ),
            Ty::Map(key, value) => format!(
                "BindgenRuntime.DecodeMap({expr}, k => k.{}(), {v} => {})",
                if *key == MapKeyType::String {
                    "AsString"
                } else {
                    "AsInt"
                },
                self.dec(value, &v, next)
            ),
            Ty::Option(inner) => format!(
                "BindgenRuntime.DecodeOption({expr}, {v} => {})",
                self.dec(inner, &v, next)
            ),
            Ty::Result(ok, err) => format!(
                "BindgenRuntime.DecodeResult({expr}, {v} => {}, {v} => {})",
                self.dec(ok, &v, next),
                self.dec(err, &v, next)
            ),
            Ty::Named(name) if self.is_unit_enum(name) => {
                format!(
                    "{}{}.Decode{}({expr})",
                    self.prefix,
                    self.class,
                    self.type_name(name)
                )
            }
            Ty::Named(name) => {
                format!("{}{}.FromMorrow({expr})", self.prefix, self.type_name(name))
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn nominal(&mut self, index: usize, nominal: &Nominal) {
        let name = self.types.get(index).cloned().unwrap_or_default();
        let q = common::quote(&nominal.name, Unicode::Fixed);
        let doc = nominal
            .doc
            .clone()
            .unwrap_or_else(|| format!("The Morrow type {}.", nominal.name));
        let mut out = String::new();
        summary(&mut out, "", &doc);
        match &nominal.shape {
            Shape::Record(fields) => {
                let mut namer = Namer::new(&[&name, "FromMorrow", "ToMorrow"]);
                let props: Vec<String> = fields
                    .iter()
                    .map(|f| namer.claim(&common::to_pascal_case(&f.name)))
                    .collect();
                let mut params = Namer::new(&[]);
                let args: Vec<String> = fields
                    .iter()
                    .map(|f| escape(params.claim(&common::to_camel_case(&f.name))))
                    .collect();
                let sig: Vec<String> = fields
                    .iter()
                    .zip(&args)
                    .map(|(f, a)| format!("{} {a}", self.cs_ty(&f.ty)))
                    .collect();
                let _ = write!(
                    out,
                    "public sealed class {name}\n{{\n    public {name}({})\n    {{\n",
                    sig.join(", ")
                );
                for (p, a) in props.iter().zip(&args) {
                    let _ = writeln!(out, "        {p} = {a};");
                }
                out.push_str("    }\n");
                for (field, p) in fields.iter().zip(&props) {
                    out.push('\n');
                    if let Some(doc) = &field.doc {
                        summary(&mut out, "    ", doc);
                    }
                    let _ = writeln!(out, "    public {} {p} {{ get; }}", self.cs_ty(&field.ty));
                }
                let encoded: Vec<String> = fields
                    .iter()
                    .zip(&props)
                    .map(|(f, p)| format!(",\n            {}", self.enc(&f.ty, p, 0)))
                    .collect();
                let decoded: Vec<String> = fields
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        format!(
                            "\n            {}",
                            self.dec(&f.ty, &format!("fields[{i}]"), 0)
                        )
                    })
                    .collect();
                let _ = write!(
                    out,
                    "\n    /// <summary>Encode as a Morrow value.</summary>\n    public {V} ToMorrow() =>\n        {V}.Record({q}{});\n\n    \
                     /// <summary>Decode a Morrow value.</summary>\n    public static {name} FromMorrow({V} value)\n    {{\n        \
                     var fields = BindgenRuntime.Record(value, {q}, {});\n        return new {name}({});\n    }}\n}}\n\n",
                    encoded.concat(),
                    fields.len(),
                    decoded.join(",")
                );
            }
            Shape::Enum(variants) if common::is_unit_enum(variants) => {
                let mut namer = Namer::new(&[]);
                let members: Vec<String> = variants
                    .iter()
                    .map(|v| namer.claim(&common::to_pascal_case(&v.name)))
                    .collect();
                let _ = writeln!(out, "public enum {name}\n{{");
                for (variant, m) in variants.iter().zip(&members) {
                    if let Some(doc) = &variant.doc {
                        summary(&mut out, "    ", doc);
                    }
                    let _ = writeln!(out, "    {m},");
                }
                out.push_str("}\n\n");
                let mut enc = format!(
                    "\n    /// <summary>Encode <see cref=\"{name}\"/> as a Morrow value.</summary>\n    public static {V} Encode{name}(this {name} value) => value switch\n    {{\n"
                );
                let mut dec = format!(
                    "\n    /// <summary>Decode a Morrow value as <see cref=\"{name}\"/>.</summary>\n    public static {name} Decode{name}({V} value)\n    {{\n        \
                     var name = BindgenRuntime.Variant(value, {q});\n        BindgenRuntime.Payload(value, 0);\n        return name switch\n        {{\n"
                );
                for (variant, m) in variants.iter().zip(&members) {
                    let vq = common::quote(&variant.name, Unicode::Fixed);
                    let _ = writeln!(enc, "        {name}.{m} => {V}.Variant({q}, {vq}),");
                    let _ = writeln!(dec, "            {vq} => {name}.{m},");
                }
                let _ = write!(
                    enc,
                    "        _ => throw new global::System.ArgumentOutOfRangeException(nameof(value)),\n    }};\n"
                );
                let _ = write!(
                    dec,
                    "            _ => throw BindgenRuntime.Mismatch({q}, value),\n        }};\n    }}\n"
                );
                self.statics.push_str(&enc);
                self.statics.push_str(&dec);
            }
            Shape::Enum(variants) => self.payload_enum(&mut out, &name, &q, variants),
        }
        self.out.push_str(&out);
    }

    fn payload_enum(&self, out: &mut String, name: &str, q: &str, variants: &[Variant]) {
        let _ = write!(
            out,
            "public abstract class {name}\n{{\n    private {name}() {{ }}\n\n    /// <summary>Encode as a Morrow value.</summary>\n    public abstract {V} ToMorrow();\n"
        );
        let mut reserved = vec![name, "FromMorrow", "ToMorrow", self.class.as_str()];
        reserved.extend_from_slice(RESERVED);
        let mut namer = Namer::new(&reserved);
        let mut dec = format!(
            "\n    /// <summary>Decode a Morrow value.</summary>\n    public static {name} FromMorrow({V} value)\n    {{\n        switch (BindgenRuntime.Variant(value, {q}))\n        {{\n"
        );
        for variant in variants {
            let class = namer.claim(&common::to_pascal_case(&variant.name));
            let props: Vec<String> = if variant.payload.len() == 1 {
                vec![String::from("Value")]
            } else {
                (1..=variant.payload.len())
                    .map(|i| format!("Item{i}"))
                    .collect()
            };
            let args: Vec<String> = props.iter().map(|p| p.to_ascii_lowercase()).collect();
            let sig: Vec<String> = variant
                .payload
                .iter()
                .zip(&args)
                .map(|(t, a)| format!("{} {a}", self.cs_ty(t)))
                .collect();
            out.push('\n');
            let doc = variant
                .doc
                .clone()
                .unwrap_or_else(|| format!("The {} variant.", variant.name));
            summary(out, "    ", &doc);
            let _ = write!(
                out,
                "    public sealed class {class} : {name}\n    {{\n        public {class}({})\n        {{\n",
                sig.join(", ")
            );
            for (p, a) in props.iter().zip(&args) {
                let _ = writeln!(out, "            {p} = {a};");
            }
            out.push_str("        }\n\n");
            for (p, t) in props.iter().zip(&variant.payload) {
                let _ = writeln!(out, "        public {} {p} {{ get; }}", self.cs_ty(t));
            }
            let vq = common::quote(&variant.name, Unicode::Fixed);
            let encoded: String = props
                .iter()
                .zip(&variant.payload)
                .map(|(p, t)| format!(", {}", self.enc(t, p, 0)))
                .collect::<Vec<_>>()
                .concat();
            let _ = write!(
                out,
                "\n        /// <inheritdoc/>\n        public override {V} ToMorrow() => {V}.Variant({q}, {vq}{encoded});\n    }}\n"
            );
            let decoded: Vec<String> = variant
                .payload
                .iter()
                .enumerate()
                .map(|(i, t)| self.dec(t, &format!("payload[{i}]"), 0))
                .collect();
            let _ = write!(
                dec,
                "            case {vq}:\n            {{\n                var payload = BindgenRuntime.Payload(value, {});\n                \
                 return new {class}({});\n            }}\n",
                variant.payload.len(),
                decoded.join(", ")
            );
        }
        let _ = write!(
            out,
            "{dec}            default:\n                throw BindgenRuntime.Mismatch({q}, value);\n        }}\n    }}\n}}\n\n"
        );
    }

    fn params(func: &Function) -> Vec<String> {
        let mut namer = Namer::new(LOCALS);
        func.params
            .iter()
            .map(|p| escape(namer.claim(&common::to_camel_case(&p.name))))
            .collect()
    }

    fn typed_params(&self, func: &Function, names: &[String]) -> String {
        func.params
            .iter()
            .zip(names)
            .map(|(p, n)| format!(", {} {n}", self.cs_ty(&p.ty)))
            .collect::<Vec<_>>()
            .concat()
    }

    fn arg_array(&self, func: &Function, names: &[String]) -> String {
        if func.params.is_empty() {
            return format!("global::System.Array.Empty<{V}>()");
        }
        let items: Vec<String> = func
            .params
            .iter()
            .zip(names)
            .map(|(p, n)| self.enc(&p.ty, n, 0))
            .collect();
        format!("new {V}[] {{ {} }}", items.join(", "))
    }

    fn decoded_args(&self, func: &Function, args: &str) -> String {
        func.params
            .iter()
            .enumerate()
            .map(|(i, p)| self.dec(&p.ty, &format!("{args}[{i}]"), 0))
            .collect::<Vec<_>>()
            .join(", ")
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn blocking(&mut self) {
        let iface = self.model.interface.clone();
        let pascal = common::to_pascal_case(&iface);
        let host = self.namer.claim(&format!("I{pascal}Host"));
        let async_host = self.namer.claim(&format!("I{pascal}AsyncHost"));
        let mut sync = String::new();
        let mut asynchronous = String::new();
        let mut bind = String::new();
        let mut bind_async = String::new();
        let mut methods = Namer::new(&[]);
        for func in &self.model.externs {
            let method = methods.claim(&common::to_pascal_case(&func.short));
            let names = Self::params(func);
            let sig = self.typed_params(func, &names);
            let sig = sig.trim_start_matches(", ");
            let ret = if func.ret == Ty::Unit {
                String::from("void")
            } else {
                self.cs_ty(&func.ret)
            };
            let task = if func.ret == Ty::Unit {
                TASK.to_owned()
            } else {
                format!("{TASK}<{ret}>")
            };
            if let Some(doc) = &func.doc {
                summary(&mut sync, "    ", doc);
                summary(&mut asynchronous, "    ", doc);
            }
            let sep = if sig.is_empty() { "" } else { ", " };
            let _ = writeln!(sync, "    {ret} {method}({sig});");
            let _ = writeln!(asynchronous, "    {task} {method}Async({sig}{sep}{CT} ct);");
            let q = common::quote(&func.name, Unicode::Fixed);
            let call = format!("host.{method}({})", self.decoded_args(func, "args"));
            let n = func.params.len();
            let (sync_body, async_body) = if func.ret == Ty::Unit {
                (
                    format!("{call};\n            return {V}.Unit;"),
                    format!(
                        "await host.{method}Async({}{}ct).ConfigureAwait(false);\n            return {V}.Unit;",
                        self.decoded_args(func, "args"),
                        if n == 0 { "" } else { ", " }
                    ),
                )
            } else {
                (
                    format!("return {};", self.enc(&func.ret, &call, 0)),
                    format!(
                        "var reply = await host.{method}Async({}{}ct).ConfigureAwait(false);\n            return {};",
                        self.decoded_args(func, "args"),
                        if n == 0 { "" } else { ", " },
                        self.enc(&func.ret, "reply", 0)
                    ),
                )
            };
            let _ = write!(
                bind,
                "        linker.Bind({q}, args =>\n        {{\n            BindgenRuntime.Arity(args, {n}, {q});\n            {sync_body}\n        }});\n"
            );
            let _ = write!(
                bind_async,
                "        linker.BindAsync({q}, async (args, ct) =>\n        {{\n            BindgenRuntime.Arity(args, {n}, {q});\n            {async_body}\n        }});\n"
            );
        }
        let _ = write!(
            self.out,
            "/// <summary>Implements the <c>{iface}</c> externs. A thrown <c>MorrowHostException</c> fails the call with\n\
             /// a HostError trap, and any other exception cancels the run and propagates. Return\n\
             /// <c>MorrowResult.Err</c> for a guest <c>Err</c>.</summary>\npublic interface {host}\n{{\n{sync}}}\n\n\
             /// <summary>Implements the <c>{iface}</c> externs asynchronously, for <c>CallAsync</c>.</summary>\n\
             public interface {async_host}\n{{\n{asynchronous}}}\n\n"
        );
        let _ = write!(
            self.statics,
            "\n    /// <summary>Bind every <c>{iface}</c> extern on <paramref name=\"linker\"/> to <paramref name=\"host\"/>.</summary>\n    \
             public static void Bind(global::Morrow.Linker linker, {host} host)\n    {{\n{bind}    }}\n\n    \
             /// <summary>Bind every <c>{iface}</c> extern to an asynchronous host; run exports with the <c>Async</c> calls.</summary>\n    \
             public static void BindAsync(global::Morrow.Linker linker, {async_host} host)\n    {{\n{bind_async}    }}\n\n    \
             /// <summary>Verify <paramref name=\"program\"/>, then link it to <paramref name=\"host\"/>.</summary>\n    \
             public static global::Morrow.Instance Instantiate(global::Morrow.Program program, {host} host)\n    {{\n        Verify(program);\n        \
             using var linker = new global::Morrow.Linker();\n        Bind(linker, host);\n        return linker.Instantiate(program);\n    }}\n\n    \
             /// <summary>Verify <paramref name=\"program\"/>, then link it to an asynchronous host.</summary>\n    \
             public static global::Morrow.Instance Instantiate(global::Morrow.Program program, {async_host} host)\n    {{\n        Verify(program);\n        \
             using var linker = new global::Morrow.Linker();\n        BindAsync(linker, host);\n        return linker.Instantiate(program);\n    }}\n"
        );
        for func in &self.model.exports {
            let name = self.namer.claim(&common::to_pascal_case(&func.short));
            let names = Self::params(func);
            let ret = self.cs_ty(&func.ret);
            let sig = self.typed_params(func, &names);
            let args = self.arg_array(func, &names);
            let q = common::quote(&func.name, Unicode::Fixed);
            let doc = func
                .doc
                .clone()
                .unwrap_or_else(|| format!("Call the {} export.", func.name));
            self.statics.push('\n');
            summary(
                &mut self.statics,
                "    ",
                &format!("{doc}\nA trap throws a MorrowTrapException."),
            );
            let _ = write!(
                self.statics,
                "    public static {ret} {name}(global::Morrow.Instance instance, global::Morrow.Vm vm{sig}, global::Morrow.MorrowLimits? limits = null) =>\n        \
                 {};\n\n",
                self.dec(
                    &func.ret,
                    &format!("instance.Call(vm, {q}, {args}, limits).Value"),
                    0
                )
            );
            summary(
                &mut self.statics,
                "    ",
                &format!(
                    "{doc}\nRuns asynchronous host functions; a trap throws a MorrowTrapException."
                ),
            );
            let _ = write!(
                self.statics,
                "    public static async {TASK}<{ret}> {name}Async(global::Morrow.Instance instance, global::Morrow.Vm vm{sig}, global::Morrow.MorrowLimits? limits = null, {CT} ct = default)\n    {{\n        \
                 var outcome = await instance.CallAsync(vm, {q}, {args}, limits, ct: ct).ConfigureAwait(false);\n        return {};\n    }}\n",
                self.dec(&func.ret, "outcome.Value", 0)
            );
        }
    }

    #[allow(clippy::too_many_lines)] // one output template per generated section
    fn stepped(&mut self) {
        let iface = self.model.interface.clone();
        let mut defer = String::new();
        let _ = write!(
            self.out,
            "/// <summary>A pending <c>{iface}</c> extern call of a stepped run.</summary>\npublic abstract class ExternCall\n{{\n    \
             private protected ExternCall() {{ }}\n\n    /// <summary>The qualified extern name.</summary>\n    public abstract string Name {{ get; }}\n"
        );
        let mut decode = String::from(
            "\n    /// <summary>Decode the host call a stepped run stopped at.</summary>\n    public static ExternCall DecodePendingCall(global::Morrow.MorrowHostCall call)\n    {\n        \
             var args = call.Arguments;\n        switch (call.Name)\n        {\n",
        );
        let mut reserved = vec!["Name", self.class.as_str()];
        reserved.extend_from_slice(RESERVED);
        let mut classes = Namer::new(&reserved);
        for func in &self.model.externs {
            let class = classes.claim(&format!("{}Call", common::to_pascal_case(&func.short)));
            let q = common::quote(&func.name, Unicode::Fixed);
            let _ = writeln!(defer, "        linker.Defer({q});");
            let mut namer = Namer::new(&[&class, "Name", "Provide"]);
            let props: Vec<String> = func
                .params
                .iter()
                .map(|p| namer.claim(&common::to_pascal_case(&p.name)))
                .collect();
            let args: Vec<String> = props
                .iter()
                .map(|p| escape(common::to_camel_case(p)))
                .collect();
            let sig: Vec<String> = func
                .params
                .iter()
                .zip(&args)
                .map(|(p, a)| format!("{} {a}", self.cs_ty(&p.ty)))
                .collect();
            let _ = write!(
                self.out,
                "\n    /// <summary>A pending call of <c>{}</c>.</summary>\n    public sealed class {class} : ExternCall\n    {{\n        \
                 internal {class}({})\n        {{\n",
                func.name,
                sig.join(", ")
            );
            for (p, a) in props.iter().zip(&args) {
                let _ = writeln!(self.out, "            {p} = {a};");
            }
            let _ = write!(
                self.out,
                "        }}\n\n        /// <inheritdoc/>\n        public override string Name => {q};\n"
            );
            for (p, param) in props.iter().zip(&func.params) {
                let _ = writeln!(
                    self.out,
                    "        public {} {p} {{ get; }}",
                    self.cs_ty(&param.ty)
                );
            }
            let (reply_param, reply) = if func.ret == Ty::Unit {
                (String::new(), format!("{V}.Unit"))
            } else {
                (
                    format!(", {} reply", self.cs_ty(&func.ret)),
                    self.enc(&func.ret, "reply", 0),
                )
            };
            let _ = write!(
                self.out,
                "\n        /// <summary>Answer the call.</summary>\n        public global::Morrow.StepResult Provide(global::Morrow.Instance instance, global::Morrow.Vm vm{reply_param}, ulong hostFuel = 0) =>\n            \
                 instance.Provide(vm, {reply}, hostFuel);\n    }}\n"
            );
            let _ = write!(
                decode,
                "            case {q}:\n                BindgenRuntime.Arity(args, {}, {q});\n                return new ExternCall.{class}({});\n",
                func.params.len(),
                self.decoded_args(func, "args")
            );
        }
        self.out.push_str("}\n\n");
        let _ = write!(
            self.statics,
            "\n    /// <summary>Declare every <c>{iface}</c> extern deferred, for stepped runs.</summary>\n    \
             public static void Defer(global::Morrow.Linker linker)\n    {{\n{defer}    }}\n\n    \
             /// <summary>Verify <paramref name=\"program\"/>, then link every extern as deferred.</summary>\n    \
             public static global::Morrow.Instance InstantiateDeferred(global::Morrow.Program program)\n    {{\n        Verify(program);\n        \
             using var linker = new global::Morrow.Linker();\n        Defer(linker);\n        return linker.Instantiate(program);\n    }}\n{decode}            \
             default:\n                throw new global::System.InvalidOperationException($\"Extern {{call.Name}} is not part of the {iface} interface.\");\n        }}\n    }}\n"
        );
        for func in &self.model.exports {
            let pascal = common::to_pascal_case(&func.short);
            let start = self.namer.claim(&format!("Start{pascal}"));
            let decode_ret = self.namer.claim(&format!("Decode{pascal}Return"));
            let names = Self::params(func);
            let _ = write!(
                self.statics,
                "\n    /// <summary>Begin a stepped run of the <c>{}</c> export.</summary>\n    \
                 public static global::Morrow.StepResult {start}(global::Morrow.Instance instance, global::Morrow.Vm vm{}, global::Morrow.MorrowLimits? limits = null) =>\n        \
                 instance.Start(vm, {}, {}, limits);\n\n    /// <summary>Decode the value a finished <c>{}</c> run returned.</summary>\n    \
                 public static {} {decode_ret}({V} value) =>\n        {};\n",
                func.name,
                self.typed_params(func, &names),
                common::quote(&func.name, Unicode::Fixed),
                self.arg_array(func, &names),
                func.name,
                self.cs_ty(&func.ret),
                self.dec(&func.ret, "value", 0)
            );
        }
    }
}
