//! Reusable virtual machines and the re-entrancy guard.

use core::cell::{Cell, UnsafeCell};
use core::ptr;

use morrow::{HostValue, Limits, Vm};

use crate::link::morrow_instance;
use crate::trap::morrow_trap;
use crate::types::{morrow_limits, morrow_stats, morrow_status, morrow_str};
use crate::util::{handle_ref, into_handle, opt_out_slot, run, run_or, slice_arg, str_arg};
use crate::value::{self, morrow_value};

/// Reusable VM (`morrow_vm`).
///
/// `in_call` is only ever accessed through shared references, so a host callback that
/// re-enters `morrow_vm_call` can observe it without aliasing the `Vm` that the outer
/// call borrows mutably through the `UnsafeCell`.
pub struct morrow_vm {
    in_call: Cell<bool>,
    vm: UnsafeCell<Vm>,
}

/// Clears `in_call` however the call exits, including by panic.
struct InCallGuard<'a>(&'a Cell<bool>);

impl Drop for InCallGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// Create a VM. Returns `NULL` only on internal failure.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_vm_new() -> *mut morrow_vm {
    run_or(ptr::null_mut(), || {
        into_handle(morrow_vm {
            in_call: Cell::new(false),
            vm: UnsafeCell::new(Vm::new()),
        })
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
/// from a host callback running on the same `vm`.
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
        // SAFETY: only a shared reference is created, which stays sound while an outer
        // call on the same VM is running (see `morrow_vm`).
        let handle = unsafe { handle_ref(vm.cast_const())? };
        if handle.in_call.get() {
            return Err(morrow_status::MORROW_ERR_REENTRANT);
        }
        // SAFETY: the caller guarantees the handle, view, and limits pointer are valid.
        let (instance, name, limits) = unsafe {
            (
                handle_ref(instance)?,
                str_arg(export_name)?,
                limits
                    .as_ref()
                    .map_or_else(Limits::default, |l| Limits::from(*l)),
            )
        };
        // SAFETY: the caller guarantees `args` holds `argc` value pointers.
        let args = unsafe { collect_args(args, argc)? };
        let (export_idx, _) = instance
            .program()
            .find_export(name)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;

        handle.in_call.set(true);
        let _reset = InCallGuard(&handle.in_call);
        // SAFETY: `in_call` was false and is now true, so no other call holds the `Vm`.
        // Re-entrant calls stop at the check above and never touch the cell's contents.
        let vm = unsafe { &mut *handle.vm.get() };
        let mut host = instance.host();
        match vm.call(instance.program(), &mut host, export_idx, &args, limits) {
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
