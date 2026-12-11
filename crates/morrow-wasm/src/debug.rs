//! Browser time-travel debugging and Morrow Replay.
//!
//! Scrubbing ops: `debug_open`, `debug_seek`, `debug_step`, `debug_timeline`, `debug_close`.
//! Replay ops: `debug_calls`, `debug_fork`, `debug_provide`, `debug_switch`, `debug_compare`,
//! `debug_transcript`, and `debug_test`.
//!
//! Each debug handle is a [`ReplaySession`]. The opened run is timeline `0`, and forks add
//! more timelines. Scrubbing ops act on the session's active timeline unless a request names
//! one with `timeline_id`. A fork that finishes becomes the active timeline. A fork that
//! waits on a host call stays paused until `debug_provide` answers it.
//!
//! Sessions compile with a debug sidecar so the scrubber shows real variable names. Every
//! limit is capped so untrusted pages cannot make the bridge exhaust browser memory: few
//! open sessions, few timelines per session, bounded timelines and checkpoints, an aggregate
//! cap on checkpoint bytes retained across all sessions, bounded value snapshots, and
//! bounded responses.

use std::sync::Arc;

use morrow::{
    Breakpoint, DebugOptions, DebugSession, ForkPoint, HostValue, Program, ReplaySession,
    StopState, TestGenOptions, TimelineId, TimelineStatus, Transcript,
};
use morrow_core::json::JsonWriter;

use crate::json::{Json, Response};
use crate::rpc::{Handles, Request};
use crate::value;

/// Most debug sessions open at once.
pub const MAX_DEBUG_SESSIONS: usize = 4;

/// Most checkpoint bytes retained across every open debug session and timeline.
///
/// `debug_open` measures the new session and keeps it only if the total stays within the
/// cap. `debug_fork` and `debug_provide` cannot measure a run before it exists, so they
/// require headroom for one more timeline the size of the session's largest finished one.
/// Once the total is over the cap, every open, fork, and provide is refused until sessions
/// close.
pub const MAX_TOTAL_CHECKPOINT_BYTES: usize = 32 * 1024 * 1024;

/// Most timelines one session may hold, the opened run included.
pub const MAX_TIMELINES: usize = 64;

/// Most timeline points returned by `debug_timeline`.
const MAX_TIMELINE_POINTS: usize = 4096;

/// Most host calls returned by one `debug_calls` page.
const MAX_CALLS_PAGE: usize = 500;

/// Default `debug_calls` page size.
const DEFAULT_CALLS_PAGE: usize = 100;

/// Longest timeline label kept, in characters.
const MAX_LABEL_CHARS: usize = 120;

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

/// One debug handle: forkable timelines plus the cursor scrubbing ops act on.
struct Entry {
    replay: ReplaySession,
    /// The finished timeline that scrubbing ops use when a request names none.
    active: TimelineId,
    /// The export every timeline calls.
    export: String,
}

pub struct Debugs {
    sessions: Handles<Entry>,
    checkpoint_cap: usize,
}

impl Debugs {
    pub const fn new() -> Self {
        Self {
            sessions: Handles::new(),
            checkpoint_cap: MAX_TOTAL_CHECKPOINT_BYTES,
        }
    }

    /// Lower the aggregate checkpoint cap so tests can reach it with small programs.
    #[cfg(test)]
    pub const fn set_checkpoint_cap(&mut self, cap: usize) {
        self.checkpoint_cap = cap;
    }

    /// Checkpoint bytes retained by every open session.
    fn retained(&self) -> usize {
        self.sessions
            .entries
            .values()
            .map(|entry| entry.replay.retained_checkpoint_bytes())
            .fold(0usize, usize::saturating_add)
    }

    /// Refuse `what` unless `extra` more retained bytes still fit under the aggregate cap.
    fn ensure_headroom(&self, extra: usize, what: &str) -> Result<(), String> {
        let total = self.retained();
        let needed = total.saturating_add(extra);
        if needed > self.checkpoint_cap {
            return Err(format!(
                "{what} would retain about {needed} checkpoint bytes across open debug \
                 sessions (now {total}), over the {}-byte limit; close a debug session first",
                self.checkpoint_cap
            ));
        }
        Ok(())
    }

    fn entry(&mut self, request: &Request<'_>) -> Result<&mut Entry, String> {
        let id = session_id(request)?;
        self.sessions
            .entries
            .get_mut(&id)
            .ok_or_else(|| format!("unknown debug session {id}"))
    }

    fn entry_ref(&self, request: &Request<'_>) -> Result<&Entry, String> {
        let id = session_id(request)?;
        self.sessions
            .entries
            .get(&id)
            .ok_or_else(|| format!("unknown debug session {id}"))
    }

    /// The finished timeline a scrubbing op acts on: `timeline_id`, else the active one.
    fn session(&mut self, request: &Request<'_>) -> Result<&mut DebugSession, String> {
        let timeline = timeline_param(request, "timeline_id")?;
        let entry = self.entry(request)?;
        let id = timeline.unwrap_or(entry.active);
        finished(&mut entry.replay, id)
    }

    /// `debug_open`: compile `sources` with a sidecar, then debug either a recorded
    /// `transcript_json` or a pure call of `export` with `args_json`/`args_tagged`.
    pub fn open(&mut self, request: &Request<'_>) -> Result<String, String> {
        if self.sessions.entries.len() >= MAX_DEBUG_SESSIONS {
            return Err(format!(
                "too many open debug sessions (at most {MAX_DEBUG_SESSIONS}); close one first"
            ));
        }
        self.ensure_headroom(0, "opening a debug session")?;
        let (program, _, sidecar) = match request.sources()?.compile_debug() {
            Ok(compiled) => compiled,
            Err(response) => return Ok(response),
        };
        let replay = if let Some(raw) = request.0.get("transcript_json") {
            let transcript = Transcript::from_json(&transcript_text(raw)?)?;
            ReplaySession::open(Arc::clone(&program), &transcript, Some(sidecar), OPTIONS)
        } else {
            let export = request.text("export")?;
            let (_, function) = program
                .find_export(export)
                .ok_or_else(|| format!("unknown export `{export}`"))?;
            let args = request.arguments(&function.sig.params, &program.types)?;
            ReplaySession::open_pure(
                Arc::clone(&program),
                export,
                &args,
                request.limits()?,
                Some(sidecar),
                OPTIONS,
            )
        }
        .map_err(|err| err.to_string())?;
        // Measure after the first stop, which caches the cursor's VM too.
        let mut replay = replay;
        let root = finished(&mut replay, TimelineId(0))?;
        let stop = root.current().map_err(|err| err.to_string())?;
        let export = root.export_name().to_owned();
        self.ensure_headroom(
            replay.retained_checkpoint_bytes(),
            "opening this debug session",
        )?;
        let id = self.sessions.insert(Entry {
            replay,
            active: TimelineId(0),
            export,
        })?;
        let entry = self.sessions.entries.get(&id).ok_or("session vanished")?;
        let session = entry
            .replay
            .timeline_ref(TimelineId(0))
            .ok_or("timeline vanished")?;
        let mut response = Response::new(true);
        response.number("debug", id);
        response.number("timeline_id", 0u64);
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

    /// `debug_close`: drop the session and every timeline in it.
    pub fn close(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id = session_id(request)?;
        self.sessions
            .entries
            .remove(&id)
            .ok_or_else(|| format!("unknown debug session {id}"))?;
        Ok(Response::new(true).finish())
    }

    /// `debug_calls`: a page (`offset`, `limit`) of the unsampled host calls of `timeline_id`
    /// (default: the active timeline), plus every timeline's lineage and status.
    pub fn calls(&self, request: &Request<'_>) -> Result<String, String> {
        let timeline = timeline_param(request, "timeline_id")?;
        let offset = request.number("offset", Some(0usize))?;
        let limit = request
            .number("limit", Some(DEFAULT_CALLS_PAGE))?
            .clamp(1, MAX_CALLS_PAGE);
        let retained = self.retained();
        let entry = self.entry_ref(request)?;
        let id = timeline.unwrap_or(entry.active);
        let events = entry
            .replay
            .call_events(id)
            .ok_or_else(|| unknown_timeline(id))?;
        let provenance = entry
            .replay
            .meta(id)
            .map(|meta| meta.reply_provenance.as_slice())
            .unwrap_or_default();
        let mut response = Response::new(true);
        response.number("timeline_id", count(id.0));
        response.number("active_timeline", count(entry.active.0));
        response.number("total", count(events.len()));
        response.number("offset", count(offset));
        response.number("limit", count(limit));
        let w = response.field("calls");
        w.push_char('[');
        for (i, event) in events.iter().skip(offset).take(limit).enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            event.write_json(w);
        }
        w.push_char(']');
        let w = response.field("provenance");
        w.push_char('[');
        for (i, event) in events.iter().skip(offset).take(limit).enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            match provenance.get(event.call_index) {
                Some(p) => w.push_str(p.as_str()),
                None => w.push_raw("null"),
            }
        }
        w.push_char(']');
        write_timelines(response.field("timelines"), &entry.replay, entry.active);
        response.number("retained_checkpoint_bytes", count(retained));
        finish(response)
    }

    /// `debug_fork`: branch `from_timeline` (default: active) either at host call
    /// `call_index`, answered with `reply_json`/`reply_tagged`/`reply_error`, or at the
    /// export's arguments (`args_json`/`args_tagged`).
    pub fn fork(&mut self, request: &Request<'_>) -> Result<String, String> {
        let from = timeline_param(request, "from_timeline")?;
        let call_index: Option<usize> = optional(request, "call_index")?;
        let host_fuel: Option<u64> = optional(request, "host_fuel")?;
        let label = match request.0.get("label") {
            None | Some(Json::Null) => None,
            Some(Json::String(text)) => Some(text.chars().take(MAX_LABEL_CHARS).collect()),
            Some(_) => return Err("`label` must be a string".to_owned()),
        };
        let estimate = largest_timeline(&self.entry_ref(request)?.replay);
        self.ensure_headroom(estimate, "forking a timeline")?;
        let entry = self.entry(request)?;
        if entry.replay.timeline_ids().len() >= MAX_TIMELINES {
            return Err(format!(
                "too many timelines in this debug session (at most {MAX_TIMELINES})"
            ));
        }
        let from = from.unwrap_or(entry.active);
        let program = Arc::clone(entry.replay.program());
        let (point, default_label) = if let Some(call_index) = call_index {
            let events = entry
                .replay
                .call_events(from)
                .ok_or_else(|| unknown_timeline(from))?;
            let event = events.get(call_index).ok_or_else(|| {
                format!(
                    "timeline {from} has answered only {} host calls; no call {call_index}",
                    events.len()
                )
            })?;
            let reply = reply(request, &program, &event.extern_name)?;
            (
                ForkPoint::Reply {
                    call_index,
                    reply,
                    host_fuel,
                },
                format!("reply #{call_index}"),
            )
        } else if request.0.get("args_json").is_some() || request.0.get("args_tagged").is_some() {
            let (_, function) = program
                .find_export(&entry.export)
                .ok_or_else(|| format!("unknown export `{}`", entry.export))?;
            let args = request.arguments(&function.sig.params, &program.types)?;
            (ForkPoint::Args(args), "arguments".to_owned())
        } else {
            return Err(
                "debug_fork needs `call_index` (with `reply_json`, `reply_tagged`, or \
                 `reply_error`) or `args_json`/`args_tagged`"
                    .to_owned(),
            );
        };
        let (id, status) = entry
            .replay
            .fork(from, label.unwrap_or(default_label), point)
            .map_err(|err| err.to_string())?;
        if status == TimelineStatus::Complete {
            entry.active = id;
        }
        self.outcome_response(request, id, &status)
    }

    /// `debug_provide`: answer the host call paused timeline `timeline_id` waits on with
    /// `reply_json`/`reply_tagged`/`reply_error`, charging `host_fuel` (default 0), and run it
    /// further. A rejected reply leaves the timeline paused where it was.
    pub fn provide(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id = timeline_param(request, "timeline_id")?
            .ok_or("debug_provide needs the paused `timeline_id`")?;
        let host_fuel = request.number("host_fuel", Some(0u64))?;
        let estimate = largest_timeline(&self.entry_ref(request)?.replay);
        self.ensure_headroom(estimate, "answering a paused timeline")?;
        let entry = self.entry(request)?;
        let extern_name = match entry.replay.status(id) {
            None => return Err(unknown_timeline(id)),
            Some(TimelineStatus::Complete) => {
                return Err(format!("timeline {id} is not waiting for a host reply"));
            }
            Some(TimelineStatus::AwaitingReply(call)) => call.extern_name.clone(),
        };
        let program = Arc::clone(entry.replay.program());
        let reply = reply(request, &program, &extern_name)?;
        let status = entry
            .replay
            .provide(id, reply, host_fuel)
            .map_err(|err| err.to_string())?;
        if status == TimelineStatus::Complete {
            entry.active = id;
        }
        self.outcome_response(request, id, &status)
    }

    /// `debug_switch`: make finished timeline `timeline_id` the one scrubbing ops act on.
    pub fn switch(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id =
            timeline_param(request, "timeline_id")?.ok_or("debug_switch needs `timeline_id`")?;
        let entry = self.entry(request)?;
        finished(&mut entry.replay, id)?;
        entry.active = id;
        self.outcome_response(request, id, &TimelineStatus::Complete)
    }

    /// `debug_compare`: compare finished timelines `timeline_a` and `timeline_b`.
    pub fn compare(&self, request: &Request<'_>) -> Result<String, String> {
        let a = timeline_param(request, "timeline_a")?.ok_or("missing `timeline_a`")?;
        let b = timeline_param(request, "timeline_b")?.ok_or("missing `timeline_b`")?;
        let entry = self.entry_ref(request)?;
        let diff = entry.replay.compare(a, b).map_err(|err| err.to_string())?;
        let mut response = Response::new(true);
        response.raw("diff", &diff.to_json());
        finish(response)
    }

    /// `debug_transcript`: finished timeline `timeline_id` (default: active) as a v1
    /// transcript, returned as JSON text in `transcript_json`.
    pub fn transcript(&self, request: &Request<'_>) -> Result<String, String> {
        let timeline = timeline_param(request, "timeline_id")?;
        let entry = self.entry_ref(request)?;
        let id = timeline.unwrap_or(entry.active);
        ensure_finished(&entry.replay, id)?;
        let transcript = entry
            .replay
            .transcript(id)
            .ok_or_else(|| unknown_timeline(id))?;
        let mut response = Response::new(true);
        response.number("timeline_id", count(id.0));
        response.text("transcript_json", &transcript.to_json());
        finish(response)
    }

    /// `debug_test`: a `test` block reproducing finished timeline `timeline_id` (default:
    /// active) with mocks, named `test_name` (default: derived from the export).
    pub fn test(&self, request: &Request<'_>) -> Result<String, String> {
        let timeline = timeline_param(request, "timeline_id")?;
        let test_name = match request.0.get("test_name") {
            None | Some(Json::Null) => String::new(),
            Some(Json::String(text)) => text.clone(),
            Some(_) => return Err("`test_name` must be a string".to_owned()),
        };
        let entry = self.entry_ref(request)?;
        let id = timeline.unwrap_or(entry.active);
        ensure_finished(&entry.replay, id)?;
        let options = TestGenOptions {
            test_name,
            ..TestGenOptions::default()
        };
        let generated = entry
            .replay
            .generate_test(id, &options)
            .map_err(|err| err.to_string())?;
        let mut response = Response::new(true);
        response.number("timeline_id", count(id.0));
        response.text("test_name", &generated.test_name);
        response.text("source", &generated.source);
        response
            .field("uses_call_ordinals")
            .push_bool(generated.uses_call_ordinals);
        let w = response.field("warnings");
        w.push_char('[');
        for (i, warning) in generated.warnings.iter().enumerate() {
            if i > 0 {
                w.push_char(',');
            }
            w.push_str(warning);
        }
        w.push_char(']');
        finish(response)
    }

    /// The response after a fork, provide, or switch lands on timeline `id`.
    fn outcome_response(
        &mut self,
        request: &Request<'_>,
        id: TimelineId,
        status: &TimelineStatus,
    ) -> Result<String, String> {
        let retained = self.retained();
        let entry = self.entry(request)?;
        let mut response = Response::new(true);
        response.number("timeline_id", count(id.0));
        response.number("active_timeline", count(entry.active.0));
        match status {
            TimelineStatus::AwaitingReply(call) => {
                response.text("status", "awaiting_reply");
                response.raw("pending", &call.to_json());
                let answered = entry.replay.call_events(id).map_or(0, <[_]>::len);
                response.number("calls", count(answered));
            }
            TimelineStatus::Complete => {
                response.text("status", "complete");
                let session = finished(&mut entry.replay, id)?;
                let stop = session.current().map_err(|err| err.to_string())?;
                response.raw("state", &stop.to_json());
                response.number("total_steps", count(session.step_count()));
                response.number("total_fuel", session.total_fuel());
                response.number("calls", count(session.host_calls().len()));
            }
        }
        response.number("retained_checkpoint_bytes", count(retained));
        finish(response)
    }
}

/// The debug handle: `debug`, or `session` as the Replay ops name it.
fn session_id(request: &Request<'_>) -> Result<u32, String> {
    if request.0.get("debug").is_some() {
        request.id("debug")
    } else if request.0.get("session").is_some() {
        request.id("session")
    } else {
        Err("missing debug session: pass `debug` (or `session`)".to_owned())
    }
}

fn timeline_param(request: &Request<'_>, key: &str) -> Result<Option<TimelineId>, String> {
    optional::<usize>(request, key).map(|id| id.map(TimelineId))
}

fn unknown_timeline(id: TimelineId) -> String {
    format!("unknown timeline {}", id.0)
}

/// Refuse paused or unknown timelines with a message naming the pending call.
fn ensure_finished(replay: &ReplaySession, id: TimelineId) -> Result<(), String> {
    match replay.status(id) {
        None => Err(unknown_timeline(id)),
        Some(TimelineStatus::AwaitingReply(call)) => Err(format!(
            "timeline {} is paused on host call {} (`{}`); answer it with debug_provide first",
            id.0, call.call_index, call.extern_name
        )),
        Some(TimelineStatus::Complete) => Ok(()),
    }
}

/// The scrubbable debugger of finished timeline `id`.
fn finished(replay: &mut ReplaySession, id: TimelineId) -> Result<&mut DebugSession, String> {
    ensure_finished(replay, id)?;
    replay.timeline(id).ok_or_else(|| unknown_timeline(id))
}

/// Retained bytes of the session's largest finished timeline: the headroom a new run needs.
fn largest_timeline(replay: &ReplaySession) -> usize {
    replay
        .timeline_ids()
        .into_iter()
        .filter_map(|id| replay.timeline_ref(id))
        .map(DebugSession::total_checkpoint_bytes)
        .max()
        .unwrap_or(0)
}

/// The reply a fork or provide supplies for a call of extern `name`.
fn reply(
    request: &Request<'_>,
    program: &Program,
    name: &str,
) -> Result<Result<HostValue, String>, String> {
    match request.0.get("reply_error") {
        None | Some(Json::Null) => {}
        Some(Json::String(message)) => return Ok(Err(message.clone())),
        Some(_) => return Err("`reply_error` must be a string or null".to_owned()),
    }
    let ext = program
        .externs
        .iter()
        .find(|ext| ext.qualified_name == name)
        .ok_or_else(|| format!("extern `{name}` not found"))?;
    let decoded = if let Some(json) = request.0.get("reply_tagged") {
        value::decode_tagged(json, &ext.sig.ret, &program.types)
    } else {
        let json = request
            .optional_json("reply_json")?
            .ok_or("missing `reply_json` (or `reply_tagged` or `reply_error`)")?;
        value::decode(&json, &ext.sig.ret, &program.types)
    };
    decoded
        .map(Ok)
        .map_err(|err| format!("invalid reply for `{name}`: {err}"))
}

/// Every timeline's id, label, parent, status, and pending call.
fn write_timelines(w: &mut JsonWriter, replay: &ReplaySession, active: TimelineId) {
    w.push_char('[');
    for (i, id) in replay.timeline_ids().into_iter().enumerate() {
        let Some(meta) = replay.meta(id) else {
            continue;
        };
        if i > 0 {
            w.push_char(',');
        }
        w.push_raw("{\"id\":");
        w.push_u64(count(id.0));
        w.push_raw(",\"label\":");
        w.push_str(&meta.label);
        w.push_raw(",\"parent\":");
        push_optional(w, meta.parent.map(|p| p.0));
        w.push_raw(",\"fork_call_index\":");
        push_optional(w, meta.fork_call_index);
        w.push_raw(",\"simulated_host_fuel\":");
        w.push_bool(meta.simulated_host_fuel);
        w.push_raw(",\"active\":");
        w.push_bool(id == active);
        match replay.status(id) {
            Some(TimelineStatus::AwaitingReply(call)) => {
                w.push_raw(",\"status\":\"awaiting_reply\",\"pending\":");
                w.push_raw(&call.to_json());
            }
            _ => w.push_raw(",\"status\":\"complete\",\"pending\":null"),
        }
        w.push_char('}');
    }
    w.push_char(']');
}

fn push_optional(w: &mut JsonWriter, value: Option<usize>) {
    match value {
        Some(n) => w.push_u64(count(n)),
        None => w.push_raw("null"),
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
