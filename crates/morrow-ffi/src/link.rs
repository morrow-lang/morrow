//! Host function bindings, linking, and the per-callback `morrow_call` context.

use core::ffi::c_void;
use core::ptr;
use std::collections::BTreeMap;
use std::sync::Arc;

use morrow::{FastPlan, Host, HostCtx, HostError, HostReply, HostValue, Program};

use crate::compile::morrow_program;
use crate::types::{morrow_status, morrow_str};
use crate::util::{
    free_handle, handle_mut, handle_ref, into_handle, out_slot, run, run_or, str_arg,
};
use crate::value::{self, morrow_value};

/// Host callback (`morrow_host_fn`).
///
/// The return value is the raw `morrow_status` the callback produced. It is read as an
/// integer so that an out-of-range value from foreign code cannot create an invalid
/// Rust enum.
pub type morrow_host_fn = Option<
    unsafe extern "C" fn(
        userdata: *mut c_void,
        call: *mut morrow_call,
        args: *const *const morrow_value,
        argc: usize,
        out_result: *mut *mut morrow_value,
    ) -> u32,
>;

/// Destructor for callback userdata (`morrow_drop_fn`).
pub type morrow_drop_fn = Option<unsafe extern "C" fn(userdata: *mut c_void)>;

/// Host userdata plus its destructor. The destructor runs exactly once, when the last
/// linker or instance holding the binding releases it.
struct Userdata {
    ptr: *mut c_void,
    drop_fn: morrow_drop_fn,
}

impl Drop for Userdata {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Some(drop_fn) = self.drop_fn.take() {
            // SAFETY: the host registered `drop_fn` for exactly this `ptr`; `take` ensures
            // it runs at most once.
            unsafe { drop_fn(self.ptr) };
        }
    }
}

// SAFETY: Morrow never dereferences `ptr`; it only hands it back to the host's own
// callbacks. Hosts that share a linker or instance across threads are responsible for
// making their userdata and callbacks thread-safe, as documented in the ABI guide.
#[allow(unsafe_code)]
unsafe impl Send for Userdata {}
// SAFETY: see the `Send` impl above; Morrow only copies the pointer value.
#[allow(unsafe_code)]
unsafe impl Sync for Userdata {}

/// One bound host function shared by a linker and every instance it created.
struct HostBinding {
    func: unsafe extern "C" fn(
        *mut c_void,
        *mut morrow_call,
        *const *const morrow_value,
        usize,
        *mut *mut morrow_value,
    ) -> u32,
    userdata: Userdata,
}

/// How one extern is provided: a synchronous callback or a deferred reply.
#[derive(Clone)]
enum Binding {
    Callback(Arc<HostBinding>),
    Deferred,
}

/// Registry of host callbacks and deferred externs (`morrow_linker`).
#[derive(Default)]
pub struct morrow_linker {
    bindings: BTreeMap<String, Binding>,
}

/// Program plus resolved bindings, shared by an instance handle and every stepped run
/// started from it.
pub struct FfiInstance {
    program: Arc<Program>,
    plan: FastPlan,
    bindings: Vec<Binding>,
}

impl FfiInstance {
    pub fn program(&self) -> &Program {
        &self.program
    }

    pub const fn plan(&self) -> &FastPlan {
        &self.plan
    }

    /// Host dispatcher for one VM invocation.
    pub fn host(&self) -> impl Host + '_ {
        FfiHost {
            program: &self.program,
            bindings: &self.bindings,
        }
    }
}

/// Program linked against host callbacks (`morrow_instance`).
///
/// A stepped run retains the shared state, so freeing the handle while a run is
/// suspended is safe.
pub struct morrow_instance {
    inner: Arc<FfiInstance>,
}

impl morrow_instance {
    pub fn program(&self) -> &Program {
        self.inner.program()
    }

    pub fn plan(&self) -> &FastPlan {
        self.inner.plan()
    }

    /// Host dispatcher for one VM invocation.
    pub fn host(&self) -> impl Host + '_ {
        self.inner.host()
    }

    /// Shared state to retain for a stepped run.
    pub fn shared(&self) -> Arc<FfiInstance> {
        Arc::clone(&self.inner)
    }
}

/// Context handed to a host callback for the duration of one call (`morrow_call`).
///
/// It is only valid inside the callback that received it. `ctx` points at the VM's
/// `HostCtx` on the dispatching stack frame, with its lifetime erased so the type stays
/// opaque to C; it is never used after the callback returns.
pub struct morrow_call {
    ctx: *mut HostCtx<'static>,
    error: Option<String>,
}

struct FfiHost<'a> {
    program: &'a Program,
    bindings: &'a [Binding],
}

impl FfiHost<'_> {
    fn lookup(&self, extern_idx: u32) -> Result<(&Binding, &str), HostError> {
        let idx =
            usize::try_from(extern_idx).map_err(|_| HostError::new("extern index out of range"))?;
        let binding = self
            .bindings
            .get(idx)
            .ok_or_else(|| HostError::new(format!("unbound extern index {extern_idx}")))?;
        let name = self
            .program
            .externs
            .get(idx)
            .map_or("<unknown>", |ext| ext.qualified_name.as_str());
        Ok((binding, name))
    }
}

impl Host for FfiHost<'_> {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        match self.call_step(extern_idx, args, ctx)? {
            HostReply::Value(value) => Ok(value),
            HostReply::Pending => {
                let (_, name) = self.lookup(extern_idx)?;
                Err(HostError::new(format!(
                    "host function `{name}` is deferred and needs a stepped run"
                )))
            }
        }
    }

    #[allow(unsafe_code)]
    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        let (binding, name) = self.lookup(extern_idx)?;
        let Binding::Callback(binding) = binding else {
            return Ok(HostReply::Pending);
        };

        let arg_ptrs: Vec<*const morrow_value> = args.iter().map(value::borrow_ptr).collect();
        let mut call = morrow_call {
            ctx: ptr::from_mut(ctx).cast::<HostCtx<'static>>(),
            error: None,
        };
        let mut out: *mut morrow_value = ptr::null_mut();
        // SAFETY: `func` is the host's callback. Every pointer passed stays valid for the
        // duration of the call: `arg_ptrs` borrows `args`, `call` and `out` live on this
        // stack frame, and `userdata` is the host's own pointer.
        let status = unsafe {
            (binding.func)(
                binding.userdata.ptr,
                &raw mut call,
                arg_ptrs.as_ptr(),
                arg_ptrs.len(),
                &raw mut out,
            )
        };
        // SAFETY: the callback either left `out` NULL or stored a value handle whose
        // ownership it transferred to us, per the header contract.
        let result = unsafe { value::take_owned(out) };
        if status == 0 {
            result.map(HostReply::Value).ok_or_else(|| {
                HostError::new(format!(
                    "host function `{name}` returned MORROW_OK without a result"
                ))
            })
        } else {
            Err(HostError::new(call.error.take().unwrap_or_else(|| {
                format!("host function `{name}` failed with status {status}")
            })))
        }
    }
}

/// Charge `amount` additional fuel for work done inside a host callback.
///
/// Returns `MORROW_ERR_TRAP` when the budget is exhausted; the VM then traps with
/// `OutOfFuel` regardless of what the callback returns.
///
/// # Safety
///
/// `call` must be `NULL` or the context passed to the currently running callback.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_call_charge_fuel(
    call: *mut morrow_call,
    amount: u64,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `call` is NULL or the live callback context.
        let call = unsafe { handle_mut(call)? };
        // SAFETY: `call.ctx` points at the `HostCtx` of the dispatch frame that is running
        // this callback, which outlives the callback and is not otherwise borrowed during it.
        let ctx = unsafe { &mut *call.ctx };
        ctx.charge_fuel(amount)
            .map_err(|_| morrow_status::MORROW_ERR_TRAP)
    })
}

/// Set the `HostError` trap message used when the callback returns a non-zero status.
/// Invalid UTF-8 is replaced lossily. A `NULL` context is ignored.
///
/// # Safety
///
/// `call` must be `NULL` or the context passed to the currently running callback;
/// `message` must be a valid view.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_call_set_error(call: *mut morrow_call, message: morrow_str) {
    run_or((), || {
        // SAFETY: the caller guarantees `call` is NULL or the live callback context.
        let Ok(call) = (unsafe { handle_mut(call) }) else {
            return;
        };
        // SAFETY: the caller guarantees `message` is a valid view.
        let text = unsafe { crate::util::slice_arg(message.ptr.cast::<u8>(), message.len) }
            .map_or_else(
                |_| String::from("host error"),
                |bytes| String::from_utf8_lossy(bytes).into_owned(),
            );
        call.error = Some(text);
    });
}

/// Create an empty linker. Returns `NULL` only on internal failure.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_linker_new() -> *mut morrow_linker {
    run_or(ptr::null_mut(), || into_handle(morrow_linker::default()))
}

/// Bind `fn` to the extern `qualified_name` (for example `zdeck.git_branches`).
///
/// Ownership of `userdata` always moves to the linker: `drop_userdata(userdata)` runs
/// exactly once, either when the last linker or instance using the binding is freed or,
/// if binding fails, before this function returns. Returns `MORROW_ERR_LINK` for a
/// duplicate name.
///
/// # Safety
///
/// `linker` must be `NULL` or a live handle; `qualified_name` must be a valid view;
/// `fn` and `drop_userdata` must be `NULL` or valid functions.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_linker_bind(
    linker: *mut morrow_linker,
    qualified_name: morrow_str,
    r#fn: morrow_host_fn,
    userdata: *mut c_void,
    drop_userdata: morrow_drop_fn,
) -> morrow_status {
    // Constructed first so every failure path (including a caught panic) drops it.
    let userdata = Userdata {
        ptr: userdata,
        drop_fn: drop_userdata,
    };
    run(move || {
        // SAFETY: the caller guarantees the handle and view are valid.
        let (linker, name) = unsafe { (handle_mut(linker)?, str_arg(qualified_name)?) };
        let func = r#fn.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        if name.is_empty() {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        if linker.bindings.contains_key(name) {
            return Err(morrow_status::MORROW_ERR_LINK);
        }
        linker.bindings.insert(
            name.to_owned(),
            Binding::Callback(Arc::new(HostBinding { func, userdata })),
        );
        Ok(())
    })
}

/// Declare the extern `qualified_name` as deferred.
///
/// A deferred extern has no callback. During a stepped run (`morrow_vm_start` and
/// `morrow_vm_resume`) a call to it suspends the run with `MORROW_STEP_HOST_CALL`; the host
/// reads the request with `morrow_vm_pending_call` and answers with `morrow_vm_provide` or
/// `morrow_vm_provide_error`. A blocking `morrow_vm_call` that reaches a deferred extern
/// traps with `MORROW_TRAP_HOST_ERROR`.
///
/// Returns `MORROW_ERR_LINK` when the name is already bound or deferred and
/// `MORROW_ERR_INVALID_ARG` for an empty name.
///
/// # Safety
///
/// `linker` must be `NULL` or a live handle; `qualified_name` must be a valid view.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_linker_defer(
    linker: *mut morrow_linker,
    qualified_name: morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees the handle and view are valid.
        let (linker, name) = unsafe { (handle_mut(linker)?, str_arg(qualified_name)?) };
        if name.is_empty() {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        if linker.bindings.contains_key(name) {
            return Err(morrow_status::MORROW_ERR_LINK);
        }
        linker.bindings.insert(name.to_owned(), Binding::Deferred);
        Ok(())
    })
}

/// Resolve every `extern fn` of `program` against the linker's bindings.
///
/// Returns `MORROW_ERR_LINK` when an extern is neither bound nor deferred.
///
/// # Safety
///
/// `linker` and `program` must be `NULL` or live handles; `out_instance` must be valid
/// for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_linker_instantiate(
    linker: *const morrow_linker,
    program: *const morrow_program,
    out_instance: *mut *mut morrow_instance,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_instance` is NULL or writable.
        let out = unsafe { out_slot(out_instance, ptr::null_mut())? };
        // SAFETY: the caller guarantees both handles are NULL or live.
        let (linker, program) = unsafe { (handle_ref(linker)?, handle_ref(program)?) };
        let program = Arc::clone(program.program());
        let bindings = program
            .externs
            .iter()
            .map(|ext| {
                linker
                    .bindings
                    .get(&ext.qualified_name)
                    .cloned()
                    .ok_or(morrow_status::MORROW_ERR_LINK)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let plan = FastPlan::compile(&program);
        *out = into_handle(morrow_instance {
            inner: Arc::new(FfiInstance {
                program,
                plan,
                bindings,
            }),
        });
        Ok(())
    })
}

/// Free a linker. Instances created from it stay valid. `NULL` is a no-op.
///
/// # Safety
///
/// `linker` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_linker_free(linker: *mut morrow_linker) {
    // SAFETY: the caller guarantees `linker` is NULL or a live handle.
    run_or((), || unsafe { free_handle(linker) });
}

/// Free an instance. `NULL` is a no-op. A suspended stepped run keeps its own reference,
/// so it stays valid.
///
/// # Safety
///
/// `instance` must be `NULL` or a live handle that no running blocking call uses.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_instance_free(instance: *mut morrow_instance) {
    // SAFETY: the caller guarantees `instance` is NULL or a live handle.
    run_or((), || unsafe { free_handle(instance) });
}
