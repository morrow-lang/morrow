//! Morrow's bundled standard library: pure, deterministic `std.*` modules written in Morrow.
//!
//! The modules declare no `extern fn`, so importing them never grants a script a host
//! capability. They ship as source text and compile with the script that imports them;
//! dead-function pruning keeps only the functions a program actually reaches.

#![no_std]

use morrow_core::{SourceError, SourceSet};

/// All bundled pure Morrow standard library modules as `(module_name, source_text)`.
///
/// Each module is present only with its Cargo feature, so a host carries just the modules it
/// enables; `all` turns on every pure module. The format modules (`std.json`, `std.toml`,
/// `std.yaml`) pull in `std.data`, the shared event stream and JSON Pointer document they
/// import. `std.regex` is present only with the `regex` feature, which a host enables together
/// with the VM's `regex` builtins.
pub const MODULES: &[(&str, &str)] = &[
    #[cfg(feature = "std-core")]
    ("std.math", include_str!("../std/math.mr")),
    #[cfg(feature = "std-core")]
    ("std.text", include_str!("../std/text.mr")),
    #[cfg(feature = "std-core")]
    ("std.path", include_str!("../std/path.mr")),
    #[cfg(feature = "std-core")]
    ("std.encoding", include_str!("../std/encoding.mr")),
    #[cfg(feature = "std-core")]
    ("std.unicode", include_str!("../std/unicode.mr")),
    #[cfg(feature = "std-semver")]
    ("std.semver", include_str!("../std/semver.mr")),
    #[cfg(feature = "std-ini")]
    ("std.ini", include_str!("../std/ini.mr")),
    #[cfg(feature = "std-toml")]
    ("std.toml", include_str!("../std/toml.mr")),
    #[cfg(feature = "regex")]
    ("std.regex", include_str!("../std/regex.mr")),
    #[cfg(feature = "std-data")]
    ("std.data", include_str!("../std/data.mr")),
    #[cfg(feature = "std-json")]
    ("std.json", include_str!("../std/json.mr")),
    #[cfg(feature = "std-yaml")]
    ("std.yaml", include_str!("../std/yaml.mr")),
    #[cfg(feature = "std-kdl")]
    ("std.kdl", include_str!("../std/kdl.mr")),
    #[cfg(feature = "std-units")]
    ("std.duration", include_str!("../std/duration.mr")),
    #[cfg(feature = "std-units")]
    ("std.size", include_str!("../std/size.mr")),
    #[cfg(feature = "std-net")]
    ("std.net", include_str!("../std/net.mr")),
    #[cfg(feature = "std-url")]
    ("std.url", include_str!("../std/url.mr")),
    #[cfg(feature = "std-time")]
    ("std.time", include_str!("../std/time.mr")),
    #[cfg(feature = "std-cron")]
    ("std.cron", include_str!("../std/cron.mr")),
    #[cfg(feature = "std-csv")]
    ("std.csv", include_str!("../std/csv.mr")),
    #[cfg(feature = "std-rand")]
    ("std.rand", include_str!("../std/rand.mr")),
    #[cfg(feature = "std-crypto")]
    ("std.crypto", include_str!("../std/crypto.mr")),
    #[cfg(feature = "std-bits")]
    ("std.bits", include_str!("../std/bits.mr")),
    #[cfg(feature = "std-args")]
    ("std.args", include_str!("../std/args.mr")),
    #[cfg(feature = "std-template")]
    ("std.template", include_str!("../std/template.mr")),
    #[cfg(feature = "std-glob")]
    ("std.glob", include_str!("../std/glob.mr")),
    #[cfg(feature = "std-diff")]
    ("std.diff", include_str!("../std/diff.mr")),
];

/// Borrow the bundled source table without embedding its strings in each
/// consumer of the public constant. Keep the table in this codegen unit.
#[allow(clippy::missing_const_for_fn)] // Const evaluation duplicates the bundled text across crates.
#[inline(never)]
pub fn modules() -> &'static [(&'static str, &'static str)] {
    MODULES
}

/// Install every bundled `std.*` module into `sources`, preserving existing `SourceId`s.
pub fn install(sources: &mut SourceSet) -> Result<(), SourceError> {
    for &(name, text) in modules() {
        sources.add_builtin(name, text)?;
    }
    Ok(())
}

/// Look up the embedded source text of a standard library module by canonical name.
pub fn get(name: &str) -> Option<&'static str> {
    modules()
        .iter()
        .find(|&&(mod_name, _)| mod_name == name)
        .map(|&(_, text)| text)
}
