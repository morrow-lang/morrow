//! Offline replay and diagnostics for the flight recorder API.

use core::cell::RefCell;
use core::ptr;

use morrow::{ReplayError, Transcript, replay_transcript};

use crate::buffer::morrow_buffer;
use crate::compile::morrow_program;
use crate::types::{morrow_status, morrow_str};
use crate::util::{FfiResult, handle_ref, into_handle, out_slot, run, run_or, str_arg};

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Run an entry point with a fresh thread-local diagnostic.
pub fn run_with_error(body: impl FnOnce() -> FfiResult) -> morrow_status {
    run(|| {
        LAST_ERROR.with(|error| error.borrow_mut().clear());
        body().inspect_err(|&status| {
            LAST_ERROR.with(|error| {
                let mut error = error.borrow_mut();
                if error.is_empty() {
                    let message = match status {
                        morrow_status::MORROW_ERR_INVALID_ARG => "invalid argument",
                        morrow_status::MORROW_ERR_NOT_FOUND => {
                            "no recorded transcript is available"
                        }
                        morrow_status::MORROW_ERR_REENTRANT => {
                            "VM is running a host callback or already has an active run"
                        }
                        morrow_status::MORROW_ERR_CHECKPOINT => "invalid checkpoint",
                        _ => "flight recorder error",
                    };
                    error.push_str(message);
                }
            });
        })
    })
}

/// Record `message` as the calling thread's last error, read by `morrow_last_error`.
pub fn set_last_error(message: &str) {
    LAST_ERROR.with(|error| {
        let mut error = error.borrow_mut();
        error.clear();
        error.push_str(message);
    });
}

/// Whether the calling thread has no recorded error.
#[cfg(feature = "config")]
pub fn last_error_is_empty() -> bool {
    LAST_ERROR.with(|error| error.borrow().is_empty())
}

/// Borrow the calling thread's last recorder, replay, or checkpoint error.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_last_error() -> morrow_str {
    run_or(morrow_str::EMPTY, || {
        LAST_ERROR.with(|error| {
            let error = error.borrow();
            if error.is_empty() {
                morrow_str::EMPTY
            } else {
                morrow_str::borrow(&error)
            }
        })
    })
}

/// Replay a transcript against the program, returning a canonical JSON report.
///
/// # Safety
///
/// `program` must be NULL or live, `transcript_json` must be a valid view, and
/// `out_report_json` must be NULL or writable.
#[allow(unsafe_code)]
#[allow(clippy::default_trait_access)] // the facade exposes write_json but not its writer type
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_replay_json(
    program: *const morrow_program,
    transcript_json: morrow_str,
    out_report_json: *mut *mut morrow_buffer,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees the output slot, program, and string view are valid.
        let (out, program, text) = unsafe {
            (
                out_slot(out_report_json, ptr::null_mut())?,
                handle_ref(program)?,
                str_arg(transcript_json).map_err(|status| {
                    if status == morrow_status::MORROW_ERR_UTF8 {
                        LAST_ERROR.with(|error| {
                            error
                                .borrow_mut()
                                .push_str("transcript must be valid UTF-8");
                        });
                    }
                    morrow_status::MORROW_ERR_INVALID_ARG
                })?,
            )
        };
        let transcript = Transcript::from_json(text).map_err(|message| {
            LAST_ERROR.with(|error| *error.borrow_mut() = format!("invalid transcript: {message}"));
            morrow_status::MORROW_ERR_INVALID_ARG
        })?;
        let report = replay_transcript(program.program(), &transcript).map_err(|error| {
            LAST_ERROR.with(|slot| *slot.borrow_mut() = error.to_string());
            match error {
                ReplayError::UnsupportedVersion(_) => morrow_status::MORROW_ERR_INVALID_ARG,
                _ => morrow_status::MORROW_ERR_BAD_STATE,
            }
        })?;
        let mut export = Default::default();
        morrow::HostValue::String(transcript.export).write_json(&mut export);
        let outcome = match report.outcome {
            Ok(outcome) => {
                let mut value = Default::default();
                outcome.value.write_json(&mut value);
                format!("{{\"value\":{}}}", value.as_str())
            }
            Err(trap) => trap.to_json(),
        };
        let json = format!(
            "{{\"ok\":true,\"export\":{},\"calls\":{},\"outcome\":{outcome},\"fuel_used\":{},\"mem_peak\":{}}}",
            export.as_str(),
            report.calls_replayed,
            report.stats.fuel_used,
            report.stats.mem_peak,
        );
        *out = into_handle(morrow_buffer::new(json.into_bytes()));
        Ok(())
    })
}

/// Check `program` against a contract manifest written by `morrow bindgen`.
///
/// Returns `MORROW_OK` when the program matches, `MORROW_ERR_LINK` when it violates the
/// contract, and `MORROW_ERR_INVALID_ARG` for a malformed manifest. On failure
/// [`morrow_last_error`] describes the first violation.
///
/// # Safety
///
/// `program` must be NULL or a live handle, and `contract_json` must be a valid view.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_program_verify_contract_json(
    program: *const morrow_program,
    contract_json: morrow_str,
) -> morrow_status {
    run_with_error(|| {
        // SAFETY: the caller guarantees the program handle and string view are valid.
        let (program, text) = unsafe { (handle_ref(program)?, str_arg(contract_json)?) };
        let contract = morrow::contract::Contract::from_json(text).map_err(|error| {
            LAST_ERROR.with(|slot| *slot.borrow_mut() = error.message);
            morrow_status::MORROW_ERR_INVALID_ARG
        })?;
        contract.verify(program.program()).map_err(|error| {
            LAST_ERROR.with(|slot| *slot.borrow_mut() = error.message);
            morrow_status::MORROW_ERR_LINK
        })
    })
}
