//! Reusable virtual machines, stepped runs, and the re-entrancy guard.

use core::cell::{Cell, UnsafeCell};
use core::ptr;
use std::sync::Arc;

use morrow::{
    HostError, HostValue, Limits, Outcome, PendingCall, Program, Recorder, RestoredState, Step,
    Transcript, Trap, Vm,
};

use crate::buffer::morrow_buffer;
use crate::link::{FfiInstance, morrow_instance};
use crate::replay::{run_with_error, set_last_error};
use crate::trap::morrow_trap;
use crate::types::{morrow_limits, morrow_stats, morrow_status, morrow_step_kind, morrow_str};
use crate::util::{
    FfiResult, handle_ref, into_handle, opt_out_slot, out_slot, run, run_or, slice_arg, str_arg,
};
use crate::value::{self, morrow_value};

/// Reusable VM (`morrow_vm`).
///
/// `in_call` is only ever accessed through shared references, so a host callback that
/// re-enters the VM can observe it without aliasing the state that the outer call borrows
/// mutably through the `UnsafeCell`.
pub struct morrow_vm {
    in_call: Cell<bool>,
    state: UnsafeCell<VmState>,
}

/// Everything a VM owns between calls.
struct VmState {
    vm: Vm,
    /// The suspended stepped run, if any.
    run: Option<ActiveRun>,
    /// Trap from a failed `provide`, reported again by the next `resume`.
    failed: Option<Trap>,
    recording: bool,
    transcript: Option<Transcript>,
}

/// A stepped run between `morrow_vm_start` and its end.
struct ActiveRun {
    /// Keeps the program and bindings alive even if the host frees the instance handle.
    instance: Arc<FfiInstance>,
    pending: Option<PendingReply>,
    recorder: Option<RunRecorder>,
}

/// Keeps the program borrowed by the recorder alive across FFI calls.
struct RunRecorder {
    recorder: Recorder<'static>,
    _owner: Arc<FfiInstance>,
}

impl RunRecorder {
    #[allow(unsafe_code)]
    fn new(
        owner: Arc<FfiInstance>,
        name: &str,
        args: &[HostValue],
        limits: Limits,
    ) -> FfiResult<Self> {
        // SAFETY: the program lives in an Arc owned by FfiInstance. Moving the owner
        // does not move the program. The recorder is private, is dropped before the
        // owner, and only its owned transcript can escape.
        let program = unsafe { &*ptr::from_ref(owner.program()) };
        let recorder = Recorder::new(program, name, args, limits)
            .map_err(|_| morrow_status::MORROW_ERR_NOT_FOUND)?;
        Ok(Self {
            recorder,
            _owner: owner,
        })
    }

    fn finish(self) -> Option<Transcript> {
        self.recorder.finish()
    }
}

/// A deferred host call waiting for `morrow_vm_provide`.
struct PendingReply {
    name: String,
    extern_idx: u32,
    /// Owned arguments. `arg_ptrs` borrows into this vector's heap buffer, which never
    /// moves or changes while the reply is pending.
    args: Vec<HostValue>,
    arg_ptrs: Vec<*const morrow_value>,
}

impl PendingReply {
    fn new(program: &Program, call: PendingCall) -> Self {
        let name = usize::try_from(call.extern_idx)
            .ok()
            .and_then(|idx| program.externs.get(idx))
            .map(|ext| ext.qualified_name.clone())
            .unwrap_or_default();
        let arg_ptrs = call.args.iter().map(value::borrow_ptr).collect();
        Self {
            name,
            extern_idx: call.extern_idx,
            args: call.args,
            arg_ptrs,
        }
    }
}

/// Clears `in_call` however the call exits, including by panic.
struct InCallGuard<'a>(&'a Cell<bool>);

impl Drop for InCallGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Claim exclusive access to the VM state for one entry point.
///
/// Fails with `MORROW_ERR_INVALID_ARG` for `NULL` and `MORROW_ERR_REENTRANT` when a call on
/// the same VM is already running (a host callback re-entering it).
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle used from one thread at a time.
#[allow(unsafe_code)]
unsafe fn enter<'a>(vm: *mut morrow_vm) -> FfiResult<(InCallGuard<'a>, &'a mut VmState)> {
    // SAFETY: only a shared reference is created, which stays sound while an outer call on
    // the same VM is running (see `morrow_vm`).
    let handle = unsafe { handle_ref(vm.cast_const())? };
    if handle.in_call.get() {
        return Err(morrow_status::MORROW_ERR_REENTRANT);
    }
    handle.in_call.set(true);
    let guard = InCallGuard(&handle.in_call);
    // SAFETY: `in_call` was false and is now true, so no other entry point holds the state.
    // Re-entrant calls stop at the check above and never touch the cell's contents.
    let state = unsafe { &mut *handle.state.get() };
    Ok((guard, state))
}

/// Create a VM. Returns `NULL` only on internal failure.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_vm_new() -> *mut morrow_vm {
    run_or(ptr::null_mut(), || {
        into_handle(morrow_vm {
            in_call: Cell::new(false),
            state: UnsafeCell::new(VmState {
                vm: Vm::new(),
                run: None,
                failed: None,
                recording: false,
                transcript: None,
            }),
        })
    })
}

/// Set whether subsequent runs are recorded.
///
/// # Safety
///
/// `vm` must be NULL or a live VM used from one thread at a time.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_set_recording(
    vm: *mut morrow_vm,
    enabled: bool,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees the VM handle is valid.
        let (_guard, state) = unsafe { enter(vm)? };
        state.recording = enabled;
        Ok(())
    })
}

/// Take the latest completed transcript, leaving the slot empty.
///
/// # Safety
///
/// `vm` must be NULL or a live VM used from one thread at a time, and `out_json`
/// must be NULL or writable.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_take_transcript_json(
    vm: *mut morrow_vm,
    out_json: *mut *mut morrow_buffer,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees the output slot is valid.
        let out = unsafe { out_slot(out_json, ptr::null_mut())? };
        // SAFETY: the caller guarantees the VM handle is valid.
        let (_guard, state) = unsafe { enter(vm)? };
        let transcript = state
            .transcript
            .as_ref()
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        *out = into_handle(morrow_buffer::new(transcript.to_json().into_bytes()));
        state.transcript = None;
        Ok(())
    })
}

/// Call the export `export_name` of `instance` on `vm`.
///
/// - `args` are borrowed; the caller keeps ownership.
/// - `limits` may be `NULL` to use the default limits.
/// - `out_result`, `out_trap`, and `out_stats` may each be `NULL` to discard that output.
///
/// Returns `MORROW_OK` with `*out_result` set, `MORROW_ERR_TRAP` with `*out_trap` set,
/// `MORROW_ERR_NOT_FOUND` for an unknown export, and `MORROW_ERR_REENTRANT` when called
/// from a host callback running on the same `vm` or while a stepped run is suspended on it.
///
/// # Safety
///
/// `vm` and `instance` must be `NULL` or live handles; `args` must point to `argc` live
/// value pointers; `limits` must be `NULL` or readable; each out-parameter must be `NULL`
/// or valid for writes.
#[allow(unsafe_code, clippy::too_many_arguments, clippy::similar_names)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_call(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    export_name: morrow_str,
    args: *const *const morrow_value,
    argc: usize,
    limits: *const morrow_limits,
    out_result: *mut *mut morrow_value,
    out_trap: *mut *mut morrow_trap,
    out_stats: *mut morrow_stats,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees each out-parameter is NULL or writable.
        let (out_result, out_trap, out_stats) = unsafe {
            (
                opt_out_slot(out_result, ptr::null_mut()),
                opt_out_slot(out_trap, ptr::null_mut()),
                opt_out_slot(out_stats, morrow_stats::default()),
            )
        };
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        if state.run.is_some() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: the caller guarantees the handle, view, and limits pointer are valid.
        let (instance, name, limits) = unsafe {
            (
                handle_ref(instance)?,
                str_arg(export_name)?,
                limits_arg(limits),
            )
        };
        // SAFETY: the caller guarantees `args` holds `argc` value pointers.
        let args = unsafe { collect_args(args, argc)? };
        let (export_idx, _) = instance
            .program()
            .find_export(name)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        state.failed = None;
        let mut host = instance.host();
        let result = if state.recording {
            let mut recorder = Recorder::new(instance.program(), name, &args, limits)
                .map_err(|_| morrow_status::MORROW_ERR_NOT_FOUND)?;
            let result = call_recorded(&mut state.vm, &mut recorder, &mut host);
            state.transcript = recorder.finish();
            result
        } else {
            state.vm.call_planned(
                instance.program(),
                instance.plan(),
                &mut host,
                export_idx,
                &args,
                limits,
            )
        };
        match result {
            Ok(outcome) => {
                if let Some(slot) = out_stats {
                    *slot = outcome.stats.into();
                }
                if let Some(slot) = out_result {
                    *slot = value::into_owned(outcome.value);
                }
                Ok(())
            }
            Err(trap) => {
                if let Some(slot) = out_stats {
                    *slot = trap.stats.into();
                }
                if let Some(slot) = out_trap {
                    *slot = into_handle(morrow_trap::new(trap));
                }
                Err(morrow_status::MORROW_ERR_TRAP)
            }
        }
    })
}

fn call_recorded(
    vm: &mut Vm,
    recorder: &mut Recorder<'_>,
    host: &mut dyn morrow::Host,
) -> Result<Outcome, Trap> {
    recorder.start(vm)?;
    loop {
        match recorder.resume(vm, host, u64::MAX)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => {}
            Step::HostCall(call) => {
                // Match Vm::call's blocking error while recording it as a replayable reply.
                let error = HostError::new(format!(
                    "extern {} returned a pending reply during a blocking call",
                    call.extern_idx
                ));
                recorder.provide(vm, Err(error), 0)?;
            }
        }
    }
}

/// Read optional limits, falling back to the defaults for `NULL`.
///
/// # Safety
///
/// `limits` must be `NULL` or readable.
#[allow(unsafe_code)]
unsafe fn limits_arg(limits: *const morrow_limits) -> Limits {
    // SAFETY: forwarded caller guarantee.
    unsafe { limits.as_ref() }.map_or_else(Limits::default, |l| Limits::from(*l))
}

/// Clone the borrowed argument values into a contiguous slice for the VM.
///
/// # Safety
///
/// `args` must point to `argc` pointers, each `NULL` or a live value.
#[allow(unsafe_code, clippy::similar_names)]
unsafe fn collect_args(
    args: *const *const morrow_value,
    argc: usize,
) -> Result<Vec<HostValue>, morrow_status> {
    // SAFETY: forwarded caller guarantee.
    let ptrs = unsafe { slice_arg(args, argc)? };
    ptrs.iter()
        .map(|&arg| {
            // SAFETY: forwarded caller guarantee; each pointer is NULL or a live value.
            unsafe { handle_ref(arg) }.map(|v| v.host_value().clone())
        })
        .collect()
}

/// Free a VM. `NULL` is a no-op, and so is freeing a VM from inside one of its own
/// running host callbacks.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_free(vm: *mut morrow_vm) {
    run_or((), || {
        // SAFETY: the caller guarantees `vm` is NULL or a live handle; a shared reference
        // is sound even while a call is running.
        let busy = unsafe { vm.as_ref() }.is_some_and(|h| h.in_call.get());
        if !busy {
            // SAFETY: the caller guarantees `vm` is NULL or a live handle, and no call is
            // running on it.
            unsafe { crate::util::free_handle(vm) };
        }
    });
}

/// Write a trap and its stats to the optional out-parameters.
fn report_trap(
    trap: Trap,
    out_trap: Option<&mut *mut morrow_trap>,
    out_stats: Option<&mut morrow_stats>,
) {
    if let Some(slot) = out_stats {
        *slot = trap.stats.into();
    }
    if let Some(slot) = out_trap {
        *slot = into_handle(morrow_trap::new(trap));
    }
}

/// Begin a stepped run of the export `export_name` without executing any instruction.
///
/// - `args` are borrowed; the caller keeps ownership.
/// - `limits` may be `NULL` to use the default limits. The fuel limit covers the whole run,
///   across every slice.
/// - `out_trap` may be `NULL` to discard the trap.
///
/// The VM keeps its own reference to `instance`, so the instance handle may be freed while
/// the run is suspended. Drive the run with `morrow_vm_resume`.
///
/// Returns `MORROW_ERR_NOT_FOUND` for an unknown export, `MORROW_ERR_REENTRANT` when a run is
/// already active or a host callback on the same `vm` is running, and `MORROW_ERR_TRAP` with
/// `*out_trap` set when importing the arguments fails (no run is then active).
///
/// # Safety
///
/// `vm` and `instance` must be `NULL` or live handles; `args` must point to `argc` live
/// value pointers; `limits` must be `NULL` or readable; `out_trap` must be `NULL` or valid
/// for writes.
#[allow(unsafe_code, clippy::similar_names)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_start(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    export_name: morrow_str,
    args: *const *const morrow_value,
    argc: usize,
    limits: *const morrow_limits,
    out_trap: *mut *mut morrow_trap,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_trap` is NULL or writable.
        let out_trap = unsafe { opt_out_slot(out_trap, ptr::null_mut()) };
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        if state.run.is_some() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: the caller guarantees the handle, view, and limits pointer are valid.
        let (instance, name, limits) = unsafe {
            (
                handle_ref(instance)?,
                str_arg(export_name)?,
                limits_arg(limits),
            )
        };
        // SAFETY: the caller guarantees `args` holds `argc` value pointers.
        let args = unsafe { collect_args(args, argc)? };
        let (export_idx, _) = instance
            .program()
            .find_export(name)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        state.failed = None;
        let mut recorder = if state.recording {
            Some(RunRecorder::new(instance.shared(), name, &args, limits)?)
        } else {
            None
        };
        let result = match &mut recorder {
            Some(run) => run.recorder.start(&mut state.vm),
            None => state
                .vm
                .start(instance.program(), export_idx, &args, limits),
        };
        match result {
            Ok(()) => {
                state.run = Some(ActiveRun {
                    instance: instance.shared(),
                    pending: None,
                    recorder,
                });
                Ok(())
            }
            Err(trap) => {
                if let Some(run) = recorder {
                    state.transcript = run.finish();
                }
                report_trap(trap, out_trap, None);
                Err(morrow_status::MORROW_ERR_TRAP)
            }
        }
    })
}

/// Execute the active run until it finishes, traps, reaches a deferred host call, or has
/// used at least `slice_fuel` fuel in this slice. At least one instruction runs per call,
/// and yielding charges no fuel.
///
/// `out_kind` is required; `out_result`, `out_trap`, and `out_stats` may each be `NULL`.
///
/// - `MORROW_OK` with `MORROW_STEP_DONE`: the run ended; `*out_result` and `*out_stats` are set.
/// - `MORROW_OK` with `MORROW_STEP_YIELDED`: call `morrow_vm_resume` again.
/// - `MORROW_OK` with `MORROW_STEP_HOST_CALL`: read the request with `morrow_vm_pending_call`
///   and answer it with `morrow_vm_provide` or `morrow_vm_provide_error` before resuming.
/// - `MORROW_ERR_TRAP`: the run ended; `*out_trap` and `*out_stats` are set. This is also how
///   a trap raised by a failed `morrow_vm_provide` is reported once more.
///
/// Callback-bound externs still run synchronously inside this call. Returns
/// `MORROW_ERR_INVALID_ARG` when no run is active or a host reply is still pending, and
/// `MORROW_ERR_REENTRANT` from a host callback running on the same `vm`.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle; each out-parameter must be `NULL` or valid for
/// writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_resume(
    vm: *mut morrow_vm,
    slice_fuel: u64,
    out_kind: *mut morrow_step_kind,
    out_result: *mut *mut morrow_value,
    out_trap: *mut *mut morrow_trap,
    out_stats: *mut morrow_stats,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees each out-parameter is NULL or writable.
        let (out_kind, out_result, out_trap, out_stats) = unsafe {
            (
                out_slot(out_kind, morrow_step_kind::MORROW_STEP_DONE)?,
                opt_out_slot(out_result, ptr::null_mut()),
                opt_out_slot(out_trap, ptr::null_mut()),
                opt_out_slot(out_stats, morrow_stats::default()),
            )
        };
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        if let Some(trap) = state.failed.take() {
            report_trap(trap, out_trap, out_stats);
            return Err(morrow_status::MORROW_ERR_TRAP);
        }
        let active = state
            .run
            .as_mut()
            .ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        if active.pending.is_some() {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        let instance = Arc::clone(&active.instance);
        let mut host = instance.host();
        let step = match &mut active.recorder {
            Some(run) => run.recorder.resume(&mut state.vm, &mut host, slice_fuel),
            None => {
                state
                    .vm
                    .resume_planned(instance.program(), instance.plan(), &mut host, slice_fuel)
            }
        };
        match step {
            Ok(Step::Done(outcome)) => {
                state.finish_run();
                *out_kind = morrow_step_kind::MORROW_STEP_DONE;
                if let Some(slot) = out_stats {
                    *slot = outcome.stats.into();
                }
                if let Some(slot) = out_result {
                    *slot = value::into_owned(outcome.value);
                }
                Ok(())
            }
            Ok(Step::Yielded) => {
                *out_kind = morrow_step_kind::MORROW_STEP_YIELDED;
                Ok(())
            }
            Ok(Step::HostCall(call)) => {
                active.pending = Some(PendingReply::new(instance.program(), call));
                *out_kind = morrow_step_kind::MORROW_STEP_HOST_CALL;
                Ok(())
            }
            Err(trap) => {
                state.finish_run();
                report_trap(trap, out_trap, out_stats);
                Err(morrow_status::MORROW_ERR_TRAP)
            }
        }
    })
}

/// Inspect the deferred host call the active run is waiting on.
///
/// `*out_name` is the extern's qualified name and `*out_args`/`*out_argc` its arguments.
/// Both views are borrowed from the VM and stay valid until the next `morrow_vm_provide`,
/// `morrow_vm_provide_error`, `morrow_vm_cancel`, or `morrow_vm_free`. Each out-parameter
/// may be `NULL`.
///
/// Returns `MORROW_ERR_INVALID_ARG` when no host call is pending and `MORROW_ERR_REENTRANT`
/// from a host callback running on the same `vm`.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle; each out-parameter must be `NULL` or valid for
/// writes.
#[allow(unsafe_code, clippy::similar_names)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_pending_call(
    vm: *const morrow_vm,
    out_name: *mut morrow_str,
    out_args: *mut *const *const morrow_value,
    out_argc: *mut usize,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees each out-parameter is NULL or writable.
        let (out_name, out_args, out_argc) = unsafe {
            (
                opt_out_slot(out_name, morrow_str::EMPTY),
                opt_out_slot(out_args, ptr::null()),
                opt_out_slot(out_argc, 0),
            )
        };
        // SAFETY: only a shared reference is created (see `morrow_vm`).
        let handle = unsafe { handle_ref(vm)? };
        if handle.in_call.get() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: no entry point is running on this VM (`in_call` is false), so nothing
        // holds a mutable borrow of the state; this shared borrow ends before returning.
        let state = unsafe { &*handle.state.get() };
        let pending = state
            .run
            .as_ref()
            .and_then(|r| r.pending.as_ref())
            .ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        if let Some(slot) = out_name {
            *slot = morrow_str::borrow(&pending.name);
        }
        if let Some(slot) = out_args {
            *slot = pending.arg_ptrs.as_ptr();
        }
        if let Some(slot) = out_argc {
            *slot = pending.args.len();
        }
        Ok(())
    })
}

/// Deliver a reply to the pending deferred host call.
///
/// Ownership of `reply` always moves to the VM, even when this call fails. `host_fuel` is
/// charged first, as if a synchronous callback had called `morrow_call_charge_fuel`, and
/// the reply is then checked against the extern's declared return type.
///
/// Returns `MORROW_ERR_TRAP` when the run traps (for example `OutOfFuel` or
/// `HostTypeMismatch`). The run has then ended, and the next `morrow_vm_resume` reports the
/// trap with its stats. Returns `MORROW_ERR_INVALID_ARG` for a `NULL` reply or when no host
/// call is pending; the run is then unchanged.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle; `reply` must be `NULL` or an owned value handle
/// that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_provide(
    vm: *mut morrow_vm,
    reply: *mut morrow_value,
    host_fuel: u64,
) -> morrow_status {
    // SAFETY: the caller transfers ownership of `reply`; taking it first means every exit
    // path, including a caught panic, frees it exactly once.
    let reply = unsafe { value::take_owned(reply) };
    run(move || {
        let reply = reply.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        deliver(state, Ok(reply), host_fuel)
    })
}

/// Fail the pending deferred host call with a `HostError` trap carrying `message`.
///
/// The run ends and this returns `MORROW_ERR_TRAP`; the next `morrow_vm_resume` reports the
/// trap with its stats. Returns `MORROW_ERR_UTF8` for an invalid message and
/// `MORROW_ERR_INVALID_ARG` when no host call is pending, leaving the run unchanged.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle; `message` must be a valid view.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_provide_error(
    vm: *mut morrow_vm,
    message: morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `message` is a valid view.
        let message = unsafe { str_arg(message)? };
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        deliver(state, Err(HostError::new(message)), 0)
    })
}

/// Hand a host reply to the VM and record the trap if the run ends.
fn deliver(state: &mut VmState, reply: Result<HostValue, HostError>, host_fuel: u64) -> FfiResult {
    let active = state
        .run
        .as_mut()
        .ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
    if active.pending.take().is_none() {
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    let result = match &mut active.recorder {
        Some(run) => run.recorder.provide(&mut state.vm, reply, host_fuel),
        None => state
            .vm
            .provide(active.instance.program(), reply, host_fuel),
    };
    match result {
        Ok(()) => Ok(()),
        Err(trap) => {
            state.finish_run();
            state.failed = Some(trap);
            Err(morrow_status::MORROW_ERR_TRAP)
        }
    }
}

impl VmState {
    fn finish_run(&mut self) {
        if let Some(recorder) = self.run.take().and_then(|run| run.recorder) {
            self.transcript = recorder.finish();
        }
    }
}

/// Abandon the active stepped run.
///
/// Releases everything the run owns, including any pending host call and the retained
/// instance. A no-op for `NULL`, an idle VM, or when called from a host callback running
/// on the same `vm`.
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_cancel(vm: *mut morrow_vm) {
    run_or((), || {
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        if let Ok((_guard, state)) = unsafe { enter(vm) } {
            state.vm.cancel();
            state.run = None;
            state.failed = None;
        }
    });
}

/// Freeze the suspended stepped run into an `MRCK` v1 checkpoint.
///
/// Works after `morrow_vm_start`, after `morrow_vm_resume` reported `MORROW_STEP_YIELDED`, and
/// while a host call is pending (`MORROW_STEP_HOST_CALL`); the pending request travels with
/// the checkpoint. The run is left untouched and may continue on this VM. The caller owns
/// `*out_checkpoint` on success.
///
/// Only the VM's state is captured. Host state (userdata, files, sockets) and an active
/// recording do not travel.
///
/// Returns `MORROW_ERR_INVALID_ARG` when no run is suspended (idle, finished, or trapped VM),
/// `MORROW_ERR_REENTRANT` from a host callback running on the same `vm`, and
/// `MORROW_ERR_CHECKPOINT` when the run cannot be encoded (see `morrow_last_error`).
///
/// # Safety
///
/// `vm` must be `NULL` or a live handle; `out_checkpoint` must be `NULL` or valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_snapshot(
    vm: *const morrow_vm,
    out_checkpoint: *mut *mut morrow_buffer,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees the output slot is NULL or writable.
        let out = unsafe { out_slot(out_checkpoint, ptr::null_mut())? };
        // SAFETY: only a shared reference is created (see `morrow_vm`).
        let handle = unsafe { handle_ref(vm)? };
        if handle.in_call.get() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: no entry point is running on this VM (`in_call` is false), so nothing
        // holds a mutable borrow of the state; this shared borrow ends before returning.
        let state = unsafe { &*handle.state.get() };
        let active = state
            .run
            .as_ref()
            .ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        let pending = active.pending.as_ref().map(|p| PendingCall {
            extern_idx: p.extern_idx,
            args: p.args.clone(),
        });
        let bytes = state
            .vm
            .snapshot(active.instance.program(), pending.as_ref())
            .map_err(|err| {
                set_last_error(&err.to_string());
                morrow_status::MORROW_ERR_CHECKPOINT
            })?;
        *out = into_handle(morrow_buffer::new(bytes));
        Ok(())
    })
}

/// Thaw an `MRCK` v1 checkpoint of `instance`'s program into the idle `vm`.
///
/// `bytes` are borrowed only during the call and validated completely before anything
/// changes; on any error the VM is left exactly as it was. `max_limits` are ceilings (`NULL` for the default limits):
/// a checkpoint whose recorded fuel, memory, or call-depth limit exceeds them is rejected.
/// Checkpoints from untrusted storage should be authenticated by the host (for example with
/// an HMAC) before they are restored.
///
/// On success `*out_kind` is `MORROW_STEP_YIELDED` (continue with `morrow_vm_resume`) or
/// `MORROW_STEP_HOST_CALL`: then `morrow_vm_pending_call` returns the restored request, to be
/// answered with `morrow_vm_provide` or `morrow_vm_provide_error` before resuming. The VM
/// keeps its own reference to `instance`. Host state is the host's to restore, and the
/// restored run is not recorded even when recording is enabled.
///
/// Returns `MORROW_ERR_REENTRANT` when a run is already active or a host callback on the same
/// `vm` is running, and `MORROW_ERR_CHECKPOINT` for a malformed, foreign, or over-limit
/// checkpoint (see `morrow_last_error` for the reason).
///
/// # Safety
///
/// `vm` and `instance` must be `NULL` or live handles; `bytes` must point to `len` readable
/// bytes (or be anything when `len` is 0); `max_limits` must be `NULL` or readable;
/// `out_kind` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_vm_restore(
    vm: *mut morrow_vm,
    instance: *const morrow_instance,
    bytes: *const u8,
    len: usize,
    max_limits: *const morrow_limits,
    out_kind: *mut morrow_step_kind,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees `out_kind` is NULL or writable.
        let out_kind = unsafe { out_slot(out_kind, morrow_step_kind::MORROW_STEP_YIELDED)? };
        // SAFETY: the caller guarantees `vm` is NULL or a live handle.
        let (_guard, state) = unsafe { enter(vm)? };
        if state.run.is_some() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: the caller guarantees the handle, byte range, and limits pointer are valid.
        let (instance, bytes, max_limits) = unsafe {
            (
                handle_ref(instance)?,
                slice_arg(bytes, len)?,
                limits_arg(max_limits),
            )
        };
        let restored = state
            .vm
            .restore(instance.program(), bytes, max_limits)
            .map_err(|err| {
                set_last_error(&err.to_string());
                morrow_status::MORROW_ERR_CHECKPOINT
            })?;
        state.failed = None;
        let pending = match restored {
            RestoredState::Yielded => {
                *out_kind = morrow_step_kind::MORROW_STEP_YIELDED;
                None
            }
            RestoredState::HostCall(call) => {
                *out_kind = morrow_step_kind::MORROW_STEP_HOST_CALL;
                Some(PendingReply::new(instance.program(), call))
            }
        };
        state.run = Some(ActiveRun {
            instance: instance.shared(),
            pending,
            recorder: None,
        });
        Ok(())
    })
}
