//! Borrow user modules and bundled source text for the lifetime of compilation.
//! Keep `SourceSet` insertion order, including preinstalled overrides. The order
//! determines source IDs in bytecode, diagnostics and debug sidecars.
use alloc::vec::Vec;
use morrow_core::{SourceError, SourceId, SourceSet, limits::MAX_SOURCE_BYTES};

#[derive(Debug, Clone, Copy)]
pub struct File<'a> {
    pub id: SourceId,
    pub name: &'a str,
    pub text: &'a str,
}

#[derive(Debug)]
pub struct Sources<'a> {
    pub files: Vec<File<'a>>,
}

impl<'a> Sources<'a> {
    pub fn new(sources: &'a SourceSet) -> Self {
        Self {
            files: sources
                .files()
                .iter()
                .map(|f| File {
                    id: f.id,
                    name: &f.name,
                    text: &f.text,
                })
                .collect(),
        }
    }

    pub fn add_builtins(&mut self, modules: &[(&'a str, &'a str)]) -> Result<(), SourceError> {
        self.files.reserve(modules.len());
        for &(name, text) in modules {
            if self.get_by_name(name).is_some() {
                continue;
            }
            if name.is_empty() {
                return Err(SourceError::EmptyName);
            }
            if text.len() > MAX_SOURCE_BYTES {
                return Err(SourceError::SourceTooLarge {
                    name: name.into(),
                    bytes: text.len(),
                });
            }
            let id = u32::try_from(self.files.len()).map_err(|_| SourceError::TooManyModules)?;
            self.files.push(File {
                id: SourceId(id),
                name,
                text,
            });
        }
        Ok(())
    }

    pub fn get_by_id(&self, id: SourceId) -> Option<&File<'a>> {
        self.files.get(usize::try_from(id.0).ok()?)
    }

    pub fn get_by_name(&self, name: &str) -> Option<&File<'a>> {
        self.files.iter().find(|f| f.name == name)
    }
}
