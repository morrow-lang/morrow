//! Host-side value trees: constructors, ownership transfer, and borrowed inspection.

use core::ptr;

use morrow::{HostValue, MapKey};

use crate::buffer::morrow_buffer;
use crate::types::{morrow_status, morrow_str, morrow_value_kind};
use crate::util::{
    FfiResult, free_handle, handle_mut, handle_ref, into_handle, opt_out_slot, out_slot, run,
    run_or, slice_arg, str_arg,
};

/// Owned or borrowed host value (`morrow_value`).
///
/// `repr(transparent)` lets a pointer to any `HostValue` inside a tree be handed out as
/// a borrowed `const morrow_value*` without copying.
#[repr(transparent)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct morrow_value(HostValue);

impl morrow_value {
    pub const fn host_value(&self) -> &HostValue {
        &self.0
    }
}

/// Move `value` into a new owned handle.
pub fn into_owned(value: HostValue) -> *mut morrow_value {
    into_handle(morrow_value(value))
}

/// Borrow a `HostValue` as a `const morrow_value*`.
pub const fn borrow_ptr(value: &HostValue) -> *const morrow_value {
    ptr::from_ref(value).cast::<morrow_value>()
}

/// Take ownership of a value handle. Returns `None` for `NULL`.
///
/// # Safety
///
/// `value` must be `NULL` or an owned handle from this library that is not used afterwards.
#[allow(unsafe_code)]
pub unsafe fn take_owned(value: *mut morrow_value) -> Option<HostValue> {
    if value.is_null() {
        return None;
    }
    // SAFETY: the caller transfers ownership of a live handle created by `into_owned`.
    Some(unsafe { Box::from_raw(value) }.0)
}

/// Take ownership of `count` value handles at once.
///
/// Every non-`NULL` handle is consumed even on failure. A `NULL` entry or a handle
/// listed twice fails with `MORROW_ERR_INVALID_ARG` after freeing each distinct handle
/// exactly once.
///
/// # Safety
///
/// `values` must point to `count` pointers (or be `NULL` with `count == 0`), each `NULL`
/// or an owned handle that is not used afterwards.
#[allow(unsafe_code)]
unsafe fn take_all(values: *const *mut morrow_value, count: usize) -> FfiResult<Vec<HostValue>> {
    // SAFETY: forwarded caller guarantee.
    let ptrs = unsafe { slice_arg(values, count)? };
    let mut distinct: Vec<*mut morrow_value> =
        ptrs.iter().copied().filter(|p| !p.is_null()).collect();
    distinct.sort_unstable();
    distinct.dedup();
    if distinct.len() != ptrs.len() {
        for handle in distinct {
            // SAFETY: each distinct non-NULL handle is owned and freed exactly once.
            drop(unsafe { take_owned(handle) });
        }
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    Ok(ptrs
        .iter()
        // SAFETY: all handles are non-NULL, distinct, and owned by the caller.
        .filter_map(|&p| unsafe { take_owned(p) })
        .collect())
}

/// Create a `Unit` value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_value_unit() -> *mut morrow_value {
    run_or(ptr::null_mut(), || into_owned(HostValue::Unit))
}

/// Create a `Bool` value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_value_bool(v: bool) -> *mut morrow_value {
    run_or(ptr::null_mut(), || into_owned(HostValue::Bool(v)))
}

/// Create an `Int` value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_value_int(v: i64) -> *mut morrow_value {
    run_or(ptr::null_mut(), || into_owned(HostValue::Int(v)))
}

/// Create a `Float` value. Rejects NaN and infinities with `MORROW_ERR_NON_FINITE` and
/// normalizes `-0.0` to `0.0`.
///
/// # Safety
///
/// `out_val` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_float(
    v: f64,
    out_val: *mut *mut morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_val` is NULL or writable.
        let out = unsafe { out_slot(out_val, ptr::null_mut())? };
        let value = HostValue::float(v).map_err(|_| morrow_status::MORROW_ERR_NON_FINITE)?;
        *out = into_owned(value);
        Ok(())
    })
}

/// Create a `String` value (copied).
///
/// # Safety
///
/// `s` must be a valid view; `out_val` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_string(
    s: morrow_str,
    out_val: *mut *mut morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees `out_val` is NULL or writable and `s` is valid.
        let (out, text) = unsafe { (out_slot(out_val, ptr::null_mut())?, str_arg(s)?) };
        *out = into_owned(HostValue::String(text.to_owned()));
        Ok(())
    })
}

/// Create an empty `List`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_value_list_new() -> *mut morrow_value {
    run_or(ptr::null_mut(), || into_owned(HostValue::List(Vec::new())))
}

/// Append `elem` to `list`, taking ownership of `elem` (also on failure).
///
/// Returns `MORROW_ERR_TYPE` when `list` is not a list.
///
/// # Safety
///
/// `list` must be `NULL` or a live, owned root value; `elem` must be `NULL` or an owned
/// handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_list_push(
    list: *mut morrow_value,
    elem: *mut morrow_value,
) -> morrow_status {
    run(|| {
        if ptr::eq(list, elem) {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        // SAFETY: the caller transfers ownership of `elem`.
        let elem = unsafe { take_owned(elem) }.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
        // SAFETY: the caller guarantees `list` is NULL or a live owned value.
        let list = unsafe { handle_mut(list)? };
        match &mut list.0 {
            HostValue::List(items) => {
                items.push(elem);
                Ok(())
            }
            _ => Err(morrow_status::MORROW_ERR_TYPE),
        }
    })
}

/// Create an empty `Map`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "C" fn morrow_value_map_new() -> *mut morrow_value {
    run_or(ptr::null_mut(), || into_owned(HostValue::Map(Vec::new())))
}

/// Insert into a map, keeping entries sorted by key. A later duplicate key overwrites the
/// earlier value. All keys of one map must have the same kind.
///
/// # Safety
///
/// `map` must be `NULL` or a live owned value; `val` must be `NULL` or an owned handle
/// that is not used afterwards.
#[allow(unsafe_code)]
unsafe fn map_insert(
    map: *mut morrow_value,
    key: impl FnOnce() -> FfiResult<MapKey>,
    val: *mut morrow_value,
) -> FfiResult {
    if ptr::eq(map, val) {
        return Err(morrow_status::MORROW_ERR_INVALID_ARG);
    }
    // SAFETY: the caller transfers ownership of `val`.
    let val = unsafe { take_owned(val) }.ok_or(morrow_status::MORROW_ERR_INVALID_ARG)?;
    // SAFETY: the caller guarantees `map` is NULL or a live owned value.
    let map = unsafe { handle_mut(map)? };
    let key = key()?;
    let HostValue::Map(entries) = &mut map.0 else {
        return Err(morrow_status::MORROW_ERR_TYPE);
    };
    if let Some((first, _)) = entries.first()
        && core::mem::discriminant(first) != core::mem::discriminant(&key)
    {
        return Err(morrow_status::MORROW_ERR_TYPE);
    }
    match entries.binary_search_by(|(existing, _)| existing.cmp(&key)) {
        Ok(pos) => {
            if let Some(slot) = entries.get_mut(pos) {
                slot.1 = val;
            }
        }
        Err(pos) => entries.insert(pos, (key, val)),
    }
    Ok(())
}

/// Insert `key -> val` into an `Int`-keyed map, taking ownership of `val` (also on failure).
///
/// # Safety
///
/// See `morrow_value_map_insert_str`.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_map_insert_int(
    map: *mut morrow_value,
    key: i64,
    val: *mut morrow_value,
) -> morrow_status {
    // SAFETY: forwarded caller guarantee.
    run(|| unsafe { map_insert(map, || Ok(MapKey::Int(key)), val) })
}

/// Insert `key -> val` into a `String`-keyed map, taking ownership of `val` (also on
/// failure). Returns `MORROW_ERR_TYPE` when `map` is not a map or already holds `Int` keys.
///
/// # Safety
///
/// `map` must be `NULL` or a live owned value; `key` must be a valid view; `val` must be
/// `NULL` or an owned handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_map_insert_str(
    map: *mut morrow_value,
    key: morrow_str,
    val: *mut morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: forwarded caller guarantee for `map`, `val`, and the `key` view.
        unsafe {
            map_insert(
                map,
                || str_arg(key).map(|k| MapKey::String(k.to_owned())),
                val,
            )
        }
    })
}

/// Create a record value of `type_name` (for example `zdeck.Context`) with positional
/// fields, taking ownership of every field handle (also on failure).
///
/// # Safety
///
/// `type_name` must be a valid view; `fields` must point to `field_count` pointers, each
/// an owned handle that is not used afterwards; `out_val` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_record_new(
    type_name: morrow_str,
    fields: *const *mut morrow_value,
    field_count: usize,
    out_val: *mut *mut morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller transfers ownership of every field handle.
        let fields = unsafe { take_all(fields, field_count)? };
        // SAFETY: the caller guarantees `out_val` is writable and the view is valid.
        let (out, type_name) =
            unsafe { (out_slot(out_val, ptr::null_mut())?, str_arg(type_name)?) };
        if type_name.is_empty() {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        *out = into_owned(HostValue::Record {
            type_name: type_name.to_owned(),
            fields,
        });
        Ok(())
    })
}

/// Create an enum variant value (for example `Option` / `Some`), taking ownership of
/// every payload handle (also on failure).
///
/// # Safety
///
/// Both names must be valid views; `fields` must point to `field_count` pointers, each
/// an owned handle that is not used afterwards; `out_val` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_variant_new(
    type_name: morrow_str,
    variant_name: morrow_str,
    fields: *const *mut morrow_value,
    field_count: usize,
    out_val: *mut *mut morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller transfers ownership of every field handle.
        let fields = unsafe { take_all(fields, field_count)? };
        // SAFETY: the caller guarantees `out_val` is writable and both views are valid.
        let (out, type_name, variant_name) = unsafe {
            (
                out_slot(out_val, ptr::null_mut())?,
                str_arg(type_name)?,
                str_arg(variant_name)?,
            )
        };
        if type_name.is_empty() || variant_name.is_empty() {
            return Err(morrow_status::MORROW_ERR_INVALID_ARG);
        }
        *out = into_owned(HostValue::Variant {
            type_name: type_name.to_owned(),
            variant_name: variant_name.to_owned(),
            fields,
        });
        Ok(())
    })
}

/// Shared helper for accessors that need a live value.
///
/// # Safety
///
/// `val` must be `NULL` or a live (owned or borrowed) value valid for `'a`.
#[allow(unsafe_code)]
unsafe fn value_ref<'a>(val: *const morrow_value) -> FfiResult<&'a HostValue> {
    // SAFETY: forwarded caller guarantee.
    unsafe { handle_ref(val) }.map(|v| &v.0)
}

/// Kind of `val`. Returns `MORROW_VAL_UNIT` for `NULL`.
///
/// # Safety
///
/// `val` must be `NULL` or a live value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_kind_get(val: *const morrow_value) -> morrow_value_kind {
    run_or(morrow_value_kind::MORROW_VAL_UNIT, || {
        // SAFETY: the caller guarantees `val` is NULL or live.
        unsafe { value_ref(val) }.map_or(morrow_value_kind::MORROW_VAL_UNIT, morrow_value_kind::of)
    })
}

/// Read a `Bool`. Returns `MORROW_ERR_TYPE` for any other kind.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_as_bool(
    val: *const morrow_value,
    out: *mut bool,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, false)?, value_ref(val)?) };
        let HostValue::Bool(b) = val else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        *out = *b;
        Ok(())
    })
}

/// Read an `Int`. Returns `MORROW_ERR_TYPE` for any other kind.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_as_int(
    val: *const morrow_value,
    out: *mut i64,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, 0)?, value_ref(val)?) };
        let HostValue::Int(n) = val else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        *out = *n;
        Ok(())
    })
}

/// Read a `Float`. Returns `MORROW_ERR_TYPE` for any other kind.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_as_float(
    val: *const morrow_value,
    out: *mut f64,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, 0.0)?, value_ref(val)?) };
        let HostValue::Float(f) = val else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        *out = *f;
        Ok(())
    })
}

/// Borrow a `String`'s UTF-8 bytes. Returns `MORROW_ERR_TYPE` for any other kind.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes. The view is
/// valid until the owning value tree is freed or mutated.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_as_str(
    val: *const morrow_value,
    out: *mut morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, morrow_str::EMPTY)?, value_ref(val)?) };
        let HostValue::String(s) = val else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        *out = morrow_str::borrow(s);
        Ok(())
    })
}

/// Length of `val`: list elements, map entries, record or variant fields, or string
/// bytes. Returns `0` for scalars and `NULL`.
///
/// # Safety
///
/// `val` must be `NULL` or a live value.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_len(val: *const morrow_value) -> usize {
    run_or(0, || {
        // SAFETY: the caller guarantees `val` is NULL or live.
        match unsafe { value_ref(val) } {
            Ok(HostValue::String(s)) => s.len(),
            Ok(HostValue::List(items)) => items.len(),
            Ok(HostValue::Map(entries)) => entries.len(),
            Ok(HostValue::Record { fields, .. } | HostValue::Variant { fields, .. }) => {
                fields.len()
            }
            _ => 0,
        }
    })
}

/// Borrow list element `index`. Returns `NULL` when `val` is not a list or `index` is
/// out of range.
///
/// # Safety
///
/// `val` must be `NULL` or a live value. The element must not be freed; it is valid until
/// the owning tree is freed or mutated.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_list_get(
    val: *const morrow_value,
    index: usize,
) -> *const morrow_value {
    run_or(ptr::null(), || {
        // SAFETY: the caller guarantees `val` is NULL or live.
        match unsafe { value_ref(val) } {
            Ok(HostValue::List(items)) => items.get(index).map_or(ptr::null(), borrow_ptr),
            _ => ptr::null(),
        }
    })
}

/// Borrow record or variant field `index`. Returns `NULL` when `val` has no such field.
///
/// # Safety
///
/// `val` must be `NULL` or a live value. The field must not be freed; it is valid until
/// the owning tree is freed or mutated.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_field_get(
    val: *const morrow_value,
    index: usize,
) -> *const morrow_value {
    run_or(ptr::null(), || {
        // SAFETY: the caller guarantees `val` is NULL or live.
        match unsafe { value_ref(val) } {
            Ok(HostValue::Record { fields, .. } | HostValue::Variant { fields, .. }) => {
                fields.get(index).map_or(ptr::null(), borrow_ptr)
            }
            _ => ptr::null(),
        }
    })
}

/// Borrow map entry `index` (entries are sorted by key).
///
/// Writes the key kind (`MORROW_VAL_INT` or `MORROW_VAL_STRING`), the key, and the value.
/// Every out-parameter is optional. The unused key slot is set to `0` or `{ NULL, 0 }`.
/// Returns `MORROW_ERR_TYPE` when `val` is not a map and `MORROW_ERR_NOT_FOUND` when
/// `index` is out of range.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; each out-parameter must be `NULL` or writable.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_map_entry(
    val: *const morrow_value,
    index: usize,
    out_key_kind: *mut morrow_value_kind,
    out_int_key: *mut i64,
    out_str_key: *mut morrow_str,
    out_value: *mut *const morrow_value,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees each out-parameter is NULL or writable.
        let (kind_slot, int_slot, str_slot, value_slot) = unsafe {
            (
                opt_out_slot(out_key_kind, morrow_value_kind::MORROW_VAL_UNIT),
                opt_out_slot(out_int_key, 0),
                opt_out_slot(out_str_key, morrow_str::EMPTY),
                opt_out_slot(out_value, ptr::null()),
            )
        };
        // SAFETY: the caller guarantees `val` is NULL or live.
        let HostValue::Map(entries) = (unsafe { value_ref(val)? }) else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        let (key, value) = entries
            .get(index)
            .ok_or(morrow_status::MORROW_ERR_NOT_FOUND)?;
        let kind = match key {
            MapKey::Int(n) => {
                if let Some(slot) = int_slot {
                    *slot = *n;
                }
                morrow_value_kind::MORROW_VAL_INT
            }
            MapKey::String(s) => {
                if let Some(slot) = str_slot {
                    *slot = morrow_str::borrow(s);
                }
                morrow_value_kind::MORROW_VAL_STRING
            }
        };
        if let Some(slot) = kind_slot {
            *slot = kind;
        }
        if let Some(slot) = value_slot {
            *slot = borrow_ptr(value);
        }
        Ok(())
    })
}

/// Borrow the type name of a record or variant. Returns `MORROW_ERR_TYPE` otherwise.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_type_name(
    val: *const morrow_value,
    out: *mut morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, morrow_str::EMPTY)?, value_ref(val)?) };
        match val {
            HostValue::Record { type_name, .. } | HostValue::Variant { type_name, .. } => {
                *out = morrow_str::borrow(type_name);
                Ok(())
            }
            _ => Err(morrow_status::MORROW_ERR_TYPE),
        }
    })
}

/// Borrow the variant name of a variant. Returns `MORROW_ERR_TYPE` otherwise.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_variant_name(
    val: *const morrow_value,
    out: *mut morrow_str,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out, morrow_str::EMPTY)?, value_ref(val)?) };
        let HostValue::Variant { variant_name, .. } = val else {
            return Err(morrow_status::MORROW_ERR_TYPE);
        };
        *out = morrow_str::borrow(variant_name);
        Ok(())
    })
}

/// Render `val` in Morrow's canonical printable form (UTF-8) into a new buffer.
///
/// # Safety
///
/// `val` must be `NULL` or a live value; `out_buf` must be valid for writes.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_format_canonical(
    val: *const morrow_value,
    out_buf: *mut *mut morrow_buffer,
) -> morrow_status {
    run(|| {
        // SAFETY: the caller guarantees both pointers.
        let (out, val) = unsafe { (out_slot(out_buf, ptr::null_mut())?, value_ref(val)?) };
        *out = into_handle(morrow_buffer::new(val.format_canonical().into_bytes()));
        Ok(())
    })
}

/// Free an owned value tree. `NULL` is a no-op. Never pass borrowed pointers (callback
/// arguments, `list_get`, `field_get`, or `map_entry` results).
///
/// # Safety
///
/// `val` must be `NULL` or an owned handle that is not used afterwards.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_value_free(val: *mut morrow_value) {
    // SAFETY: the caller guarantees `val` is NULL or an owned handle.
    run_or((), || unsafe { free_handle(val) });
}
