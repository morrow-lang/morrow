//! Canonical Morrow literals for host values, and regression tests generated from recorded
//! transcripts.
//!
//! [`mr_literal`] prints any [`HostValue`] as valid Morrow source: every record field is
//! spelled out by name (never left to a default), enum variants are fully qualified
//! (`mcp_tools.PostReplyInputVisibility::Internal`), strings use Morrow's `\u{...}` escapes,
//! and `i64::MIN` prints as `(-9223372036854775807 - 1)`.
//!
//! [`test_from_transcript`] turns one recorded production run into a `test` block: every
//! extern the run called gets a `mock` that asserts the recorded arguments and returns the
//! recorded reply, and the body asserts the export returns the recorded value. Append it to
//! the module with [`append_test_to_module`] and the run becomes a permanent regression test.

use std::fmt::{self, Write as _};

use morrow_bytecode::Program;
use morrow_core::{
    ExternSig, HostValue, MapKey, TypeDef, TypeRef, TypeTable, format_float_canonical,
};

use crate::transcript::{RecordedCall, RecordedOutcome, Transcript};

/// Deepest value nesting the printer follows.
const MAX_LITERAL_DEPTH: usize = 256;

/// Name of the trailing per-extern call ordinal parameter of a generated mock.
pub const CALL_ORDINAL_PARAM: &str = "__call_idx";

/// Why a literal or test could not be generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TestGenError {
    /// The transcript's export is not a `pub fn` of the program.
    ExportNotFound(String),
    /// A recorded call names an extern the program does not declare.
    ExternNotFound(String),
    /// A recorded host call failed with a `HostError`; a mock cannot reproduce that trap.
    UnsupportedHostErrorTrap {
        call_index: usize,
        extern_name: String,
        message: String,
    },
    /// The transcript has more host calls than [`TestGenOptions::max_calls`].
    TooManyCalls { count: usize, max: usize },
    /// A value cannot be printed as a Morrow literal of its type.
    UnsupportedType(String),
    /// The recorded run trapped; only runs that returned a value become tests.
    TrapOutcome { kind: String, message: String },
}

impl fmt::Display for TestGenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExportNotFound(name) => write!(f, "export `{name}` not found in program"),
            Self::ExternNotFound(name) => write!(f, "extern `{name}` not found in program"),
            Self::UnsupportedHostErrorTrap {
                call_index,
                extern_name,
                message,
            } => write!(
                f,
                "host call #{call_index} to `{extern_name}` failed with a host error \
                 ({message}); a mock cannot reproduce a host error trap"
            ),
            Self::TooManyCalls { count, max } => write!(
                f,
                "transcript has {count} host calls, more than the limit of {max}"
            ),
            Self::UnsupportedType(msg) => write!(f, "unsupported value: {msg}"),
            Self::TrapOutcome { kind, message } => write!(
                f,
                "the recorded run trapped ({kind}: {message}); only runs that return a value \
                 can become tests"
            ),
        }
    }
}

impl std::error::Error for TestGenError {}

// -------------------------------------------------------------------------------------------
// Literals
// -------------------------------------------------------------------------------------------

/// Morrow string literal for `s`, escaping `\\`, `"`, `\n`, `\r`, `\t`, `\0`, and every other
/// control character as `\u{HEX}`.
pub fn string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len().saturating_add(2));
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn int_literal(n: i64) -> String {
    if n == i64::MIN {
        String::from("(-9223372036854775807 - 1)")
    } else {
        n.to_string()
    }
}

/// How a nominal type is spelled in source: `mod.Name` for a type of module `mod` (or of
/// `a.mod`, imported under its last segment), and `Name` (or `prefix.Name`) for a root type.
fn source_type_name(qualified: &str, module_prefix: Option<&str>) -> String {
    match qualified.rsplit_once('.') {
        Some((module, name)) => {
            let binding = module.rsplit('.').next().unwrap_or(module);
            format!("{binding}.{name}")
        }
        None => match module_prefix {
            Some(prefix) if !prefix.is_empty() => format!("{prefix}.{qualified}"),
            _ => String::from(qualified),
        },
    }
}

struct Printer<'t> {
    types: &'t TypeTable,
    module_prefix: Option<&'t str>,
    /// Never fail: print what the value says when the table or type disagrees.
    lenient: bool,
}

impl Printer<'_> {
    fn mismatch(&self, value: &HostValue, ty: &TypeRef) -> TestGenError {
        let mut shown = value.format_canonical();
        if shown.chars().count() > 80 {
            shown = shown.chars().take(79).collect();
            shown.push('…');
        }
        TestGenError::UnsupportedType(format!(
            "value {shown} does not match type {}",
            ty.display_with(self.types)
        ))
    }

    fn write(
        &self,
        out: &mut String,
        value: &HostValue,
        ty: Option<&TypeRef>,
        depth: usize,
    ) -> Result<(), TestGenError> {
        if depth > MAX_LITERAL_DEPTH {
            return Err(TestGenError::UnsupportedType(String::from(
                "value nests too deeply",
            )));
        }
        let next = depth.saturating_add(1);
        // In strict mode, the expected type must match the value's kind.
        let ty = match (ty, value) {
            (None, _) => None,
            (Some(t), _) if self.lenient && !kind_matches(t, value) => None,
            (Some(t), _) if !kind_matches(t, value) => return Err(self.mismatch(value, t)),
            (Some(t), _) => Some(t),
        };
        match value {
            HostValue::Unit => out.push_str("()"),
            HostValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            HostValue::Int(n) => out.push_str(&int_literal(*n)),
            HostValue::Float(f) => {
                if !f.is_finite() && !self.lenient {
                    return Err(TestGenError::UnsupportedType(String::from(
                        "non-finite float",
                    )));
                }
                out.push_str(&format_float_canonical(*f));
            }
            HostValue::String(s) => out.push_str(&string_literal(s)),
            HostValue::List(items) => {
                let inner = match ty {
                    Some(TypeRef::List(inner)) => Some(inner.as_ref()),
                    _ => None,
                };
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.write(out, item, inner, next)?;
                }
                out.push(']');
            }
            HostValue::Map(entries) => {
                let inner = match ty {
                    Some(TypeRef::Map(_, inner)) => Some(inner.as_ref()),
                    _ => None,
                };
                if entries.is_empty() {
                    out.push_str("[:]");
                    return Ok(());
                }
                out.push('[');
                for (i, (key, val)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match key {
                        MapKey::Int(n) => out.push_str(&int_literal(*n)),
                        MapKey::String(s) => out.push_str(&string_literal(s)),
                    }
                    out.push_str(": ");
                    self.write(out, val, inner, next)?;
                }
                out.push(']');
            }
            HostValue::Record { type_name, fields } => {
                self.write_record(out, type_name, fields, ty, next)?;
            }
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            } => self.write_variant(out, type_name, variant_name, fields, ty, next)?,
        }
        Ok(())
    }

    fn write_record(
        &self,
        out: &mut String,
        type_name: &str,
        fields: &[HostValue],
        ty: Option<&TypeRef>,
        next: usize,
    ) -> Result<(), TestGenError> {
        let def = match ty {
            Some(TypeRef::Record(id)) => self.types.get(*id),
            _ => self.types.find_by_name(type_name).map(|(_, def)| def),
        };
        let defs = match def {
            Some(TypeDef::Record { name, fields: defs })
                if name == type_name && defs.len() == fields.len() =>
            {
                Some(defs)
            }
            _ => None,
        };
        out.push_str(&source_type_name(type_name, self.module_prefix));
        out.push('(');
        match defs {
            Some(defs) => {
                for (i, (def, field)) in defs.iter().zip(fields).enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&def.name);
                    out.push_str(": ");
                    self.write(out, field, Some(&def.ty), next)?;
                }
            }
            None if self.lenient => {
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    self.write(out, field, None, next)?;
                }
            }
            None => {
                return Err(TestGenError::UnsupportedType(format!(
                    "record `{type_name}` with {} fields is not described by the type table",
                    fields.len()
                )));
            }
        }
        out.push(')');
        Ok(())
    }

    fn write_variant(
        &self,
        out: &mut String,
        type_name: &str,
        variant_name: &str,
        fields: &[HostValue],
        ty: Option<&TypeRef>,
        next: usize,
    ) -> Result<(), TestGenError> {
        let payload_types: Option<Vec<&TypeRef>> = match (type_name, ty) {
            ("Option", Some(TypeRef::Option(inner))) => Some(vec![inner.as_ref()]),
            ("Result", Some(TypeRef::Result(ok, err))) => match variant_name {
                "Ok" => Some(vec![ok.as_ref()]),
                _ => Some(vec![err.as_ref()]),
            },
            ("Option" | "Result", _) => None,
            (_, ty) => {
                let def = match ty {
                    Some(TypeRef::Enum(id)) => self.types.get(*id),
                    _ => self.types.find_by_name(type_name).map(|(_, def)| def),
                };
                match def {
                    Some(TypeDef::Enum { name, variants }) if name == type_name => variants
                        .iter()
                        .find(|v| v.name == variant_name && v.payload.len() == fields.len())
                        .map(|v| v.payload.iter().collect()),
                    _ => None,
                }
            }
        };
        let builtin = matches!(
            (type_name, variant_name, fields.len()),
            ("Option", "Some", 1) | ("Option", "None", 0) | ("Result", "Ok" | "Err", 1)
        );
        if !self.lenient {
            let known = if type_name == "Option" || type_name == "Result" {
                builtin
            } else {
                payload_types.is_some()
            };
            let fits = match ty {
                Some(TypeRef::Option(_)) => type_name == "Option",
                Some(TypeRef::Result(_, _)) => type_name == "Result",
                Some(TypeRef::Enum(_)) => type_name != "Option" && type_name != "Result",
                _ => true,
            };
            if !fits && let Some(ty) = ty {
                return Err(self.mismatch(&variant_value(type_name, variant_name, fields), ty));
            }
            if !known {
                return Err(TestGenError::UnsupportedType(format!(
                    "variant `{type_name}::{variant_name}` with {} payload values is not \
                     described by the type table",
                    fields.len()
                )));
            }
        }
        if !builtin {
            out.push_str(&source_type_name(type_name, self.module_prefix));
            out.push_str("::");
        }
        out.push_str(variant_name);
        if !fields.is_empty() {
            out.push('(');
            for (i, field) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let ty = payload_types.as_ref().and_then(|t| t.get(i)).copied();
                self.write(out, field, ty, next)?;
            }
            out.push(')');
        }
        Ok(())
    }
}

fn variant_value(type_name: &str, variant_name: &str, fields: &[HostValue]) -> HostValue {
    HostValue::Variant {
        type_name: String::from(type_name),
        variant_name: String::from(variant_name),
        fields: fields.to_vec(),
    }
}

/// Whether `value` has the shape `ty` expects (nominal names are checked by the printer).
const fn kind_matches(ty: &TypeRef, value: &HostValue) -> bool {
    matches!(
        (ty, value),
        (TypeRef::Unit, HostValue::Unit)
            | (TypeRef::Bool, HostValue::Bool(_))
            | (TypeRef::Int, HostValue::Int(_))
            | (TypeRef::Float, HostValue::Float(_))
            | (TypeRef::String, HostValue::String(_))
            | (TypeRef::List(_), HostValue::List(_))
            | (TypeRef::Map(_, _), HostValue::Map(_))
            | (TypeRef::Record(_), HostValue::Record { .. })
            | (
                TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_),
                HostValue::Variant { .. }
            )
    )
}

/// Print `value` of type `ty` as a canonical Morrow literal.
///
/// Records list every field by name; nominal types are spelled `mod.Type` (a root-module type
/// is spelled `Type`, or `prefix.Type` when `module_prefix` is given, for code that lives in
/// another module). Empty lists and maps print as `[]` and `[:]`, so the literal needs a typed
/// context such as an argument, field, or `assert_eq` against a typed value.
pub fn mr_literal(
    value: &HostValue,
    ty: &TypeRef,
    types: &TypeTable,
    module_prefix: Option<&str>,
) -> Result<String, TestGenError> {
    let printer = Printer {
        types,
        module_prefix,
        lenient: false,
    };
    let mut out = String::new();
    printer.write(&mut out, value, Some(ty), 0)?;
    Ok(out)
}

/// Print `value` as a canonical Morrow literal, reading record field names from `types` by
/// each value's own type name.
pub fn mr_value_literal(value: &HostValue, types: &TypeTable) -> Result<String, TestGenError> {
    let printer = Printer {
        types,
        module_prefix: None,
        lenient: false,
    };
    let mut out = String::new();
    printer.write(&mut out, value, None, 0)?;
    Ok(out)
}

/// Morrow-style rendering for messages: like [`mr_value_literal`], but records the table does
/// not describe print their fields positionally instead of failing.
pub fn display_value(value: &HostValue, types: &TypeTable) -> String {
    let printer = Printer {
        types,
        module_prefix: None,
        lenient: true,
    };
    let mut out = String::new();
    match printer.write(&mut out, value, None, 0) {
        Ok(()) => out,
        Err(_) => value.format_canonical(),
    }
}

// -------------------------------------------------------------------------------------------
// Test generation
// -------------------------------------------------------------------------------------------

/// Options for [`test_from_transcript`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestGenOptions {
    /// Name of the generated `test` block; empty derives one from the export.
    pub test_name: String,
    /// Assert each mock's arguments against the recorded ones.
    pub include_call_assertions: bool,
    /// Most recorded host calls accepted.
    pub max_calls: usize,
}

impl Default for TestGenOptions {
    fn default() -> Self {
        Self {
            test_name: String::new(),
            include_call_assertions: true,
            max_calls: 256,
        }
    }
}

/// A generated regression test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedTest {
    pub test_name: String,
    /// The `test "..." { ... }` block, ending in a newline.
    pub source: String,
    /// Some mock takes the trailing `__call_idx: Int` ordinal parameter, so the test needs a
    /// runner that passes per-extern call ordinals.
    pub uses_call_ordinals: bool,
    /// Ways the test is weaker than the recorded run, or assumptions it makes.
    pub warnings: Vec<String>,
}

/// One extern's recorded calls, in call order.
struct CallGroup<'t> {
    extern_name: &'t str,
    calls: Vec<&'t RecordedCall>,
}

fn group_calls(calls: &[RecordedCall]) -> Vec<CallGroup<'_>> {
    let mut groups: Vec<CallGroup<'_>> = Vec::new();
    for call in calls {
        match groups
            .iter_mut()
            .find(|g| g.extern_name == call.extern_name)
        {
            Some(group) => group.calls.push(call),
            None => groups.push(CallGroup {
                extern_name: &call.extern_name,
                calls: vec![call],
            }),
        }
    }
    groups
}

/// How a qualified extern or function name is spelled from the root module.
fn source_fn_name(qualified: &str) -> String {
    source_type_name(qualified, None)
}

/// Generate a `test` block that replays `transcript` against `program` with mocks.
///
/// Rejects runs that trapped and runs whose host calls failed with a host error, rather than
/// generating a weaker test. An extern called once (or always with the same arguments and
/// reply) gets a plain mock; an extern called several times with different arguments or
/// replies gets a mock with a trailing `__call_idx: Int` parameter that matches on the
/// per-extern call ordinal.
pub fn test_from_transcript(
    program: &Program,
    transcript: &Transcript,
    options: &TestGenOptions,
) -> Result<GeneratedTest, TestGenError> {
    let expected = match &transcript.outcome {
        RecordedOutcome::Value(value) => value,
        RecordedOutcome::Trap { kind, message } => {
            return Err(TestGenError::TrapOutcome {
                kind: kind.to_string(),
                message: message.clone(),
            });
        }
    };
    for (call_index, call) in transcript.calls.iter().enumerate() {
        if let Err(message) = &call.reply {
            return Err(TestGenError::UnsupportedHostErrorTrap {
                call_index,
                extern_name: call.extern_name.clone(),
                message: message.clone(),
            });
        }
    }
    if transcript.calls.len() > options.max_calls {
        return Err(TestGenError::TooManyCalls {
            count: transcript.calls.len(),
            max: options.max_calls,
        });
    }
    let Some((_, export)) = program.find_export(&transcript.export) else {
        return Err(TestGenError::ExportNotFound(transcript.export.clone()));
    };
    if export.sig.params.len() != transcript.args.len() {
        return Err(TestGenError::UnsupportedType(format!(
            "export `{}` takes {} arguments but the transcript has {}",
            transcript.export,
            export.sig.params.len(),
            transcript.args.len()
        )));
    }
    let types = &program.types;
    let lit = |value: &HostValue, ty: &TypeRef| mr_literal(value, ty, types, None);

    let test_name = if options.test_name.is_empty() {
        format!("{} replays a recorded run", transcript.export)
    } else {
        options.test_name.clone()
    };
    let mut warnings = Vec::new();
    let mut uses_call_ordinals = false;
    let mut src = String::new();
    let _ = writeln!(src, "test {} {{", string_literal(&test_name));

    for group in group_calls(&transcript.calls) {
        let Some(ext) = program
            .externs
            .iter()
            .find(|e| e.qualified_name == group.extern_name)
        else {
            return Err(TestGenError::ExternNotFound(group.extern_name.to_owned()));
        };
        if group.extern_name.matches('.').count() > 1 {
            warnings.push(format!(
                "mock for `{}` assumes its module is imported under its last segment",
                group.extern_name
            ));
        }
        let ordinal = needs_ordinal(&group);
        uses_call_ordinals |= ordinal;
        write_mock(&mut src, ext, &group, ordinal, options, &lit)?;
    }

    let mut call_args = String::new();
    for (i, (arg, ty)) in transcript.args.iter().zip(&export.sig.params).enumerate() {
        if i > 0 {
            call_args.push_str(", ");
        }
        call_args.push_str(&lit(arg, ty)?);
    }
    let _ = writeln!(
        src,
        "    assert_eq({}({call_args}), {})",
        source_fn_name(&transcript.export),
        lit(expected, &export.sig.ret)?
    );
    src.push_str("}\n");

    if transcript.calls.iter().any(|c| c.host_fuel > 0) {
        warnings.push(String::from(
            "extra fuel the recorded host charged is not reproduced by the mocks",
        ));
    }
    if uses_call_ordinals {
        warnings.push(String::from(
            "mocks with `__call_idx` need a test runner that passes per-extern call ordinals",
        ));
    }
    Ok(GeneratedTest {
        test_name,
        source: src,
        uses_call_ordinals,
        warnings,
    })
}

/// Whether the group's calls differ in arguments or reply, so a mock must tell them apart.
fn needs_ordinal(group: &CallGroup<'_>) -> bool {
    let mut calls = group.calls.iter();
    let Some(first) = calls.next() else {
        return false;
    };
    calls.any(|c| c.args != first.args || c.reply != first.reply)
}

fn write_mock(
    src: &mut String,
    ext: &ExternSig,
    group: &CallGroup<'_>,
    ordinal: bool,
    options: &TestGenOptions,
    lit: &dyn Fn(&HostValue, &TypeRef) -> Result<String, TestGenError>,
) -> Result<(), TestGenError> {
    let params = &ext.sig.params;
    let mut names: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
    if ordinal {
        names.push(format!("{CALL_ORDINAL_PARAM}: Int"));
    }
    let _ = write!(
        src,
        "    mock {} = |{}| ",
        source_fn_name(&ext.qualified_name),
        names.join(", ")
    );

    // Body of one recorded call: argument assertions, then the reply.
    let call_body = |call: &RecordedCall| -> Result<(Vec<String>, String), TestGenError> {
        let mut asserts = Vec::new();
        if options.include_call_assertions {
            if call.args.len() != params.len() {
                return Err(TestGenError::UnsupportedType(format!(
                    "call to `{}` recorded {} arguments but the extern takes {}",
                    ext.qualified_name,
                    call.args.len(),
                    params.len()
                )));
            }
            for (i, (arg, ty)) in call.args.iter().zip(params).enumerate() {
                asserts.push(format!("assert_eq(a{i}, {})", lit(arg, ty)?));
            }
        }
        let reply = match &call.reply {
            Ok(value) => lit(value, &ext.sig.ret)?,
            Err(message) => {
                return Err(TestGenError::UnsupportedType(format!(
                    "host error reply `{message}`"
                )));
            }
        };
        Ok((asserts, reply))
    };

    if !ordinal {
        let Some(call) = group.calls.first() else {
            src.push_str("()\n");
            return Ok(());
        };
        let (asserts, reply) = call_body(call)?;
        if asserts.is_empty() {
            let _ = writeln!(src, "{reply}");
        } else {
            src.push_str("{\n");
            for a in &asserts {
                let _ = writeln!(src, "        {a}");
            }
            let _ = writeln!(src, "        {reply}\n    }}");
        }
        return Ok(());
    }

    let _ = writeln!(src, "match {CALL_ORDINAL_PARAM} {{");
    let mut last_reply = String::new();
    for (i, call) in group.calls.iter().enumerate() {
        let (asserts, reply) = call_body(call)?;
        let _ = writeln!(src, "        {i} => {{");
        for a in &asserts {
            let _ = writeln!(src, "            {a}");
        }
        let _ = writeln!(src, "            {reply}\n        }}");
        last_reply = reply;
    }
    // A call beyond the recorded ones fails the test; the reply only satisfies the type.
    let _ = writeln!(
        src,
        "        _ => {{\n            assert({CALL_ORDINAL_PARAM} < {})\n            {last_reply}\n        }}\n    }}",
        group.calls.len()
    );
    Ok(())
}

/// Append `generated` to `module_source`, separated by one blank line, ending in a newline.
pub fn append_test_to_module(module_source: &str, generated: &GeneratedTest) -> String {
    let mut out = String::from(module_source.trim_end());
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(generated.source.trim_end());
    out.push('\n');
    out
}
