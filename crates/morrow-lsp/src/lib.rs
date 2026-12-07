//! Zero-dependency Language Server Protocol (LSP) server for Morrow.
//!
//! The server speaks JSON-RPC over `Content-Length` framed streams. Every open buffer is
//! re-analyzed on open, change, and save; when it typechecks cleanly its `test` blocks run
//! in-process in the sandboxed VM, so editors show live pass/fail results.

mod completion;
mod handlers;
pub mod json;
pub mod pos;
pub mod rpc;
mod server;

use std::io::{self, BufRead, Write};

use json::JsonValue;
use rpc::Frame;
use server::{Control, Server, codes};

/// Run the Morrow language server over stdin/stdout until shutdown.
pub fn run_stdio() -> io::Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_with_io(stdin.lock(), stdout.lock())
}

/// Run the Morrow language server over arbitrary buffered reader/writer streams (for testing).
///
/// Returns when the client sends `exit` or the input ends.
pub fn run_with_io<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> io::Result<()> {
    let mut server = Server::new();
    loop {
        let frame = match rpc::read_message(&mut reader) {
            Ok(frame) => frame,
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(err) => return Err(err),
        };
        let control = match frame {
            Frame::Eof => return Ok(()),
            Frame::Invalid(message) => {
                server.reject(codes::PARSE_ERROR, &message);
                Control::Continue
            }
            Frame::Message(text) => match JsonValue::parse(&text) {
                Ok(message) => server.handle(&message),
                Err(err) => {
                    server.reject(codes::PARSE_ERROR, &format!("invalid JSON: {err}"));
                    Control::Continue
                }
            },
        };
        for message in server.take_outgoing() {
            rpc::write_message(&mut writer, &message.to_json())?;
        }
        if control == Control::Exit {
            return Ok(());
        }
    }
}
