//! Zero-dependency Language Server Protocol (LSP) server for Morrow.

use std::io::{self, BufRead, Write};

/// Run the Morrow language server over stdin/stdout until shutdown.
pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_with_io(stdin.lock(), stdout.lock())
}

/// Run the Morrow language server over arbitrary buffered reader/writer streams (for testing).
pub fn run_with_io<R: BufRead, W: Write>(_reader: R, _writer: W) -> io::Result<()> {
    Ok(())
}
