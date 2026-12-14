//! Plan package recipes written in pure Morrow, memoize the plans, and replan only what a
//! change affects.
//!
//! `examples/recipes/packages.mr` defines five packages. `zlib` is shared by `openssl` and
//! `curl`; `ripgrep` depends only on `pcre2`. The host:
//!
//! 1. asks each recipe for its dependencies and orders the graph;
//! 2. plans every package with the locked plans of its dependencies as typed inputs;
//! 3. checks each plan against that lock, including every package and output reference;
//! 4. names each plan by the SHA-256 of its canonical typed JSON;
//! 5. pins a new `zlib` and replans: only `zlib`, `openssl`, and `curl` run again;
//! 6. prints semantic diffs of changed plans.
//!
//! Every evaluation goes through a bounded memo keyed by program identity, export, exact
//! arguments, and limits. The memo accepts only exports that cannot reach a host function
//! and runs them with a host that refuses every call.
//!
//! Run with `cargo run -p morrow-lang --features strict-config --example recipes`.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt;
use std::sync::Arc;

use morrow::{
    ChangeKind, CompileLimits, CompileOptions, ConfigError, DiffLimits, FieldDef, HostValue,
    Limits, MapKey, Program, SourceSet, TypeDef, TypeRef, TypeTable, compile_with_options,
    config::{ConfigSession, Lookup},
    diff_values, export_output_type, value_sha256,
};

/// The shared types, defaults, and planner (`import recipe`).
pub const RECIPE_MODULE: &str = include_str!("../../../examples/recipes/recipe.mr");
/// The package definitions and the host-callable exports (the root module).
pub const PACKAGES_MODULE: &str = include_str!("../../../examples/recipes/packages.mr");

/// Limits for every recipe evaluation.
pub const LIMITS: Limits = Limits {
    fuel: 1_000_000,
    memory_bytes: 4 << 20,
    call_depth: 64,
};

const OUTPUT_REF: &str = "recipe.OutputRef";

/// Compile both recipe modules. `include_tests` also keeps their `test` blocks.
pub fn compile_recipes(include_tests: bool) -> Result<Arc<Program>, Box<dyn Error>> {
    let mut sources = SourceSet::new();
    sources.add("recipe", RECIPE_MODULE)?;
    sources.add("packages", PACKAGES_MODULE)?;
    let options = CompileOptions {
        limits: CompileLimits::default(),
        include_tests,
    };
    Ok(compile_with_options(&sources, "packages", &options)?)
}

// ----- typed values -------------------------------------------------------------------------

#[derive(Debug)]
pub enum PlanError {
    Memo(ConfigError),
    /// The recipe refused the request with `Err(message)`.
    Recipe(String),
    /// A value, plan, or graph broke a rule the host enforces.
    Invalid(String),
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Memo(err) => write!(f, "{err}"),
            Self::Recipe(message) => write!(f, "recipe refused: {message}"),
            Self::Invalid(message) => write!(f, "invalid: {message}"),
        }
    }
}

impl Error for PlanError {}

fn invalid(message: impl Into<String>) -> PlanError {
    PlanError::Invalid(message.into())
}

fn record_decl<'t>(types: &'t TypeTable, name: &str) -> Result<&'t [FieldDef], PlanError> {
    match types.find_by_name(name) {
        Some((_, TypeDef::Record { fields, .. })) => Ok(fields),
        _ => Err(invalid(format!("the program has no record `{name}`"))),
    }
}

/// Build record `name`, ordering `given` by the program's declaration and requiring every
/// field exactly once.
pub fn record(
    types: &TypeTable,
    name: &str,
    mut given: Vec<(&str, HostValue)>,
) -> Result<HostValue, PlanError> {
    let decl = record_decl(types, name)?;
    if given.len() != decl.len() {
        return Err(invalid(format!("`{name}` needs {} fields", decl.len())));
    }
    let mut fields = Vec::with_capacity(decl.len());
    for field in decl {
        let pos = given
            .iter()
            .position(|(given_name, _)| *given_name == field.name)
            .ok_or_else(|| invalid(format!("`{name}` is missing `{}`", field.name)))?;
        fields.push(given.swap_remove(pos).1);
    }
    Ok(HostValue::Record {
        type_name: name.to_owned(),
        fields,
    })
}

/// Build a payload-free variant of enum `name`, checking that it exists.
pub fn unit_variant(types: &TypeTable, name: &str, variant: &str) -> Result<HostValue, PlanError> {
    let known = matches!(
        types.find_by_name(name),
        Some((_, TypeDef::Enum { variants, .. }))
            if variants.iter().any(|v| v.name == variant && v.payload.is_empty())
    );
    if !known {
        return Err(invalid(format!("`{name}` has no variant `{variant}`")));
    }
    Ok(HostValue::Variant {
        type_name: name.to_owned(),
        variant_name: variant.to_owned(),
        fields: Vec::new(),
    })
}

fn option(value: Option<HostValue>) -> HostValue {
    let (variant_name, fields) =
        value.map_or_else(|| ("None", Vec::new()), |value| ("Some", vec![value]));
    HostValue::Variant {
        type_name: String::from("Option"),
        variant_name: variant_name.to_owned(),
        fields,
    }
}

fn string_map(entries: BTreeMap<String, HostValue>) -> HostValue {
    HostValue::Map(
        entries
            .into_iter()
            .map(|(key, value)| (MapKey::String(key), value))
            .collect(),
    )
}

fn string_list(items: &[String]) -> HostValue {
    HostValue::List(items.iter().cloned().map(HostValue::String).collect())
}

/// Field `name` of a record value, looked up by the program's declaration.
pub fn field<'v>(
    types: &TypeTable,
    value: &'v HostValue,
    name: &str,
) -> Result<&'v HostValue, PlanError> {
    let HostValue::Record { type_name, fields } = value else {
        return Err(invalid(format!("expected a record with `{name}`")));
    };
    record_decl(types, type_name)?
        .iter()
        .position(|f| f.name == name)
        .and_then(|pos| fields.get(pos))
        .ok_or_else(|| invalid(format!("`{type_name}` has no field `{name}`")))
}

fn text(value: &HostValue) -> Result<&str, PlanError> {
    match value {
        HostValue::String(text) => Ok(text),
        other => Err(invalid(format!(
            "expected a string, got {}",
            other.format_canonical()
        ))),
    }
}

fn list(value: &HostValue) -> Result<&[HostValue], PlanError> {
    match value {
        HostValue::List(items) => Ok(items),
        other => Err(invalid(format!(
            "expected a list, got {}",
            other.format_canonical()
        ))),
    }
}

fn strings(value: &HostValue) -> Result<Vec<String>, PlanError> {
    list(value)?
        .iter()
        .map(|item| text(item).map(str::to_owned))
        .collect()
}

// ----- planning -----------------------------------------------------------------------------

/// A replacement version and source hash for one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub sha256: String,
}

/// The host's configuration: one target plus per-package feature switches and pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub arch: String,
    pub os: String,
    pub features: BTreeMap<String, BTreeMap<String, bool>>,
    pub pins: BTreeMap<String, Pin>,
}

impl Workspace {
    /// `arch` and `os` are variant names of `recipe.Arch` and `recipe.Os`.
    pub fn new(arch: &str, os: &str) -> Self {
        Self {
            arch: arch.to_owned(),
            os: os.to_owned(),
            features: BTreeMap::new(),
            pins: BTreeMap::new(),
        }
    }

    #[must_use]
    pub fn feature(mut self, package: &str, feature: &str, on: bool) -> Self {
        self.features
            .entry(package.to_owned())
            .or_default()
            .insert(feature.to_owned(), on);
        self
    }

    #[must_use]
    pub fn pin(mut self, package: &str, version: &str, sha256: &str) -> Self {
        let pin = Pin {
            version: version.to_owned(),
            sha256: sha256.to_owned(),
        };
        self.pins.insert(package.to_owned(), pin);
        self
    }
}

/// One planned package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub plan: HostValue,
    /// SHA-256 of the plan's canonical typed JSON.
    pub digest: String,
    pub version: String,
    pub deps: Vec<String>,
    pub outputs: Vec<String>,
    /// `Miss` when this resolution ran the recipe, `Hit` when it reused a memoized plan.
    pub lookup: Lookup,
}

/// Every package planned in dependency order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    pub order: Vec<String>,
    pub packages: BTreeMap<String, Planned>,
}

impl Lock {
    /// Packages whose recipe ran in this resolution.
    pub fn evaluated(&self) -> Vec<&str> {
        self.with_lookup(Lookup::Miss)
    }

    /// Packages whose plan came from the memo.
    pub fn reused(&self) -> Vec<&str> {
        self.with_lookup(Lookup::Hit)
    }

    fn with_lookup(&self, lookup: Lookup) -> Vec<&str> {
        self.order
            .iter()
            .filter(|name| self.packages.get(*name).is_some_and(|p| p.lookup == lookup))
            .map(String::as_str)
            .collect()
    }

    pub fn digests(&self) -> BTreeMap<&str, &str> {
        self.packages
            .iter()
            .map(|(name, p)| (name.as_str(), p.digest.as_str()))
            .collect()
    }
}

/// Order `graph` so every package follows its dependencies, alphabetically within a level.
pub fn topo_order(graph: &BTreeMap<String, Vec<String>>) -> Result<Vec<String>, PlanError> {
    let mut pending = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut ready = BTreeSet::new();
    for (name, deps) in graph {
        if deps.is_empty() {
            ready.insert(name.as_str());
        } else {
            pending.insert(name.as_str(), deps.len());
        }
        for dep in deps {
            if !graph.contains_key(dep) {
                return Err(invalid(format!("{name} depends on unknown package {dep}")));
            }
            dependents.entry(dep).or_default().push(name);
        }
    }
    let mut order = Vec::with_capacity(graph.len());
    while !ready.is_empty() {
        for name in std::mem::take(&mut ready) {
            order.push(name.to_owned());
            for user in dependents.remove(name).into_iter().flatten() {
                if let Some(count) = pending.get_mut(user) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        pending.remove(user);
                        ready.insert(user);
                    }
                }
            }
        }
    }
    if !pending.is_empty() {
        let stuck = pending.into_keys().collect::<Vec<_>>().join(", ");
        return Err(invalid(format!("dependency cycle blocks {stuck}")));
    }
    Ok(order)
}

/// Check `plan` for `package` against `lock`.
///
/// Its inputs must be exactly the locked plans of `deps`. Every output reference must name
/// the package itself or one of those inputs, and an output that package has.
pub fn validate_plan(
    types: &TypeTable,
    plan: &HostValue,
    package: &str,
    deps: &[String],
    lock: &Lock,
) -> Result<(), PlanError> {
    let name = text(field(types, plan, "package")?)?;
    if name != package {
        return Err(invalid(format!(
            "asked for {package}, got a plan for {name}"
        )));
    }
    let HostValue::Map(inputs) = field(types, plan, "inputs")? else {
        return Err(invalid("plan inputs must be a map"));
    };
    let required = deps.iter().map(String::as_str).collect::<BTreeSet<_>>();
    let mut used = BTreeSet::new();
    for (key, input) in inputs {
        let MapKey::String(input_name) = key else {
            return Err(invalid("plan inputs must be keyed by package"));
        };
        let input_name = input_name.as_str();
        let locked = lock
            .packages
            .get(input_name)
            .filter(|_| required.contains(input_name))
            .ok_or_else(|| invalid(format!("{package} uses {input_name}, which is not locked")))?;
        let version = text(field(types, input, "version")?)?;
        let digest = text(field(types, input, "digest")?)?;
        if version != locked.version || digest != locked.digest {
            return Err(invalid(format!(
                "{package} was planned against a different {input_name}"
            )));
        }
        used.insert(input_name);
    }
    if used != required {
        return Err(invalid(format!(
            "{package} uses [{}] but depends on [{}]",
            used.into_iter().collect::<Vec<_>>().join(", "),
            deps.join(", ")
        )));
    }
    let own = strings(field(types, plan, "outputs")?)?;
    check_refs(types, plan, package, &own, deps, lock)
}

/// Check every `recipe.OutputRef` inside `value`.
pub fn check_refs(
    types: &TypeTable,
    value: &HostValue,
    package: &str,
    own_outputs: &[String],
    deps: &[String],
    lock: &Lock,
) -> Result<(), PlanError> {
    match value {
        HostValue::Record { type_name, .. } if type_name == OUTPUT_REF => {
            let target = text(field(types, value, "package")?)?;
            let output = text(field(types, value, "output")?)?;
            let outputs = if target == package {
                own_outputs
            } else if deps.iter().any(|d| d == target) {
                lock.packages
                    .get(target)
                    .map(|p| p.outputs.as_slice())
                    .unwrap_or_default()
            } else {
                return Err(invalid(format!(
                    "{package} refers to {target}:{output}, but {target} is not an input"
                )));
            };
            if outputs.iter().any(|o| o == output) {
                Ok(())
            } else {
                Err(invalid(format!(
                    "{package} refers to {target}:{output}, but {target} has no `{output}` output"
                )))
            }
        }
        HostValue::Record { fields, .. }
        | HostValue::Variant { fields, .. }
        | HostValue::List(fields) => fields
            .iter()
            .try_for_each(|v| check_refs(types, v, package, own_outputs, deps, lock)),
        HostValue::Map(entries) => entries
            .iter()
            .try_for_each(|(_, v)| check_refs(types, v, package, own_outputs, deps, lock)),
        _ => Ok(()),
    }
}

/// Plans packages through one reusable [`ConfigSession`].
pub struct Planner {
    session: ConfigSession,
    plan_type: TypeRef,
}

impl Planner {
    pub fn new(program: Arc<Program>, memo_capacity: usize) -> Result<Self, PlanError> {
        let plan_type =
            export_output_type(&program, "plan").ok_or_else(|| invalid("no `plan` export"))?;
        Ok(Self {
            session: ConfigSession::new(program, memo_capacity),
            plan_type,
        })
    }

    pub const fn program(&self) -> &Arc<Program> {
        self.session.program()
    }

    pub fn program_sha256(&self) -> &str {
        self.session.program_sha256()
    }

    /// Evaluate a pure export through the memo and unwrap an outer `Result`.
    pub fn eval(
        &mut self,
        export: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(HostValue, Lookup), PlanError> {
        let (outcome, lookup) =
            self.session
                .eval(export, args, limits)
                .map_err(|err| match err {
                    ConfigError::Domain(message) => PlanError::Recipe(message),
                    other => PlanError::Memo(other),
                })?;
        Ok((outcome.value, lookup))
    }

    /// A `recipe.Request` for `package` with the recipe's own shared defaults and `inputs`.
    pub fn request(
        &mut self,
        ws: &Workspace,
        package: &str,
        inputs: BTreeMap<String, HostValue>,
    ) -> Result<HostValue, PlanError> {
        let (defaults, _) = self.eval("defaults", &[], LIMITS)?;
        let types = &self.program().types;
        let target = record(
            types,
            "recipe.Target",
            vec![
                ("arch", unit_variant(types, "recipe.Arch", &ws.arch)?),
                ("os", unit_variant(types, "recipe.Os", &ws.os)?),
            ],
        )?;
        let features = ws
            .features
            .get(package)
            .map(|switches| {
                switches
                    .iter()
                    .map(|(name, on)| (name.clone(), HostValue::Bool(*on)))
                    .collect()
            })
            .unwrap_or_default();
        let pin = match ws.pins.get(package) {
            Some(pin) => Some(record(
                types,
                "recipe.Pin",
                vec![
                    ("version", HostValue::String(pin.version.clone())),
                    ("sha256", HostValue::String(pin.sha256.clone())),
                ],
            )?),
            None => None,
        };
        record(
            types,
            "recipe.Request",
            vec![
                ("package", HostValue::String(package.to_owned())),
                ("target", target),
                ("defaults", defaults),
                ("features", string_map(features)),
                ("pin", option(pin)),
                ("inputs", string_map(inputs)),
            ],
        )
    }

    fn locked_input(&self, planned: &Planned) -> Result<HostValue, PlanError> {
        record(
            &self.program().types,
            "recipe.Locked",
            vec![
                ("version", HostValue::String(planned.version.clone())),
                ("outputs", string_list(&planned.outputs)),
                ("digest", HostValue::String(planned.digest.clone())),
            ],
        )
    }

    /// Plan every package for `ws`, dependencies first.
    pub fn resolve(&mut self, ws: &Workspace) -> Result<Lock, PlanError> {
        let (names, _) = self.eval("packages", &[], LIMITS)?;
        let mut graph = BTreeMap::new();
        for name in strings(&names)? {
            // Dependencies depend only on the package and its feature switches, so their
            // memo key stays the same when a dependency's plan changes.
            let request = self.request(ws, &name, BTreeMap::new())?;
            let (deps, _) = self.eval("deps", &[request], LIMITS)?;
            graph.insert(name, strings(&deps)?);
        }
        let mut lock = Lock::default();
        for key in ws.features.keys().chain(ws.pins.keys()) {
            if !graph.contains_key(key) {
                return Err(invalid(format!("override names unknown package {key}")));
            }
        }
        for name in topo_order(&graph)? {
            let deps = graph.get(&name).cloned().unwrap_or_default();
            let mut inputs = BTreeMap::new();
            for dep in &deps {
                let planned = lock
                    .packages
                    .get(dep)
                    .ok_or_else(|| invalid(format!("{dep} is not planned yet")))?;
                inputs.insert(dep.clone(), self.locked_input(planned)?);
            }
            let request = self.request(ws, &name, inputs)?;
            let (plan, lookup) = self.eval("plan", &[request], LIMITS)?;
            let program = self.session.program();
            validate_plan(&program.types, &plan, &name, &deps, &lock)?;
            let digest = value_sha256(program, &self.plan_type, &plan)
                .map_err(|err| invalid(err.to_string()))?;
            let version = text(field(&program.types, &plan, "version")?)?.to_owned();
            let outputs = strings(field(&program.types, &plan, "outputs")?)?;
            let planned = Planned {
                plan,
                digest,
                version,
                deps,
                outputs,
                lookup,
            };
            lock.order.push(name.clone());
            lock.packages.insert(name, planned);
        }
        Ok(lock)
    }
}

// ----- rendering ----------------------------------------------------------------------------

/// The first 12 hex digits of a digest.
pub fn short(digest: &str) -> String {
    digest.chars().take(12).collect()
}

fn render_value(types: &TypeTable, value: &HostValue, lock: &Lock) -> Result<String, PlanError> {
    let HostValue::Variant {
        variant_name,
        fields,
        ..
    } = value
    else {
        return Err(invalid("expected a recipe.Value"));
    };
    match (variant_name.as_str(), fields.as_slice()) {
        ("Text", [HostValue::String(text)]) => Ok(text.clone()),
        ("Path", [reference, HostValue::String(sub)]) => {
            let package = text(field(types, reference, "package")?)?;
            let output = text(field(types, reference, "output")?)?;
            let planned = lock
                .packages
                .get(package)
                .ok_or_else(|| invalid(format!("{package} is not locked")))?;
            let component =
                |s: &str| !matches!(s, "" | "." | "..") && !s.contains(['/', '\\', '\0']);
            if ![package, output, &planned.version]
                .into_iter()
                .all(component)
                || (!sub.is_empty() && !sub.split('/').all(component))
            {
                return Err(invalid("invalid output path component"));
            }
            let root = format!(
                "/sandbox/{}-{package}-{}/{output}",
                short(&planned.digest),
                planned.version
            );
            Ok(if sub.is_empty() {
                root
            } else {
                format!("{root}/{sub}")
            })
        }
        _ => Err(invalid("malformed recipe.Value")),
    }
}

fn render_arg(types: &TypeTable, arg: &HostValue, lock: &Lock) -> Result<String, PlanError> {
    let HostValue::Variant {
        variant_name,
        fields,
        ..
    } = arg
    else {
        return Err(invalid("expected a recipe.Arg"));
    };
    match (variant_name.as_str(), fields.as_slice()) {
        ("Flag", [HostValue::String(flag)]) => Ok(flag.clone()),
        ("Set", [HostValue::String(key), value]) => {
            Ok(format!("{key}={}", render_value(types, value, lock)?))
        }
        _ => Err(invalid("malformed recipe.Arg")),
    }
}

/// The locked plan of `package` as command lines with sandbox paths filled in.
pub fn render_steps(
    types: &TypeTable,
    package: &str,
    lock: &Lock,
) -> Result<Vec<String>, PlanError> {
    let planned = lock
        .packages
        .get(package)
        .ok_or_else(|| invalid(format!("{package} is not locked")))?;
    let mut lines = Vec::new();
    for step in list(field(types, &planned.plan, "steps")?)? {
        let mut line = text(field(types, step, "tool")?)?.to_owned();
        for arg in list(field(types, step, "args")?)? {
            line.push(' ');
            line.push_str(&render_arg(types, arg, lock)?);
        }
        lines.push(line);
    }
    Ok(lines)
}

/// Semantic differences between two plans, one line per changed path.
pub fn plan_diff(types: &TypeTable, old: &Planned, new: &Planned) -> Vec<String> {
    diff_values(&old.plan, types, &new.plan, types, DiffLimits::default())
        .changes
        .iter()
        .map(|c| {
            let values = match c.kind {
                ChangeKind::Added => c.after_display.clone(),
                ChangeKind::Removed => c.before_display.clone(),
                _ => format!("{} -> {}", c.before_display, c.after_display),
            };
            format!("{} {}: {values}", c.path_string(), c.kind.as_str())
        })
        .collect()
}

// ----- demo ---------------------------------------------------------------------------------

const NEW_ZLIB_SHA: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn print_lock(title: &str, lock: &Lock) {
    println!("{title}:");
    for name in &lock.order {
        if let Some(p) = lock.packages.get(name) {
            let how = match p.lookup {
                Lookup::Miss => "evaluated",
                Lookup::Hit => "reused",
                _ => "unknown",
            };
            println!(
                "  {name:<8} {:<7} {}  {how:<9} deps [{}]",
                p.version,
                short(&p.digest),
                p.deps.join(", ")
            );
        }
    }
}

fn print_diff(title: &str, types: &TypeTable, old: &Lock, new: &Lock, package: &str) {
    println!("{title}:");
    if let (Some(old), Some(new)) = (old.packages.get(package), new.packages.get(package)) {
        for line in plan_diff(types, old, new) {
            println!("  {line}");
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let program = compile_recipes(false)?;
    let types = &program.types;
    let mut planner = Planner::new(Arc::clone(&program), 64)?;
    println!("recipes program {}", short(planner.program_sha256()));

    let base = Workspace::new("X86_64", "Linux");
    let first = planner.resolve(&base)?;
    print_lock("first resolution", &first);
    println!("curl build:");
    for line in render_steps(types, "curl", &first)? {
        println!("  {line}");
    }

    let again = planner.resolve(&base)?;
    let mut cold = Planner::new(Arc::clone(&program), 0)?;
    let fresh = cold.resolve(&base)?;
    println!(
        "same request again: {} reused, {} evaluated; uncached session agrees: {}",
        again.reused().len(),
        again.evaluated().len(),
        fresh.digests() == first.digests()
    );

    let pinned = planner.resolve(&base.clone().pin("zlib", "1.3.2", NEW_ZLIB_SHA))?;
    print_lock("after pinning zlib 1.3.2", &pinned);
    print_diff("curl plan diff", types, &first, &pinned, "curl");

    let no_ssl = planner.resolve(&base.clone().feature("curl", "ssl", false))?;
    print_diff(
        "curl without the ssl feature",
        types,
        &first,
        &no_ssl,
        "curl",
    );

    for (label, ws) in [
        ("windows target", Workspace::new("X86_64", "Windows")),
        (
            "unknown feature",
            base.clone().feature("curl", "http3", true),
        ),
    ] {
        if let Err(err) = planner.resolve(&ws) {
            println!("{label}: {err}");
        }
    }

    // The first curl plan no longer matches the lock with the new zlib.
    if let Some(curl) = first.packages.get("curl")
        && let Err(err) = validate_plan(types, &curl.plan, "curl", &curl.deps, &pinned)
    {
        println!("old curl plan, new lock: {err}");
    }

    // Tighter limits are a different key: the run happens again and traps.
    let request = planner.request(&base, "zlib", BTreeMap::new())?;
    let tight = Limits {
        fuel: 200,
        ..LIMITS
    };
    if let Err(err) = planner.eval("plan", &[request], tight) {
        println!("plan zlib with 200 fuel: {err}");
    }

    let stats = planner.session.stats();
    println!(
        "memo: {} entries, {} hits, {} misses, {} evictions, {} refused",
        planner.session.cached_results(),
        stats.hits,
        stats.misses,
        stats.evictions,
        stats.refused
    );
    Ok(())
}
