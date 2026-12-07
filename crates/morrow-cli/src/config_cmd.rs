//! `morrow config`: evaluate pure config exports to JSON, YAML, TOML, or KDL, compare two
//! configs semantically, and print a config's JSON Schema. All I/O happens here; evaluation,
//! rendering, diffing, and schema generation live in `morrow::config`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use morrow::{
    CompileLimits, CompileOptions, ConfigError, ConfigFormat, FnSig, HostValue, Limits, Program,
    SourceSet, SymbolKind, TypeRef,
};

use crate::args::{
    ConfigArg, ConfigArgs, ConfigDiffArgs, ConfigEvalArgs, ConfigSchemaArgs, Lib, LimitArgs,
    SchemaOf,
};
use crate::bindgen::param_names;
use crate::commands::{discover, read_text};
use crate::report::{self, Failure, Stream};

pub fn config(args: &ConfigArgs) -> Result<(), Failure> {
    match args {
        ConfigArgs::Eval(a) => eval(a),
        ConfigArgs::Diff(a) => diff(a),
        ConfigArgs::Schema(a) => schema(a),
    }
}

/// A compiled config script with what is needed to report on it.
struct Compiled {
    program: Arc<Program>,
    /// The sources as given (without bundled `std.*`), for the semantic index.
    user_sources: SourceSet,
    /// The compiled sources (with bundled `std.*`), for trap excerpts.
    sources: SourceSet,
    root: String,
    /// The project's `[limits]`, the defaults for `--fuel`, `--memory`, and `--depth`.
    limits: Limits,
}

fn options() -> CompileOptions {
    CompileOptions {
        limits: CompileLimits::default(),
        include_tests: false,
    }
}

fn compile(input: &Path, libs: &[Lib], json: bool) -> Result<Compiled, Failure> {
    let text = read_text(input)?;
    let (user_sources, root, manifest) = discover(input, &text, libs)?;
    let (program, sources) = morrow::compile_with_sources(&user_sources, &root, &options())
        .map_err(|err| {
            report::diagnostics(&err, err.sources(), json, "compile");
            Failure::Reported
        })?;
    Ok(Compiled {
        program,
        user_sources,
        sources,
        root,
        limits: manifest.map_or_else(Limits::default, |m| m.limits),
    })
}

impl Compiled {
    fn signature(&self, export: &str) -> Result<&FnSig, Failure> {
        if let Some((_, func)) = self.program.find_export(export) {
            return Ok(&func.sig);
        }
        let exports: Vec<&str> = self
            .program
            .funcs
            .iter()
            .filter(|f| f.is_export)
            .map(|f| f.name.as_str())
            .collect();
        let available = if exports.is_empty() {
            String::from("the config has no `pub fn` exports")
        } else {
            format!("available exports: {}", exports.join(", "))
        };
        Err(Failure::Error(format!(
            "export `{export}` not found; {available}"
        )))
    }

    /// Source names of `export`'s parameters (`arg0`, `arg1`, ... if they cannot be found).
    fn param_names(&self, export: &str, count: usize) -> Vec<String> {
        if count == 0 {
            return Vec::new();
        }
        let analysis = morrow::analyze(&self.user_sources, &self.root, &options());
        analysis
            .modules
            .iter()
            .find(|m| m.module_name == self.root)
            .and_then(|m| {
                m.symbols
                    .iter()
                    .find(|s| matches!(s.kind, SymbolKind::Function) && s.name == export)
            })
            .and_then(|s| param_names(&s.detail, count))
            .unwrap_or_else(|| (0..count).map(|i| format!("arg{i}")).collect())
    }

    fn type_name(&self, ty: &TypeRef) -> String {
        ty.display_with(&self.program.types)
    }

    /// Decode every `--arg` into the export's parameter types. `Option` parameters that are
    /// not given default to `None`.
    fn arguments(&self, export: &str, given: &[ConfigArg]) -> Result<Vec<HostValue>, Failure> {
        let params = &self.signature(export)?.params;
        let names = self.param_names(export, params.len());
        let mut values: Vec<Option<HostValue>> = vec![None; params.len()];
        for arg in given {
            let Some(idx) = names.iter().position(|name| *name == arg.name) else {
                let known = if names.is_empty() {
                    String::from("it takes no parameters")
                } else {
                    format!("its parameters are {}", names.join(", "))
                };
                return Err(Failure::Error(format!(
                    "export `{export}` has no parameter `{}`; {known}",
                    arg.name
                )));
            };
            let (Some(slot), Some(ty)) = (values.get_mut(idx), params.get(idx)) else {
                continue;
            };
            if slot.is_some() {
                return Err(Failure::Error(format!(
                    "`--arg {}` is given more than once",
                    arg.name
                )));
            }
            let value =
                morrow::parse_typed_json_arg(&self.program, ty, &arg.json).map_err(|err| {
                    Failure::Error(format!(
                        "`--arg {}` is not a valid `{}`: {err}",
                        arg.name,
                        self.type_name(ty)
                    ))
                })?;
            *slot = Some(value);
        }
        values
            .into_iter()
            .zip(params.iter().zip(&names))
            .map(|(value, (ty, name))| match (value, ty) {
                (Some(value), _) => Ok(value),
                (None, TypeRef::Option(_)) => Ok(HostValue::Variant {
                    type_name: String::from("Option"),
                    variant_name: String::from("None"),
                    fields: Vec::new(),
                }),
                (None, _) => Err(Failure::Error(format!(
                    "missing `--arg {name}=<json>` for parameter `{name}: {}` of `{export}`",
                    self.type_name(ty)
                ))),
            })
            .collect()
    }

    /// Run the pure `export` and return its value with its (unwrapped) type.
    fn evaluate(
        &self,
        export: &str,
        given: &[ConfigArg],
        limits: LimitArgs,
        json: bool,
    ) -> Result<(HostValue, TypeRef), Failure> {
        let args = self.arguments(export, given)?;
        let limits = limits.resolve(self.limits);
        match morrow::eval_pure_value(&self.program, export, &args, limits) {
            Ok(outcome) => {
                let ty = morrow::export_output_type(&self.program, export)
                    .ok_or_else(|| Failure::Error(format!("export `{export}` not found")))?;
                Ok((outcome.value, ty))
            }
            Err(ConfigError::Trap(trap)) => {
                if json {
                    report::stdout(&report::trap_json(&trap))?;
                } else {
                    report::stderr(&report::render_trap(
                        &trap,
                        Some(&self.sources),
                        Stream::Stderr,
                    ));
                }
                Err(Failure::Reported)
            }
            Err(err @ ConfigError::ImpureExport { .. }) => Err(Failure::Error(format!(
                "{err}; `morrow config` evaluates only exports that reach no `extern fn`"
            ))),
            Err(err) => Err(config_failure(&err)),
        }
    }
}

fn config_failure(err: &ConfigError) -> Failure {
    Failure::Error(err.to_string())
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

// ----- eval -------------------------------------------------------------------------------

fn eval(a: &ConfigEvalArgs) -> Result<(), Failure> {
    let compiled = compile(&a.input, &a.libs, false)?;
    let (value, ty) = compiled.evaluate(&a.export, &a.args, a.limits, false)?;
    let program = &compiled.program;
    let mut text =
        morrow::format_value(program, &ty, &value, a.format).map_err(|e| config_failure(&e))?;
    let canonical =
        morrow::value_to_typed_json(program, &ty, &value).map_err(|e| config_failure(&e))?;
    let sha = morrow_core::sha256::sha256_hex(canonical.as_bytes());
    if a.stamp
        && let Some(prefix) = a.format.comment_prefix()
    {
        text = format!(
            "{prefix} morrow: sha256={sha} source={}\n{text}",
            file_name(&a.input)
        );
    }
    if let Some(path) = &a.check {
        return check(path, &text, a.format, &canonical, &sha);
    }
    a.output
        .as_ref()
        .map_or_else(|| report::stdout(&text), |path| write_atomic(path, &text))
}

/// The digest in a `morrow: sha256=<hex>` stamp on the first line of `text`, if any.
fn stamped_sha(text: &str) -> Option<&str> {
    let first = text.lines().next()?;
    let (_, rest) = first.split_once(" morrow: sha256=")?;
    rest.split_whitespace().next()
}

/// `--check`: succeed only when `path` holds exactly `rendered`.
fn check(
    path: &Path,
    rendered: &str,
    format: ConfigFormat,
    canonical: &str,
    sha: &str,
) -> Result<(), Failure> {
    let shown = path.display();
    let existing = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            report::stderr(&format!(
                "error: `{shown}` does not exist\n  \
                 = help: generate it by running the same command with `-o {shown}` instead of \
                 `--check {shown}`\n"
            ));
            return Err(Failure::Reported);
        }
        Err(err) => return Err(Failure::Error(format!("cannot read `{shown}`: {err}"))),
    };
    if existing == rendered.as_bytes() {
        return Ok(());
    }
    let mut message = format!("error: `{shown}` is stale: it differs from the config's output\n");
    let existing = String::from_utf8_lossy(&existing);
    match format {
        ConfigFormat::Json | ConfigFormat::JsonPretty => {
            match morrow::diff_json(&existing, canonical) {
                Ok(diff) if diff.is_empty() => message
                    .push_str("note: the values are identical; only the formatting differs\n"),
                Ok(diff) => message.push_str(&diff.render_text()),
                Err(_) => message.push_str("note: the file on disk is not valid JSON\n"),
            }
        }
        ConfigFormat::Yaml | ConfigFormat::Toml | ConfigFormat::Kdl => {
            match stamped_sha(&existing) {
                Some(old) if old == sha => message.push_str(
                    "note: the stamped value digest matches; only the formatting differs\n",
                ),
                Some(old) => {
                    let _ = writeln!(message, "note: the value changed: sha256 {old} -> {sha}");
                }
                None => {}
            }
        }
    }
    let _ = writeln!(
        message,
        "  = help: regenerate it by running the same command with `-o {shown}` instead of \
         `--check {shown}`"
    );
    report::stderr(&message);
    Err(Failure::Reported)
}

/// Write `text` to a temporary sibling of `path`, then rename it into place, so readers
/// never see a half-written config.
fn write_atomic(path: &Path, text: &str) -> Result<(), Failure> {
    let shown = path.display();
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            Failure::Error(format!("cannot create `{}`: {err}", parent.display()))
        })?;
    }
    let Some(name) = path.file_name() else {
        return Err(Failure::Error(format!("`{shown}` is not a file path")));
    };
    let mut tmp_name = OsString::from(".");
    tmp_name.push(name);
    tmp_name.push(format!(".morrow-tmp-{}", std::process::id()));
    let tmp = path.with_file_name(tmp_name);
    fs::write(&tmp, text)
        .map_err(|err| Failure::Error(format!("cannot write `{}`: {err}", tmp.display())))?;
    fs::rename(&tmp, path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        Failure::Error(format!("cannot write `{shown}`: {err}"))
    })
}

// ----- diff -------------------------------------------------------------------------------

fn canonical_json(input: &Path, a: &ConfigDiffArgs) -> Result<String, Failure> {
    let compiled = compile(input, &a.libs, a.json)?;
    let (value, ty) = compiled.evaluate(&a.export, &a.args, a.limits, a.json)?;
    morrow::value_to_typed_json(&compiled.program, &ty, &value).map_err(|e| config_failure(&e))
}

fn diff(a: &ConfigDiffArgs) -> Result<(), Failure> {
    let old = canonical_json(&a.old, a)?;
    let new = canonical_json(&a.new, a)?;
    let diff = morrow::diff_json(&old, &new).map_err(|e| config_failure(&e))?;
    if a.json {
        let mut text = diff.to_json();
        text.push('\n');
        report::stdout(&text)?;
    } else {
        report::stdout(&diff.render_text())?;
    }
    if a.exit_code && !diff.is_empty() {
        Err(Failure::Reported)
    } else {
        Ok(())
    }
}

// ----- schema -----------------------------------------------------------------------------

fn schema(a: &ConfigSchemaArgs) -> Result<(), Failure> {
    let compiled = compile(&a.input, &a.libs, false)?;
    let sig = compiled.signature(&a.export)?;
    let program = &compiled.program;
    let title = format!("{}.{}", compiled.root, a.export);
    let text = match a.of {
        SchemaOf::Output => {
            let ty = morrow::export_output_type(program, &a.export).unwrap_or(TypeRef::Unit);
            morrow::json_schema_for_type(program, &ty, Some(&title))
        }
        SchemaOf::Input => {
            let names = compiled.param_names(&a.export, sig.params.len());
            let params: Vec<(String, TypeRef)> =
                names.into_iter().zip(sig.params.iter().cloned()).collect();
            morrow::json_schema_for_params(program, &params, Some(&format!("{title} arguments")))
        }
    };
    report::stdout(&text)
}
