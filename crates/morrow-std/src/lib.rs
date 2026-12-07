//! Morrow's bundled standard library: pure, deterministic `std.*` modules written in Morrow.
//!
//! The modules declare no `extern fn`, so importing them never grants a script a host
//! capability. They ship as source text and compile with the script that imports them;
//! dead-function pruning keeps only the functions a program actually reaches.

#![no_std]

use morrow_core::{SourceError, SourceSet};

/// All bundled pure Morrow standard library modules as `(module_name, source_text)`.
///
/// `std.regex` is present only with the `regex` feature, which a host enables together with
/// the VM's `regex` builtins; hosts without it never carry the module.
pub const MODULES: &[(&str, &str)] = &[
    ("std.math", include_str!("../../../std/math.mr")),
    ("std.text", include_str!("../../../std/text.mr")),
    ("std.path", include_str!("../../../std/path.mr")),
    ("std.encoding", include_str!("../../../std/encoding.mr")),
    ("std.semver", include_str!("../../../std/semver.mr")),
    ("std.ini", include_str!("../../../std/ini.mr")),
    ("std.toml", include_str!("../../../std/toml.mr")),
    #[cfg(feature = "regex")]
    ("std.regex", include_str!("../../../std/regex.mr")),
];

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
