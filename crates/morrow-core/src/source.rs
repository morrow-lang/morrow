use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::limits::MAX_SOURCE_BYTES;
use crate::span::SourceId;

/// One named UTF-8 source module held in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub id: SourceId,
    pub name: String,
    pub text: String,
    /// Optional host-supplied display path (for example `src/main.mr`). Core never reads disk.
    pub origin: Option<String>,
}

/// Errors when adding modules to a `SourceSet`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    EmptyName,
    ReservedModule(String),
    DuplicateModule(String),
    SourceTooLarge { name: String, bytes: usize },
    TooManyModules,
}

impl core::error::Error for SourceError {}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyName => f.write_str("module name cannot be empty"),
            Self::ReservedModule(name) => {
                write!(
                    f,
                    "module name `{name}` is reserved for the standard library"
                )
            }
            Self::DuplicateModule(name) => write!(f, "duplicate module `{name}`"),
            Self::SourceTooLarge { name, bytes } => {
                write!(
                    f,
                    "module `{name}` exceeds max source size ({bytes} > {MAX_SOURCE_BYTES} bytes)"
                )
            }
            Self::TooManyModules => f.write_str("too many modules in SourceSet"),
        }
    }
}

/// Returns `true` if `name` is reserved for the bundled standard library (`std` or `std.*`).
pub fn is_reserved_std_module(name: &str) -> bool {
    name == "std" || name.starts_with("std.")
}

/// Sans-I/O collection of named Morrow source modules.
#[derive(Debug, Default, Clone)]
pub struct SourceSet {
    files: Vec<SourceFile>,
}

impl SourceSet {
    pub const fn new() -> Self {
        Self { files: Vec::new() }
    }

    pub fn add(
        &mut self,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<SourceId, SourceError> {
        self.add_inner(name.into(), text.into(), None, false)
    }

    pub fn add_with_origin(
        &mut self,
        name: impl Into<String>,
        text: impl Into<String>,
        origin: impl Into<String>,
    ) -> Result<SourceId, SourceError> {
        self.add_inner(name.into(), text.into(), Some(origin.into()), false)
    }

    /// Add a bundled standard-library module (`std.*`). Ignores duplicates if already installed.
    pub fn add_builtin(
        &mut self,
        name: impl Into<String>,
        text: impl Into<String>,
    ) -> Result<SourceId, SourceError> {
        let name = name.into();
        if let Some(existing) = self.get_by_name(&name) {
            return Ok(existing.id);
        }
        self.add_inner(name, text.into(), None, true)
    }

    fn add_inner(
        &mut self,
        name: String,
        text: String,
        origin: Option<String>,
        allow_std: bool,
    ) -> Result<SourceId, SourceError> {
        if name.is_empty() {
            return Err(SourceError::EmptyName);
        }
        if !allow_std && is_reserved_std_module(&name) {
            return Err(SourceError::ReservedModule(name));
        }
        if self.files.iter().any(|f| f.name == name) {
            return Err(SourceError::DuplicateModule(name));
        }
        if text.len() > MAX_SOURCE_BYTES {
            return Err(SourceError::SourceTooLarge {
                name,
                bytes: text.len(),
            });
        }
        let raw_id = u32::try_from(self.files.len()).map_err(|_| SourceError::TooManyModules)?;
        let id = SourceId(raw_id);
        self.files.push(SourceFile {
            id,
            name,
            text,
            origin,
        });
        Ok(id)
    }

    pub fn files(&self) -> &[SourceFile] {
        &self.files
    }

    pub fn get_by_id(&self, id: SourceId) -> Option<&SourceFile> {
        usize::try_from(id.0)
            .ok()
            .and_then(|idx| self.files.get(idx))
    }

    pub fn get_by_name(&self, name: &str) -> Option<&SourceFile> {
        self.files.iter().find(|f| f.name == name)
    }
}
