//! Zero-dependency `morrow.toml` manifest parser and workspace module discovery.
//!
//! A project is a directory with a `morrow.toml` file:
//!
//! ```toml
//! [package]
//! name = "demo"
//! morrow = "0.2"
//!
//! [modules]
//! roots = ["src"]            # every `.mr` file below is a module: src/a/b.mr -> `a.b`
//! entries = ["src/main.mr"]
//!
//! [libs]
//! zdeck = "vendor/zdeck.mr"  # `import zdeck`
//! "util.text" = "lib/text.mr"
//!
//! [limits]
//! fuel = 100000
//! memory = 1048576
//! depth = 64
//! ```
//!
//! The parser accepts a strict TOML subset: comments, `[section]` headers, `key = value`
//! pairs with bare or quoted keys, basic and literal strings, non-negative integers, and
//! string arrays (single- or multi-line). Anything else is an error with a line number.
//!
//! Discovery is the only part of Morrow that touches the filesystem on behalf of the
//! compiler; the compiler and VM stay sans-I/O and receive a finished [`SourceSet`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use morrow_core::{Limits, SourceId, SourceSet, is_reserved_std_module};
use morrow_syntax::TokenKind;

mod sys_iface;

pub use sys_iface::{SYS_INTERFACE, SYS_MODULE};

/// Display origin of the built-in `sys` interface module.
pub const SYS_ORIGIN: &str = "<morrow:sys>";

/// File name of a project manifest.
pub const MANIFEST_FILE: &str = "morrow.toml";

/// Maximum directory depth walked below each `[modules].roots` entry.
pub const MAX_WALK_DEPTH: usize = 8;

/// Maximum number of `.mr` files discovered under all `[modules].roots` together.
pub const MAX_DISCOVERED_FILES: usize = 256;

/// Reserved words that can never be module path segments.
const KEYWORDS: [&str; 31] = [
    "import", "pub", "const", "record", "enum", "fn", "extern", "let", "mut", "if", "else",
    "match", "for", "in", "while", "break", "continue", "return", "true", "false", "async",
    "await", "trait", "impl", "type", "comptime", "defer", "loop", "struct", "self", "Self",
];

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
    /// Which `[limits]` keys the manifest set explicitly (the rest are defaults).
    pub limits_set: LimitKeys,
}

/// Which `[limits]` keys a manifest sets explicitly.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LimitKeys {
    pub fuel: bool,
    pub memory: bool,
    pub depth: bool,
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
            limits_set: LimitKeys::default(),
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

// ----- module names ---------------------------------------------------------------------

/// Whether `name` is one valid module path segment: `[A-Za-z_][A-Za-z0-9_]*`, not a keyword.
pub fn is_module_segment(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

/// Whether `name` is a dotted module path such as `zdeck` or `util.text`.
pub fn is_module_name(name: &str) -> bool {
    name.split('.').all(is_module_segment)
}

/// Module name for a standalone file: its stem when that is a usable segment, else `main`.
pub fn file_module_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| is_module_segment(stem))
        .map_or_else(|| String::from("main"), str::to_owned)
}

/// Dotted module name for `relative` (a path below a module root), e.g. `foo/bar.mr` ->
/// `foo.bar`. `None` unless every segment is a valid name and the file ends in `.mr`.
pub fn dotted_module_name(relative: &Path) -> Option<String> {
    if relative.extension()? != "mr" {
        return None;
    }
    let stem_path = relative.with_extension("");
    let mut segments = Vec::new();
    for component in stem_path.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if !is_module_segment(part) {
            return None;
        }
        segments.push(part);
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("."))
}

// ----- manifest discovery ---------------------------------------------------------------

/// Absolute, symlink-resolved form of `path` when it exists, else its absolute form.
fn normalize(path: &Path) -> PathBuf {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Find the nearest `morrow.toml` walking upwards from `start`.
pub fn find_manifest(start: &Path) -> Option<PathBuf> {
    let start = std::path::absolute(start).unwrap_or_else(|_| start.to_path_buf());
    let mut cur = if start.is_dir() {
        start.as_path()
    } else {
        start.parent()?
    };
    loop {
        let candidate = cur.join(MANIFEST_FILE);
        if candidate.is_file() {
            return Some(candidate);
        }
        cur = cur.parent()?;
    }
}

/// Load a `morrow.toml` file from disk.
pub fn load_manifest(path: &Path) -> Result<Manifest, ProjectError> {
    let text = fs::read_to_string(path)
        .map_err(|err| ProjectError::new(format!("cannot read `{}`: {err}", path.display())))?;
    let root = path.parent().unwrap_or_else(|| Path::new("."));
    parse_manifest(&text, root)
        .map_err(|err| ProjectError::new(format!("{}:{}", path.display(), err.message)))
}

// ----- manifest parsing -----------------------------------------------------------------

/// A parsed manifest value.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Str(String),
    Int(u64),
    Array(Vec<String>),
}

impl Value {
    const fn kind(&self) -> &'static str {
        match self {
            Self::Str(_) => "a string",
            Self::Int(_) => "an integer",
            Self::Array(_) => "an array",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Package,
    Modules,
    Libs,
    Limits,
}

impl Section {
    fn from_name(name: &str) -> Option<Self> {
        match name {
            "package" => Some(Self::Package),
            "modules" => Some(Self::Modules),
            "libs" => Some(Self::Libs),
            "limits" => Some(Self::Limits),
            _ => None,
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Package => "package",
            Self::Modules => "modules",
            Self::Libs => "libs",
            Self::Limits => "limits",
        }
    }

    const fn keys(self) -> &'static str {
        match self {
            Self::Package => "`name`, `morrow`",
            Self::Modules => "`roots`, `entries`",
            Self::Libs => "module names",
            Self::Limits => "`fuel`, `memory`, `depth`",
        }
    }
}

/// Character cursor over the manifest text that tracks 1-based line numbers.
struct Cursor<'a> {
    chars: std::iter::Peekable<std::str::Chars<'a>>,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            chars: text.chars().peekable(),
            line: 1,
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.chars.peek().copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.chars.next()?;
        if c == '\n' {
            self.line = self.line.saturating_add(1);
        }
        Some(c)
    }

    fn error(&self, message: impl fmt::Display) -> ProjectError {
        ProjectError::new(format!("{}: {message}", self.line))
    }

    /// Skip spaces and tabs (not newlines).
    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    /// Skip a `# ...` comment up to (not including) the newline.
    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while !matches!(self.peek(), None | Some('\n')) {
                self.bump();
            }
        }
    }

    /// Skip blanks, comments, and newlines.
    fn skip_trivia(&mut self) {
        loop {
            self.skip_blanks();
            self.skip_comment();
            match self.peek() {
                Some('\n') => {
                    self.bump();
                }
                Some('\r') => {
                    self.bump();
                    if self.peek() != Some('\n') {
                        return;
                    }
                }
                _ => return,
            }
        }
    }

    /// Require the rest of the line to be blank or a comment, then consume the newline.
    fn end_of_line(&mut self) -> Result<(), ProjectError> {
        self.skip_blanks();
        self.skip_comment();
        if self.peek() == Some('\r') {
            self.bump();
        }
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some(c) => Err(self.error(format!("unexpected `{c}` after value"))),
        }
    }

    const fn is_bare_key_char(c: char) -> bool {
        c.is_ascii_alphanumeric() || c == '_' || c == '-'
    }

    fn key(&mut self) -> Result<String, ProjectError> {
        match self.peek() {
            Some('"') => self.basic_string(),
            Some('\'') => self.literal_string(),
            Some(c) if Self::is_bare_key_char(c) => {
                let mut key = String::new();
                while let Some(c) = self.peek().filter(|c| Self::is_bare_key_char(*c)) {
                    key.push(c);
                    self.bump();
                }
                if self.peek() == Some('.') {
                    return Err(self.error(
                        "dotted keys must be quoted, e.g. `\"util.text\" = \"lib/text.mr\"`",
                    ));
                }
                Ok(key)
            }
            Some(c) => Err(self.error(format!("expected a key, found `{c}`"))),
            None => Err(self.error("expected a key")),
        }
    }

    fn header(&mut self) -> Result<String, ProjectError> {
        self.bump();
        self.skip_blanks();
        if self.peek() == Some('[') {
            return Err(self.error("arrays of tables (`[[...]]`) are not supported"));
        }
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c == ']' || c == '\n' {
                break;
            }
            name.push(c);
            self.bump();
        }
        if self.peek() != Some(']') {
            return Err(self.error("unterminated section header; expected `]`"));
        }
        self.bump();
        Ok(name.trim().to_owned())
    }

    fn value(&mut self) -> Result<Value, ProjectError> {
        match self.peek() {
            Some('"') => self.basic_string().map(Value::Str),
            Some('\'') => self.literal_string().map(Value::Str),
            Some('[') => self.array().map(Value::Array),
            Some(c) if c.is_ascii_digit() || c == '+' => self.integer().map(Value::Int),
            Some('-') => Err(self.error("negative numbers are not allowed here")),
            Some('\n' | '\r' | '#') | None => Err(self.error("missing value after `=`")),
            Some(_) => Err(self.error(
                "unsupported value; expected a \"string\", an integer, or a [\"string\", ...] array",
            )),
        }
    }

    fn integer(&mut self) -> Result<u64, ProjectError> {
        if self.peek() == Some('+') {
            self.bump();
        }
        let mut digits = String::new();
        let mut last_underscore = false;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                digits.push(c);
                last_underscore = false;
            } else if c == '_' && !digits.is_empty() && !last_underscore {
                last_underscore = true;
            } else if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                return Err(self.error("expected a non-negative integer"));
            } else {
                break;
            }
            self.bump();
        }
        if digits.is_empty() || last_underscore {
            return Err(self.error("expected a non-negative integer"));
        }
        digits
            .parse::<u64>()
            .map_err(|_| self.error(format!("integer `{digits}` is too large")))
    }

    fn basic_string(&mut self) -> Result<String, ProjectError> {
        self.bump();
        let mut out = String::new();
        loop {
            if matches!(self.peek(), None | Some('\n' | '\r')) {
                return Err(self.error("unterminated string"));
            }
            match self.bump() {
                None => return Err(self.error("unterminated string")),
                Some('"') => return Ok(out),
                Some('\\') => out.push(self.escape()?),
                Some(c) if c.is_control() && c != '\t' => {
                    return Err(self.error("control characters must be escaped in strings"));
                }
                Some(c) => out.push(c),
            }
        }
    }

    fn escape(&mut self) -> Result<char, ProjectError> {
        match self.bump() {
            Some('"') => Ok('"'),
            Some('\\') => Ok('\\'),
            Some('n') => Ok('\n'),
            Some('t') => Ok('\t'),
            Some('r') => Ok('\r'),
            Some('u') => self.unicode_escape(4),
            Some('U') => self.unicode_escape(8),
            Some(c) => Err(self.error(format!("unknown escape sequence `\\{c}`"))),
            None => Err(self.error("unterminated string")),
        }
    }

    fn unicode_escape(&mut self, len: usize) -> Result<char, ProjectError> {
        let mut code: u32 = 0;
        for _ in 0..len {
            let digit = self.bump().and_then(|c| c.to_digit(16)).ok_or_else(|| {
                self.error(format!("expected {len} hex digits in unicode escape"))
            })?;
            code = code
                .checked_mul(16)
                .and_then(|c| c.checked_add(digit))
                .ok_or_else(|| self.error("unicode escape out of range"))?;
        }
        char::from_u32(code).ok_or_else(|| self.error("unicode escape is not a valid scalar value"))
    }

    fn literal_string(&mut self) -> Result<String, ProjectError> {
        self.bump();
        let mut out = String::new();
        loop {
            if matches!(self.peek(), None | Some('\n' | '\r')) {
                return Err(self.error("unterminated string"));
            }
            match self.bump() {
                None => return Err(self.error("unterminated string")),
                Some('\'') => return Ok(out),
                Some(c) => out.push(c),
            }
        }
    }

    fn array(&mut self) -> Result<Vec<String>, ProjectError> {
        let start = self.line;
        let unterminated =
            || ProjectError::new(format!("{start}: unterminated array; expected `]`"));
        self.bump();
        let mut items = Vec::new();
        loop {
            self.skip_trivia();
            match self.peek() {
                Some(']') => {
                    self.bump();
                    return Ok(items);
                }
                Some('"') => items.push(self.basic_string()?),
                Some('\'') => items.push(self.literal_string()?),
                None => return Err(unterminated()),
                Some(_) => return Err(self.error("arrays may only contain strings")),
            }
            self.skip_trivia();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => {}
                None => return Err(unterminated()),
                Some(c) => {
                    return Err(self.error(format!("expected `,` or `]` in array, found `{c}`")));
                }
            }
        }
    }
}

/// Parse a `morrow.toml` string relative to `root_dir`.
///
/// Errors carry the 1-based line number as `"<line>: <message>"`.
pub fn parse_manifest(text: &str, root_dir: &Path) -> Result<Manifest, ProjectError> {
    let mut manifest = Manifest::empty(root_dir.to_path_buf());
    let mut cur = Cursor::new(text);
    let mut section: Option<Section> = None;
    let mut seen_sections: Vec<Section> = Vec::new();
    let mut seen_keys: Vec<(Section, String)> = Vec::new();
    loop {
        cur.skip_trivia();
        let Some(c) = cur.peek() else {
            return Ok(manifest);
        };
        if c == '[' {
            let line = cur.line;
            let name = cur.header()?;
            let Some(next) = Section::from_name(&name) else {
                return Err(ProjectError::new(format!(
                    "{line}: unknown section `[{name}]`; expected [package], [modules], [libs], or [limits]"
                )));
            };
            if seen_sections.contains(&next) {
                return Err(ProjectError::new(format!(
                    "{line}: section `[{name}]` is defined more than once"
                )));
            }
            seen_sections.push(next);
            section = Some(next);
            cur.end_of_line()?;
            continue;
        }
        let line = cur.line;
        let key = cur.key()?;
        cur.skip_blanks();
        if cur.bump() != Some('=') {
            return Err(ProjectError::new(format!(
                "{line}: expected `=` after key `{key}`"
            )));
        }
        cur.skip_blanks();
        let value = cur.value()?;
        cur.end_of_line()?;
        let Some(sec) = section else {
            return Err(ProjectError::new(format!(
                "{line}: key `{key}` must be inside a section such as [package]"
            )));
        };
        if seen_keys.iter().any(|(s, k)| *s == sec && *k == key) {
            return Err(ProjectError::new(format!(
                "{line}: key `{key}` is defined more than once in [{}]",
                sec.name()
            )));
        }
        seen_keys.push((sec, key.clone()));
        apply(&mut manifest, sec, &key, value)
            .map_err(|message| ProjectError::new(format!("{line}: {message}")))?;
    }
}

fn expect_str(key: &str, value: Value) -> Result<String, String> {
    match value {
        Value::Str(s) => Ok(s),
        other => Err(format!("`{key}` must be a string, found {}", other.kind())),
    }
}

fn expect_paths(key: &str, value: Value) -> Result<Vec<PathBuf>, String> {
    match value {
        Value::Array(items) => {
            if items.iter().any(String::is_empty) {
                return Err(format!("`{key}` must not contain empty paths"));
            }
            Ok(items.into_iter().map(PathBuf::from).collect())
        }
        other => Err(format!(
            "`{key}` must be an array of strings, found {}",
            other.kind()
        )),
    }
}

fn expect_int(key: &str, value: &Value) -> Result<u64, String> {
    match value {
        Value::Int(n) => Ok(*n),
        other => Err(format!(
            "`{key}` must be a non-negative integer, found {}",
            other.kind()
        )),
    }
}

fn apply(manifest: &mut Manifest, sec: Section, key: &str, value: Value) -> Result<(), String> {
    match (sec, key) {
        (Section::Package, "name") => manifest.package_name = Some(expect_str(key, value)?),
        (Section::Package, "morrow") => manifest.morrow_version = Some(expect_str(key, value)?),
        (Section::Modules, "roots") => manifest.module_roots = expect_paths(key, value)?,
        (Section::Modules, "entries") => manifest.entries = expect_paths(key, value)?,
        (Section::Libs, name) => {
            if !is_module_name(name) {
                return Err(format!(
                    "library name `{name}` is not a valid module name (dotted identifiers)"
                ));
            }
            if is_reserved_std_module(name) {
                return Err(format!(
                    "library name `{name}` is reserved for the standard library"
                ));
            }
            let path = expect_str(name, value)?;
            if path.is_empty() {
                return Err(format!("library `{name}` has an empty path"));
            }
            manifest.libs.insert(name.to_owned(), PathBuf::from(path));
        }
        (Section::Limits, "fuel") => {
            manifest.limits.fuel = expect_int(key, &value)?;
            manifest.limits_set.fuel = true;
        }
        (Section::Limits, "memory") => {
            manifest.limits.memory_bytes = expect_int(key, &value)?;
            manifest.limits_set.memory = true;
        }
        (Section::Limits, "depth") => {
            let depth = expect_int(key, &value)?;
            manifest.limits.call_depth =
                u32::try_from(depth).map_err(|_| format!("`depth` {depth} is too large"))?;
            manifest.limits_set.depth = true;
        }
        (sec, key) => {
            return Err(format!(
                "unknown key `{key}` in [{}]; expected {}",
                sec.name(),
                sec.keys()
            ));
        }
    }
    Ok(())
}

// ----- source discovery -----------------------------------------------------------------

/// Read `path`, preferring an unsaved editor buffer from `overrides`.
fn read_module(path: &Path, overrides: &BTreeMap<PathBuf, String>) -> Result<String, ProjectError> {
    if let Some(text) = lookup_override(path, overrides) {
        return Ok(text.to_owned());
    }
    let bytes = fs::read(path)
        .map_err(|err| ProjectError::new(format!("cannot read `{}`: {err}", path.display())))?;
    String::from_utf8(bytes)
        .map_err(|_| ProjectError::new(format!("`{}` is not valid UTF-8", path.display())))
}

fn lookup_override<'a>(path: &Path, overrides: &'a BTreeMap<PathBuf, String>) -> Option<&'a str> {
    if overrides.is_empty() {
        return None;
    }
    overrides
        .get(&normalize(path))
        .or_else(|| overrides.get(path))
        .map(String::as_str)
}

fn add_module(
    sources: &mut SourceSet,
    name: &str,
    text: String,
    path: &Path,
) -> Result<(), ProjectError> {
    sources
        .add_with_origin(name, text, path.display().to_string())
        .map(|_| ())
        .map_err(|err| ProjectError::new(format!("cannot load `{}`: {err}", path.display())))
}

/// Entry module name: the dotted path below a module root, else the file stem.
fn entry_module_name(entry_file: &Path, manifest: Option<&Manifest>) -> String {
    if let Some(manifest) = manifest {
        let entry = normalize(entry_file);
        for root in &manifest.module_roots {
            let root = normalize(&manifest.root_dir.join(root));
            if let Ok(relative) = entry.strip_prefix(&root)
                && let Some(name) = dotted_module_name(relative)
            {
                return name;
            }
        }
    }
    file_module_name(entry_file)
}

/// Every `.mr` file below `root` (depth-limited, sorted), paired with its dotted name.
fn walk_root(
    root: &Path,
    out: &mut Vec<(String, PathBuf)>,
    budget: &mut usize,
) -> Result<(), ProjectError> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(err) if dir == root => {
                return Err(ProjectError::new(format!(
                    "cannot read module root `{}`: {err}",
                    root.display()
                )));
            }
            Err(_) => continue,
        };
        let mut children: Vec<(PathBuf, bool)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let hidden = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_none_or(|n| n.starts_with('.'));
            if hidden {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // Never follow symlinked directories, so cycles cannot occur.
            if file_type.is_dir() {
                children.push((path, true));
            } else if path.extension().is_some_and(|ext| ext == "mr") && path.is_file() {
                children.push((path, false));
            }
        }
        children.sort();
        // Push directories in reverse so the walk visits them in sorted order.
        for (path, is_dir) in children.iter().rev() {
            if *is_dir && depth < MAX_WALK_DEPTH {
                stack.push((path.clone(), depth.saturating_add(1)));
            }
        }
        for (path, is_dir) in children {
            if is_dir {
                continue;
            }
            let Some(name) = path.strip_prefix(root).ok().and_then(dotted_module_name) else {
                continue;
            };
            *budget = budget.checked_sub(1).ok_or_else(|| {
                ProjectError::new(format!(
                    "module roots contain more than {MAX_DISCOVERED_FILES} `.mr` files"
                ))
            })?;
            out.push((name, path));
        }
    }
    Ok(())
}

/// Discover modules for `entry_file` using the nearest `morrow.toml`, applying optional
/// `overrides` (open editor buffers keyed by canonical path) and explicit `cli_libs`.
///
/// The entry module is always `SourceId(0)`. Without a `morrow.toml`, only the entry and
/// `cli_libs` are loaded: sibling files are never picked up implicitly.
///
/// Load order: entry, `[libs]` (minus names in `cli_libs`), `cli_libs`, then every module
/// found under `[modules].roots` whose name is not already taken.
pub fn discover_sources(
    entry_file: &Path,
    entry_text: &str,
    overrides: &BTreeMap<PathBuf, String>,
    cli_libs: &[(String, PathBuf)],
) -> Result<(SourceSet, String, Option<Manifest>), ProjectError> {
    let manifest = find_manifest(entry_file)
        .map(|path| load_manifest(&path))
        .transpose()?;
    let root = entry_module_name(entry_file, manifest.as_ref());
    let entry_path = normalize(entry_file);

    reject_sys_libs(manifest.as_ref(), cli_libs)?;
    let mut sources = SourceSet::new();
    sources
        .add_with_origin(root.clone(), entry_text, entry_file.display().to_string())
        .map_err(|err| {
            ProjectError::new(format!("cannot load `{}`: {err}", entry_file.display()))
        })?;

    if let Some(manifest) = &manifest {
        for (name, rel) in &manifest.libs {
            if cli_libs.iter().any(|(cli_name, _)| cli_name == name) {
                continue;
            }
            let path = manifest.root_dir.join(rel);
            if normalize(&path) == entry_path {
                continue;
            }
            let text = read_module(&path, overrides)?;
            add_module(&mut sources, name, text, &path)?;
        }
    }

    for (name, path) in cli_libs {
        let text = read_module(path, overrides)?;
        add_module(&mut sources, name, text, path)?;
    }

    if let Some(manifest) = &manifest {
        let mut found = Vec::new();
        let mut budget = MAX_DISCOVERED_FILES;
        for rel in &manifest.module_roots {
            walk_root(&manifest.root_dir.join(rel), &mut found, &mut budget)?;
        }
        for (name, path) in found {
            if is_reserved_std_module(&name)
                || sources.get_by_name(&name).is_some()
                || normalize(&path) == entry_path
            {
                continue;
            }
            if name == SYS_MODULE {
                return Err(ProjectError::new(format!(
                    "`{}` cannot be module `sys`: that name is reserved for the CLI host \
                     interface (rename the file)",
                    path.display()
                )));
            }
            let text = read_module(&path, overrides)?;
            add_module(&mut sources, &name, text, &path)?;
        }
    }

    add_sys_if_imported(&mut sources)?;
    Ok((sources, root, manifest))
}

/// Refuse a user-supplied `sys` lib: the name belongs to the built-in CLI host interface.
fn reject_sys_libs(
    manifest: Option<&Manifest>,
    cli_libs: &[(String, PathBuf)],
) -> Result<(), ProjectError> {
    let in_manifest = manifest.is_some_and(|m| m.libs.contains_key(SYS_MODULE));
    let on_cli = cli_libs.iter().any(|(name, _)| name == SYS_MODULE);
    if in_manifest || on_cli {
        let place = if on_cli {
            "`--lib sys=...`"
        } else {
            "`[libs] sys` in morrow.toml"
        };
        return Err(ProjectError::new(format!(
            "{place} is not allowed: `sys` is reserved for the built-in CLI host interface \
             (`import sys` works without a lib; rename your module)"
        )));
    }
    Ok(())
}

/// Add the built-in `sys` interface when any loaded module imports `sys` and no module of
/// that name exists yet.
fn add_sys_if_imported(sources: &mut SourceSet) -> Result<(), ProjectError> {
    if sources.get_by_name(SYS_MODULE).is_some()
        || !sources.files().iter().any(|file| imports_sys(&file.text))
    {
        return Ok(());
    }
    sources
        .add_with_origin(SYS_MODULE, SYS_INTERFACE, SYS_ORIGIN)
        .map(|_| ())
        .map_err(|err| ProjectError::new(format!("cannot load the `sys` interface: {err}")))
}

/// Whether `text` has an `import sys` (optionally `as alias`) item.
///
/// Lexing errors are ignored here; the compiler reports them with their real spans.
pub fn imports_sys(text: &str) -> bool {
    let mut diags = Vec::new();
    let tokens = morrow_syntax::lex(SourceId(0), text, &mut diags);
    tokens.windows(3).any(|window| {
        matches!(
            window,
            [import, name, next]
                if import.kind == TokenKind::Import
                    && matches!(&name.kind, TokenKind::Ident(word) if word == SYS_MODULE)
                    && next.kind != TokenKind::Dot
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh scratch directory for one test.
    fn scratch(test: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("morrow-project-tests-{}", std::process::id()))
            .join(test);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::canonicalize(dir).unwrap()
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, text).unwrap();
    }

    fn names(sources: &SourceSet) -> Vec<&str> {
        sources.files().iter().map(|f| f.name.as_str()).collect()
    }

    fn parse_err(text: &str) -> String {
        parse_manifest(text, Path::new("/p")).unwrap_err().message
    }

    #[test]
    fn parses_full_manifest() {
        let text = r#"
# A demo project.
[package]
name = "demo" # trailing comment
morrow = '0.2'

[modules]
roots = ["src", "lib"]
entries = [
    "src/main.mr", # the CLI entry
    "src/tool.mr",
]

[libs]
zdeck = "vendor/zdeck.mr"
"util.text" = "lib/te\"xt.mr"

[limits]
fuel = 2_000
memory = 4096
depth = 8
"#;
        let manifest = parse_manifest(text, Path::new("/proj")).unwrap();
        assert_eq!(manifest.root_dir, PathBuf::from("/proj"));
        assert_eq!(manifest.package_name.as_deref(), Some("demo"));
        assert_eq!(manifest.morrow_version.as_deref(), Some("0.2"));
        assert_eq!(
            manifest.module_roots,
            vec![PathBuf::from("src"), PathBuf::from("lib")]
        );
        assert_eq!(
            manifest.entries,
            vec![PathBuf::from("src/main.mr"), PathBuf::from("src/tool.mr")]
        );
        assert_eq!(
            manifest.libs.get("zdeck"),
            Some(&PathBuf::from("vendor/zdeck.mr"))
        );
        assert_eq!(
            manifest.libs.get("util.text"),
            Some(&PathBuf::from("lib/te\"xt.mr"))
        );
        assert_eq!(
            manifest.limits,
            Limits {
                fuel: 2000,
                memory_bytes: 4096,
                call_depth: 8
            }
        );
    }

    #[test]
    fn empty_manifest_uses_defaults() {
        let manifest = parse_manifest("# nothing\n\n", Path::new("/p")).unwrap();
        assert_eq!(manifest, Manifest::empty(PathBuf::from("/p")));
        let manifest = parse_manifest("[limits]\nfuel = 7\r\n", Path::new("/p")).unwrap();
        assert_eq!(manifest.limits.fuel, 7);
        assert!(manifest.limits_set.fuel && !manifest.limits_set.memory);
        assert_eq!(manifest.limits.memory_bytes, Limits::default().memory_bytes);
    }

    #[test]
    fn string_escapes() {
        let manifest = parse_manifest(
            "[package]\nname = \"a\\tb\\\\c\\u00e9\\U0001F600\\n\"\n",
            Path::new("/p"),
        )
        .unwrap();
        assert_eq!(manifest.package_name.as_deref(), Some("a\tb\\cé😀\n"));
    }

    #[test]
    fn errors_carry_line_numbers() {
        assert_eq!(
            parse_err("[package]\nname = \"x\"\n\n[dependencies]\n"),
            "4: unknown section `[dependencies]`; expected [package], [modules], [libs], or [limits]"
        );
        assert_eq!(
            parse_err("name = \"x\"\n"),
            "1: key `name` must be inside a section such as [package]"
        );
        assert_eq!(
            parse_err("[package]\nversion = \"1\"\n"),
            "2: unknown key `version` in [package]; expected `name`, `morrow`"
        );
        assert_eq!(
            parse_err("[package]\nname \"x\"\n"),
            "2: expected `=` after key `name`"
        );
        assert_eq!(
            parse_err("[package]\nname = \"x\" extra\n"),
            "2: unexpected `e` after value"
        );
        assert_eq!(
            parse_err("[package]\nname = \"x\n"),
            "2: unterminated string"
        );
        assert_eq!(
            parse_err("[limits]\nfuel = \"lots\"\n"),
            "2: `fuel` must be a non-negative integer, found a string"
        );
        assert_eq!(
            parse_err("[limits]\nfuel = -1\n"),
            "2: negative numbers are not allowed here"
        );
        assert_eq!(
            parse_err("[limits]\ndepth = 99999999999\n"),
            "2: `depth` 99999999999 is too large"
        );
        assert_eq!(
            parse_err("[limits]\nfuel = 1__0\n"),
            "2: expected a non-negative integer"
        );
        assert_eq!(
            parse_err("[limits]\nfuel = 1\nfuel = 2\n"),
            "3: key `fuel` is defined more than once in [limits]"
        );
        assert_eq!(
            parse_err("[limits]\n[limits]\n"),
            "2: section `[limits]` is defined more than once"
        );
        assert_eq!(
            parse_err("[modules]\nroots = [\n  \"src\",\n  3,\n]\n"),
            "4: arrays may only contain strings"
        );
        assert_eq!(
            parse_err("[modules]\nroots = [\"src\"\n"),
            "2: unterminated array; expected `]`"
        );
        assert_eq!(
            parse_err("[modules]\nroots = \"src\"\n"),
            "2: `roots` must be an array of strings, found a string"
        );
        assert_eq!(
            parse_err("[libs]\nutil.text = \"a.mr\"\n"),
            "2: dotted keys must be quoted, e.g. `\"util.text\" = \"lib/text.mr\"`"
        );
        assert_eq!(
            parse_err("[libs]\n\"9bad\" = \"a.mr\"\n"),
            "2: library name `9bad` is not a valid module name (dotted identifiers)"
        );
        assert_eq!(
            parse_err("[libs]\n\"std.io\" = \"a.mr\"\n"),
            "2: library name `std.io` is reserved for the standard library"
        );
        assert_eq!(
            parse_err("[package\nname = \"x\"\n"),
            "1: unterminated section header; expected `]`"
        );
        assert_eq!(
            parse_err("[package]\nname =\n"),
            "2: missing value after `=`"
        );
        assert_eq!(
            parse_err("[package]\nname = true\n"),
            "2: unsupported value; expected a \"string\", an integer, or a [\"string\", ...] array"
        );
    }

    #[test]
    fn load_manifest_prefixes_path() {
        let dir = scratch("load_manifest_prefixes_path");
        let path = dir.join(MANIFEST_FILE);
        write(&path, "[bogus]\n");
        let err = load_manifest(&path).unwrap_err().message;
        assert_eq!(
            err,
            format!(
                "{}:1: unknown section `[bogus]`; expected [package], [modules], [libs], or [limits]",
                path.display()
            )
        );
        let missing = load_manifest(&dir.join("nope.toml")).unwrap_err().message;
        assert!(missing.starts_with("cannot read"), "{missing}");
    }

    #[test]
    fn module_names() {
        assert_eq!(
            dotted_module_name(Path::new("foo/bar.mr")).as_deref(),
            Some("foo.bar")
        );
        assert_eq!(
            dotted_module_name(Path::new("main.mr")).as_deref(),
            Some("main")
        );
        assert_eq!(dotted_module_name(Path::new("foo/bar.txt")), None);
        assert_eq!(dotted_module_name(Path::new("my-file.mr")), None);
        assert_eq!(dotted_module_name(Path::new("match/x.mr")), None);
        assert_eq!(dotted_module_name(Path::new("../x.mr")), None);
        assert_eq!(
            file_module_name(Path::new("dir/zdeck_completer.mr")),
            "zdeck_completer"
        );
        assert_eq!(file_module_name(Path::new("my-script.mr")), "main");
        assert_eq!(file_module_name(Path::new("dir/match.mr")), "main");
        assert!(is_module_name("util.text"));
        assert!(!is_module_name("util..text"));
        assert!(!is_module_name(""));
    }

    #[test]
    fn standalone_file_loads_only_entry_and_cli_libs() {
        let dir = scratch("standalone_file_loads_only_entry_and_cli_libs");
        let entry = dir.join("app.mr");
        write(&entry, "import helper\n");
        write(&dir.join("helper.mr"), "pub fn x() -> Int { 1 }\n");
        write(&dir.join("other.mr"), "pub fn y() -> Int { 2 }\n");

        let (sources, root, manifest) =
            discover_sources(&entry, "import helper\n", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(root, "app");
        assert!(manifest.is_none());
        assert_eq!(
            names(&sources),
            vec!["app"],
            "siblings are never auto-loaded"
        );
        let first = sources.files().first().unwrap();
        assert_eq!(first.id, morrow_core::SourceId(0));
        assert_eq!(
            first.origin.as_deref(),
            Some(entry.display().to_string().as_str())
        );

        let cli = vec![(String::from("helper"), dir.join("helper.mr"))];
        let (sources, _, _) =
            discover_sources(&entry, "import helper\n", &BTreeMap::new(), &cli).unwrap();
        assert_eq!(names(&sources), vec!["app", "helper"]);

        let missing = vec![(String::from("nope"), dir.join("nope.mr"))];
        let err = discover_sources(&entry, "", &BTreeMap::new(), &missing).unwrap_err();
        assert!(err.message.starts_with("cannot read"), "{}", err.message);
    }

    #[test]
    fn manifest_libs_and_module_roots() {
        let dir = scratch("manifest_libs_and_module_roots");
        write(
            &dir.join(MANIFEST_FILE),
            "[modules]\nroots = [\"src\"]\n\n[libs]\nzdeck = \"vendor/zdeck.mr\"\n\"util.text\" = \"vendor/text.mr\"\n\n[limits]\nfuel = 500\n",
        );
        write(&dir.join("vendor/zdeck.mr"), "// zdeck\n");
        write(&dir.join("vendor/text.mr"), "// text\n");
        write(&dir.join("src/main.mr"), "// on disk\n");
        write(&dir.join("src/foo/bar.mr"), "// bar\n");
        write(&dir.join("src/foo/baz/deep.mr"), "// deep\n");
        write(&dir.join("src/aaa.mr"), "// aaa\n");
        write(&dir.join("src/not-a-module.mr"), "// skipped\n");
        write(&dir.join("src/.hidden/x.mr"), "// skipped\n");
        write(&dir.join("src/notes.txt"), "skipped\n");

        let entry = dir.join("src/main.mr");
        let (sources, root, manifest) =
            discover_sources(&entry, "// buffer\n", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(root, "main");
        assert_eq!(manifest.unwrap().limits.fuel, 500);
        assert_eq!(
            names(&sources),
            vec![
                "main",
                "util.text",
                "zdeck",
                "aaa",
                "foo.bar",
                "foo.baz.deep"
            ]
        );
        assert_eq!(
            sources.get_by_name("main").unwrap().text,
            "// buffer\n",
            "the entry text comes from the caller, not from disk"
        );

        // A nested entry gets its dotted name.
        let nested = dir.join("src/foo/bar.mr");
        let (sources, root, _) =
            discover_sources(&nested, "// bar\n", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(root, "foo.bar");
        assert_eq!(names(&sources).first(), Some(&"foo.bar"));
        assert_eq!(
            names(&sources).iter().filter(|n| **n == "foo.bar").count(),
            1,
            "the entry is not loaded twice"
        );

        // An entry outside every module root falls back to its file stem.
        let script = dir.join("scripts/tool.mr");
        write(&script, "");
        let (_, root, _) = discover_sources(&script, "", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(root, "tool");
    }

    #[test]
    fn overrides_and_cli_libs_take_precedence() {
        let dir = scratch("overrides_and_cli_libs_take_precedence");
        write(
            &dir.join(MANIFEST_FILE),
            "[modules]\nroots = [\"src\"]\n[libs]\nzdeck = \"vendor/zdeck.mr\"\n",
        );
        write(&dir.join("vendor/zdeck.mr"), "// disk zdeck\n");
        write(&dir.join("alt/zdeck.mr"), "// alt zdeck\n");
        write(&dir.join("src/helper.mr"), "// disk helper\n");
        let entry = dir.join("src/main.mr");

        let mut overrides = BTreeMap::new();
        overrides.insert(
            dir.join("src/helper.mr"),
            String::from("// unsaved helper\n"),
        );
        overrides.insert(
            dir.join("vendor/zdeck.mr"),
            String::from("// unsaved zdeck\n"),
        );
        let (sources, _, _) = discover_sources(&entry, "", &overrides, &[]).unwrap();
        assert_eq!(
            sources.get_by_name("helper").unwrap().text,
            "// unsaved helper\n"
        );
        assert_eq!(
            sources.get_by_name("zdeck").unwrap().text,
            "// unsaved zdeck\n"
        );

        // `--lib zdeck=alt/zdeck.mr` replaces the manifest's zdeck.
        let cli = vec![(String::from("zdeck"), dir.join("alt/zdeck.mr"))];
        let (sources, _, _) = discover_sources(&entry, "", &BTreeMap::new(), &cli).unwrap();
        assert_eq!(sources.get_by_name("zdeck").unwrap().text, "// alt zdeck\n");
        assert_eq!(
            sources.get_by_name("zdeck").unwrap().origin.as_deref(),
            Some(dir.join("alt/zdeck.mr").display().to_string().as_str())
        );
        // A CLI lib also shadows a module discovered under the roots.
        let cli = vec![(String::from("helper"), dir.join("alt/zdeck.mr"))];
        let (sources, _, _) = discover_sources(&entry, "", &BTreeMap::new(), &cli).unwrap();
        assert_eq!(
            sources.get_by_name("helper").unwrap().text,
            "// alt zdeck\n"
        );
    }

    #[test]
    fn broken_manifest_and_missing_root_are_errors() {
        let dir = scratch("broken_manifest_and_missing_root_are_errors");
        write(&dir.join(MANIFEST_FILE), "[package]\nname = 1\n");
        let entry = dir.join("main.mr");
        let err = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap_err();
        assert!(
            err.message
                .ends_with(":2: `name` must be a string, found an integer"),
            "{}",
            err.message
        );

        write(&dir.join(MANIFEST_FILE), "[modules]\nroots = [\"nope\"]\n");
        let err = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap_err();
        assert!(
            err.message.starts_with("cannot read module root"),
            "{}",
            err.message
        );
    }

    #[test]
    fn discovery_is_bounded() {
        let dir = scratch("discovery_is_bounded");
        write(&dir.join(MANIFEST_FILE), "[modules]\nroots = [\"src\"]\n");
        // Ten levels deep: only the first MAX_WALK_DEPTH levels below the root are walked.
        let mut deep = dir.join("src");
        for level in 0..10 {
            deep = deep.join(format!("d{level}"));
            write(&deep.join("m.mr"), "");
        }
        let entry = dir.join("main.mr");
        let (sources, _, _) = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(sources.files().len(), MAX_WALK_DEPTH.saturating_add(1));

        for idx in 0..=MAX_DISCOVERED_FILES {
            write(&dir.join(format!("src/many/f{idx}.mr")), "");
        }
        let err = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap_err();
        assert_eq!(
            err.message,
            format!("module roots contain more than {MAX_DISCOVERED_FILES} `.mr` files")
        );
    }

    #[test]
    fn find_manifest_walks_upwards() {
        let dir = scratch("find_manifest_walks_upwards");
        write(&dir.join(MANIFEST_FILE), "");
        write(&dir.join("a/b/c.mr"), "");
        assert_eq!(
            find_manifest(&dir.join("a/b/c.mr")),
            Some(dir.join(MANIFEST_FILE))
        );
        assert_eq!(
            find_manifest(&dir.join("a/b/unsaved.mr")),
            Some(dir.join(MANIFEST_FILE)),
            "a file that does not exist yet still finds its project"
        );
        assert_eq!(find_manifest(&dir.join("a")), Some(dir.join(MANIFEST_FILE)));
    }

    #[test]
    fn detects_sys_imports() {
        assert!(imports_sys("import sys\n"));
        assert!(imports_sys("#!/usr/bin/env morrow\nimport sys as s;"));
        assert!(imports_sys("import std.toml\nimport sys"));
        assert!(!imports_sys("import sys.extra\n"));
        assert!(!imports_sys("import system\n"));
        assert!(!imports_sys("const S = \"import sys\"\n// import sys\n"));
    }

    #[test]
    fn provides_sys_only_when_imported() {
        let dir = scratch("provides_sys_only_when_imported");
        let entry = dir.join("tool.mr");
        let (sources, _, _) =
            discover_sources(&entry, "import sys\n", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(names(&sources), vec!["tool", "sys"]);
        let sys = sources.get_by_name("sys").unwrap();
        assert_eq!(sys.text, SYS_INTERFACE);
        assert_eq!(sys.origin.as_deref(), Some(SYS_ORIGIN));

        let (sources, _, _) =
            discover_sources(&entry, "pub fn main() {}\n", &BTreeMap::new(), &[]).unwrap();
        assert_eq!(names(&sources), vec!["tool"]);

        // A lib that imports `sys` pulls it in too.
        write(&dir.join("helper.mr"), "import sys\npub fn x() {}\n");
        let libs = [(String::from("helper"), dir.join("helper.mr"))];
        let (sources, _, _) =
            discover_sources(&entry, "import helper\n", &BTreeMap::new(), &libs).unwrap();
        assert_eq!(names(&sources), vec!["tool", "helper", "sys"]);
    }

    #[test]
    fn rejects_user_sys_modules() {
        let dir = scratch("rejects_user_sys_modules");
        let entry = dir.join("tool.mr");
        write(&dir.join("mine.mr"), "");
        let libs = [(String::from("sys"), dir.join("mine.mr"))];
        let err = discover_sources(&entry, "import sys\n", &BTreeMap::new(), &libs).unwrap_err();
        assert!(
            err.message.contains("`--lib sys=...` is not allowed"),
            "{}",
            err.message
        );

        write(&dir.join(MANIFEST_FILE), "[libs]\nsys = \"mine.mr\"\n");
        let err = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap_err();
        assert!(err.message.contains("`[libs] sys`"), "{}", err.message);

        write(&dir.join(MANIFEST_FILE), "[modules]\nroots = [\"src\"]\n");
        write(&dir.join("src/sys.mr"), "");
        let err = discover_sources(&entry, "", &BTreeMap::new(), &[]).unwrap_err();
        assert!(
            err.message.contains("reserved for the CLI host"),
            "{}",
            err.message
        );
    }
}
