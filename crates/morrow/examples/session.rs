//! Run one plugin export many times on a reusable `Session`.
//!
//! The host compiles the program once, then runs a stepped invocation per event: fresh
//! limits each time, a host whose permissions change between events, fuel slices so a busy
//! plugin cannot stall the host, and a transcript kept only when a run fails. The failed
//! run is then replayed offline.
//!
//! Run with `cargo run -p morrow-lang --example session`.

use std::error::Error;
use std::sync::Arc;

use morrow::{
    Host, HostCtx, HostError, HostReply, HostValue, Limits, Session, Step, TranscriptCapture,
    compile_single, replay_transcript,
};

const PLUGIN: &str = r#"
extern fn line(n: Int) -> String
extern fn notify(message: String) -> Bool

pub fn on_save(lines: Int) -> Int {
    let mut longest = 0
    for i in 0..lines {
        let text = line(i)
        if text.byte_len() > longest {
            longest = text.byte_len()
        }
    }
    let shown = notify(f"longest line: {longest} bytes")
    if shown { longest } else { 0 - longest }
}
"#;

/// Fuel per `resume` before the plugin yields back to the host.
const SLICE_FUEL: u64 = 40;

/// The editor side. `line` is answered synchronously; `notify` is deferred to show how a
/// host answers a call later, and needs the `notify` permission.
struct Editor {
    lines: Vec<String>,
    may_notify: bool,
}

impl Host for Editor {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.call_step(extern_idx, args, ctx)? {
            HostReply::Value(value) => Ok(value),
            HostReply::Pending => Err(HostError::new("notify must be answered later")),
        }
    }

    fn call_step(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        match args {
            [HostValue::Int(n)] => {
                let text = usize::try_from(*n)
                    .ok()
                    .and_then(|i| self.lines.get(i))
                    .cloned()
                    .unwrap_or_default();
                Ok(HostReply::Value(HostValue::String(text)))
            }
            _ => Ok(HostReply::Pending),
        }
    }
}

impl Editor {
    fn notify(&self) -> Result<HostValue, HostError> {
        if self.may_notify {
            Ok(HostValue::Bool(true))
        } else {
            Err(HostError::new("permission denied: notify"))
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let program = compile_single("plugin", PLUGIN)?;
    let mut session = Session::new(Arc::clone(&program));
    let lines: Vec<String> = ["fn main() {", "    let answer = 42", "}"]
        .into_iter()
        .map(String::from)
        .collect();
    let line_count = HostValue::Int(i64::try_from(lines.len())?);
    let args = [line_count];
    let mut editor = Editor {
        lines,
        may_notify: true,
    };
    let limits = Limits {
        fuel: 20_000,
        memory_bytes: 1 << 20,
        call_depth: 32,
    };

    let mut failed = None;
    for event in 0..4 {
        // Revoke the permission for one event; the session itself is unchanged.
        editor.may_notify = event != 2;
        let mut run = session
            .invoke("on_save", &args, limits)?
            .capture(TranscriptCapture::OnFailure);
        let mut slices: u32 = 1;
        let result = loop {
            match run.resume(&mut editor, SLICE_FUEL) {
                Ok(Step::Done(outcome)) => break Ok(outcome),
                Ok(Step::Yielded) => slices = slices.saturating_add(1),
                Ok(Step::HostCall(_)) => {
                    if let Err(trap) = run.provide(editor.notify(), 0) {
                        break Err(trap);
                    }
                }
                Err(trap) => break Err(trap),
            }
        };
        match &result {
            Ok(outcome) => println!(
                "event {event}: {} in {slices} slice(s), fuel {}",
                outcome.value.format_canonical(),
                outcome.stats.fuel_used
            ),
            Err(trap) => println!("event {event}: trapped: {}", trap.message),
        }
        if let Some(transcript) = run.into_transcript() {
            failed = Some(transcript);
        }
    }

    if let Some(transcript) = failed {
        let report = replay_transcript(&program, &transcript)?;
        println!(
            "replayed the failed run offline: {} host call(s), fuel {}",
            report.calls_replayed, report.stats.fuel_used
        );
    }
    Ok(())
}
