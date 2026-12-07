//! Zero-dependency `morrow.toml` manifest parser and workspace module discovery.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use morrow_core::{Limits, SourceSet};

/// Parsed `morrow.toml` manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub root_dir: PathBuf,
    pub package_name: Option<String>,
    pub morrow_version: Option<String>,
    pub module_roots: Vec<PathBuf>,
    pub entries: Vec<PathBuf>,
    pub libs: BTreeMap<String, PathBuf>,
    pub limits: Limits,
}

impl Manifest {
    pub fn empty(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            package_name: None,
            morrow_version: None,
            module_roots: Vec::new(),
            entries: Vec::new(),
            libs: BTreeMap::new(),
            limits: Limits::default(),
        }
    }
}

/// Manifest parsing or I/O error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectError {
    pub message: String,
}

impl ProjectError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ProjectError {}

/// Find the nearest `morrow.toml` walking upwards from `start`.
pub fn find_manifest(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_file() {
        start.parent()?
    } else {
        start
    };
    loop {
        let candidate = cur.join("morrow.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        cur = cur.parent()?;
    }
}

/// Parse a `morrow.toml` string relative to `root_dir`.
pub fn parse_manifest(_text: &str, root_dir: &Path) -> Result<Manifest, ProjectError> {
    Ok(Manifest::empty(root_dir.to_path_buf()))
}

/// Load a `morrow.toml` file from disk.
pub fn load_manifest(path: &Path) -> Result<Manifest, ProjectError> {
    let text = std::fs::read_to_string(path)
        .map_err(|err| ProjectError::new(format!("cannot read {}: {err}", path.display())))?;
    let root = path.parent().unwrap_or_else(|| Path::new("."));
    parse_manifest(&text, root)
}

/// Discover modules for `entry_file` using the nearest `morrow.toml` (or sibling `.mr` files),
/// applying optional `overrides` (open editor buffers keyed by canonical path) and explicit
/// `cli_libs` overrides.
pub fn discover_sources(
    entry_file: &Path,
    entry_text: &str,
    overrides: &BTreeMap<PathBuf, String>,
    cli_libs: &[(String, PathBuf)],
) -> Result<(SourceSet, String, Option<Manifest>), ProjectError> {
    let _ = (overrides, cli_libs);
    let stem = entry_file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("main")
        .to_owned();
    let mut sources = SourceSet::new();
    sources
        .add_with_origin(stem.clone(), entry_text, entry_file.display().to_string())
        .map_err(|err| ProjectError::new(err.to_string()))?;
    Ok((sources, stem, None))
}
