//! Runtime trap inspection.

use std::cell::OnceCell;

use morrow::Trap;

use crate::types::{morrow_stats, morrow_str, morrow_trap_kind};
use crate::util::{free_handle, handle_ref, run_or};

/// Runtime trap with a lazily cached JSON rendering (`morrow_trap`).
#[derive(Debug)]
pub struct morrow_trap {
    trap: Trap,
    json: OnceCell<String>,
}

impl morrow_trap {
    pub const fn new(trap: Trap) -> Self {
        Self {
            trap,
            json: OnceCell::new(),
        }
    }

    pub const fn trap(&self) -> &Trap {
        &self.trap
    }
}

/// Trap kind. Returns `MORROW_TRAP_NONE` for `NULL`.
///
/// # Safety
///
/// `trap` must be `NULL` or a live handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_trap_kind_get(trap: *const morrow_trap) -> morrow_trap_kind {
    run_or(morrow_trap_kind::MORROW_TRAP_NONE, || {
        // SAFETY: the caller guarantees `trap` is NULL or a live handle.
        unsafe { handle_ref(trap) }
            .map_or(morrow_trap_kind::MORROW_TRAP_NONE, |t| t.trap.kind.into())
    })
}

/// Trap message, borrowed from the handle. Returns `{ NULL, 0 }` for `NULL`.
///
/// # Safety
///
/// `trap` must be `NULL` or a live handle. The view is valid until the handle is freed.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_trap_message(trap: *const morrow_trap) -> morrow_str {
    run_or(morrow_str::EMPTY, || {
        // SAFETY: the caller guarantees `trap` is NULL or a live handle.
        unsafe { handle_ref(trap) }
            .map_or(morrow_str::EMPTY, |t| morrow_str::borrow(&t.trap.message))
    })
}

/// Canonical trap JSON (kind, code, message, stats, frames), cached in the handle.
/// Returns `{ NULL, 0 }` for `NULL`.
///
/// # Safety
///
/// `trap` must be `NULL` or a live handle. The view is valid until the handle is freed.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_trap_json(trap: *const morrow_trap) -> morrow_str {
    run_or(morrow_str::EMPTY, || {
        // SAFETY: the caller guarantees `trap` is NULL or a live handle.
        unsafe { handle_ref(trap) }.map_or(morrow_str::EMPTY, |t| {
            morrow_str::borrow(t.json.get_or_init(|| t.trap.to_json()))
        })
    })
}

/// Resource counters at the moment of the trap. Returns zeros for `NULL`.
///
/// # Safety
///
/// `trap` must be `NULL` or a live handle.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_trap_stats(trap: *const morrow_trap) -> morrow_stats {
    run_or(morrow_stats::default(), || {
        // SAFETY: the caller guarantees `trap` is NULL or a live handle.
        unsafe { handle_ref(trap) }
            .map_or_else(|_| morrow_stats::default(), |t| t.trap.stats.into())
    })
}

/// Free a trap. `NULL` is a no-op.
///
/// # Safety
///
/// `trap` must be `NULL` or a live handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_trap_free(trap: *mut morrow_trap) {
    // SAFETY: the caller guarantees `trap` is NULL or a live handle.
    run_or((), || unsafe { free_handle(trap) });
}
