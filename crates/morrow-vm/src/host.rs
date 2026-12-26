use alloc::string::String;
use alloc::vec::Vec;

use morrow_bytecode::Program;
use morrow_core::costs::{
    list_logical_bytes, map_logical_bytes, record_logical_bytes, string_logical_bytes, work_fuel,
};
use morrow_core::limits::MAX_TYPE_DEPTH;
use morrow_core::{
    HostError, HostValue, MapKey, MapKeyType, OPTION_TYPE_ID, RESULT_TYPE_ID, RunStats, TrapKind,
    TypeDef, TypeId, TypeRef, canonicalize_float,
};

use crate::builtins::{alloc_owning, ensure_alloc, release_all};
use crate::heap::{Heap, HeapObj, Meter, Value};

/// Context passed to a host callback during `CallHost`.
pub struct HostCtx<'a> {
    meter: &'a mut Meter,
    fuel_exhausted: bool,
}

impl<'a> HostCtx<'a> {
    pub const fn new(meter: &'a mut Meter) -> Self {
        Self {
            meter,
            fuel_exhausted: false,
        }
    }

    /// Charge additional fuel for work performed inside the host callback.
    pub const fn charge_fuel(&mut self, amount: u64) -> Result<(), TrapKind> {
        match self.meter.charge_fuel(amount) {
            Ok(()) => Ok(()),
            Err(kind) => {
                self.fuel_exhausted = true;
                Err(kind)
            }
        }
    }

    pub const fn stats(&self) -> RunStats {
        self.meter.stats()
    }

    /// Whether a `charge_fuel` call from the host ran out of fuel. The VM then traps with
    /// `OutOfFuel` regardless of what the callback returned.
    pub(crate) const fn fuel_exhausted(&self) -> bool {
        self.fuel_exhausted
    }
}

/// Reply returned by `Host::call_step`: either an immediate value or a deferred request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostReply {
    Value(HostValue),
    Pending,
}

/// Deferred host call yielded by `Vm::resume` when a host extern returns `HostReply::Pending`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCall {
    pub extern_idx: u32,
    pub args: Vec<HostValue>,
}

/// Outcome of a single `Vm::resume(slice_fuel)` step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Done(Outcome),
    Yielded,
    HostCall(PendingCall),
}

/// Non-generic host dispatch interface used by `Vm` so the interpreter loop compiles once.
pub trait Host {
    fn call(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError>;

    /// Stepped host dispatch: defaults to immediate synchronous `call`.
    /// Override to return `Ok(HostReply::Pending)` for asynchronous / deferred host calls.
    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        self.call(extern_idx, args, ctx).map(HostReply::Value)
    }
}

/// Default empty host for programs with zero `extern fn` declarations.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopHost;

impl Host for NoopHost {
    fn call(
        &mut self,
        extern_idx: u32,
        _args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new(alloc::format!(
            "unbound extern function index {extern_idx}"
        )))
    }
}

/// Successful execution result returned by `Vm::call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub value: HostValue,
    pub stats: RunStats,
}

fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

/// Logical bytes the VM would need to hold `hv` (same table as runtime objects).
///
/// Scalars and payload-free variants are `0`; every string, list, map, record, and
/// payload-bearing variant counts its own logical size. Traversal uses bounded recursion, so arbitrarily deep host
/// values cannot overflow the native stack.
pub fn host_value_logical_bytes(hv: &HostValue) -> u64 {
    let mut total = 0u64;
    let mut work: Vec<&HostValue> = Vec::new();
    // Visit ordinary values directly. Only spill unusually deep subtrees to
    // the work list, keeping both native stack depth and wide-list space small.
    measure_host_value(hv, 0, &mut total, &mut work);
    while let Some(v) = work.pop() {
        measure_host_value(v, 0, &mut total, &mut work);
    }
    total
}

fn measure_host_value<'a>(
    v: &'a HostValue,
    depth: u32,
    total: &mut u64,
    work: &mut Vec<&'a HostValue>,
) {
    if depth >= MAX_TYPE_DEPTH {
        work.push(v);
        return;
    }
    let children = match v {
        HostValue::Unit | HostValue::Bool(_) | HostValue::Int(_) | HostValue::Float(_) => return,
        HostValue::String(s) => {
            *total = total.saturating_add(string_logical_bytes(len_u64(s.len())));
            return;
        }
        HostValue::List(items) => {
            *total = total.saturating_add(list_logical_bytes(len_u64(items.len())));
            items
        }
        HostValue::Map(entries) => {
            *total = total.saturating_add(map_logical_bytes(len_u64(entries.len())));
            for (k, val) in entries {
                if let MapKey::String(s) = k {
                    *total = total.saturating_add(string_logical_bytes(len_u64(s.len())));
                }
                measure_host_value(val, depth.saturating_add(1), total, work);
            }
            return;
        }
        HostValue::Variant { fields, .. } if fields.is_empty() => return,
        HostValue::Record { fields, .. } | HostValue::Variant { fields, .. } => {
            *total = total.saturating_add(record_logical_bytes(len_u64(fields.len())));
            fields
        }
    };
    for child in children {
        match child {
            HostValue::Unit | HostValue::Bool(_) | HostValue::Int(_) | HostValue::Float(_) => {}
            HostValue::String(s) => {
                *total = total.saturating_add(string_logical_bytes(len_u64(s.len())));
            }
            _ => measure_host_value(child, depth.saturating_add(1), total, work),
        }
    }
}

/// Validate `hv` against `expected` and allocate it into `heap`.
///
/// Charges `1 + work_fuel(host_value_logical_bytes(hv))` before any allocation; each
/// allocation then charges its own `alloc_fuel` and logical memory. On failure every value
/// allocated so far is released, so the arena is left unchanged apart from counters.
/// Import an owned `HostValue`, moving owned `String` buffers directly into the arena
/// instead of cloning them.
pub(crate) fn import_host_value_owned(
    hv: HostValue,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
) -> Result<Value, TrapKind> {
    let bytes = host_value_logical_bytes(&hv);
    heap.meter
        .charge_fuel(1u64.saturating_add(work_fuel(bytes)))?;
    import_rec_owned(hv, expected, program, heap, 0)
}

fn import_rec_owned(
    hv: HostValue,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
    depth: u32,
) -> Result<Value, TrapKind> {
    if depth > MAX_TYPE_DEPTH {
        return Err(TrapKind::HostTypeMismatch);
    }
    let next = depth.saturating_add(1);
    match (expected, hv) {
        (TypeRef::Unit, HostValue::Unit) => Ok(Value::Unit),
        (TypeRef::Bool, HostValue::Bool(b)) => Ok(Value::Bool(b)),
        (TypeRef::Int, HostValue::Int(n)) => Ok(Value::Int(n)),
        (TypeRef::Float, HostValue::Float(f)) => canonicalize_float(f).map(Value::Float),
        (TypeRef::String, HostValue::String(s)) => heap.alloc_string(s),
        (TypeRef::List(inner), HostValue::List(items)) => {
            let mut out = Vec::with_capacity(items.len());
            if matches!(inner.as_ref(), TypeRef::String) && next <= MAX_TYPE_DEPTH {
                for item in items {
                    let res = match item {
                        HostValue::String(s) => heap.alloc_string(s),
                        _ => Err(TrapKind::HostTypeMismatch),
                    };
                    match res {
                        Ok(v) => out.push(v),
                        Err(kind) => {
                            release_all(heap, &out);
                            return Err(kind);
                        }
                    }
                }
            } else {
                for item in items {
                    match import_rec_owned(item, inner.as_ref(), program, heap, next) {
                        Ok(v) => out.push(v),
                        Err(kind) => {
                            release_all(heap, &out);
                            return Err(kind);
                        }
                    }
                }
            }
            alloc_owning(heap, HeapObj::List(out))
        }
        (expected, other) => import_rec(&other, expected, program, heap, depth),
    }
}

pub fn import_host_value(
    hv: &HostValue,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
) -> Result<Value, TrapKind> {
    let bytes = host_value_logical_bytes(hv);
    heap.meter
        .charge_fuel(1u64.saturating_add(work_fuel(bytes)))?;
    import_rec(hv, expected, program, heap, 0)
}

fn import_children<'t>(
    items: impl ExactSizeIterator<Item = (&'t HostValue, &'t TypeRef)>,
    program: &Program,
    heap: &mut Heap,
    depth: u32,
) -> Result<Vec<Value>, TrapKind> {
    let mut out = Vec::with_capacity(items.len());
    for (item, ty) in items {
        match import_rec(item, ty, program, heap, depth) {
            Ok(v) => out.push(v),
            Err(kind) => {
                release_all(heap, &out);
                return Err(kind);
            }
        }
    }
    Ok(out)
}

fn import_string(s: &str, heap: &mut Heap) -> Result<Value, TrapKind> {
    ensure_alloc(heap, string_logical_bytes(len_u64(s.len())))?;
    heap.alloc_string(String::from(s))
}

fn import_variant_payload(
    type_id: u16,
    variant_idx: u8,
    fields: &[HostValue],
    payload: &[&TypeRef],
    program: &Program,
    heap: &mut Heap,
    depth: u32,
) -> Result<Value, TrapKind> {
    if fields.len() != payload.len() {
        return Err(TrapKind::HostTypeMismatch);
    }
    if fields.is_empty() {
        return Ok(Value::EmptyVariant {
            type_id,
            variant_idx,
        });
    }
    let vals = import_children(
        fields.iter().zip(payload.iter().copied()),
        program,
        heap,
        depth,
    )?;
    alloc_owning(
        heap,
        HeapObj::Variant {
            type_id,
            variant_idx,
            fields: vals,
        },
    )
}

// Keep scalar validation in the caller's loop, including for fields of
// records. No child allocation or reference counting is needed for scalars.
#[inline]
fn import_rec(
    hv: &HostValue,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
    depth: u32,
) -> Result<Value, TrapKind> {
    if depth > MAX_TYPE_DEPTH {
        return Err(TrapKind::HostTypeMismatch);
    }
    match (expected, hv) {
        (TypeRef::Unit, HostValue::Unit) => Ok(Value::Unit),
        (TypeRef::Bool, HostValue::Bool(b)) => Ok(Value::Bool(*b)),
        (TypeRef::Int, HostValue::Int(n)) => Ok(Value::Int(*n)),
        (TypeRef::Float, HostValue::Float(f)) => canonicalize_float(*f).map(Value::Float),
        _ => import_object(hv, expected, program, heap, depth.saturating_add(1)),
    }
}

#[allow(clippy::too_many_lines)] // one arm per `TypeRef` shape keeps validation auditable
fn import_object(
    hv: &HostValue,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
    next: u32,
) -> Result<Value, TrapKind> {
    match (expected, hv) {
        (TypeRef::String, HostValue::String(s)) => import_string(s, heap),
        (TypeRef::List(inner), HostValue::List(items)) => {
            let vals = import_children(
                items.iter().map(|item| (item, inner.as_ref())),
                program,
                heap,
                next,
            )?;
            alloc_owning(heap, HeapObj::List(vals))
        }
        (TypeRef::Map(key_ty, val_ty), HostValue::Map(entries)) => {
            import_map(*key_ty, val_ty, entries, program, heap, next)
        }
        (
            TypeRef::Option(inner),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Option" => {
            let (idx, payload): (u8, &[&TypeRef]) = match variant_name.as_str() {
                "None" => (0, &[]),
                "Some" => (1, &[inner.as_ref()]),
                _ => return Err(TrapKind::HostTypeMismatch),
            };
            import_variant_payload(OPTION_TYPE_ID.0, idx, fields, payload, program, heap, next)
        }
        (
            TypeRef::Result(ok, err),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) if type_name == "Result" => {
            let (idx, payload): (u8, &[&TypeRef]) = match variant_name.as_str() {
                "Ok" => (0, &[ok.as_ref()]),
                "Err" => (1, &[err.as_ref()]),
                _ => return Err(TrapKind::HostTypeMismatch),
            };
            import_variant_payload(RESULT_TYPE_ID.0, idx, fields, payload, program, heap, next)
        }
        (TypeRef::Record(id), HostValue::Record { type_name, fields }) => {
            let Some(TypeDef::Record { name, fields: defs }) = program.types.get(*id) else {
                return Err(TrapKind::HostTypeMismatch);
            };
            if name != type_name || defs.len() != fields.len() {
                return Err(TrapKind::HostTypeMismatch);
            }
            let vals = import_children(
                fields.iter().zip(defs.iter().map(|d| &d.ty)),
                program,
                heap,
                next,
            )?;
            alloc_owning(
                heap,
                HeapObj::Record {
                    type_id: id.0,
                    fields: vals,
                },
            )
        }
        (
            TypeRef::Enum(id),
            HostValue::Variant {
                type_name,
                variant_name,
                fields,
            },
        ) => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return Err(TrapKind::HostTypeMismatch);
            };
            if name != type_name {
                return Err(TrapKind::HostTypeMismatch);
            }
            let (pos, def) = variants
                .iter()
                .enumerate()
                .find(|(_, v)| &v.name == variant_name)
                .ok_or(TrapKind::HostTypeMismatch)?;
            let idx = u8::try_from(pos).map_err(|_| TrapKind::HostTypeMismatch)?;
            let payload: Vec<&TypeRef> = def.payload.iter().collect();
            import_variant_payload(id.0, idx, fields, &payload, program, heap, next)
        }
        _ => Err(TrapKind::HostTypeMismatch),
    }
}

fn import_map(
    key_ty: MapKeyType,
    val_ty: &TypeRef,
    entries: &[(MapKey, HostValue)],
    program: &Program,
    heap: &mut Heap,
    depth: u32,
) -> Result<Value, TrapKind> {
    // Host maps must already be canonical: strictly ascending, unique keys of the declared type.
    let mut prev: Option<&MapKey> = None;
    for (k, _) in entries {
        let kind_ok = matches!(
            (key_ty, k),
            (MapKeyType::Int, MapKey::Int(_)) | (MapKeyType::String, MapKey::String(_))
        );
        if !kind_ok || prev.is_some_and(|p| p >= k) {
            return Err(TrapKind::HostTypeMismatch);
        }
        prev = Some(k);
    }
    let mut out: Vec<(Value, Value)> = Vec::new();
    let release_pairs = |heap: &mut Heap, out: &[(Value, Value)]| {
        for &(k, v) in out {
            heap.release(k);
            heap.release(v);
        }
    };
    for (k, v) in entries {
        let key = match k {
            MapKey::Int(n) => Ok(Value::Int(*n)),
            MapKey::String(s) => import_string(s, heap),
        };
        let key = match key {
            Ok(key) => key,
            Err(kind) => {
                release_pairs(heap, &out);
                return Err(kind);
            }
        };
        match import_rec(v, val_ty, program, heap, depth) {
            Ok(val) => out.push((key, val)),
            Err(kind) => {
                heap.release(key);
                release_pairs(heap, &out);
                return Err(kind);
            }
        }
    }
    alloc_owning(heap, HeapObj::Map(out))
}

/// Static description of a variant used during export.
struct VariantInfo<'p> {
    type_name: &'p str,
    variant_name: &'p str,
    payload: Payload<'p>,
}

enum Payload<'p> {
    Fixed(&'p [&'p TypeRef]),
    One(&'p TypeRef),
    Decl(&'p [TypeRef]),
}

impl<'p> Payload<'p> {
    fn get(&self, i: usize) -> Option<&'p TypeRef> {
        match self {
            Self::Fixed(tys) => tys.get(i).copied(),
            Self::One(ty) => (i == 0).then_some(*ty),
            Self::Decl(tys) => tys.get(i),
        }
    }

    const fn len(&self) -> usize {
        match self {
            Self::Fixed(tys) => tys.len(),
            Self::One(_) => 1,
            Self::Decl(tys) => tys.len(),
        }
    }
}

fn variant_info<'p>(
    expected: &'p TypeRef,
    type_id: u16,
    variant_idx: u8,
    program: &'p Program,
) -> Result<VariantInfo<'p>, TrapKind> {
    match expected {
        TypeRef::Option(inner) if type_id == OPTION_TYPE_ID.0 => match variant_idx {
            0 => Ok(VariantInfo {
                type_name: "Option",
                variant_name: "None",
                payload: Payload::Fixed(&[]),
            }),
            1 => Ok(VariantInfo {
                type_name: "Option",
                variant_name: "Some",
                payload: Payload::One(inner),
            }),
            _ => Err(TrapKind::BadBytecode),
        },
        TypeRef::Result(ok, err) if type_id == RESULT_TYPE_ID.0 => match variant_idx {
            0 => Ok(VariantInfo {
                type_name: "Result",
                variant_name: "Ok",
                payload: Payload::One(ok),
            }),
            1 => Ok(VariantInfo {
                type_name: "Result",
                variant_name: "Err",
                payload: Payload::One(err),
            }),
            _ => Err(TrapKind::BadBytecode),
        },
        TypeRef::Enum(id) if id.0 == type_id => {
            let Some(TypeDef::Enum { name, variants }) = program.types.get(*id) else {
                return Err(TrapKind::BadBytecode);
            };
            let def = variants
                .get(usize::from(variant_idx))
                .ok_or(TrapKind::BadBytecode)?;
            Ok(VariantInfo {
                type_name: name,
                variant_name: &def.name,
                payload: Payload::Decl(&def.payload),
            })
        }
        _ => Err(TrapKind::BadBytecode),
    }
}

fn record_field_types(
    id: TypeId,
    program: &Program,
) -> Result<(&str, &[morrow_core::FieldDef]), TrapKind> {
    match program.types.get(id) {
        Some(TypeDef::Record { name, fields }) => Ok((name, fields)),
        _ => Err(TrapKind::BadBytecode),
    }
}

/// A legal tree can exceed the conversion limit. Preserve the exact trap of
/// previously accepted acyclic images, and only inspect the graph on failure.
#[cold]
pub(crate) fn value_depth_trap(program: &Program) -> TrapKind {
    let graph = morrow_core::TypeGraph::analyze_table(&program.types);
    if (0..graph.len()).any(|i| graph.is_cyclic_index(i)) {
        TrapKind::CallDepthExceeded
    } else {
        TrapKind::BadBytecode
    }
}

/// Accumulates the logical bytes of an export tree while checking that the resulting
/// `1 + work_fuel(total)` charge is still affordable, so exponential sharing cannot force
/// unbounded native work before fuel is charged.
struct Measure<'h> {
    meter: Meter,
    heap: &'h Heap,
    total: u64,
}

impl Measure<'_> {
    const fn add(&mut self, bytes: u64) -> bool {
        self.total = self.total.saturating_add(bytes);
        let mut probe = self.meter;
        probe
            .charge_fuel(1u64.saturating_add(work_fuel(self.total)))
            .is_ok()
    }
}

/// Add the logical bytes of `val` exported as `expected` to `*total`.
///
/// Returns `Ok(false)` if the accumulated total is no longer affordable; the caller then
/// performs the real (failing) charge. Recursion is bounded by `MAX_TYPE_DEPTH`.
pub(crate) fn measure_export(
    val: Value,
    expected: &TypeRef,
    program: &Program,
    heap: &Heap,
    total: &mut u64,
) -> Result<bool, TrapKind> {
    let mut m = Measure {
        meter: heap.meter,
        heap,
        total: *total,
    };
    let complete = measure_rec(&mut m, val, expected, program, 0)?;
    *total = m.total;
    Ok(complete)
}

fn measure_rec(
    m: &mut Measure<'_>,
    val: Value,
    expected: &TypeRef,
    program: &Program,
    depth: u32,
) -> Result<bool, TrapKind> {
    if depth > MAX_TYPE_DEPTH {
        return Err(value_depth_trap(program));
    }
    let next = depth.saturating_add(1);
    let heap = m.heap;
    match expected {
        TypeRef::Unit | TypeRef::Bool | TypeRef::Int | TypeRef::Float => Ok(true),
        TypeRef::String => {
            let len = heap.str_ref(val, program)?.len();
            Ok(m.add(string_logical_bytes(len_u64(len))))
        }
        TypeRef::List(inner) => {
            let Value::HeapRef(idx) = val else {
                return Err(TrapKind::BadBytecode);
            };
            let HeapObj::List(items) = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            if !m.add(list_logical_bytes(len_u64(items.len()))) {
                return Ok(false);
            }
            for &item in items {
                if !measure_rec(m, item, inner, program, next)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        TypeRef::Map(_, val_ty) => {
            let Value::HeapRef(idx) = val else {
                return Err(TrapKind::BadBytecode);
            };
            let HeapObj::Map(entries) = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            if !m.add(map_logical_bytes(len_u64(entries.len()))) {
                return Ok(false);
            }
            for &(k, v) in entries {
                if !matches!(k, Value::Int(_)) {
                    let len = heap.str_ref(k, program)?.len();
                    if !m.add(string_logical_bytes(len_u64(len))) {
                        return Ok(false);
                    }
                }
                if !measure_rec(m, v, val_ty, program, next)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        TypeRef::Record(id) => {
            let Value::HeapRef(idx) = val else {
                return Err(TrapKind::BadBytecode);
            };
            let HeapObj::Record { fields, .. } = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            let (_, defs) = record_field_types(*id, program)?;
            if !m.add(record_logical_bytes(len_u64(fields.len()))) {
                return Ok(false);
            }
            for (&field, def) in fields.iter().zip(defs) {
                if !measure_rec(m, field, &def.ty, program, next)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_) => match val {
            Value::EmptyVariant { .. } => Ok(true),
            Value::HeapRef(idx) => {
                let HeapObj::Variant {
                    type_id,
                    variant_idx,
                    fields,
                } = heap.get(idx)?
                else {
                    return Err(TrapKind::BadBytecode);
                };
                let info = variant_info(expected, *type_id, *variant_idx, program)?;
                if !m.add(record_logical_bytes(len_u64(fields.len()))) {
                    return Ok(false);
                }
                for (i, &field) in fields.iter().enumerate() {
                    let ty = info.payload.get(i).ok_or(TrapKind::BadBytecode)?;
                    if !measure_rec(m, field, ty, program, next)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Err(TrapKind::BadBytecode),
        },
    }
}

/// Convert `val` into an owned `HostValue` typed as `expected`.
///
/// Charges `1 + work_fuel(logical_bytes)` before building the host tree. Does not release
/// `val`; the caller keeps ownership.
pub fn export_host_value(
    val: Value,
    expected: &TypeRef,
    program: &Program,
    heap: &mut Heap,
) -> Result<HostValue, TrapKind> {
    let mut total = 0u64;
    let complete = measure_export(val, expected, program, heap, &mut total)?;
    heap.meter
        .charge_fuel(1u64.saturating_add(work_fuel(total)))?;
    if !complete {
        return Err(TrapKind::OutOfFuel);
    }
    export_uncharged(val, expected, program, heap)
}

/// Convert `val` into a `HostValue` without charging fuel (the caller already charged).
pub(crate) fn export_uncharged(
    val: Value,
    expected: &TypeRef,
    program: &Program,
    heap: &Heap,
) -> Result<HostValue, TrapKind> {
    export_rec(val, expected, program, heap, 0)
}

#[allow(clippy::too_many_lines)] // one arm per `TypeRef` shape keeps conversion auditable
fn export_rec(
    val: Value,
    expected: &TypeRef,
    program: &Program,
    heap: &Heap,
    depth: u32,
) -> Result<HostValue, TrapKind> {
    if depth > MAX_TYPE_DEPTH {
        return Err(value_depth_trap(program));
    }
    let next = depth.saturating_add(1);
    match (expected, val) {
        (TypeRef::Unit, Value::Unit) => Ok(HostValue::Unit),
        (TypeRef::Bool, Value::Bool(b)) => Ok(HostValue::Bool(b)),
        (TypeRef::Int, Value::Int(n)) => Ok(HostValue::Int(n)),
        (TypeRef::Float, Value::Float(f)) => canonicalize_float(f).map(HostValue::Float),
        (TypeRef::String, _) => Ok(HostValue::String(String::from(heap.str_ref(val, program)?))),
        (TypeRef::List(inner), Value::HeapRef(idx)) => {
            let HeapObj::List(items) = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            let mut out = Vec::with_capacity(items.len());
            for &item in items {
                out.push(export_rec(item, inner, program, heap, next)?);
            }
            Ok(HostValue::List(out))
        }
        (TypeRef::Map(key_ty, val_ty), Value::HeapRef(idx)) => {
            let HeapObj::Map(entries) = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            let mut out = Vec::with_capacity(entries.len());
            for &(k, v) in entries {
                let key = match (key_ty, k) {
                    (MapKeyType::Int, Value::Int(n)) => MapKey::Int(n),
                    (MapKeyType::String, _) => {
                        MapKey::String(String::from(heap.str_ref(k, program)?))
                    }
                    _ => return Err(TrapKind::BadBytecode),
                };
                out.push((key, export_rec(v, val_ty, program, heap, next)?));
            }
            Ok(HostValue::Map(out))
        }
        (TypeRef::Record(id), Value::HeapRef(idx)) => {
            let HeapObj::Record { type_id, fields } = heap.get(idx)? else {
                return Err(TrapKind::BadBytecode);
            };
            if *type_id != id.0 {
                return Err(TrapKind::BadBytecode);
            }
            let (name, defs) = record_field_types(*id, program)?;
            if defs.len() != fields.len() {
                return Err(TrapKind::BadBytecode);
            }
            let mut out = Vec::with_capacity(fields.len());
            for (&field, def) in fields.iter().zip(defs) {
                out.push(export_rec(field, &def.ty, program, heap, next)?);
            }
            Ok(HostValue::Record {
                type_name: String::from(name),
                fields: out,
            })
        }
        (
            TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_),
            Value::EmptyVariant {
                type_id,
                variant_idx,
            },
        ) => {
            let info = variant_info(expected, type_id, variant_idx, program)?;
            if info.payload.len() != 0 {
                return Err(TrapKind::BadBytecode);
            }
            Ok(HostValue::Variant {
                type_name: String::from(info.type_name),
                variant_name: String::from(info.variant_name),
                fields: Vec::new(),
            })
        }
        (TypeRef::Option(_) | TypeRef::Result(_, _) | TypeRef::Enum(_), Value::HeapRef(idx)) => {
            let HeapObj::Variant {
                type_id,
                variant_idx,
                fields,
            } = heap.get(idx)?
            else {
                return Err(TrapKind::BadBytecode);
            };
            let info = variant_info(expected, *type_id, *variant_idx, program)?;
            if info.payload.len() != fields.len() {
                return Err(TrapKind::BadBytecode);
            }
            let mut out = Vec::with_capacity(fields.len());
            for (i, &field) in fields.iter().enumerate() {
                let ty = info.payload.get(i).ok_or(TrapKind::BadBytecode)?;
                out.push(export_rec(field, ty, program, heap, next)?);
            }
            Ok(HostValue::Variant {
                type_name: String::from(info.type_name),
                variant_name: String::from(info.variant_name),
                fields: out,
            })
        }
        _ => Err(TrapKind::BadBytecode),
    }
}
