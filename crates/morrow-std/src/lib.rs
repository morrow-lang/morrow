#![no_std]

use morrow_core::{SourceError, SourceSet};

/// All bundled pure Morrow standard library modules as `(module_name, source_text)`.
pub const MODULES: &[(&str, &str)] = &[];

/// Install every bundled `std.*` module into `sources`, preserving existing `SourceId`s.
pub fn install(sources: &mut SourceSet) -> Result<(), SourceError> {
    for &(name, text) in MODULES {
        sources.add_builtin(name, text)?;
    }
    Ok(())
}

/// Look up the embedded source text of a standard library module by canonical name.
pub fn get(name: &str) -> Option<&'static str> {
    MODULES
        .iter()
        .find(|&&(mod_name, _)| mod_name == name)
        .map(|&(_, text)| text)
}
