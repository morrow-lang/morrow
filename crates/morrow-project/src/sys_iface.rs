//! The CLI-only `sys` host interface for standalone scripts.
//!
//! Only `morrow run` implements these functions, behind explicit `--allow-*` permissions.
//! The interface itself is pure Morrow source, so `morrow check`, `morrow test` (with
//! `mock sys.read_text = ...`), `morrow reach`, and `morrow lsp` see the same module
//! without performing any I/O.

/// Module name of the CLI host interface.
pub const SYS_MODULE: &str = "sys";

/// Morrow source of the `sys` interface module that `import sys` resolves to.
pub const SYS_INTERFACE: &str = r"//! CLI host interface for standalone scripts, implemented only by `morrow run`.
//! Every function except the output, `args`, and `exit` group needs an `--allow-*` flag.

/// What a path names on disk.
pub enum PathKind {
    Missing,
    File,
    Dir,
    Other,
}

/// One entry of a directory listing.
pub record DirEntry {
    name: String,
    kind: PathKind,
}

/// The exit code and captured output of a finished child process.
pub record ExecResult {
    code: Int,
    stdout: String,
    stderr: String,
}

/// The script arguments given after `--` (always allowed).
pub extern fn args() -> List<String>

/// Write `text` to stdout (always allowed; rejected with `--json`).
pub extern fn print(text: String)

/// Write `text` and a newline to stdout (always allowed; rejected with `--json`).
pub extern fn println(text: String)

/// Write `text` to stderr (always allowed).
pub extern fn eprint(text: String)

/// Write `text` and a newline to stderr (always allowed).
pub extern fn eprintln(text: String)

/// Stop the script and exit the process with `code` (always allowed).
pub extern fn exit(code: Int)

/// Read all of stdin as UTF-8 (`--allow-stdin`).
pub extern fn read_stdin() -> Result<String, String>

/// Read one line of stdin without its line ending, or `None` at end of input
/// (`--allow-stdin`).
pub extern fn read_line() -> Option<String>

/// The current working directory (`--allow-read`).
pub extern fn cwd() -> Result<String, String>

/// Read a UTF-8 text file (`--allow-read[=path]`).
pub extern fn read_text(path: String) -> Result<String, String>

/// List a directory, sorted by name (`--allow-read[=path]`).
pub extern fn list_dir(path: String) -> Result<List<DirEntry>, String>

/// What `path` names on disk (`--allow-read[=path]`).
pub extern fn path_kind(path: String) -> PathKind

/// Replace a file's contents atomically (`--allow-write[=path]`).
pub extern fn write_text(path: String, text: String) -> Result<Unit, String>

/// Append to a file, creating it if needed (`--allow-write[=path]`).
pub extern fn append_text(path: String, text: String) -> Result<Unit, String>

/// Create a directory and its missing parents (`--allow-write[=path]`).
pub extern fn make_dir(path: String) -> Result<Unit, String>

/// Remove a file or an empty directory (`--allow-write[=path]`).
pub extern fn remove(path: String) -> Result<Unit, String>

/// An environment variable, or `None` when it is unset (`--allow-env[=VAR]`).
pub extern fn env(name: String) -> Option<String>

/// Run `cmd` directly (no shell) with `args`, an empty environment, and `stdin` piped in
/// (`--allow-exec[=cmd]`).
pub extern fn exec(cmd: String, args: List<String>, stdin: String) -> Result<ExecResult, String>

/// Milliseconds since the Unix epoch (`--allow-clock`).
pub extern fn now_ms() -> Int
";
