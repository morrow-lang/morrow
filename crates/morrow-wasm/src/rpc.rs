use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use morrow::{
    ConfigError, ConfigFormat, FastPlan, Host, HostCtx, HostError, HostReply, HostValue, Limits,
    NoopHost, Outcome, PendingCall, Program, ReachSnapshot, RenderOptions, RestoredState, RunStats,
    SEALED_FORMAT_VERSION, SEALED_MIN_LEN, SEALED_TAG_LEN, SealMeta, SourceSet, Step, Transcript,
    Trap, TypeRef, TypeTable, Vm, compile_single, diff_json, encode, eval_pure_value,
    export_output_type, format_value, inspect_sealed_checkpoint, install_std, json_schema_for_type,
    open_sealed_checkpoint, program_schema_json, replay_transcript, seal_checkpoint,
    snapshot_sealed, value_to_typed_json,
};
use morrow_core::{json::JsonWriter, sha256::sha256_hex};

use crate::debug::Debugs;
use crate::{
    ABI_VERSION, base64, compiler,
    json::{self, Json, Response},
    v09, value,
};

thread_local! {
    static STORE: RefCell<Store> = const { RefCell::new(Store::new()) };
}

struct Compiled {
    program: Arc<Program>,
    /// Decoded once so every slice of every session takes the fast path.
    plan: FastPlan,
    sources: SourceSet,
}

struct Session {
    compiled: Rc<Compiled>,
    vm: Vm,
    limits: Limits,
    defer_all: bool,
    tagged: bool,
    /// The host call the run waits on, kept so `vm_snapshot` can freeze it.
    pending: Option<PendingCall>,
}

pub struct Handles<T> {
    last: u32,
    pub entries: BTreeMap<u32, T>,
}

impl<T> Handles<T> {
    pub const fn new() -> Self {
        Self {
            last: 0,
            entries: BTreeMap::new(),
        }
    }

    pub fn insert(&mut self, value: T) -> Result<u32, String> {
        self.last = self.last.checked_add(1).ok_or("too many handles issued")?;
        self.entries.insert(self.last, value);
        Ok(self.last)
    }
}

struct Store {
    programs: Handles<Rc<Compiled>>,
    sessions: Handles<Session>,
    debugs: Debugs,
    spare_vm: Option<Vm>,
}

impl Store {
    const fn new() -> Self {
        Self {
            programs: Handles::new(),
            sessions: Handles::new(),
            debugs: Debugs::new(),
            spare_vm: None,
        }
    }

    fn take_vm(&mut self) -> Vm {
        self.spare_vm.take().unwrap_or_default()
    }

    /// Keep one idle VM for the next run. It keeps its buffers, so drop it after a large run.
    fn recycle_vm(&mut self, mut vm: Vm) {
        if vm.stats().mem_peak > Limits::default().memory_bytes {
            return;
        }
        vm.cancel();
        if self.spare_vm.is_none() {
            self.spare_vm = Some(vm);
        }
    }

    fn session(&mut self, id: u32) -> Result<&mut Session, String> {
        self.sessions
            .entries
            .get_mut(&id)
            .ok_or_else(|| format!("unknown session {id}"))
    }

    fn program(&self, id: u32) -> Result<&Rc<Compiled>, String> {
        self.programs
            .entries
            .get(&id)
            .ok_or_else(|| format!("unknown program handle {id}"))
    }

    fn execute(&mut self, request: &Request<'_>) -> Result<String, String> {
        match request.text("op")? {
            "version" => version(),
            "format" => Ok(compiler::format(request.text("source")?)),
            "check" => self.compile(request, CompileOp::Check),
            "compile" => self.compile(request, CompileOp::Store),
            "run_tests" => self.compile(request, CompileOp::Tests),
            "apply_fixes" => request.sources()?.apply_fixes(),
            "start" => self.start(request),
            "start_step" => self.start_step(request),
            "step" => self.step(request),
            "provide" => self.provide(request),
            "vm_snapshot" => self.vm_snapshot(request),
            "vm_restore" => self.vm_restore(request),
            "cancel" => {
                let id = request.id("session")?;
                let session = self
                    .sessions
                    .entries
                    .remove(&id)
                    .ok_or_else(|| format!("unknown session {id}"))?;
                self.recycle_vm(session.vm);
                Ok(Response::new(true).finish())
            }
            "drop" => {
                let id = request.id("handle")?;
                self.programs
                    .entries
                    .remove(&id)
                    .ok_or_else(|| format!("unknown program handle {id}"))?;
                Ok(Response::new(true).finish())
            }
            "replay" => replay(self.program(request.id("handle")?)?, request),
            "debug_open" => self.debugs.open(request),
            "debug_seek" => self.debugs.seek(request),
            "debug_step" => self.debugs.step(request),
            "debug_timeline" => self.debugs.timeline(request),
            "debug_close" => self.debugs.close(request),
            "debug_calls" => self.debugs.calls(request),
            "debug_fork" => self.debugs.fork(request),
            "debug_provide" => self.debugs.provide(request),
            "debug_switch" => self.debugs.switch(request),
            "debug_compare" => self.debugs.compare(request),
            "debug_transcript" => self.debugs.transcript(request),
            "debug_test" => self.debugs.test(request),
            "config_eval" => config_eval(request),
            "config_diff" => config_diff(request),
            "reach_diff" => reach_diff(request),
            "verify_contract" => {
                if request.0.get("contract").is_some() {
                    let contract = request.text("contract")?;
                    let compiled = self.program(request.id("handle")?)?;
                    morrow::contract::verify_contract_json(&compiled.program, contract)
                        .map_err(|err| err.message)?;
                    Ok(Response::new(true).finish())
                } else {
                    self.verify_contract(request)
                }
            }
            "bench_sandboxes" => bench_sandboxes(request),
            "profile_run" => match self.program_for(request)? {
                Ok(program) => v09::profile(&program, request),
                Err(response) => Ok(response),
            },
            "profile_diff" => v09::profile_diff(request),
            "interface_from_mcp" => v09::mcp_interface(request),
            "replay_regression" => match self.program_for(request)? {
                Ok(program) => v09::regression(&program, request),
                Err(response) => Ok(response),
            },
            "impact" => v09::impact(request),
            "generate_test" => v09::generate_test(request),
            "compare" => v09::compare(request),
            "explore" => v09::explore(request),
            "checkpoint_seal" => self.checkpoint_seal(request),
            "checkpoint_inspect_sealed" => checkpoint_inspect_sealed(request),
            "checkpoint_open" => self.checkpoint_open(request),
            op => Err(format!("unknown operation `{op}`")),
        }
    }

    /// The stored program `handle`, or `sources` compiled under `root`. The inner `Err` is a
    /// finished compile-error response.
    fn program_for(&self, request: &Request<'_>) -> Result<Result<Arc<Program>, String>, String> {
        if request.0.get("handle").is_some() {
            return Ok(Ok(Arc::clone(
                &self.program(request.id("handle")?)?.program,
            )));
        }
        Ok(request
            .sources()?
            .compile(false)
            .map(|(program, _)| program))
    }

    /// Seal an `MRCK` checkpoint in an `MRSE` v1 HMAC-SHA256 envelope.
    ///
    /// The checkpoint comes from a live `session` (snapshotted like `vm_snapshot`) or from
    /// base64 `checkpoint` bytes. `key` is the UTF-8 HMAC key; `key_id`, `workflow_id`, and
    /// `created_at_ms` are authenticated with the payload.
    fn checkpoint_seal(&mut self, request: &Request<'_>) -> Result<String, String> {
        let key = v09::seal_key(request)?;
        let meta = v09::seal_meta(request)?;
        let mut response = Response::new(true);
        let sealed = if request.0.get("session").is_some() {
            let session = self.session(request.id("session")?)?;
            let sealed = snapshot_sealed(
                &session.vm,
                &session.compiled.program,
                session.pending.as_ref(),
                key,
                &meta,
            )
            .map_err(|err| format!("cannot seal session: {err}"))?;
            response.text(
                "state",
                if session.pending.is_some() {
                    "host_call"
                } else {
                    "yielded"
                },
            );
            sealed
        } else {
            let mrck = base64::decode(request.text("checkpoint")?)?;
            seal_checkpoint(&mrck, key, &meta).map_err(|err| err.to_string())?
        };
        let tag_start = sealed.len().saturating_sub(SEALED_TAG_LEN);
        let tag = sealed.get(tag_start..).unwrap_or_default();
        response.text("sealed", &base64::encode(&sealed));
        response.number("sealed_bytes", count(sealed.len()));
        response.number("payload_bytes", count(payload_len(&sealed, &meta)));
        response.text("tag_hex", &v09::hex(tag));
        v09::write_meta(&mut response, &meta);
        Ok(response.finish())
    }

    /// Authenticate an `MRSE` v1 envelope with `key` (and `expected_workflow_id`, if set).
    ///
    /// With `handle`, the inner checkpoint is restored into a new session like `vm_restore`
    /// (the MAC is checked before the VM sees a byte). Without it, the authenticated `MRCK`
    /// bytes come back as base64 `checkpoint`.
    fn checkpoint_open(&mut self, request: &Request<'_>) -> Result<String, String> {
        let sealed = base64::decode(request.text("sealed")?)?;
        let key = v09::seal_key(request)?;
        let expected = match request.0.get("expected_workflow_id") {
            None | Some(Json::Null) => None,
            Some(_) => Some(request.text("expected_workflow_id")?),
        };
        let (meta, mrck) = open_sealed_checkpoint(&sealed, key, expected)
            .map_err(|err| format!("rejected before restore: {err}"))?;
        let mut response = if request.0.get("handle").is_some() {
            self.restore_bytes(request, &mrck)?
        } else {
            let mut response = Response::new(true);
            response.text("checkpoint", &base64::encode(&mrck));
            response
        };
        response.raw("authenticated", "true");
        response.number("payload_bytes", count(mrck.len()));
        v09::write_meta(&mut response, &meta);
        Ok(response.finish())
    }

    /// Check a program (`handle`, or `source` with optional `libs` and `root`) against the
    /// canonical contract in `contract_json`.
    fn verify_contract(&self, request: &Request<'_>) -> Result<String, String> {
        let contract = request.text("contract_json")?;
        let program = if request.0.get("handle").is_some() {
            Arc::clone(&self.program(request.id("handle")?)?.program)
        } else {
            match compile_side(request, "source")? {
                Ok(program) => program,
                Err(response) => return Ok(response),
            }
        };
        let errors = morrow::verify_contract(&program, contract)
            .err()
            .unwrap_or_default();
        let mut response = Response::new(true);
        response.raw("valid", if errors.is_empty() { "true" } else { "false" });
        let w = response.field("errors");
        w.push_char('[');
        for (i, error) in errors.iter().enumerate() {
            if i != 0 {
                w.push_char(',');
            }
            w.push_str(error);
        }
        w.push_char(']');
        Ok(response.finish())
    }

    fn compile(&mut self, request: &Request<'_>, op: CompileOp) -> Result<String, String> {
        let limits = if matches!(op, CompileOp::Tests) {
            request.limits()?
        } else {
            Limits::default()
        };
        let (program, sources) = match request.sources()?.compile(matches!(op, CompileOp::Tests)) {
            Ok(compiled) => compiled,
            Err(response) => return Ok(response),
        };

        let mut response = Response::new(true);
        if !matches!(op, CompileOp::Tests) && request.tagged()? {
            value::write_tagged_consts(response.field("consts_tagged"), &program);
        }
        match op {
            CompileOp::Check => {
                response.raw("diagnostics", "[]");
                response.text("rendered", "");
                response.raw("schema_json", &program_schema_json(&program));
            }
            CompileOp::Store => {
                let bytes = encode(&program);
                let schema = program_schema_json(&program);
                let plan = FastPlan::compile(&program);
                let id = self.programs.insert(Rc::new(Compiled {
                    program,
                    plan,
                    sources,
                }))?;
                response.number("handle", id);
                response.text("sha256", &sha256_hex(&bytes));
                response.number("bytecode_bytes", count(bytes.len()));
                response.raw("schema", &schema);
            }
            CompileOp::Tests => return Ok(run_tests(&program, limits)),
        }
        Ok(response.finish())
    }

    fn start(&mut self, request: &Request<'_>) -> Result<String, String> {
        self.start_inner(request, None)
    }

    /// Start an export and run its first fuel slice in one RPC, skipping session storage
    /// when the run completes or traps within the first slice.
    fn start_step(&mut self, request: &Request<'_>) -> Result<String, String> {
        let slice = request.number("slice_fuel", Some(1000u64))?;
        self.start_inner(request, Some(slice))
    }

    fn start_inner(&mut self, request: &Request<'_>, slice: Option<u64>) -> Result<String, String> {
        let compiled = Rc::clone(self.program(request.id("handle")?)?);
        let export = request.text("export")?;
        let (index, function) = compiled
            .program
            .find_export(export)
            .ok_or_else(|| format!("unknown export `{export}`"))?;
        let args = request.arguments(&function.sig.params, &compiled.program.types)?;
        let limits = request.limits()?;
        let defer_all = request.flag("defer_all", true)?;
        let tagged = request.tagged()?;
        let mut vm = self.take_vm();
        if let Err(trap) = vm.start(&compiled.program, index, &args, limits) {
            let reply = trap_response(&trap, &compiled.sources).finish();
            self.recycle_vm(vm);
            return Ok(reply);
        }
        let Some(slice) = slice else {
            let id = self.sessions.insert(Session {
                compiled,
                vm,
                limits,
                defer_all,
                tagged,
                pending: None,
            })?;
            let mut response = Response::new(true);
            response.number("session", id);
            return Ok(response.finish());
        };
        let mut host = BrowserHost { defer_all };
        let step = vm.resume_planned(&compiled.program, &compiled.plan, &mut host, slice);
        match step {
            Ok(Step::Done(outcome)) => {
                self.recycle_vm(vm);
                Ok(done_response(&outcome, tagged).finish())
            }
            Err(trap) => {
                let reply = trap_response(&trap, &compiled.sources).finish();
                self.recycle_vm(vm);
                Ok(reply)
            }
            Ok(Step::Yielded) => {
                let session = Session {
                    compiled,
                    vm,
                    limits,
                    defer_all,
                    tagged,
                    pending: None,
                };
                let mut response = session.yielded();
                let id = self.sessions.insert(session)?;
                response.number("session", id);
                Ok(response.finish())
            }
            Ok(Step::HostCall(call)) => {
                let mut session = Session {
                    compiled,
                    vm,
                    limits,
                    defer_all,
                    tagged,
                    pending: None,
                };
                let mut response = session.host_call(&call)?;
                let id = self.sessions.insert(session)?;
                response.number("session", id);
                Ok(response.finish())
            }
        }
    }

    fn step(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id = request.id("session")?;
        let slice = request.number("slice_fuel", Some(1000u64))?;
        let session = self.session(id)?;
        if session.pending.is_some() {
            return Err("session is waiting for a host reply".to_owned());
        }
        let program = &session.compiled.program;
        let mut host = BrowserHost {
            defer_all: session.defer_all,
        };
        let step = session
            .vm
            .resume_planned(program, &session.compiled.plan, &mut host, slice);
        let (response, finished) = match step {
            Ok(Step::Yielded) => (session.yielded(), false),
            Ok(Step::HostCall(call)) => (session.host_call(&call)?, false),
            Ok(Step::Done(outcome)) => (done_response(&outcome, session.tagged), true),
            Err(trap) => (trap_response(&trap, &session.compiled.sources), true),
        };
        if finished && let Some(session) = self.sessions.entries.remove(&id) {
            self.recycle_vm(session.vm);
        }
        Ok(response.finish())
    }

    fn provide(&mut self, request: &Request<'_>) -> Result<String, String> {
        let id = request.id("session")?;
        let extra_fuel = request.number("extra_fuel", Some(0u64))?;
        let session = self.session(id)?;
        let index = session
            .pending
            .as_ref()
            .map(|call| call.extern_idx)
            .ok_or("session is not waiting for a host reply")?;
        let program = &session.compiled.program;
        let ext = usize::try_from(index)
            .ok()
            .and_then(|i| program.externs.get(i))
            .ok_or("invalid pending extern index")?;
        let reply = match request.0.get("error") {
            Some(Json::String(message)) => Err(HostError::new(message)),
            Some(Json::Null) | None => {
                let value = if let Some(json) = request.0.get("value_tagged") {
                    value::decode_tagged(json, &ext.sig.ret, &program.types)?
                } else {
                    let json = request
                        .optional_json("value_json")?
                        .ok_or("missing value_json")?;
                    value::decode(&json, &ext.sig.ret, &program.types)?
                };
                Ok(value)
            }
            Some(_) => return Err("error must be a string or null".to_owned()),
        };

        session.pending = None;
        match session.vm.provide(program, reply, extra_fuel) {
            Ok(()) => Ok(Response::new(true).finish()),
            Err(trap) => {
                let response = trap_response(&trap, &session.compiled.sources).finish();
                if let Some(session) = self.sessions.entries.remove(&id) {
                    self.recycle_vm(session.vm);
                }
                Ok(response)
            }
        }
    }

    /// Freeze a suspended session into a base64 `MRCK` checkpoint. The session keeps running.
    fn vm_snapshot(&mut self, request: &Request<'_>) -> Result<String, String> {
        let session = self.session(request.id("session")?)?;
        let bytes = session
            .vm
            .snapshot(&session.compiled.program, session.pending.as_ref())
            .map_err(|err| format!("cannot snapshot session: {err}"))?;
        let mut response = Response::new(true);
        response.text(
            "state",
            if session.pending.is_some() {
                "host_call"
            } else {
                "yielded"
            },
        );
        response.text("checkpoint", &base64::encode(&bytes));
        response.number("checkpoint_bytes", count(bytes.len()));
        Ok(response.finish())
    }

    /// Thaw a base64 `MRCK` checkpoint into a new session over a compiled program.
    ///
    /// `fuel`, `memory`, and `depth` are ceilings: a checkpoint recording higher limits is
    /// rejected. A checkpoint paused on a host call answers like `step` did when it paused.
    fn vm_restore(&mut self, request: &Request<'_>) -> Result<String, String> {
        let bytes = base64::decode(request.text("checkpoint")?)?;
        self.restore_bytes(request, &bytes).map(Response::finish)
    }

    /// Restore raw `MRCK` bytes over program `handle` into a new session.
    fn restore_bytes(&mut self, request: &Request<'_>, bytes: &[u8]) -> Result<Response, String> {
        let compiled = Rc::clone(self.program(request.id("handle")?)?);
        let ceilings = request.limits()?;
        let defer_all = request.flag("defer_all", true)?;
        let tagged = request.tagged()?;
        let mut vm = self.take_vm();
        let restored = match vm.restore(&compiled.program, bytes, ceilings) {
            Ok(restored) => restored,
            Err(err) => {
                self.recycle_vm(vm);
                return Err(format!("invalid checkpoint: {err}"));
            }
        };
        let limits = vm.suspended_limits().unwrap_or(ceilings);
        let mut session = Session {
            compiled,
            vm,
            limits,
            defer_all,
            tagged,
            pending: None,
        };
        let mut response = match restored {
            RestoredState::Yielded => session.yielded(),
            RestoredState::HostCall(call) => session.host_call(&call)?,
        };
        let id = self.sessions.insert(session)?;
        response.number("session", id);
        Ok(response)
    }
}

impl Session {
    fn yielded(&self) -> Response {
        let stats = self.vm.stats();
        let mut response = state("yielded", stats);
        response.number(
            "fuel_remaining",
            self.limits.fuel.saturating_sub(stats.fuel_used),
        );
        response
    }

    fn host_call(&mut self, call: &PendingCall) -> Result<Response, String> {
        let ext = usize::try_from(call.extern_idx)
            .ok()
            .and_then(|i| self.compiled.program.externs.get(i))
            .ok_or("invalid pending extern index")?;
        self.pending = Some(call.clone());
        let mut response = state("host_call", self.vm.stats());
        response.text("extern_name", &ext.qualified_name);
        if self.tagged {
            value::write_tagged_values(response.field("args_tagged"), &call.args);
            return Ok(response);
        }
        let w = response.field("args_json");
        w.push_char('[');
        for (i, arg) in call.args.iter().enumerate() {
            if i != 0 {
                w.push_char(',');
            }
            arg.write_json(w);
        }
        w.push_char(']');
        Ok(response)
    }
}

#[derive(Clone, Copy)]
enum CompileOp {
    Check,
    Store,
    Tests,
}

struct BrowserHost {
    defer_all: bool,
}

impl Host for BrowserHost {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        NoopHost.call(extern_idx, args, ctx)
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        if self.defer_all {
            Ok(HostReply::Pending)
        } else {
            self.call(extern_idx, args, ctx).map(HostReply::Value)
        }
    }
}

pub struct Request<'a>(pub &'a Json);

impl<'a> Request<'a> {
    pub fn text(&self, key: &str) -> Result<&'a str, String> {
        self.0
            .get(key)
            .and_then(Json::as_str)
            .ok_or_else(|| format!("`{key}` must be a string"))
    }

    pub fn number<T: std::str::FromStr>(&self, key: &str, default: Option<T>) -> Result<T, String> {
        let value = match self.0.get(key) {
            Some(Json::Number(number)) => number.parse().ok(),
            None => default,
            Some(_) => None,
        };
        value.ok_or_else(|| format!("`{key}` must be an unsigned integer in range"))
    }

    pub fn id(&self, key: &str) -> Result<u32, String> {
        self.number(key, None)
    }

    fn flag(&self, key: &str, default: bool) -> Result<bool, String> {
        match self.0.get(key) {
            Some(Json::Bool(value)) => Ok(*value),
            None => Ok(default),
            Some(_) => Err(format!("`{key}` must be a boolean")),
        }
    }

    fn tagged(&self) -> Result<bool, String> {
        let alias = self.flag("tagged_values", false)?;
        self.flag("tagged", alias)
    }

    pub fn arguments(
        &self,
        params: &[TypeRef],
        types: &TypeTable,
    ) -> Result<Vec<HostValue>, String> {
        if let Some(args) = self.0.get("args_tagged") {
            let args = args.as_array().ok_or("args_tagged must be an array")?;
            return value::decode_arguments(args, params, types, true);
        }
        let args = self.optional_json("args_json")?;
        let args = match args.as_ref() {
            Some(args) => args.as_array().ok_or("args_json must be an array")?,
            None => &[],
        };
        value::decode_arguments(args, params, types, false)
    }

    pub fn optional_json(&self, key: &str) -> Result<Option<Json>, String> {
        match self.0.get(key) {
            Some(Json::String(text)) => json::parse(text).map(Some),
            other => Ok(other.cloned()),
        }
    }

    pub fn limits(&self) -> Result<Limits, String> {
        let defaults = Limits::default();
        Ok(Limits {
            fuel: self.number("fuel", Some(defaults.fuel))?,
            memory_bytes: self.number("memory", Some(defaults.memory_bytes))?,
            call_depth: self.number("depth", Some(defaults.call_depth))?,
        })
    }

    pub fn sources(&self) -> Result<compiler::Sources<'a>, String> {
        let root = self.text("root")?;
        let modules = self
            .0
            .get("sources")
            .and_then(Json::as_object)
            .ok_or("`sources` must be an object")?;
        Ok(compiler::Sources { root, modules })
    }
}

/// Run `f` on the current thread's debug sessions (tests lower limits through this).
#[cfg(test)]
pub fn with_debugs<R>(f: impl FnOnce(&mut Debugs) -> R) -> R {
    STORE.with_borrow_mut(|store| f(&mut store.debugs))
}

/// Process a browser request over the current thread's program and session handles.
pub fn dispatch(request: &str) -> String {
    let result = json::parse(request)
        .and_then(|json| STORE.with_borrow_mut(|store| store.execute(&Request(&json))));
    result.unwrap_or_else(|message| compiler::error(&message))
}

fn version() -> Result<String, String> {
    let mut sources = SourceSet::new();
    install_std(&mut sources).map_err(|err| err.to_string())?;
    let mut response = Response::new(true);
    response.text("version", env!("CARGO_PKG_VERSION"));
    response.number("abi", ABI_VERSION);
    let w = response.field("std_modules");
    w.push_char('[');
    for (i, file) in sources.files().iter().enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        w.push_str(&file.name);
    }
    w.push_char(']');
    Ok(response.finish())
}

fn state(name: &str, stats: RunStats) -> Response {
    let mut response = Response::new(true);
    response.text("state", name);
    response.number("fuel_used", stats.fuel_used);
    response.number("mem_peak", stats.mem_peak);
    response
}

fn done_response(outcome: &Outcome, tagged: bool) -> Response {
    let mut response = state("done", outcome.stats);
    response.text("value_canonical", &outcome.value.format_canonical());
    if tagged {
        value::write_tagged(response.field("value_tagged"), &outcome.value);
    } else {
        outcome.value.write_json(response.field("value_json"));
    }
    response
}

fn render_trap(trap: &Trap, sources: &SourceSet) -> String {
    let needs_std = trap
        .frames
        .iter()
        .any(|f| f.module.as_deref().is_some_and(|m| m.starts_with("std.")));
    if needs_std {
        let mut full = sources.clone();
        let _ = install_std(&mut full);
        trap.render(Some(&full), RenderOptions::plain())
    } else {
        trap.render(Some(sources), RenderOptions::plain())
    }
}

fn trap_response(trap: &Trap, sources: &SourceSet) -> Response {
    let mut response = state("trap", trap.stats);
    response.raw("trap", &trap.to_json());
    response.text("rendered", &render_trap(trap, sources));
    response
}

fn run_tests(program: &Program, limits: Limits) -> String {
    let report = morrow::run_tests(program, limits);
    let mut response = Response::new(true);
    response.number("passed", count(report.passed));
    response.number("failed", count(report.failed));
    let w = response.field("tests");
    w.push_char('[');
    for (i, test) in report.results.iter().enumerate() {
        if i != 0 {
            w.push_char(',');
        }
        let mut entry = Response::new(test.passed);
        entry.text("name", &test.name);
        entry.number("fuel_used", test.stats.fuel_used);
        entry.number("mem_peak", test.stats.mem_peak);
        match &test.trap {
            Some(trap) => entry.raw("error", &trap.to_json()),
            None => entry.raw("error", "null"),
        }
        w.push_raw(&entry.finish());
    }
    w.push_char(']');
    response.finish()
}

fn replay(compiled: &Compiled, request: &Request<'_>) -> Result<String, String> {
    let text = match request.0.get("transcript_json") {
        Some(Json::String(text)) => text.clone(),
        Some(json @ Json::Object(_)) => {
            let mut w = JsonWriter::new();
            json.write(&mut w);
            w.into_string()
        }
        _ => return Err("transcript_json must be a JSON string or object".to_owned()),
    };
    let tagged = request.tagged()?;
    let transcript = Transcript::from_json(&text)?;
    let report =
        replay_transcript(&compiled.program, &transcript).map_err(|err| err.to_string())?;
    let mut response = match &report.outcome {
        Ok(outcome) => done_response(outcome, tagged),
        Err(trap) => trap_response(trap, &compiled.sources),
    };
    response.raw("verified", "true");
    response.number("calls_replayed", count(report.calls_replayed));
    Ok(response.finish())
}

fn config_layers(request: &Request<'_>, export: &str, layers: &Json) -> Result<String, String> {
    use morrow::config::{ComposeOptions, ConfigLayer};
    if request.0.get("args_json").is_some() || request.0.get("args_tagged").is_some() {
        return Err("use either layers or positional arguments".into());
    }
    let entries = layers.as_array().ok_or("layers must be an array")?;
    if entries.len() > 64 {
        return Err("expected at most 64 layers".into());
    }
    let mut input = Vec::with_capacity(entries.len());
    for entry in entries {
        let layer = Request(entry);
        input.push(ConfigLayer {
            name: layer.text("name")?,
            json: layer.text("json")?,
        });
    }
    let mut options =
        ComposeOptions::default().deny_conflicts(request.flag("deny_conflicts", false)?);
    if !matches!(request.0.get("explain"), None | Some(Json::Null)) {
        options = options.explain(request.text("explain")?);
    }
    let cfg = match request.sources()?.config() {
        Ok(cfg) => cfg,
        Err(response) => return Ok(response),
    };
    let composed = cfg
        .compose(export, &input, options)
        .map_err(|err| err.to_string())?;
    let outcome = match eval_pure_value(cfg.program(), export, &composed.args, request.limits()?) {
        Ok(outcome) => outcome,
        Err(err) => return Ok(config_error_response(&err, cfg.sources())),
    };
    let mut response = Response::new(true);
    response.raw(
        "input_schema",
        &cfg.input_schema(export).map_err(|err| err.to_string())?,
    );
    if let Some(history) = composed.explanation {
        response.raw("explanation", &history.to_json());
    }
    config_result(cfg.program(), export, &outcome, Some(&cfg), response)
}

fn config_eval(request: &Request<'_>) -> Result<String, String> {
    let export = request
        .0
        .get("export")
        .and_then(Json::as_str)
        .unwrap_or("main");
    let limits = request.limits()?;
    if let Some(layers) = request.0.get("layers") {
        return config_layers(request, export, layers);
    }
    let (program, sources) = match request.sources()?.compile(false) {
        Ok(compiled) => compiled,
        Err(response) => return Ok(response),
    };
    let (_, function) = program
        .find_export(export)
        .ok_or_else(|| format!("unknown export `{export}`"))?;
    let args = request.arguments(&function.sig.params, &program.types)?;
    let outcome = match eval_pure_value(&program, export, &args, limits) {
        Ok(outcome) => outcome,
        Err(err) => return Ok(config_error_response(&err, &sources)),
    };
    config_result(&program, export, &outcome, None, Response::new(true))
}

fn config_result(
    program: &Program,
    export: &str,
    outcome: &Outcome,
    cfg: Option<&morrow::config::ConfigProgram>,
    mut response: Response,
) -> Result<String, String> {
    let ty =
        export_output_type(program, export).ok_or_else(|| format!("unknown export `{export}`"))?;
    let value = &outcome.value;
    let render = |format| {
        cfg.map_or_else(
            || format_value(program, &ty, value, format),
            |strict| strict.format_value(&ty, value, format),
        )
    };
    let json = cfg
        .map_or_else(
            || value_to_typed_json(program, &ty, value),
            |strict| strict.value_json(&ty, value),
        )
        .map_err(|e| e.to_string())?;
    let json_pretty = render(ConfigFormat::JsonPretty).map_err(|e| e.to_string())?;
    let yaml = render(ConfigFormat::Yaml).map_err(|e| e.to_string())?;
    let toml = render(ConfigFormat::Toml);
    let kdl = render(ConfigFormat::Kdl);
    let sha = sha256_hex(json.as_bytes());
    let schema = match cfg {
        Some(strict) => strict.output_schema(export).map_err(|e| e.to_string())?,
        None => json_schema_for_type(program, &ty, Some(export)),
    };
    response.text("sha256", &sha);
    response.number("fuel_used", outcome.stats.fuel_used);
    response.number("mem_peak", outcome.stats.mem_peak);
    response.text("json", &json);
    response.text("json_pretty", &json_pretty);
    response.text("yaml", &yaml);
    match toml {
        Ok(text) => {
            response.text("toml", &text);
            response.raw("toml_error", "null");
        }
        Err(err) => {
            response.raw("toml", "null");
            response.text("toml_error", &err.to_string());
        }
    }
    match kdl {
        Ok(text) => {
            response.text("kdl", &text);
            response.raw("kdl_error", "null");
        }
        Err(err) => {
            response.raw("kdl", "null");
            response.text("kdl_error", &err.to_string());
        }
    }
    response.raw("json_schema", &schema);
    Ok(response.finish())
}

fn config_error_response(err: &ConfigError, sources: &SourceSet) -> String {
    let mut response = Response::new(false);
    response.text("error", &err.to_string());
    let rendered = match err {
        ConfigError::Trap(trap) => render_trap(trap, sources),
        _ => err.render(Some(sources), RenderOptions::plain()),
    };
    response.text("rendered", &rendered);
    if let ConfigError::ImpureExport { reaches, .. } = err {
        let w = response.field("reaches");
        w.push_char('[');
        for (i, name) in reaches.iter().enumerate() {
            if i != 0 {
                w.push_char(',');
            }
            w.push_str(name);
        }
        w.push_char(']');
    }
    response.finish()
}

/// Compile the source in `key` as module `root` (default `main`) with the `libs` modules.
/// The inner `Err` is a finished compile-error response.
fn compile_side(request: &Request<'_>, key: &str) -> Result<Result<Arc<Program>, String>, String> {
    let root = match request.0.get("root") {
        Some(_) => request.text("root")?,
        None => "main",
    };
    let mut modules = BTreeMap::new();
    if let Some(libs) = request.0.get("libs") {
        let libs = libs.as_object().ok_or("`libs` must be an object")?;
        modules.extend(libs.iter().map(|(name, text)| (name.clone(), text.clone())));
    }
    modules.insert(root.to_owned(), Json::String(request.text(key)?.to_owned()));
    let sources = compiler::Sources {
        root,
        modules: &modules,
    };
    Ok(sources.compile(false).map(|(program, _)| program))
}

/// Static capability diff: `old_source` or `old_reach_json` against `new_source`, sharing
/// optional `libs` and `root`, optionally restricted to one `export`.
fn reach_diff(request: &Request<'_>) -> Result<String, String> {
    let old = if request.0.get("old_reach_json").is_some() {
        ReachSnapshot::from_json(request.text("old_reach_json")?)
            .map_err(|err| format!("invalid `old_reach_json`: {err}"))?
    } else {
        match compile_side(request, "old_source")? {
            Ok(program) => ReachSnapshot::from_program(&program),
            Err(response) => return Ok(response),
        }
    };
    let new = match compile_side(request, "new_source")? {
        Ok(program) => ReachSnapshot::from_program(&program),
        Err(response) => return Ok(response),
    };
    let export = match request.0.get("export") {
        None | Some(Json::Null) => None,
        Some(_) => Some(request.text("export")?),
    };
    if let Some(name) = export
        && old.export(name).is_none()
        && new.export(name).is_none()
    {
        return Err(format!(
            "export `{name}` is in neither the old nor the new program"
        ));
    }
    let diff = morrow::reach_diff(&old, &new, export);
    let mut response = Response::new(true);
    response.raw("widened", if diff.widens() { "true" } else { "false" });
    response.raw(
        "changed",
        if diff.has_any_change() {
            "true"
        } else {
            "false"
        },
    );
    response.raw("diff", &diff.to_json());
    response.text("rendered", &diff.render_text());
    response.raw("new_reach", &new.to_json());
    Ok(response.finish())
}

fn config_diff(request: &Request<'_>) -> Result<String, String> {
    let old_json = request.text("old_json")?;
    let new_json = request.text("new_json")?;
    let diff = diff_json(old_json, new_json).map_err(|e| e.to_string())?;
    let mut response = Response::new(true);
    response.raw("diff", &diff.to_json());
    response.text("rendered", &diff.render_text());
    Ok(response.finish())
}

fn bench_sandboxes(request: &Request<'_>) -> Result<String, String> {
    let runs = request.number("count", Some(1000u32))?.min(10_000);
    let program =
        compile_single("bench", "pub fn tiny() -> Int { 42 }").map_err(|err| err.to_string())?;
    let (index, _) = program
        .find_export("tiny")
        .ok_or("benchmark export is missing")?;
    let mut total_fuel = 0u64;
    for _ in 0..runs {
        let outcome = Vm::new()
            .call(&program, &mut NoopHost, index, &[], Limits::default())
            .map_err(|err| err.to_string())?;
        total_fuel = total_fuel.saturating_add(outcome.stats.fuel_used);
    }
    let mut response = Response::new(true);
    response.number("count", runs);
    response.number("total_fuel", total_fuel);
    Ok(response.finish())
}

/// Read the unauthenticated metadata of an `MRSE` v1 envelope in base64 `sealed`.
///
/// Hosts read `key_id` this way to pick a verification key. Nothing here is trusted until
/// `checkpoint_open` verifies the tag.
fn checkpoint_inspect_sealed(request: &Request<'_>) -> Result<String, String> {
    let sealed = base64::decode(request.text("sealed")?)?;
    let meta = inspect_sealed_checkpoint(&sealed).map_err(|err| err.to_string())?;
    let tag_start = sealed.len().saturating_sub(SEALED_TAG_LEN);
    let mut response = Response::new(true);
    response.raw("authenticated", "false");
    response.text("magic", "MRSE");
    response.number("version", SEALED_FORMAT_VERSION);
    response.number("sealed_bytes", count(sealed.len()));
    response.number("payload_bytes", count(payload_len(&sealed, &meta)));
    response.text(
        "tag_hex",
        &v09::hex(sealed.get(tag_start..).unwrap_or_default()),
    );
    v09::write_meta(&mut response, &meta);
    Ok(response.finish())
}

/// Length of the `MRCK` payload inside a well-formed envelope with this metadata.
const fn payload_len(sealed: &[u8], meta: &SealMeta) -> usize {
    sealed
        .len()
        .saturating_sub(SEALED_MIN_LEN)
        .saturating_sub(meta.key_id.len())
        .saturating_sub(meta.workflow_id.len())
}

fn count(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}
