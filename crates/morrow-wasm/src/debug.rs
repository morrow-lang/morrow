//! Browser time-travel debugging: `debug_open`, `debug_seek`, `debug_step`,
//! `debug_timeline`, and `debug_close`.
//!
//! Sessions compile with a debug sidecar so the scrubber shows real variable names. Every
//! limit is capped so untrusted pages cannot make the bridge exhaust browser memory: few
//! open sessions, bounded timelines and checkpoints, bounded value snapshots, and bounded
//! responses.

use std::sync::Arc;

use morrow::{Breakpoint, DebugOptions, DebugSession, Program, StopState, Transcript};
use morrow_core::json::JsonWriter;

use crate::json::{Json, Response};
use crate::rpc::{Handles, Request};

/// Most debug sessions open at once.
pub const MAX_DEBUG_SESSIONS: usize = 4;

/// Most timeline points returned by `debug_timeline`.
const MAX_TIMELINE_POINTS: usize = 4096;

/// Largest JSON response a debug op may return.
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

/// Most breakpoints accepted per request.
const MAX_BREAKPOINTS: usize = 256;

/// Session limits for the browser.
const OPTIONS: DebugOptions = DebugOptions {
    max_steps: 250_000,
    max_nodes: 2000,
    max_checkpoints: 32,
    checkpoint_max_bytes: 4 * 1024 * 1024,
};

pub struct Debugs {
    sessions: Handles<DebugSession>,
}

impl Debugs {
    pub const fn new() -> Self {
        Self {
            sessions: Handles::new(),
        }
    }

    fn session(&mut self, request: &Request<'_>) -> Result<&mut DebugSession, String> {
        let id = request.id("debug")?;
        self.sessions
            .entries
            .get_mut(&id)
            .ok_or_else(|| format!("unknown debug session {id}"))
    }

    /// `debug_open`: compile `sources` with a sidecar, then debug either a recorded
    /// `transcript_json` or a pure call of `export` with `args_json`/`args_tagged`.
    pub fn open(&mut self, request: &Request<'_>) -> Result<String, String> {
        if self.sessions.entries.len() >= MAX_DEBUG_SESSIONS {
            return Err(format!(
                "too many open debug sessions (at most {MAX_DEBUG_SESSIONS}); close one first"
            ));
        }
        let (program, _, sidecar) = match request.sources()?.compile_debug() {
            Ok(compiled) => compiled,
            Err(response) => return Ok(response),
        };
        let session = if let Some(raw) = request.0.get("transcript_json") {
            let transcript = Transcript::from_json(&transcript_text(raw)?)?;
            DebugSession::from_transcript_with(
                Arc::clone(&program),
                &transcript,
                Some(sidecar),
                OPTIONS,
            )
        } else {
            let export = request.text("export")?;
            let (_, function) = program
                .find_export(export)
                .ok_or_else(|| format!("unknown export `{export}`"))?;
            let args = request.arguments(&function.sig.params, &program.types)?;
            DebugSession::from_pure_call_with(
                Arc::clone(&program),
                export,
                args,
                request.limits()?,
                Some(sidecar),
                OPTIONS,
            )
        }
        .map_err(|err| err.to_string())?;
        let mut session = session;
        let stop = session.current().map_err(|err| err.to_string())?;
        let id = self.sessions.insert(session)?;
        let session = self.sessions.entries.get(&id).ok_or("session vanished")?;
        let mut response = Response::new(true);
        response.number("debug", id);
        response.text("export", session.export_name());
        response.number("total_fuel", session.total_fuel());
        response.number("last_step", count(session.last_step()));
        response.number("host_calls", count(session.host_calls().len()));
        write_source_names(response.field("sources"), &program);
        response.raw("stop", &stop.to_json());
        finish(response)
    }

    /// `debug_seek`: jump to `fuel` (first point at or after it) or to timeline `step`.
    pub fn seek(&mut self, request: &Request<'_>) -> Result<String, String> {
        let target_step: Option<usize> = optional(request, "step")?;
        let target_fuel: Option<u64> = optional(request, "fuel")?;
        let session = self.session(request)?;
        let stop = match (target_step, target_fuel) {
            (Some(index), None) => session.seek_step(index),
            (None, Some(fuel)) => session.seek(fuel),
            _ => return Err("debug_seek needs exactly one of `fuel` or `step`".to_owned()),
        }
        .map_err(|err| err.to_string())?;
        stop_response(&stop)
    }

    /// `debug_step`: move by `kind` (`forward`, `back`, `over`, `in`, `out`, `back_line`,
    /// `continue`, `reverse_continue`), honoring `breakpoints` for the continues.
    pub fn step(&mut self, request: &Request<'_>) -> Result<String, String> {
        let kind = request
            .0
            .get("kind")
            .and_then(Json::as_str)
            .unwrap_or("forward")
            .to_owned();
        let breakpoints = breakpoints(request)?;
        let session = self.session(request)?;
        let stop = match kind.as_str() {
            "forward" => session.step_forward(),
            "back" => session.step_back(),
            "over" => session.step_over(),
            "in" => session.step_in(),
            "out" => session.step_out(),
            "back_line" => session.step_back_line(),
            "continue" => session.continue_to_breakpoint(&breakpoints),
            "reverse_continue" => session.reverse_continue_to_breakpoint(&breakpoints),
            other => return Err(format!("unknown step kind `{other}`")),
        }
        .map_err(|err| err.to_string())?;
        stop_response(&stop)
    }

    /// `debug_timeline`: up to `max_points` evenly spaced samples for scrubber graphs.
    pub fn timeline(&mut self, request: &Request<'_>) -> Result<String, String> {
        let max_points = request
            .number("max_points", Some(512usize))?
            .clamp(2, MAX_TIMELINE_POINTS);
        let session = self.session(request)?;
        let mut response = Response::new(true);
        response.number("total_fuel", session.total_fuel());
        response.number("last_step", count(session.last_step()));
        response.number("current_step", count(session.current_step()));
        let w = response.field("points");
        w.push_char('[');
        for (i, point) in session.timeline_samples(max_points).iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            point.write_json(w);
        }
        w.push_char(']');
        finish(response)
    }

    /// `debug_close`: drop the session.
    pub fn close(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id = request.id("debug")?;
        self.sessions
            .entries
            .remove(&id)
            .ok_or_else(|| format!("unknown debug session {id}"))?;
        Ok(Response::new(true).finish())
    }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

fn optional<T: std::str::FromStr>(request: &Request<'_>, key: &str) -> Result<Option<T>, String> {
    match request.0.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(_) => request.number(key, None).map(Some),
    }
}

fn transcript_text(raw: &Json) -> Result<String, String> {
    match raw {
        Json::String(text) => Ok(text.clone()),
        json @ Json::Object(_) => {
            let mut w = JsonWriter::new();
            json.write(&mut w);
            Ok(w.into_string())
        }
        _ => Err("transcript_json must be a JSON string or object".to_owned()),
    }
}

/// `breakpoints`: an array of line numbers or `{"line":n,"source":"module"}` objects.
fn breakpoints(request: &Request<'_>) -> Result<Vec<Breakpoint>, String> {
    let Some(raw) = request.0.get("breakpoints") else {
        return Ok(Vec::new());
    };
    let items = raw.as_array().ok_or("`breakpoints` must be an array")?;
    if items.len() > MAX_BREAKPOINTS {
        return Err(format!("at most {MAX_BREAKPOINTS} breakpoints"));
    }
    items
        .iter()
        .map(|item| match item {
            Json::Number(n) => n
                .parse()
                .map(Breakpoint::line)
                .map_err(|_| format!("invalid breakpoint line `{n}`")),
            Json::Object(_) => {
                let line = match item.get("line") {
                    Some(Json::Number(n)) => n.parse().ok(),
                    _ => None,
                }
                .ok_or("breakpoint `line` must be a line number")?;
                let source = item.get("source").and_then(Json::as_str).map(str::to_owned);
                Ok(Breakpoint { line, source })
            }
            _ => Err("each breakpoint must be a line number or an object".to_owned()),
        })
        .collect()
}

/// Module names by debug source id (frames name their module).
fn write_source_names(w: &mut JsonWriter, program: &Program) {
    w.push_char('[');
    for (i, name) in program.debug_sources.iter().enumerate() {
        if i > 0 {
            w.push_char(',');
        }
        w.push_str(name);
    }
    w.push_char(']');
}

fn stop_response(stop: &StopState) -> Result<String, String> {
    let mut response = Response::new(true);
    response.raw("stop", &stop.to_json());
    finish(response)
}

fn finish(response: Response) -> Result<String, String> {
    let text = response.finish();
    if text.len() > MAX_RESPONSE_BYTES {
        return Err(format!(
            "debug response of {} bytes exceeds the {MAX_RESPONSE_BYTES}-byte limit",
            text.len()
        ));
    }
    Ok(text)
}
