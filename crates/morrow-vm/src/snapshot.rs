//! `MRCK` v1 execution checkpoints: freeze a paused run to bytes and thaw it later.
//!
//! A checkpoint captures everything a suspended run needs to continue bit for bit in another
//! process, on another architecture, or in WASM: the meter, the call frames, every live
//! heap object, every local and operand-stack value, and the deferred host call the run may
//! be waiting on. Host state, the `FastPlan`, free lists, and reference counts are never
//! stored; restore derives them from the `Program` and the value graph.
//!
//! # Layout (little-endian, fixed-width integers only)
//!
//! ```text
//! header   "MRCK" | u16 format=1 | u16 fuel_schedule | u16 builtin_table | u16 flags
//!          | u32 total_len | [u8; 32] program_sha256
//! state    u64 fuel_limit | u64 fuel_used | u64 mem_limit | u64 mem_peak
//!          | u32 call_depth_limit | u32 export_idx
//! frames   u32 count, then count x (u32 func_idx | u32 pc | u32 stack_len), root first
//! heap     u32 count, then count objects in topological order (object i only refers to
//!          objects j < i)
//! values   per frame, root first: local_count values (from the function), then
//!          stack_len operand-stack values, bottom first
//! pending  only when flags bit 0 is set: u32 extern_idx | u32 argc | argc host values
//!          encoded against the extern's parameter types
//! ```
//!
//! A value is a `u8` tag and its payload: `0` Unit, `1` Bool (`u8` 0 or 1), `2` Int (`i64`),
//! `3` Float (`f64` bits), `4` program string (`u32` string index), `5` payload-free variant
//! (`u16` type id, `u8` variant), `6` heap reference (`u32` object index).
//!
//! A heap object is a `u8` tag and its payload: `0` String (`u32` byte length, UTF-8 bytes),
//! `1` List (`u32` length, values), `2` Map (`u32` entries, key and value per entry, keys
//! strictly ascending), `3` Record (`u16` type id, `u32` field count, values), `4` Variant
//! (`u16` type id, `u8` variant, `u32` field count, values).
//!
//! A pending host argument is a `u8` kind tag that must match its declared type, then:
//! `0` Unit, `1` Bool (`u8`), `2` Int (`i64`), `3` Float (`f64` bits), `4` String (`u32`
//! length, bytes), `5` List (`u32` length, items), `6` Map (`u32` entries, each key as `i64`
//! or `u32` length plus bytes, then the value; keys strictly ascending), `7` Record (`u32`
//! field count, fields), `8` Variant (`u8` variant, `u32` field count, fields).
//!
//! # Trust
//!
//! Restore treats the bytes as hostile. It checks the program digest and versions, enforces
//! the host's limit ceilings, validates the frame call chain against the bytecode and the
//! verifier's stack heights, rejects cycles, dangling and unreachable objects, non-canonical
//! floats, unsorted map keys, and malformed nominal values, and charges logical memory before
//! allocating. It cannot tell a forged but well-formed state from a genuine one, so hosts that
//! keep checkpoints in untrusted storage must authenticate them (for example with an HMAC).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use morrow_bytecode::{
    BUILTIN_TABLE_VERSION, FuncDesc, Op, Program, decode_inst, program_sha256, stack_heights,
};
use morrow_core::costs::{
    FUEL_SCHEDULE_VERSION, list_logical_bytes, map_logical_bytes, record_logical_bytes,
    string_logical_bytes,
};
use morrow_core::limits::{MAX_CALL_DEPTH, MAX_RUN_MEMORY_BYTES, MAX_TYPE_DEPTH};
use morrow_core::{
    HostValue, Limits, MapKey, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, TypeDef, TypeId, TypeRef,
};

use super::{Frame, RunState, Vm, layout_of};
use crate::heap::{Heap, HeapObj, Meter, Value};
use crate::host::PendingCall;

/// Magic bytes opening every checkpoint.
pub const CHECKPOINT_MAGIC: [u8; 4] = *b"MRCK";
/// Checkpoint format version written and accepted by this VM.
pub const CHECKPOINT_FORMAT_VERSION: u16 = 1;
/// Size of the fixed header in bytes.
pub const CHECKPOINT_HEADER_LEN: usize = 48;
/// Maximum nesting depth of the heap value graph a checkpoint may hold.
pub const MAX_CHECKPOINT_NESTING: u32 = 64;

const FLAG_PENDING: u16 = 1;
/// Offset of the `u32 total_len` header field.
const TOTAL_LEN_OFFSET: usize = 12;

const VAL_UNIT: u8 = 0;
const VAL_BOOL: u8 = 1;
const VAL_INT: u8 = 2;
const VAL_FLOAT: u8 = 3;
const VAL_CONST_STR: u8 = 4;
const VAL_EMPTY_VARIANT: u8 = 5;
const VAL_HEAP_REF: u8 = 6;

const OBJ_STRING: u8 = 0;
const OBJ_LIST: u8 = 1;
const OBJ_MAP: u8 = 2;
const OBJ_RECORD: u8 = 3;
const OBJ_VARIANT: u8 = 4;

const HOST_UNIT: u8 = 0;
const HOST_BOOL: u8 = 1;
const HOST_INT: u8 = 2;
const HOST_FLOAT: u8 = 3;
const HOST_STRING: u8 = 4;
const HOST_LIST: u8 = 5;
const HOST_MAP: u8 = 6;
const HOST_RECORD: u8 = 7;
const HOST_VARIANT: u8 = 8;

/// Why a checkpoint could not be written or restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckpointError {
    /// `snapshot` was called while no run is suspended (idle, finished, or trapped VM).
    NotSuspended,
    /// The `pending` argument to `snapshot` does not match the VM's waiting host call.
    PendingMismatch,
    /// `restore` was called on a VM that already has an active run.
    Busy,
    /// The bytes do not start with `MRCK`.
    BadMagic,
    /// The checkpoint uses a format version this VM does not implement.
    UnsupportedVersion(u16),
    /// The checkpoint was written under a different fuel schedule.
    FuelScheduleMismatch(u16),
    /// The checkpoint was written against a different builtin table.
    BuiltinTableMismatch(u16),
    /// The header's `total_len` differs from the number of bytes supplied.
    LengthMismatch { declared: u64, actual: u64 },
    /// The checkpoint belongs to a different program.
    ProgramMismatch,
    /// The bytes end before the checkpoint does.
    Truncated,
    /// Bytes remain after the last section.
    TrailingBytes,
    /// A recorded limit exceeds the host's ceiling or the VM's hard bound.
    LimitExceeded(&'static str),
    /// The state is structurally invalid for this program.
    Invalid(String),
    /// The run is too large to encode (a count or the total length exceeds `u32`).
    TooLarge,
}

impl fmt::Display for CheckpointError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotSuspended => f.write_str("no suspended run to checkpoint"),
            Self::PendingMismatch => {
                f.write_str("pending host call does not match the suspended run")
            }
            Self::Busy => f.write_str("VM already has an active run"),
            Self::BadMagic => f.write_str("not an MRCK checkpoint"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported checkpoint format v{v}"),
            Self::FuelScheduleMismatch(v) => write!(
                f,
                "checkpoint uses fuel schedule v{v}, this VM implements v{FUEL_SCHEDULE_VERSION}"
            ),
            Self::BuiltinTableMismatch(v) => write!(
                f,
                "checkpoint uses builtin table v{v}, this VM implements v{BUILTIN_TABLE_VERSION}"
            ),
            Self::LengthMismatch { declared, actual } => write!(
                f,
                "checkpoint declares {declared} bytes but {actual} were supplied"
            ),
            Self::ProgramMismatch => f.write_str("checkpoint belongs to a different program"),
            Self::Truncated => f.write_str("checkpoint is truncated"),
            Self::TrailingBytes => f.write_str("checkpoint has trailing bytes"),
            Self::LimitExceeded(what) => write!(f, "checkpoint {what} exceeds the allowed limit"),
            Self::Invalid(message) => write!(f, "invalid checkpoint: {message}"),
            Self::TooLarge => f.write_str("run is too large to checkpoint"),
        }
    }
}

/// Where a restored run stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoredState {
    /// Continue with `Vm::resume`.
    Yielded,
    /// Answer this deferred host call with `Vm::provide`, then resume.
    HostCall(PendingCall),
}

fn invalid(message: impl Into<String>) -> CheckpointError {
    CheckpointError::Invalid(message.into())
}

fn len_u32(len: usize) -> Result<u32, CheckpointError> {
    u32::try_from(len).map_err(|_| CheckpointError::TooLarge)
}

fn to_usize(n: u32) -> Result<usize, CheckpointError> {
    usize::try_from(n).map_err(|_| CheckpointError::TooLarge)
}

fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Whether `f` satisfies Morrow's finite-only float contract (no NaN, infinity, or `-0.0`).
fn canonical_float(f: f64) -> bool {
    f.is_finite() && !(f == 0.0 && f.is_sign_negative())
}

/// Payload arity of variant `variant_idx` of nominal type `type_id`, if it exists.
fn variant_arity(program: &Program, type_id: u16, variant_idx: u8) -> Option<usize> {
    let id = TypeId(type_id);
    if id == OPTION_TYPE_ID {
        return match variant_idx {
            0 => Some(0),
            1 => Some(1),
            _ => None,
        };
    }
    if id == RESULT_TYPE_ID {
        return (variant_idx <= 1).then_some(1);
    }
    match program.types.get(id) {
        Some(TypeDef::Enum { variants, .. }) => variants
            .get(usize::from(variant_idx))
            .map(|v| v.payload.len()),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------------------

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
}

impl Writer {
    fn u8(&mut self, v: u8) {
        self.out.push(v);
    }

    fn u16(&mut self, v: u16) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.out.extend_from_slice(&v.to_le_bytes());
    }

    fn len(&mut self, len: usize) -> Result<(), CheckpointError> {
        self.u32(len_u32(len)?);
        Ok(())
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }
}

// ---------------------------------------------------------------------------------------
// Reader
// ---------------------------------------------------------------------------------------

struct Reader<'a> {
    rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], CheckpointError> {
        let (head, tail) = self
            .rest
            .split_at_checked(n)
            .ok_or(CheckpointError::Truncated)?;
        self.rest = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], CheckpointError> {
        let mut out = [0u8; N];
        out.copy_from_slice(self.take(N)?);
        Ok(out)
    }

    fn u8(&mut self) -> Result<u8, CheckpointError> {
        self.array::<1>().map(|[b]| b)
    }

    fn u16(&mut self) -> Result<u16, CheckpointError> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, CheckpointError> {
        self.array().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, CheckpointError> {
        self.array().map(u64::from_le_bytes)
    }

    const fn remaining(&self) -> usize {
        self.rest.len()
    }

    /// Read a `u32` count of items that each occupy at least `min_item_bytes` bytes, rejecting
    /// counts the remaining input cannot hold so no allocation outgrows the input.
    fn count(&mut self, min_item_bytes: usize) -> Result<usize, CheckpointError> {
        let n = to_usize(self.u32()?)?;
        let needed = n
            .checked_mul(min_item_bytes)
            .ok_or(CheckpointError::Truncated)?;
        if needed > self.remaining() {
            return Err(CheckpointError::Truncated);
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, CheckpointError> {
        let len = self.count(1)?;
        let bytes = self.take(len)?;
        core::str::from_utf8(bytes)
            .map(String::from)
            .map_err(|_| invalid("string is not valid UTF-8"))
    }
}

// ---------------------------------------------------------------------------------------
// Snapshot
// ---------------------------------------------------------------------------------------

/// Heap object `obj`'s `i`-th outgoing value (map entries flatten to key, value).
fn child_at(obj: &HeapObj, i: usize) -> Option<Value> {
    match obj {
        HeapObj::String(_) => None,
        HeapObj::List(items)
        | HeapObj::Record { fields: items, .. }
        | HeapObj::Variant { fields: items, .. } => items.get(i).copied(),
        HeapObj::Map(entries) => {
            let (k, v) = entries.get(i / 2)?;
            Some(if i.is_multiple_of(2) { *k } else { *v })
        }
    }
}

/// Renumbering of live heap objects into a dense topological order (children first).
struct HeapOrder {
    /// Old slot index of each new object, in write order.
    order: Vec<u32>,
    /// New index of each old slot (`u32::MAX` while unvisited).
    new_index: Vec<u32>,
}

impl HeapOrder {
    fn remap(&self, v: Value) -> Result<Value, CheckpointError> {
        match v {
            Value::HeapRef(old) => {
                let new = self
                    .new_index
                    .get(to_usize(old)?)
                    .copied()
                    .filter(|&n| n != u32::MAX)
                    .ok_or_else(|| invalid("dangling heap reference in the live run"))?;
                Ok(Value::HeapRef(new))
            }
            other => Ok(other),
        }
    }
}

/// Order every object reachable from `roots` so each object follows all of its children.
///
/// Iterative post-order DFS in root order and child order, so the encoding is canonical for
/// a given run state regardless of arena slot reuse.
fn order_heap(heap: &Heap, roots: &[Value]) -> Result<HeapOrder, CheckpointError> {
    const UNVISITED: u32 = u32::MAX;
    const IN_PROGRESS: u32 = u32::MAX - 1;
    let mut new_index = vec![UNVISITED; heap.slot_count()];
    let mut depth: Vec<u32> = Vec::new();
    let mut order = Vec::new();
    let mut work: Vec<(u32, usize)> = Vec::new();
    for &root in roots {
        let Value::HeapRef(root) = root else {
            continue;
        };
        let slot = new_index
            .get_mut(to_usize(root)?)
            .ok_or_else(|| invalid("dangling heap reference in the live run"))?;
        if *slot != UNVISITED {
            continue;
        }
        *slot = IN_PROGRESS;
        work.push((root, 0));
        while let Some(top) = work.last_mut() {
            let (idx, cursor) = *top;
            let obj = heap
                .get(idx)
                .map_err(|_| invalid("dangling heap reference in the live run"))?;
            if let Some(child) = child_at(obj, cursor) {
                top.1 = cursor.saturating_add(1);
                let Value::HeapRef(c) = child else {
                    continue;
                };
                let state = new_index
                    .get_mut(to_usize(c)?)
                    .ok_or_else(|| invalid("dangling heap reference in the live run"))?;
                match *state {
                    UNVISITED => {
                        *state = IN_PROGRESS;
                        work.push((c, 0));
                    }
                    IN_PROGRESS => return Err(invalid("heap reference cycle in the live run")),
                    _ => {}
                }
                continue;
            }
            // Every child is numbered: number this object after them.
            let mut d = 1u32;
            let mut i = 0usize;
            while let Some(child) = child_at(obj, i) {
                i = i.saturating_add(1);
                if let Value::HeapRef(c) = child {
                    let n = new_index.get(to_usize(c)?).copied().unwrap_or(UNVISITED);
                    let cd = depth.get(to_usize(n)?).copied().unwrap_or(0);
                    d = d.max(cd.saturating_add(1));
                }
            }
            if d > MAX_CHECKPOINT_NESTING {
                return Err(CheckpointError::LimitExceeded("heap nesting depth"));
            }
            let n = len_u32(order.len())?;
            if n >= IN_PROGRESS {
                return Err(CheckpointError::TooLarge);
            }
            if let Some(slot) = new_index.get_mut(to_usize(idx)?) {
                *slot = n;
            }
            order.push(idx);
            depth.push(d);
            work.pop();
        }
    }
    Ok(HeapOrder { order, new_index })
}

fn write_value(w: &mut Writer, v: Value) {
    match v {
        Value::Unit => w.u8(VAL_UNIT),
        Value::Bool(b) => {
            w.u8(VAL_BOOL);
            w.u8(u8::from(b));
        }
        Value::Int(n) => {
            w.u8(VAL_INT);
            w.bytes(&n.to_le_bytes());
        }
        Value::Float(f) => {
            w.u8(VAL_FLOAT);
            w.u64(f.to_bits());
        }
        Value::ConstStr(idx) => {
            w.u8(VAL_CONST_STR);
            w.u32(idx);
        }
        Value::EmptyVariant {
            type_id,
            variant_idx,
        } => {
            w.u8(VAL_EMPTY_VARIANT);
            w.u16(type_id);
            w.u8(variant_idx);
        }
        Value::HeapRef(idx) => {
            w.u8(VAL_HEAP_REF);
            w.u32(idx);
        }
    }
}

fn write_values(
    w: &mut Writer,
    order: &HeapOrder,
    values: &[Value],
) -> Result<(), CheckpointError> {
    for &v in values {
        write_value(w, order.remap(v)?);
    }
    Ok(())
}

fn write_object(w: &mut Writer, order: &HeapOrder, obj: &HeapObj) -> Result<(), CheckpointError> {
    match obj {
        HeapObj::String(s) => {
            w.u8(OBJ_STRING);
            w.len(s.len())?;
            w.bytes(s.as_bytes());
        }
        HeapObj::List(items) => {
            w.u8(OBJ_LIST);
            w.len(items.len())?;
            write_values(w, order, items)?;
        }
        HeapObj::Map(entries) => {
            w.u8(OBJ_MAP);
            w.len(entries.len())?;
            for &(k, v) in entries {
                write_value(w, order.remap(k)?);
                write_value(w, order.remap(v)?);
            }
        }
        HeapObj::Record { type_id, fields } => {
            w.u8(OBJ_RECORD);
            w.u16(*type_id);
            w.len(fields.len())?;
            write_values(w, order, fields)?;
        }
        HeapObj::Variant {
            type_id,
            variant_idx,
            fields,
        } => {
            w.u8(OBJ_VARIANT);
            w.u16(*type_id);
            w.u8(*variant_idx);
            w.len(fields.len())?;
            write_values(w, order, fields)?;
        }
    }
    Ok(())
}

/// Index of the variant named `type_name::variant_name` under `ty`, with its payload types.
fn host_variant<'p>(
    ty: &'p TypeRef,
    type_name: &str,
    variant_name: &str,
    program: &'p Program,
) -> Option<(u8, Vec<&'p TypeRef>)> {
    match ty {
        TypeRef::Option(inner) if type_name == "Option" => match variant_name {
            "None" => Some((0, Vec::new())),
            "Some" => Some((1, vec![&**inner])),
            _ => None,
        },
        TypeRef::Result(ok, err) if type_name == "Result" => match variant_name {
            "Ok" => Some((0, vec![&**ok])),
            "Err" => Some((1, vec![&**err])),
            _ => None,
        },
        TypeRef::Enum(id) => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return None;
            };
            if name != type_name {
                return None;
            }
            let pos = variants.iter().position(|v| v.name == variant_name)?;
            let def = variants.get(pos)?;
            Some((u8::try_from(pos).ok()?, def.payload.iter().collect()))
        }
        _ => None,
    }
}

/// Encode a pending host argument against its declared type.
fn write_host(
    w: &mut Writer,
    hv: &HostValue,
    ty: &TypeRef,
    program: &Program,
    depth: u32,
) -> Result<(), CheckpointError> {
    let mismatch = || CheckpointError::PendingMismatch;
    if depth > MAX_TYPE_DEPTH {
        return Err(mismatch());
    }
    let next = depth.saturating_add(1);
    match (ty, hv) {
        (TypeRef::Unit, HostValue::Unit) => w.u8(HOST_UNIT),
        (TypeRef::Bool, HostValue::Bool(b)) => {
            w.u8(HOST_BOOL);
            w.u8(u8::from(*b));
        }
        (TypeRef::Int, HostValue::Int(n)) => {
            w.u8(HOST_INT);
            w.bytes(&n.to_le_bytes());
        }
        (TypeRef::Float, HostValue::Float(f)) if canonical_float(*f) => {
            w.u8(HOST_FLOAT);
            w.u64(f.to_bits());
        }
        (TypeRef::String, HostValue::String(s)) => {
            w.u8(HOST_STRING);
            w.len(s.len())?;
            w.bytes(s.as_bytes());
        }
        (TypeRef::List(inner), HostValue::List(items)) => {
            w.u8(HOST_LIST);
            w.len(items.len())?;
            for item in items {
                write_host(w, item, inner, program, next)?;
            }
        }
        (TypeRef::Map(key_ty, val_ty), HostValue::Map(entries)) => {
            w.u8(HOST_MAP);
            w.len(entries.len())?;
            let mut prev: Option<&MapKey> = None;
            for (k, v) in entries {
                if prev.is_some_and(|p| p >= k) {
                    return Err(mismatch());
                }
                prev = Some(k);
                match (key_ty, k) {
                    (MapKeyType::Int, MapKey::Int(n)) => w.bytes(&n.to_le_bytes()),
                    (MapKeyType::String, MapKey::String(s)) => {
                        w.len(s.len())?;
                        w.bytes(s.as_bytes());
                    }
                    _ => return Err(mismatch()),
                }
                write_host(w, v, val_ty, program, next)?;
            }
        }
        (TypeRef::Record(id), HostValue::Record { type_name, fields }) => {
            let Some(TypeDef::Record { name, fields: defs }) = program.types.get(*id) else {
                return Err(mismatch());
            };
            if name != type_name || defs.len() != fields.len() {
                return Err(mismatch());
            }
            w.u8(HOST_RECORD);
            w.len(fields.len())?;
            for (field, def) in fields.iter().zip(defs) {
                write_host(w, field, &def.ty, program, next)?;
            }
        }
        (
            TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) => {
            let (idx, payload) =
                host_variant(ty, type_name, variant_name, program).ok_or_else(mismatch)?;
            if payload.len() != fields.len() {
                return Err(mismatch());
            }
            w.u8(HOST_VARIANT);
            w.u8(idx);
            w.len(fields.len())?;
            for (field, field_ty) in fields.iter().zip(payload) {
                write_host(w, field, field_ty, program, next)?;
            }
        }
        _ => return Err(mismatch()),
    }
    Ok(())
}

impl Vm {
    /// The limits of the suspended run, or `None` when no run is suspended.
    ///
    /// After `restore` these are the limits recorded in the checkpoint, which may be
    /// lower than the ceilings passed to `restore`.
    pub fn suspended_limits(&self) -> Option<Limits> {
        self.active.then(|| Limits {
            fuel: self.heap.meter.fuel_limit(),
            memory_bytes: self.heap.meter.mem_limit(),
            call_depth: self.run.call_depth_limit,
        })
    }

    /// The function index of the export the suspended run was started with, or `None`
    /// when no run is suspended.
    pub fn suspended_export(&self) -> Option<u32> {
        self.active.then_some(self.run.export_idx)
    }

    /// Freeze the suspended run into an `MRCK` v1 checkpoint.
    ///
    /// Works whenever a run is suspended: after `start`, after `resume` returned
    /// `Step::Yielded`, or after it returned `Step::HostCall(call)` (pass that `call` as
    /// `pending`; pass `None` otherwise). The VM is not modified, so the run can continue
    /// here as well. Host state is not captured.
    ///
    /// Fails with `NotSuspended` on an idle, finished, or trapped VM and with
    /// `PendingMismatch` when `pending` does not match the host call the run waits on.
    pub fn snapshot(
        &self,
        program: &Program,
        pending: Option<&PendingCall>,
    ) -> Result<Vec<u8>, CheckpointError> {
        if !self.active {
            return Err(CheckpointError::NotSuspended);
        }
        let pending = match (self.run.pending_extern, pending) {
            (None, None) => None,
            (Some(idx), Some(call)) if call.extern_idx == idx => Some(call),
            _ => return Err(CheckpointError::PendingMismatch),
        };
        let run = &self.run;
        let meter = &self.heap.meter;

        let mut w = Writer::default();
        w.bytes(&CHECKPOINT_MAGIC);
        w.u16(CHECKPOINT_FORMAT_VERSION);
        w.u16(FUEL_SCHEDULE_VERSION);
        w.u16(BUILTIN_TABLE_VERSION);
        w.u16(if pending.is_some() { FLAG_PENDING } else { 0 });
        w.u32(0); // total_len, patched below
        w.bytes(&program_sha256(program));

        let stats = meter.stats();
        w.u64(meter.fuel_limit());
        w.u64(stats.fuel_used);
        w.u64(meter.mem_limit());
        w.u64(stats.mem_peak);
        w.u32(run.call_depth_limit);
        w.u32(run.export_idx);

        // Each frame's locals and operand-stack segment, root frame first.
        let mut segments: Vec<(&[Value], &[Value])> = Vec::with_capacity(run.frames.len());
        for (i, frame) in run.frames.iter().enumerate() {
            let stack_end = run
                .frames
                .get(i.saturating_add(1))
                .map_or(run.stack.len(), |next| next.stack_base);
            let stack = run
                .stack
                .get(frame.stack_base..stack_end)
                .ok_or_else(|| invalid("operand stack does not match the frames"))?;
            let locals_end = frame
                .locals_base
                .checked_add(frame.local_count)
                .ok_or(CheckpointError::TooLarge)?;
            let locals = run
                .locals
                .get(frame.locals_base..locals_end)
                .ok_or_else(|| invalid("locals do not match the frames"))?;
            segments.push((locals, stack));
        }

        w.len(run.frames.len())?;
        for (frame, (_, stack)) in run.frames.iter().zip(&segments) {
            w.u32(frame.func_idx);
            w.u32(frame.pc);
            w.len(stack.len())?;
        }

        let roots: Vec<Value> = segments
            .iter()
            .flat_map(|(locals, stack)| locals.iter().chain(stack.iter()).copied())
            .collect();
        let order = order_heap(&self.heap, &roots)?;
        w.len(order.order.len())?;
        for &old in &order.order {
            let obj = self
                .heap
                .get(old)
                .map_err(|_| invalid("dangling heap reference in the live run"))?;
            write_object(&mut w, &order, obj)?;
        }
        for (locals, stack) in &segments {
            write_values(&mut w, &order, locals)?;
            write_values(&mut w, &order, stack)?;
        }

        if let Some(call) = pending {
            let ext = usize::try_from(call.extern_idx)
                .ok()
                .and_then(|i| program.externs.get(i))
                .ok_or(CheckpointError::PendingMismatch)?;
            if ext.sig.params.len() != call.args.len() {
                return Err(CheckpointError::PendingMismatch);
            }
            w.u32(call.extern_idx);
            w.len(call.args.len())?;
            for (arg, ty) in call.args.iter().zip(&ext.sig.params) {
                write_host(&mut w, arg, ty, program, 0)?;
            }
        }

        let total = len_u32(w.out.len())?;
        let end = TOTAL_LEN_OFFSET.saturating_add(4);
        if let Some(dst) = w.out.get_mut(TOTAL_LEN_OFFSET..end) {
            dst.copy_from_slice(&total.to_le_bytes());
        }
        Ok(w.out)
    }

    /// Thaw an `MRCK` v1 checkpoint of `program` into this idle VM.
    ///
    /// The bytes are validated completely before anything is installed, so on error the VM
    /// is left exactly as it was. Checkpoints whose recorded fuel, memory, or call-depth limit
    /// exceeds `max_limits` (or the VM's hard bounds) are rejected with `LimitExceeded`.
    ///
    /// Returns `RestoredState::Yielded` to continue with `resume`, or
    /// `RestoredState::HostCall(call)` when the run waits on a deferred host call that must
    /// be answered with `provide` first.
    pub fn restore(
        &mut self,
        program: &Program,
        bytes: &[u8],
        max_limits: Limits,
    ) -> Result<RestoredState, CheckpointError> {
        if self.active {
            return Err(CheckpointError::Busy);
        }
        let restored = decode(program, bytes, max_limits)?;
        self.heap = restored.heap;
        self.run = restored.run;
        self.active = true;
        Ok(restored
            .pending
            .map_or(RestoredState::Yielded, RestoredState::HostCall))
    }
}

// ---------------------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------------------

/// Fully validated state ready to install into a `Vm`.
struct Restored {
    heap: Heap,
    run: RunState,
    pending: Option<PendingCall>,
}

/// One checkpointed frame with its derived layout.
struct FrameHead {
    func_idx: u32,
    pc: u32,
    stack_len: u32,
    func: usize,
}

/// Running state while decoding the heap and frame values.
struct GraphCheck<'p> {
    program: &'p Program,
    /// Logical bytes charged so far (frames, then objects).
    mem_live: u64,
    /// Ceiling for `mem_live`: the recorded peak, itself at most the memory limit.
    mem_peak: u64,
    objects: Vec<(HeapObj, u32)>,
    depth: Vec<u32>,
}

impl GraphCheck<'_> {
    fn charge(&mut self, bytes: u64) -> Result<(), CheckpointError> {
        let next = self.mem_live.checked_add(bytes);
        match next {
            Some(total) if total <= self.mem_peak => {
                self.mem_live = total;
                Ok(())
            }
            _ => Err(invalid("live memory exceeds the recorded peak")),
        }
    }

    /// Decode one value; heap references must point below `bound` and are counted.
    fn value(&mut self, r: &mut Reader<'_>, bound: usize) -> Result<Value, CheckpointError> {
        let program = self.program;
        match r.u8()? {
            VAL_UNIT => Ok(Value::Unit),
            VAL_BOOL => match r.u8()? {
                0 => Ok(Value::Bool(false)),
                1 => Ok(Value::Bool(true)),
                _ => Err(invalid("bool is neither 0 nor 1")),
            },
            VAL_INT => r.array().map(|b| Value::Int(i64::from_le_bytes(b))),
            VAL_FLOAT => {
                let f = f64::from_bits(r.u64()?);
                if canonical_float(f) {
                    Ok(Value::Float(f))
                } else {
                    Err(invalid("float is NaN, infinite, or negative zero"))
                }
            }
            VAL_CONST_STR => {
                let idx = r.u32()?;
                if program.string(idx).is_none() {
                    return Err(invalid("program string index out of range"));
                }
                Ok(Value::ConstStr(idx))
            }
            VAL_EMPTY_VARIANT => {
                let type_id = r.u16()?;
                let variant_idx = r.u8()?;
                if variant_arity(program, type_id, variant_idx) != Some(0) {
                    return Err(invalid(
                        "payload-free variant does not exist or has a payload",
                    ));
                }
                Ok(Value::EmptyVariant {
                    type_id,
                    variant_idx,
                })
            }
            VAL_HEAP_REF => {
                let idx = r.u32()?;
                let pos = to_usize(idx)?;
                if pos >= bound {
                    return Err(invalid(
                        "heap reference is not to an earlier object (cycle or dangling)",
                    ));
                }
                let (_, rc) = self
                    .objects
                    .get_mut(pos)
                    .ok_or_else(|| invalid("dangling heap reference"))?;
                *rc = rc
                    .checked_add(1)
                    .ok_or_else(|| invalid("reference count overflow"))?;
                Ok(Value::HeapRef(idx))
            }
            tag => Err(invalid(alloc::format!("unknown value tag {tag}"))),
        }
    }

    fn values(
        &mut self,
        r: &mut Reader<'_>,
        n: usize,
        bound: usize,
    ) -> Result<Vec<Value>, CheckpointError> {
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push(self.value(r, bound)?);
        }
        Ok(out)
    }

    /// Nesting depth contributed by `v` to a containing object.
    fn depth_of(&self, v: Value) -> u32 {
        match v {
            Value::HeapRef(idx) => usize::try_from(idx)
                .ok()
                .and_then(|i| self.depth.get(i))
                .copied()
                .unwrap_or(0),
            _ => 0,
        }
    }

    fn key_bytes(&self, key: Value) -> Result<&[u8], CheckpointError> {
        match key {
            Value::ConstStr(idx) => self
                .program
                .string(idx)
                .map(str::as_bytes)
                .ok_or_else(|| invalid("program string index out of range")),
            Value::HeapRef(idx) => {
                match usize::try_from(idx).ok().and_then(|i| self.objects.get(i)) {
                    Some((HeapObj::String(s), _)) => Ok(s.as_bytes()),
                    _ => Err(invalid("map key is not a string")),
                }
            }
            _ => Err(invalid("map key is neither Int nor String")),
        }
    }

    fn key_cmp(&self, a: Value, b: Value) -> Result<Ordering, CheckpointError> {
        match (a, b) {
            (Value::Int(x), Value::Int(y)) => Ok(x.cmp(&y)),
            (Value::Int(_), _) | (_, Value::Int(_)) => {
                Err(invalid("map mixes Int and String keys"))
            }
            _ => Ok(self.key_bytes(a)?.cmp(self.key_bytes(b)?)),
        }
    }

    /// Decode heap object number `index` (its references must point below `index`).
    fn object(&mut self, r: &mut Reader<'_>, index: usize) -> Result<(), CheckpointError> {
        let program = self.program;
        let obj = match r.u8()? {
            OBJ_STRING => {
                let len = r.count(1)?;
                self.charge(string_logical_bytes(len_u64(len)))?;
                let bytes = r.take(len)?;
                let s = core::str::from_utf8(bytes)
                    .map_err(|_| invalid("heap string is not valid UTF-8"))?;
                HeapObj::String(String::from(s))
            }
            OBJ_LIST => {
                let n = r.count(1)?;
                self.charge(list_logical_bytes(len_u64(n)))?;
                HeapObj::List(self.values(r, n, index)?)
            }
            OBJ_MAP => {
                let n = r.count(2)?;
                self.charge(map_logical_bytes(len_u64(n)))?;
                let mut entries: Vec<(Value, Value)> = Vec::with_capacity(n);
                for _ in 0..n {
                    let k = self.value(r, index)?;
                    let v = self.value(r, index)?;
                    if !matches!(k, Value::Int(_)) {
                        self.key_bytes(k)?;
                    }
                    if let Some(&(prev, _)) = entries.last()
                        && self.key_cmp(prev, k)? != Ordering::Less
                    {
                        return Err(invalid("map keys are not strictly ascending"));
                    }
                    entries.push((k, v));
                }
                HeapObj::Map(entries)
            }
            OBJ_RECORD => {
                let type_id = r.u16()?;
                let n = r.count(1)?;
                match program.types.get(TypeId(type_id)) {
                    Some(TypeDef::Record { fields, .. }) if fields.len() == n => {}
                    _ => return Err(invalid("record type or field count is wrong")),
                }
                self.charge(record_logical_bytes(len_u64(n)))?;
                HeapObj::Record {
                    type_id,
                    fields: self.values(r, n, index)?,
                }
            }
            OBJ_VARIANT => {
                let type_id = r.u16()?;
                let variant_idx = r.u8()?;
                let n = r.count(1)?;
                match variant_arity(program, type_id, variant_idx) {
                    Some(arity) if arity == n && n > 0 => {}
                    _ => return Err(invalid("variant does not exist or has the wrong arity")),
                }
                self.charge(record_logical_bytes(len_u64(n)))?;
                HeapObj::Variant {
                    type_id,
                    variant_idx,
                    fields: self.values(r, n, index)?,
                }
            }
            tag => return Err(invalid(alloc::format!("unknown heap object tag {tag}"))),
        };
        let mut depth = 1u32;
        let mut i = 0usize;
        while let Some(child) = child_at(&obj, i) {
            i = i.saturating_add(1);
            depth = depth.max(self.depth_of(child).saturating_add(1));
        }
        if depth > MAX_CHECKPOINT_NESTING {
            return Err(CheckpointError::LimitExceeded("heap nesting depth"));
        }
        self.depth.push(depth);
        self.objects.push((obj, 0));
        Ok(())
    }
}

/// Decode a pending host argument of type `ty`.
fn read_host(
    r: &mut Reader<'_>,
    ty: &TypeRef,
    program: &Program,
    depth: u32,
) -> Result<HostValue, CheckpointError> {
    if depth > MAX_TYPE_DEPTH {
        return Err(invalid("pending argument nesting is too deep"));
    }
    let next = depth.saturating_add(1);
    let tag = r.u8()?;
    let expected = match ty {
        TypeRef::Unit => HOST_UNIT,
        TypeRef::Bool => HOST_BOOL,
        TypeRef::Int => HOST_INT,
        TypeRef::Float => HOST_FLOAT,
        TypeRef::String => HOST_STRING,
        TypeRef::List(_) => HOST_LIST,
        TypeRef::Map(_, _) => HOST_MAP,
        TypeRef::Record(_) => HOST_RECORD,
        TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_) => HOST_VARIANT,
    };
    if tag != expected {
        return Err(invalid("pending argument does not match its declared type"));
    }
    match ty {
        TypeRef::Unit => Ok(HostValue::Unit),
        TypeRef::Bool => match r.u8()? {
            0 => Ok(HostValue::Bool(false)),
            1 => Ok(HostValue::Bool(true)),
            _ => Err(invalid("bool is neither 0 nor 1")),
        },
        TypeRef::Int => r.array().map(|b| HostValue::Int(i64::from_le_bytes(b))),
        TypeRef::Float => {
            let f = f64::from_bits(r.u64()?);
            if canonical_float(f) {
                Ok(HostValue::Float(f))
            } else {
                Err(invalid("float is NaN, infinite, or negative zero"))
            }
        }
        TypeRef::String => r.string().map(HostValue::String),
        TypeRef::List(inner) => {
            let n = r.count(1)?;
            let mut items = Vec::with_capacity(n);
            for _ in 0..n {
                items.push(read_host(r, inner, program, next)?);
            }
            Ok(HostValue::List(items))
        }
        TypeRef::Map(key_ty, val_ty) => {
            let n = r.count(2)?;
            let mut entries: Vec<(MapKey, HostValue)> = Vec::with_capacity(n);
            for _ in 0..n {
                let key = match key_ty {
                    MapKeyType::Int => MapKey::Int(i64::from_le_bytes(r.array()?)),
                    MapKeyType::String => MapKey::String(r.string()?),
                };
                if entries.last().is_some_and(|(prev, _)| *prev >= key) {
                    return Err(invalid("map keys are not strictly ascending"));
                }
                let value = read_host(r, val_ty, program, next)?;
                entries.push((key, value));
            }
            Ok(HostValue::Map(entries))
        }
        TypeRef::Record(id) => {
            let Some(TypeDef::Record { name, fields: defs }) = program.types.get(*id) else {
                return Err(invalid("pending record type does not exist"));
            };
            let n = r.count(1)?;
            if n != defs.len() {
                return Err(invalid("pending record has the wrong field count"));
            }
            let mut fields = Vec::with_capacity(n);
            for def in defs {
                fields.push(read_host(r, &def.ty, program, next)?);
            }
            Ok(HostValue::Record {
                type_name: name.clone(),
                fields,
            })
        }
        TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_) => {
            read_host_variant(r, ty, program, next)
        }
    }
}

/// Decode a pending variant argument of `Option`, `Result`, or enum type `ty`.
fn read_host_variant(
    r: &mut Reader<'_>,
    ty: &TypeRef,
    program: &Program,
    next: u32,
) -> Result<HostValue, CheckpointError> {
    let idx = r.u8()?;
    let (type_name, variant_name, payload): (&str, &str, Vec<&TypeRef>) = match ty {
        TypeRef::Option(inner) => match idx {
            0 => ("Option", "None", Vec::new()),
            1 => ("Option", "Some", vec![&**inner]),
            _ => return Err(invalid("Option has no such variant")),
        },
        TypeRef::Result(ok, err) => match idx {
            0 => ("Result", "Ok", vec![&**ok]),
            1 => ("Result", "Err", vec![&**err]),
            _ => return Err(invalid("Result has no such variant")),
        },
        TypeRef::Enum(id) => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return Err(invalid("pending enum type does not exist"));
            };
            let def = variants
                .get(usize::from(idx))
                .ok_or_else(|| invalid("enum has no such variant"))?;
            (
                name.as_str(),
                def.name.as_str(),
                def.payload.iter().collect(),
            )
        }
        _ => return Err(invalid("pending argument does not match its declared type")),
    };
    let n = r.count(1)?;
    if n != payload.len() {
        return Err(invalid("pending variant has the wrong field count"));
    }
    let mut fields = Vec::with_capacity(n);
    for field_ty in payload {
        fields.push(read_host(r, field_ty, program, next)?);
    }
    Ok(HostValue::Variant {
        type_name: String::from(type_name),
        variant_name: String::from(variant_name),
        fields,
    })
}

/// The instruction at `pc` of `func`, decoded.
fn inst_at(program: &Program, func: &FuncDesc, pc: u32) -> Option<(Op, u32)> {
    if pc >= func.code_len {
        return None;
    }
    let pos = func.code_start.checked_add(pc)?;
    let word = program.code.get(usize::try_from(pos).ok()?).copied()?;
    decode_inst(word)
}

/// Verified stack heights of each function, computed once per function.
struct Heights<'p> {
    program: &'p Program,
    cache: BTreeMap<usize, Vec<Option<u32>>>,
}

impl Heights<'_> {
    fn at(&mut self, func: usize, pc: u32) -> Result<Option<u32>, CheckpointError> {
        if !self.cache.contains_key(&func) {
            let heights = stack_heights(self.program, func)
                .map_err(|e| invalid(alloc::format!("function fails verification: {e}")))?;
            self.cache.insert(func, heights);
        }
        Ok(self
            .cache
            .get(&func)
            .and_then(|h| h.get(to_usize(pc).ok()?))
            .copied()
            .flatten())
    }
}

/// Check that frame `i` stands exactly where the run could have suspended it.
///
/// Non-top frames and a top frame awaiting a host reply must sit just after the `CALL` (to
/// the next frame's function) or `CALL_HOST` (to the pending extern) they are blocked on,
/// with that call's arguments already popped. A yielded top frame must sit at a reachable
/// instruction with exactly the verified stack height. Together with the root frame being
/// the export, this keeps every frame on a call path the export can statically reach.
fn check_frame(
    program: &Program,
    heights: &mut Heights<'_>,
    head: &FrameHead,
    callee: Option<&FrameHead>,
    pending_extern: Option<u32>,
) -> Result<(), CheckpointError> {
    let func = program
        .funcs
        .get(head.func)
        .ok_or_else(|| invalid("frame function does not exist"))?;
    let (expected_op, operand, argc) = match (callee, pending_extern) {
        (Some(next), _) => {
            let callee_fn = program
                .funcs
                .get(next.func)
                .ok_or_else(|| invalid("frame function does not exist"))?;
            (Op::Call, next.func_idx, callee_fn.sig.params.len())
        }
        (None, Some(ext_idx)) => {
            let ext = usize::try_from(ext_idx)
                .ok()
                .and_then(|i| program.externs.get(i))
                .ok_or_else(|| invalid("pending extern does not exist"))?;
            (Op::CallHost, ext_idx, ext.sig.params.len())
        }
        (None, None) => {
            let height = heights
                .at(head.func, head.pc)?
                .ok_or_else(|| invalid("top frame is not at a reachable instruction"))?;
            if height != head.stack_len {
                return Err(invalid("top frame stack height differs from the verifier"));
            }
            return Ok(());
        }
    };
    let call_pc = head
        .pc
        .checked_sub(1)
        .ok_or_else(|| invalid("suspended frame is not after a call"))?;
    if inst_at(program, func, call_pc) != Some((expected_op, operand)) {
        return Err(invalid(
            "suspended frame is not after a call to the next frame or the pending extern",
        ));
    }
    let before = heights
        .at(head.func, call_pc)?
        .ok_or_else(|| invalid("suspended call is unreachable"))?;
    let expected = u32::try_from(argc)
        .ok()
        .and_then(|argc| before.checked_sub(argc))
        .ok_or_else(|| invalid("suspended call underflows the stack"))?;
    if expected != head.stack_len {
        return Err(invalid("frame stack height differs from the verifier"));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one linear pass over the sections keeps validation auditable
fn decode(program: &Program, bytes: &[u8], max: Limits) -> Result<Restored, CheckpointError> {
    let mut r = Reader { rest: bytes };

    // Header.
    if r.array::<4>().map_err(|_| CheckpointError::BadMagic)? != CHECKPOINT_MAGIC {
        return Err(CheckpointError::BadMagic);
    }
    let format = r.u16()?;
    if format != CHECKPOINT_FORMAT_VERSION {
        return Err(CheckpointError::UnsupportedVersion(format));
    }
    let fuel_schedule = r.u16()?;
    if fuel_schedule != FUEL_SCHEDULE_VERSION {
        return Err(CheckpointError::FuelScheduleMismatch(fuel_schedule));
    }
    let builtin_table = r.u16()?;
    if builtin_table != BUILTIN_TABLE_VERSION {
        return Err(CheckpointError::BuiltinTableMismatch(builtin_table));
    }
    let flags = r.u16()?;
    if flags & !FLAG_PENDING != 0 {
        return Err(invalid(alloc::format!("unknown flags {flags:#06x}")));
    }
    let total_len = r.u32()?;
    if usize::try_from(total_len).ok() != Some(bytes.len()) {
        return Err(CheckpointError::LengthMismatch {
            declared: u64::from(total_len),
            actual: len_u64(bytes.len()),
        });
    }
    if r.array::<32>()? != program_sha256(program) {
        return Err(CheckpointError::ProgramMismatch);
    }

    // State.
    let fuel_limit = r.u64()?;
    let fuel_used = r.u64()?;
    let mem_limit = r.u64()?;
    let mem_peak = r.u64()?;
    let call_depth_limit = r.u32()?;
    let export_idx = r.u32()?;
    if fuel_limit > max.fuel {
        return Err(CheckpointError::LimitExceeded("fuel limit"));
    }
    if mem_limit > max.memory_bytes.min(MAX_RUN_MEMORY_BYTES) {
        return Err(CheckpointError::LimitExceeded("memory limit"));
    }
    if call_depth_limit > max.call_depth.min(MAX_CALL_DEPTH) {
        return Err(CheckpointError::LimitExceeded("call depth limit"));
    }
    if fuel_used > fuel_limit {
        return Err(invalid("fuel used exceeds the fuel limit"));
    }
    if mem_peak > mem_limit {
        return Err(invalid("peak memory exceeds the memory limit"));
    }
    let export = usize::try_from(export_idx)
        .ok()
        .and_then(|i| program.funcs.get(i))
        .is_some_and(|f| f.is_export);
    if !export {
        return Err(invalid("export index does not name an export"));
    }

    // Frames.
    let frame_count = r.count(12)?;
    if frame_count == 0 {
        return Err(invalid("checkpoint has no frames"));
    }
    if frame_count > to_usize(call_depth_limit)? {
        return Err(invalid("frame count exceeds the call depth limit"));
    }
    let mut check = GraphCheck {
        program,
        mem_live: 0,
        mem_peak,
        objects: Vec::new(),
        depth: Vec::new(),
    };
    let mut heads = Vec::with_capacity(frame_count);
    let mut frames = Vec::with_capacity(frame_count);
    for _ in 0..frame_count {
        let func_idx = r.u32()?;
        let pc = r.u32()?;
        let stack_len = r.u32()?;
        let func = to_usize(func_idx)?;
        let desc = program
            .funcs
            .get(func)
            .ok_or_else(|| invalid("frame function does not exist"))?;
        let layout = layout_of(program, desc, 0)
            .map_err(|_| invalid("frame function has an invalid layout"))?;
        if pc >= layout.code_len {
            return Err(invalid("frame pc is outside its function"));
        }
        if to_usize(stack_len)? > layout.max_stack {
            return Err(invalid("frame stack exceeds max_stack"));
        }
        check.charge(layout.bytes)?;
        heads.push(FrameHead {
            func_idx,
            pc,
            stack_len,
            func,
        });
        frames.push(Frame {
            func_idx,
            pc,
            // Non-top frames are suspended just after their call; a top frame's `last_pc`
            // is overwritten before the next trap can report it.
            last_pc: pc.saturating_sub(1),
            code_start: layout.code_start,
            code_end: layout.code_end,
            code_len: layout.code_len,
            locals_base: 0,
            local_count: layout.local_count,
            stack_base: 0,
            max_stack: layout.max_stack,
            bytes: layout.bytes,
        });
    }
    if heads.first().map(|h| h.func_idx) != Some(export_idx) {
        return Err(invalid("root frame is not the export"));
    }

    // Heap, in topological order.
    let object_count = r.count(1)?;
    check.objects = Vec::with_capacity(object_count);
    check.depth = Vec::with_capacity(object_count);
    for index in 0..object_count {
        check.object(&mut r, index)?;
    }

    // Locals and operand stacks, frame by frame.
    let mut locals = Vec::new();
    let mut stack = Vec::new();
    for (frame, head) in frames.iter_mut().zip(&heads) {
        frame.locals_base = locals.len();
        let frame_locals = check.values(&mut r, frame.local_count, object_count)?;
        locals.extend(frame_locals);
        frame.stack_base = stack.len();
        let frame_stack = check.values(&mut r, to_usize(head.stack_len)?, object_count)?;
        stack.extend(frame_stack);
    }

    // Pending host call.
    let pending = if flags & FLAG_PENDING == 0 {
        None
    } else {
        let extern_idx = r.u32()?;
        let ext = usize::try_from(extern_idx)
            .ok()
            .and_then(|i| program.externs.get(i))
            .ok_or_else(|| invalid("pending extern does not exist"))?;
        let arg_count = r.count(1)?;
        if arg_count != ext.sig.params.len() {
            return Err(invalid("pending call has the wrong argument count"));
        }
        let mut args = Vec::with_capacity(arg_count);
        for ty in &ext.sig.params {
            args.push(read_host(&mut r, ty, program, 0)?);
        }
        Some(PendingCall { extern_idx, args })
    };
    if r.remaining() != 0 {
        return Err(CheckpointError::TrailingBytes);
    }

    // Call chain and stack heights.
    let mut heights = Heights {
        program,
        cache: BTreeMap::new(),
    };
    for (i, head) in heads.iter().enumerate() {
        let callee = heads.get(i.saturating_add(1));
        let pending_extern = if callee.is_none() {
            pending.as_ref().map(|p| p.extern_idx)
        } else {
            None
        };
        check_frame(program, &mut heights, head, callee, pending_extern)?;
    }

    // Every object must be referenced; acyclicity then makes each one reachable from a root.
    if check.objects.iter().any(|(_, rc)| *rc == 0) {
        return Err(invalid("heap object is unreachable"));
    }

    let meter = Meter::restored(fuel_limit, fuel_used, mem_limit, check.mem_live, mem_peak);
    let heap = Heap::restored(check.objects, meter);
    let run = RunState {
        frames,
        stack,
        locals,
        call_depth_limit,
        export_idx,
        pending_extern: pending.as_ref().map(|p| p.extern_idx),
    };
    Ok(Restored { heap, run, pending })
}
