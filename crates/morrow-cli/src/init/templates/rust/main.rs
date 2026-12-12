//! {{name}}: a Rust application that embeds Morrow plugins.
//!
//! The host loads `plugins/sample.mr` through a transactional live reloader, calls it through
//! the typed bindings in `src/bindings.rs`, and records every call as a replayable transcript
//! in `traces/latest.json`.
//!
//!     cargo run              load the plugin, call it once, record the call
//!     cargo run -- --watch   keep running and reload the plugin whenever the file changes
//!     cargo test             check the reloader against the sample plugin

mod bindings {
    #![allow(dead_code)]
    include!("bindings.rs");
}

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use morrow::{CompileOptions, HostValue, Instance, Limits, Program, SourceSet, Vm};

/// The plugin this host loads and watches.
const PLUGIN_PATH: &str = "plugins/sample.mr";

/// Module name of the plugin. It is the file stem, the name `morrow check` and `morrow replay`
/// give it, so the transcripts this host records replay with the CLI.
const PLUGIN_MODULE: &str = "sample";

/// Where every call is recorded.
const LATEST_TRACE: &str = "traces/latest.json";

/// Budget of every call: the same values as `[limits]` in `morrow.toml`.
const LIMITS: Limits = Limits {
    fuel: 100_000,
    memory_bytes: 1_048_576,
    call_depth: 64,
};

// @@HOST@@

/// The plugin generation that currently serves calls.
struct Active {
    generation: u64,
    program: Arc<Program>,
    instance: Instance<Host>,
}

/// The check a candidate failed. The previous generation keeps serving.
#[derive(Debug)]
enum Rejected {
    Read(String),
    Compile(String),
    Contract(String),
    Permissions(Vec<&'static str>),
    Tests(Vec<String>),
    Link(String),
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read(why) => write!(f, "cannot read the plugin: {why}"),
            Self::Compile(why) => write!(f, "does not compile:\n{why}"),
            Self::Contract(why) => write!(f, "does not match interfaces/host.mr: {why}"),
            Self::Permissions(names) => write!(
                f,
                "`{EXPORT}` may call host functions outside this host's ceiling: {}",
                names.join(", ")
            ),
            Self::Tests(names) => write!(f, "failing tests: {}", names.join(", ")),
            Self::Link(why) => write!(f, "cannot link: {why}"),
        }
    }
}

/// What one reload attempt did.
#[derive(Debug)]
enum Reload {
    /// The file has not changed since the last attempt.
    Unchanged,
    /// A new generation passed every check and now serves calls.
    Swapped(u64),
    /// The candidate failed a check; the active generation, if any, is untouched.
    Rejected(Rejected),
}

/// Transactional live reloading: a candidate replaces the active plugin only after it
/// compiles, matches the interface contract, stays inside the capability ceiling, and passes
/// its own tests. If any step fails, the previous generation keeps serving.
struct Reloader {
    path: PathBuf,
    fingerprint: Option<String>,
    active: Option<Active>,
}

impl Reloader {
    fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            fingerprint: None,
            active: None,
        }
    }

    fn reload(&mut self) -> Reload {
        let source = match fs::read_to_string(&self.path) {
            Ok(source) => source,
            Err(err) => {
                let why = format!("{}: {err}", self.path.display());
                return Reload::Rejected(Rejected::Read(why));
            }
        };
        let fingerprint = morrow::sha256::sha256_hex(source.as_bytes());
        if self.fingerprint.as_deref() == Some(fingerprint.as_str()) {
            return Reload::Unchanged;
        }
        self.fingerprint = Some(fingerprint);
        match check_candidate(&source) {
            Ok((program, instance)) => {
                let generation = self.active.as_ref().map_or(1, |active| active.generation + 1);
                self.active = Some(Active {
                    generation,
                    program,
                    instance,
                });
                Reload::Swapped(generation)
            }
            Err(rejected) => Reload::Rejected(rejected),
        }
    }
}

/// The plugin source, then the interface the bindings were generated from. This is the order
/// `morrow check` loads them in; the program digest in every transcript depends on it.
fn plugin_sources(source: &str) -> Result<SourceSet, Rejected> {
    let mut sources = SourceSet::new();
    sources
        .add(PLUGIN_MODULE, source)
        .map_err(|err| Rejected::Compile(err.to_string()))?;
    sources
        .add("host", bindings::INTERFACE_SOURCE)
        .map_err(|err| Rejected::Compile(err.to_string()))?;
    Ok(sources)
}

/// Every check a candidate must pass before it may replace the active generation.
fn check_candidate(source: &str) -> Result<(Arc<Program>, Instance<Host>), Rejected> {
    let sources = plugin_sources(source)?;
    // 1. Compile the production program.
    let program = morrow::compile_with_options(&sources, PLUGIN_MODULE, &CompileOptions::default())
        .map_err(|err| Rejected::Compile(err.to_string()))?;
    // 2. Its exports and externs must match the interface the bindings were generated from.
    bindings::verify(&program).map_err(|err| Rejected::Contract(err.to_string()))?;
    // 3. The export may only reach host functions inside this host's ceiling. The analysis
    //    reads the bytecode and runs nothing.
    let reached = bindings::reachable_capabilities(&program, EXPORT)
        .ok_or_else(|| Rejected::Contract(format!("missing export `{EXPORT}`")))?;
    let denied: Vec<&'static str> = reached
        .iter()
        .filter(|capability| !CAPABILITY_CEILING.contains(capability))
        .map(|capability| capability.name())
        .collect();
    if !denied.is_empty() {
        return Err(Rejected::Permissions(denied));
    }
    // 4. The plugin's own `test` blocks must pass, with their mocks, inside the sandbox.
    let options = CompileOptions {
        include_tests: true,
        ..CompileOptions::default()
    };
    let tests = morrow::compile_with_options(&sources, PLUGIN_MODULE, &options)
        .map_err(|err| Rejected::Compile(err.to_string()))?;
    let failed: Vec<String> = morrow::run_tests(&tests, LIMITS)
        .results
        .into_iter()
        .filter(|test| !test.passed)
        .map(|test| test.name)
        .collect();
    if !failed.is_empty() {
        return Err(Rejected::Tests(failed));
    }
    // 5. Link every extern to `Host`.
    let instance =
        bindings::instantiate::<Host>(&program).map_err(|err| Rejected::Link(err.to_string()))?;
    Ok((program, instance))
}

/// Call the active plugin with the sample request and record the call in `traces/latest.json`.
fn serve(active: &Active, vm: &mut Vm, host: &mut Host) -> Result<(), String> {
    let args = sample_request().map_err(|err| err.to_string())?;
    let (result, transcript) = active
        .instance
        .record(vm, host, EXPORT, &args, LIMITS)
        .map_err(|err| err.to_string())?;
    let outcome = result.map_err(|trap| trap.to_string())?;
    let answer = describe(&outcome.value).map_err(|err| err.to_string())?;
    println!(
        "generation {}: {answer} ({} fuel)",
        active.generation, outcome.stats.fuel_used
    );
    if let Some(dir) = Path::new(LATEST_TRACE).parent() {
        fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    fs::write(LATEST_TRACE, transcript.to_json() + "\n").map_err(|err| err.to_string())?;
    println!("recorded {LATEST_TRACE}; replay it with `morrow replay {PLUGIN_PATH} {LATEST_TRACE}`");
    Ok(())
}

fn main() -> ExitCode {
    let watch = std::env::args().skip(1).any(|arg| arg == "--watch");
    let mut reloader = Reloader::new(PLUGIN_PATH);
    let mut vm = Vm::new();
    let mut host = Host;
    loop {
        match reloader.reload() {
            Reload::Unchanged => {}
            Reload::Swapped(generation) => {
                println!("loaded {PLUGIN_PATH} as generation {generation}");
                if let Some(active) = &reloader.active {
                    let reach = bindings::reachable_capabilities(&active.program, EXPORT);
                    let names: Vec<&str> = reach.iter().flatten().map(|c| c.name()).collect();
                    println!("`{EXPORT}` may call: {}", names.join(", "));
                    if let Err(err) = serve(active, &mut vm, &mut host) {
                        eprintln!("call failed: {err}");
                    }
                }
            }
            Reload::Rejected(why) => match &reloader.active {
                Some(active) => eprintln!(
                    "rejected {PLUGIN_PATH}: {why}\nkeeping generation {}",
                    active.generation
                ),
                None => eprintln!("rejected {PLUGIN_PATH}: {why}"),
            },
        }
        if !watch {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if reloader.active.is_some() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A private copy of the sample plugin that a test can break and repair.
    fn scratch_plugin(test: &str) -> (PathBuf, String) {
        let dir = std::env::temp_dir().join(format!(
            "{}-{test}-{}",
            env!("CARGO_PKG_NAME"),
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.mr");
        let source = fs::read_to_string(PLUGIN_PATH).unwrap();
        fs::write(&path, &source).unwrap();
        (path, source)
    }

    #[test]
    fn the_sample_plugin_loads_serves_and_replays() {
        let mut reloader = Reloader::new(PLUGIN_PATH);
        assert!(matches!(reloader.reload(), Reload::Swapped(1)));
        assert!(matches!(reloader.reload(), Reload::Unchanged));
        let active = reloader.active.as_ref().unwrap();
        let args = sample_request().unwrap();
        let (result, transcript) = active
            .instance
            .record(&mut Vm::new(), &mut Host, EXPORT, &args, LIMITS)
            .unwrap();
        describe(&result.unwrap().value).unwrap();
        morrow::replay_transcript(&active.program, &transcript).unwrap();
    }

    #[test]
    fn a_rejected_candidate_keeps_the_previous_generation() {
        let (path, good) = scratch_plugin("reload");
        let mut reloader = Reloader::new(&path);
        assert!(matches!(reloader.reload(), Reload::Swapped(1)));

        let failing = format!("{good}\ntest \"always fails\" {{\n    assert(false)\n}}\n");
        fs::write(&path, failing).unwrap();
        assert!(matches!(
            reloader.reload(),
            Reload::Rejected(Rejected::Tests(_))
        ));

        fs::write(&path, "import host\n\npub fn {\n").unwrap();
        assert!(matches!(
            reloader.reload(),
            Reload::Rejected(Rejected::Compile(_))
        ));

        fs::write(&path, "import host\n\npub fn unrelated() -> Int {\n    1\n}\n").unwrap();
        assert!(matches!(
            reloader.reload(),
            Reload::Rejected(Rejected::Contract(_))
        ));

        assert_eq!(reloader.active.as_ref().map(|a| a.generation), Some(1));
        fs::write(&path, format!("{good}\n")).unwrap();
        assert!(matches!(reloader.reload(), Reload::Swapped(2)));
    }
    // @@HOST_TESTS@@
}
