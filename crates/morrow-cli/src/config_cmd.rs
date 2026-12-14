//! `morrow config`: evaluate pure config exports to JSON, YAML, TOML, or KDL, compare two
//! configs semantically, print a config's JSON Schema, and explain where a strictly composed
//! input value came from. All I/O happens here; evaluation, composition, rendering, diffing,
//! and schema generation live in `morrow::config`.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read as _};
use std::path::Path;
use std::sync::Arc;

use morrow::config::{ComposeOptions, ConfigInput, ConfigLayer, ConfigProgram};
use morrow::{
    CompileLimits, CompileOptions, ConfigError, ConfigFormat, FnSig, HostValue, Limits, Program,
    SourceSet, SymbolKind, TypeRef,
};

use crate::args::{
    ConfigArg, ConfigArgs, ConfigCompose, ConfigDiffArgs, ConfigEvalArgs, ConfigExplainArgs,
    ConfigSchemaArgs, Lib, LimitArgs, SchemaOf,
};
use crate::bindgen::param_names;
use crate::commands::{discover, read_text};
use crate::report::{self, Failure, Stream};

pub fn config(args: &ConfigArgs) -> Result<(), Failure> {
    match args {
        ConfigArgs::Eval(a) => eval(a),
        ConfigArgs::Diff(a) => diff(a),
        ConfigArgs::Schema(a) => schema(a),
        ConfigArgs::Explain(a) => explain(a),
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

/// The signature of `export`, or an error naming the exports there are.
fn export_signature<'p>(program: &'p Program, export: &str) -> Result<&'p FnSig, Failure> {
    if let Some((_, func)) = program.find_export(export) {
        return Ok(&func.sig);
    }
    let exports: Vec<&str> = program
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

/// Run the pure `export` and return its value with its (unwrapped) type. A trap is reported
/// against `sources` (as JSON on stdout when `json`).
fn run_pure(
    program: &Arc<Program>,
    sources: &SourceSet,
    export: &str,
    args: &[HostValue],
    limits: Limits,
    json: bool,
) -> Result<(HostValue, TypeRef), Failure> {
    match morrow::eval_pure_value(program, export, args, limits) {
        Ok(outcome) => {
            let ty = morrow::export_output_type(program, export)
                .ok_or_else(|| Failure::Error(format!("export `{export}` not found")))?;
            Ok((outcome.value, ty))
        }
        Err(ConfigError::Trap(trap)) => {
            if json {
                report::stdout(&report::trap_json(&trap))?;
            } else {
                report::stderr(&report::render_trap(&trap, Some(sources), Stream::Stderr));
            }
            Err(Failure::Reported)
        }
        Err(err @ ConfigError::ImpureExport { .. }) => Err(Failure::Error(format!(
            "{err}; `morrow config` evaluates only exports that reach no `extern fn`"
        ))),
        Err(err) => Err(config_failure(&err)),
    }
}

impl Compiled {
    fn signature(&self, export: &str) -> Result<&FnSig, Failure> {
        export_signature(&self.program, export)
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
        run_pure(
            &self.program,
            &self.sources,
            export,
            &args,
            limits.resolve(self.limits),
            json,
        )
    }
}

// ----- strict composition -----------------------------------------------------------------

/// Most bytes the `--layer` files and `--arg` values of one command may hold together.
const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;

/// Name of the final layer built from every `--arg`.
const ARG_LAYER: &str = "--arg";

/// A config compiled for strict input composition.
struct Strict {
    config: ConfigProgram,
    /// The project's `[limits]`, the defaults for `--fuel`, `--memory`, and `--depth`.
    limits: Limits,
}

fn compile_strict(input: &Path, libs: &[Lib], json: bool) -> Result<Strict, Failure> {
    let text = read_text(input)?;
    let (user_sources, root, manifest) = discover(input, &text, libs)?;
    let config = ConfigProgram::compile(&user_sources, &root, &options()).map_err(|err| {
        report::diagnostics(&err, err.sources(), json, "compile");
        Failure::Reported
    })?;
    Ok(Strict {
        config,
        limits: manifest.map_or_else(Limits::default, |m| m.limits),
    })
}

impl Strict {
    /// Compose `export`'s arguments from `layers`, explaining `explain` when given.
    fn compose(
        &self,
        export: &str,
        layers: &Layers,
        compose: &ConfigCompose,
        explain: Option<&str>,
    ) -> Result<ConfigInput, Failure> {
        export_signature(self.config.program(), export)?;
        let layers = layers.as_layers();
        let mut options = ComposeOptions::default().deny_conflicts(compose.deny_conflicts);
        options.explain = explain;
        self.config
            .compose(export, &layers, options)
            .map_err(|err| Failure::Error(err.to_string()))
    }

    /// Run `export` on composed arguments, which enforces the config's contracts.
    fn evaluate(
        &self,
        export: &str,
        args: &[HostValue],
        limits: LimitArgs,
        json: bool,
    ) -> Result<(HostValue, TypeRef), Failure> {
        run_pure(
            self.config.program(),
            self.config.sources(),
            export,
            args,
            limits.resolve(self.limits),
            json,
        )
    }
}

/// How a layer file is written, from its extension. Anything else is read as JSON.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LayerFormat {
    Json,
    Toml,
    Yaml,
    Kdl,
}

impl LayerFormat {
    fn of(path: &Path) -> Self {
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        if ext.eq_ignore_ascii_case("toml") {
            Self::Toml
        } else if ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml") {
            Self::Yaml
        } else if ext.eq_ignore_ascii_case("kdl") {
            Self::Kdl
        } else {
            Self::Json
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Kdl => "KDL",
        }
    }

    /// A pure guest module whose `convert` export turns this format into JSON with the
    /// bundled `std.*` parser, so untrusted layer text is parsed inside the metered VM.
    const fn adapter(self) -> &'static str {
        match self {
            Self::Json => "pub fn convert(text: String) -> String { text }\n",
            Self::Toml => {
                "import std.toml\n\npub fn convert(text: String) -> Result<String, String> {\n    \
                 toml.to_json(text).map_err(|e| f\"line {e.line}: {e.message}\")\n}\n"
            }
            Self::Yaml => {
                "import std.yaml\n\npub fn convert(text: String) -> Result<String, String> {\n    \
                 yaml.to_json(text)\n}\n"
            }
            Self::Kdl => {
                "import std.kdl\n\npub fn convert(text: String) -> Result<String, String> {\n    \
                 kdl.to_json(text)\n}\n"
            }
        }
    }
}

/// Converts non-JSON layers, compiling each format's adapter once.
struct Adapters {
    limits: Limits,
    compiled: Vec<(LayerFormat, Arc<Program>)>,
}

impl Adapters {
    fn program(&mut self, format: LayerFormat) -> Result<Arc<Program>, Failure> {
        if let Some((_, program)) = self.compiled.iter().find(|(f, _)| *f == format) {
            return Ok(Arc::clone(program));
        }
        let internal = |err: &dyn std::fmt::Display| {
            Failure::Error(format!(
                "internal error: cannot build the {} layer adapter: {err}",
                format.name()
            ))
        };
        let mut sources = SourceSet::new();
        sources
            .add("layer_adapter", format.adapter())
            .map_err(|err| internal(&err))?;
        let (program, _) = morrow::compile_with_sources(&sources, "layer_adapter", &options())
            .map_err(|err| internal(&err))?;
        self.compiled.push((format, Arc::clone(&program)));
        Ok(program)
    }

    /// The JSON text of the layer `path` holds, run under the caller's limits.
    fn convert(
        &mut self,
        path: &Path,
        format: LayerFormat,
        text: String,
    ) -> Result<String, Failure> {
        if format == LayerFormat::Json {
            return Ok(text);
        }
        let program = self.program(format)?;
        let failed = |err: &dyn std::fmt::Display| {
            Failure::Error(format!(
                "cannot read layer `{}` as {}: {err}",
                path.display(),
                format.name()
            ))
        };
        let outcome = match morrow::eval_pure_value(
            &program,
            "convert",
            &[HostValue::String(text)],
            self.limits,
        ) {
            Ok(outcome) => outcome,
            Err(ConfigError::Domain(message)) => return Err(failed(&message)),
            Err(err) => return Err(failed(&err)),
        };
        match outcome.value {
            HostValue::String(json) => Ok(json),
            _ => Err(failed(&"the adapter did not return a string")),
        }
    }
}

/// The layers of one command in order: each `--layer` file, then one layer of every `--arg`.
struct Layers {
    layers: Vec<(String, String)>,
}

impl Layers {
    /// Read and convert the layers, at most [`MAX_INPUT_BYTES`] in all. Adapters run under
    /// `limits`.
    fn load(compose: &ConfigCompose, args: &[ConfigArg], limits: Limits) -> Result<Self, Failure> {
        let mut budget = MAX_INPUT_BYTES;
        let mut converted = MAX_INPUT_BYTES;
        let mut adapters = Adapters {
            limits,
            compiled: Vec::new(),
        };
        let mut layers = Vec::with_capacity(compose.layers.len().saturating_add(1));
        for path in &compose.layers {
            let bytes = read_bounded(path, &mut budget)?;
            let text = String::from_utf8(bytes).map_err(|_| {
                Failure::Error(format!("layer `{}` is not valid UTF-8", path.display()))
            })?;
            let json = adapters.convert(path, LayerFormat::of(path), text)?;
            let label = path.display().to_string();
            converted = converted
                .checked_sub(json.len().saturating_add(label.len()))
                .ok_or_else(|| input_too_large(&label))?;
            layers.push((label, json));
        }
        if !args.is_empty() {
            layers.push((
                String::from(ARG_LAYER),
                arg_layer(args, budget.min(converted.saturating_sub(ARG_LAYER.len())))?,
            ));
        }
        Ok(Self { layers })
    }

    fn as_layers(&self) -> Vec<ConfigLayer<'_>> {
        self.layers
            .iter()
            .map(|(name, json)| ConfigLayer { name, json })
            .collect()
    }
}

fn input_too_large(at: &str) -> Failure {
    Failure::Error(format!(
        "layers and `--arg` values hold more than {} MiB in all (at {at})",
        MAX_INPUT_BYTES / (1024 * 1024)
    ))
}

/// Read `path`, charging its size to `budget`, without ever reading past the budget.
fn read_bounded(path: &Path, budget: &mut usize) -> Result<Vec<u8>, Failure> {
    let shown = path.display();
    let cannot = |err: io::Error| Failure::Error(format!("cannot read layer `{shown}`: {err}"));
    let file = fs::File::open(path).map_err(cannot)?;
    let cap = u64::try_from(*budget).unwrap_or(u64::MAX).saturating_add(1);
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).map_err(cannot)?;
    *budget = budget
        .checked_sub(bytes.len())
        .ok_or_else(|| input_too_large(&format!("layer `{shown}`")))?;
    Ok(bytes)
}

/// One JSON object of every `--arg`, each value checked to be exactly one JSON value.
fn arg_layer(args: &[ConfigArg], budget: usize) -> Result<String, Failure> {
    let mut names = std::collections::BTreeSet::new();
    let mut out = String::from("{");
    for arg in args {
        if !names.insert(&arg.name) {
            return Err(Failure::Error(format!(
                "`--arg {}` is given more than once",
                arg.name
            )));
        }
        let bytes = arg
            .name
            .len()
            .saturating_add(arg.json.len())
            .saturating_add(4)
            .saturating_add(usize::from(names.len() > 1));
        if bytes > budget.saturating_sub(out.len()) {
            return Err(input_too_large(&format!("`--arg {}`", arg.name)));
        }
        if names.len() > 1 {
            out.push(',');
        }
        // Names are identifiers (checked while parsing), so they need no escaping.
        let _ = write!(out, "\"{}\":{}", arg.name, arg.json);
        morrow::config::validate_config_json(&arg.json).map_err(|err| {
            Failure::Error(format!("`--arg {}` is not valid JSON: {err}", arg.name))
        })?;
    }
    out.push('}');
    Ok(out)
}

/// Evaluate `export` of `input` with legacy `--arg` decoding, or composed strictly.
// Keep the source metadata alive until the value has been rendered. A patch
// omits unchanged fields and needs the compiler's declaration information.
fn render_eval(a: &ConfigEvalArgs) -> Result<(String, String), Failure> {
    let want_digest = a.stamp || a.check.is_some();
    if a.compose.strict {
        let strict = compile_strict(&a.input, &a.libs, false)?;
        let layers = Layers::load(&a.compose, &a.args, a.limits.resolve(strict.limits))?;
        let composed = strict.compose(&a.export, &layers, &a.compose, None)?;
        let (value, ty) = strict.evaluate(&a.export, &composed.args, a.limits, false)?;
        let text = strict
            .config
            .format_value(&ty, &value, a.format)
            .map_err(|e| config_failure(&e))?;
        let canonical = if want_digest {
            strict
                .config
                .value_json(&ty, &value)
                .map_err(|e| config_failure(&e))?
        } else {
            String::new()
        };
        Ok((text, canonical))
    } else {
        let compiled = compile(&a.input, &a.libs, false)?;
        let (value, ty) = compiled.evaluate(&a.export, &a.args, a.limits, false)?;
        let program = &compiled.program;
        let text =
            morrow::format_value(program, &ty, &value, a.format).map_err(|e| config_failure(&e))?;
        let canonical = if want_digest {
            morrow::value_to_typed_json(program, &ty, &value).map_err(|e| config_failure(&e))?
        } else {
            String::new()
        };
        Ok((text, canonical))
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
    let (mut text, canonical) = render_eval(a)?;
    let sha = if canonical.is_empty() {
        String::new()
    } else {
        morrow_core::sha256::sha256_hex(canonical.as_bytes())
    };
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
    let (old, new) = if a.compose.strict {
        let before = compile_strict(&a.old, &a.libs, a.json)?;
        let after = compile_strict(&a.new, &a.libs, a.json)?;
        // Read a single snapshot. Adapters must satisfy both projects' limits.
        let left = a.limits.resolve(before.limits);
        let right = a.limits.resolve(after.limits);
        let limits = Limits {
            fuel: left.fuel.min(right.fuel),
            memory_bytes: left.memory_bytes.min(right.memory_bytes),
            call_depth: left.call_depth.min(right.call_depth),
        };
        let layers = Layers::load(&a.compose, &a.args, limits)?;
        let render = |strict: &Strict| {
            let input = strict.compose(&a.export, &layers, &a.compose, None)?;
            let (value, ty) = strict.evaluate(&a.export, &input.args, a.limits, a.json)?;
            strict
                .config
                .value_json(&ty, &value)
                .map_err(|e| config_failure(&e))
        };
        (render(&before)?, render(&after)?)
    } else {
        (canonical_json(&a.old, a)?, canonical_json(&a.new, a)?)
    };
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
    if a.strict {
        let strict = compile_strict(&a.input, &a.libs, false)?;
        export_signature(strict.config.program(), &a.export)?;
        let mut text = match a.of {
            SchemaOf::Input => strict.config.input_schema(&a.export),
            SchemaOf::Output => strict.config.output_schema(&a.export),
        }
        .map_err(|e| config_failure(&e))?;
        if !text.ends_with('\n') {
            text.push('\n');
        }
        return report::stdout(&text);
    }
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

// ----- explain ----------------------------------------------------------------------------

fn explain(a: &ConfigExplainArgs) -> Result<(), Failure> {
    let strict = compile_strict(&a.input, &a.libs, a.json)?;
    let layers = Layers::load(&a.compose, &a.args, a.limits.resolve(strict.limits))?;
    if a.without_layer.is_some() || a.output_path.is_some() {
        export_signature(strict.config.program(), &a.export)?;
        let options = ComposeOptions::default().deny_conflicts(a.compose.deny_conflicts);
        let limits = a.limits.resolve(strict.limits);
        let layers = layers.as_layers();
        if let Some(pointer) = &a.output_path {
            let effect = strict
                .config
                .explain_output(&a.export, &layers, pointer, options, limits)
                .map_err(|err| Failure::Error(err.to_string()))?;
            check_baseline(
                a,
                &strict,
                effect.baseline_compose_error(),
                effect.baseline_error(),
            )?;
            return print_explanation(a.json, &effect, || effect.to_json());
        }
        if let Some(layer) = &a.without_layer {
            let effect = strict
                .config
                .explain_layer(&a.export, &layers, layer, options, limits)
                .map_err(|err| Failure::Error(err.to_string()))?;
            check_baseline(
                a,
                &strict,
                effect.with_layer_compose_error(),
                effect.with_layer_error(),
            )?;
            return print_explanation(a.json, &effect, || effect.to_json());
        }
    }
    let composed = strict.compose(&a.export, &layers, &a.compose, Some(&a.path))?;
    // Run the export first: a value that breaks a contract is an error, not an answer.
    strict.evaluate(&a.export, &composed.args, a.limits, a.json)?;
    let Some(explanation) = composed.explanation else {
        return Err(Failure::Error(format!(
            "no explanation for input path `{}`",
            a.path
        )));
    };
    print_explanation(a.json, &explanation, || explanation.to_json())
}

fn check_baseline(
    a: &ConfigExplainArgs,
    strict: &Strict,
    compose: Option<&morrow::config::ComposeError>,
    evaluation: Option<&ConfigError>,
) -> Result<(), Failure> {
    // The plan with every layer is the configuration itself: report its failure as an
    // error, as `eval` would.
    if let Some(err) = compose {
        return Err(Failure::Error(err.to_string()));
    }
    if let Some(err) = evaluation {
        if let ConfigError::Trap(trap) = err {
            if a.json {
                report::stdout(&report::trap_json(trap))?;
            } else {
                let sources = strict.config.sources();
                report::stderr(&report::render_trap(trap, Some(sources), Stream::Stderr));
            }
            return Err(Failure::Reported);
        }
        return Err(config_failure(err));
    }
    Ok(())
}

fn print_explanation(
    json: bool,
    display: &impl std::fmt::Display,
    encode: impl FnOnce() -> String,
) -> Result<(), Failure> {
    let mut text = if json { encode() } else { display.to_string() };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    report::stdout(&text)
}
