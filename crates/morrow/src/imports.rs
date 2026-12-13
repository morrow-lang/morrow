//! Assemble a plugin from explicit source modules and a bounded host provider.
//! The provider owns all naming policy, file access and symlink checks.

use std::collections::{BTreeSet, VecDeque};

use morrow_core::is_reserved_std_module;

use crate::{CompileError, CompileLimits, Diagnostic, Severity, SourceId, SourceSet, Span};

/// Budgets for dependencies fetched by [`resolve_imports`]. Preloaded sources
/// (typically the plugin and its host interface) do not consume these budgets.
#[derive(Clone, Copy, Debug)]
pub struct ImportLimits {
    pub max_modules: usize,
    pub max_module_bytes: usize,
    pub max_total_bytes: usize,
}

/// Follow imports in breadth-first declaration order, requesting each missing
/// non-standard module at most once.
///
/// The provider receives a dotted module name and the remaining byte limit
/// for this read. Reject names outside your allowlist
/// *before* reading, and enforce the byte limit during the read.
///
/// The compiler still checks imports, cycles, types and reachability. This helper
/// never installs host bindings, follows paths or interprets a package manifest.
///
/// Here's a host that allows a single shared module from an in-memory bundle.
///
/// ```
/// use morrow::{CompileLimits, ImportLimits, SourceSet, compile, resolve_imports};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut sources = SourceSet::new();
/// sources.add("main", "import shared.ui\npub fn main() -> Int { ui.width() }")?;
/// let limits = ImportLimits { max_modules: 1, max_module_bytes: 4096, max_total_bytes: 4096 };
/// let sources = resolve_imports(sources, "main", limits, |name, cap| {
///     let source = match name {
///         "shared.ui" => "pub fn width() -> Int { 80 }",
///         _ => return Err("module is unavailable".into()),
///     };
///     if source.len() > cap {
///         return Err("module exceeds the byte limit".into());
///     }
///     Ok(source.to_owned())
/// })?;
/// let program = compile(&sources, "main", &CompileLimits::default())?;
/// # assert!(program.externs.is_empty());
/// # Ok(())
/// # }
/// ```
pub fn resolve_imports(
    mut sources: SourceSet,
    root: &str,
    limits: ImportLimits,
    mut load: impl FnMut(&str, usize) -> Result<String, String>,
) -> Result<SourceSet, CompileError> {
    let Some(entry) = sources.get_by_name(root) else {
        return Err(CompileError::new(
            vec![Diagnostic::error(
                "E0100",
                Span::new(SourceId(0), 0, 0),
                format!("root module `{root}` not found"),
            )],
            sources,
        ));
    };
    let mut queue = VecDeque::from([entry.id]);
    let mut seen = BTreeSet::from([root.to_owned()]);
    let mut remaining = limits.max_total_bytes;
    let mut count = 0usize;
    let parse_limits = CompileLimits::default();
    while let Some(id) = queue.pop_front() {
        let Some(file) = sources.get_by_id(id) else {
            continue;
        };
        let mut diagnostics = Vec::new();
        let module = morrow_syntax::parse(id, &file.text, &parse_limits, &mut diagnostics);
        if diagnostics.iter().any(|d| d.severity == Severity::Error) {
            return Err(CompileError::new(diagnostics, sources));
        }
        for item in module.items {
            let morrow_syntax::Item::Import(import) = item else {
                continue;
            };
            let name = import.module_name();
            if is_reserved_std_module(&name) || !seen.insert(name.clone()) {
                continue;
            }
            if let Some(existing) = sources.get_by_name(&name) {
                queue.push_back(existing.id);
                continue;
            }
            let cap = remaining
                .min(limits.max_module_bytes)
                .min(parse_limits.max_source_bytes);
            let error = |code, message: String| {
                Diagnostic::error(
                    code,
                    import.span,
                    format!("cannot load module `{name}`: {message}"),
                )
            };
            if count >= limits.max_modules {
                return Err(CompileError::new(
                    vec![error("E0002", "module count limit exceeded".into())],
                    sources,
                ));
            }
            let text = match load(&name, cap) {
                Ok(text) => text,
                Err(reason) => {
                    return Err(CompileError::new(vec![error("E0100", reason)], sources));
                }
            };
            if text.len() > cap {
                return Err(CompileError::new(
                    vec![error("E0021", format!("exceeds {cap} remaining bytes"))],
                    sources,
                ));
            }
            remaining = remaining.saturating_sub(text.len());
            count = count.saturating_add(1);
            match sources.add(&name, text) {
                Ok(next) => queue.push_back(next),
                Err(err) => {
                    return Err(CompileError::new(
                        vec![error("E0002", err.to_string())],
                        sources,
                    ));
                }
            }
        }
    }
    Ok(sources)
}
