use alloc::string::String;
use alloc::vec::Vec;
use morrow_bytecode::Program;
use morrow_core::costs::{
    alloc_fuel, list_logical_bytes, map_logical_bytes, record_logical_bytes, string_logical_bytes,
};
use morrow_core::{Limits, RunStats, TrapKind};

/// Runtime 16-byte `Copy` tagged value.
#[derive(Debug, Clone, Copy)]
pub enum Value {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// Index into `Program::strings` (zero run memory).
    ConstStr(u32),
    /// Payload-free enum variant (zero run memory).
    EmptyVariant {
        type_id: u16,
        variant_idx: u8,
    },
    /// Handle into `Heap::slots`.
    HeapRef(u32),
}

impl Value {
    /// Whether this value is a handle into the arena (and so needs reference counting).
    #[allow(clippy::inline_always)] // checked on every hot-path stack move
    #[inline(always)]
    pub const fn is_heap(self) -> bool {
        matches!(self, Self::HeapRef(_))
    }
}

/// Heap-allocated object stored in the reference-counted COW arena.
#[derive(Debug, Clone)]
pub enum HeapObj {
    String(String),
    List(Vec<Value>),
    Map(Vec<(Value, Value)>),
    Record {
        type_id: u16,
        fields: Vec<Value>,
    },
    Variant {
        type_id: u16,
        variant_idx: u8,
        fields: Vec<Value>,
    },
}

impl HeapObj {
    pub fn logical_bytes(&self) -> u64 {
        match self {
            Self::String(s) => string_logical_bytes(u64::try_from(s.len()).unwrap_or(u64::MAX)),
            Self::List(xs) => list_logical_bytes(u64::try_from(xs.len()).unwrap_or(u64::MAX)),
            Self::Map(entries) => {
                map_logical_bytes(u64::try_from(entries.len()).unwrap_or(u64::MAX))
            }
            Self::Record { fields, .. } | Self::Variant { fields, .. } => {
                record_logical_bytes(u64::try_from(fields.len()).unwrap_or(u64::MAX))
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Slot {
    rc: u32,
    logical_bytes: u64,
    obj: HeapObj,
}

/// Deterministic fuel and logical memory meter.
#[derive(Debug, Clone, Copy)]
pub struct Meter {
    fuel_limit: u64,
    fuel_used: u64,
    mem_limit: u64,
    mem_live: u64,
    mem_peak: u64,
}

impl Meter {
    pub const fn new(limits: Limits) -> Self {
        Self {
            fuel_limit: limits.fuel,
            fuel_used: 0,
            mem_limit: limits.memory_bytes,
            mem_live: 0,
            mem_peak: 0,
        }
    }

    pub const fn reset(&mut self, limits: Limits) {
        self.fuel_limit = limits.fuel;
        self.fuel_used = 0;
        self.mem_limit = limits.memory_bytes;
        self.mem_live = 0;
        self.mem_peak = 0;
    }

    /// Charge `amount` fuel before performing work.
    pub const fn charge_fuel(&mut self, amount: u64) -> Result<(), TrapKind> {
        let next = self.fuel_used.checked_add(amount);
        match next {
            Some(total) if total <= self.fuel_limit => {
                self.fuel_used = total;
                Ok(())
            }
            _ => {
                self.fuel_used = self.fuel_limit;
                Err(TrapKind::OutOfFuel)
            }
        }
    }

    /// Reserve `bytes` logical memory before allocation.
    pub const fn reserve_mem(&mut self, bytes: u64) -> Result<(), TrapKind> {
        let next = self.mem_live.checked_add(bytes);
        match next {
            Some(total) if total <= self.mem_limit => {
                self.mem_live = total;
                if total > self.mem_peak {
                    self.mem_peak = total;
                }
                Ok(())
            }
            _ => Err(TrapKind::OutOfMemory),
        }
    }

    /// Reserve and immediately release `bytes`, recording the transient peak exactly as a
    /// short-lived frame would. Returns `false` (changing nothing) if it would not fit.
    pub(crate) const fn touch_mem(&mut self, bytes: u64) -> bool {
        if self.reserve_mem(bytes).is_err() {
            return false;
        }
        self.release_mem(bytes);
        true
    }

    /// Credit back `bytes` logical memory when an object or frame is released.
    pub const fn release_mem(&mut self, bytes: u64) {
        self.mem_live = self.mem_live.saturating_sub(bytes);
    }

    pub const fn live_bytes(&self) -> u64 {
        self.mem_live
    }

    /// Logical memory limit of the current run.
    pub const fn mem_limit(&self) -> u64 {
        self.mem_limit
    }

    pub(crate) const fn fuel_limit(&self) -> u64 {
        self.fuel_limit
    }

    pub(crate) const fn fuel_used(&self) -> u64 {
        self.fuel_used
    }

    /// Write back fuel counted outside the meter by the interpreter's hot loop.
    ///
    /// Callers only ever store a value in `fuel_used..=fuel_limit` that the equivalent
    /// sequence of `charge_fuel` calls would have produced.
    pub(crate) const fn set_fuel_used(&mut self, used: u64) {
        self.fuel_used = used;
    }

    pub const fn stats(&self) -> RunStats {
        RunStats {
            fuel_used: self.fuel_used,
            mem_peak: self.mem_peak,
        }
    }

    /// Rebuild a meter from checkpointed counters and the recomputed live byte total.
    #[cfg(feature = "snapshot")]
    pub(crate) const fn restored(
        fuel_limit: u64,
        fuel_used: u64,
        mem_limit: u64,
        mem_live: u64,
        mem_peak: u64,
    ) -> Self {
        Self {
            fuel_limit,
            fuel_used,
            mem_limit,
            mem_live,
            mem_peak,
        }
    }
}

/// Reference-counted copy-on-write arena heap with exact logical byte accounting.
#[derive(Debug, Clone)]
pub struct Heap {
    pub meter: Meter,
    slots: Vec<Option<Slot>>,
    free_list: Vec<u32>,
    free_work: Vec<u32>,
    live_objects: u64,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new(Limits::default())
    }
}

impl Heap {
    pub const fn new(limits: Limits) -> Self {
        Self {
            slots: Vec::new(),
            free_list: Vec::new(),
            free_work: Vec::new(),
            live_objects: 0,
            meter: Meter::new(limits),
        }
    }

    /// Clear all arena storage and reset the meter for a fresh VM invocation.
    pub fn reset(&mut self, limits: Limits) {
        self.slots.clear();
        self.free_list.clear();
        self.free_work.clear();
        self.live_objects = 0;
        self.meter.reset(limits);
    }

    pub const fn live_objects(&self) -> u64 {
        self.live_objects
    }

    /// Number of arena slots, live or free. Every live `HeapRef` index is below it.
    #[cfg(feature = "snapshot")]
    pub(crate) const fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Rebuild an arena from restored objects and their exact reference counts.
    ///
    /// Object `i` becomes `HeapRef(i)`; the arena has no free slots. `meter` must already
    /// account for every object's logical bytes.
    #[cfg(feature = "snapshot")]
    pub(crate) fn restored(objects: Vec<(HeapObj, u32)>, meter: Meter) -> Self {
        let live_objects = u64::try_from(objects.len()).unwrap_or(u64::MAX);
        let slots = objects
            .into_iter()
            .map(|(obj, rc)| {
                Some(Slot {
                    rc,
                    logical_bytes: obj.logical_bytes(),
                    obj,
                })
            })
            .collect();
        Self {
            slots,
            free_list: Vec::new(),
            free_work: Vec::new(),
            live_objects,
            meter,
        }
    }

    pub const fn live_bytes(&self) -> u64 {
        self.meter.live_bytes()
    }

    /// Charge fuel + logical memory and insert a new object with `rc = 1`.
    pub fn alloc(&mut self, obj: HeapObj) -> Result<Value, TrapKind> {
        let bytes = obj.logical_bytes();
        self.charge_allocation(bytes)?;
        self.insert_charged(obj, bytes)
    }

    pub(crate) fn charge_allocation(&mut self, bytes: u64) -> Result<(), TrapKind> {
        self.meter.charge_fuel(alloc_fuel(bytes))?;
        self.meter.reserve_mem(bytes)
    }

    // Only called after charging both allocation fuel and memory. Keep the
    // object in the caller until then so it can roll back any owned children.
    pub(crate) fn insert_charged(&mut self, obj: HeapObj, bytes: u64) -> Result<Value, TrapKind> {
        let slot = Slot {
            rc: 1,
            logical_bytes: bytes,
            obj,
        };
        let idx = if let Some(free_idx) = self.free_list.pop() {
            let slot_pos = usize::try_from(free_idx).map_err(|_| TrapKind::OutOfMemory)?;
            let target = self.slots.get_mut(slot_pos).ok_or(TrapKind::BadBytecode)?;
            *target = Some(slot);
            free_idx
        } else {
            let next_idx = u32::try_from(self.slots.len()).map_err(|_| TrapKind::OutOfMemory)?;
            self.slots.push(Some(slot));
            next_idx
        };
        self.live_objects = self.live_objects.saturating_add(1);
        Ok(Value::HeapRef(idx))
    }

    /// Allocate a runtime UTF-8 string.
    pub fn alloc_string(&mut self, s: String) -> Result<Value, TrapKind> {
        self.alloc(HeapObj::String(s))
    }

    /// Allocate a runtime list (takes ownership of element values).
    pub fn alloc_list(&mut self, items: Vec<Value>) -> Result<Value, TrapKind> {
        self.alloc(HeapObj::List(items))
    }

    /// Allocate a runtime sorted map (takes ownership of entry values).
    pub fn alloc_map(&mut self, entries: Vec<(Value, Value)>) -> Result<Value, TrapKind> {
        self.alloc(HeapObj::Map(entries))
    }

    /// Allocate a nominal record (takes ownership of field values).
    pub fn alloc_record(&mut self, type_id: u16, fields: Vec<Value>) -> Result<Value, TrapKind> {
        self.alloc(HeapObj::Record { type_id, fields })
    }

    /// Allocate a variant (inline `EmptyVariant` if `fields` is empty).
    pub fn alloc_variant(
        &mut self,
        type_id: u16,
        variant_idx: u8,
        fields: Vec<Value>,
    ) -> Result<Value, TrapKind> {
        if fields.is_empty() {
            Ok(Value::EmptyVariant {
                type_id,
                variant_idx,
            })
        } else {
            self.alloc(HeapObj::Variant {
                type_id,
                variant_idx,
                fields,
            })
        }
    }

    /// Increment reference count for `HeapRef` values; no-op for inline values.
    #[allow(clippy::inline_always)] // scalar guard must vanish at every hot call site
    #[inline(always)]
    pub fn retain(&mut self, val: Value) -> Result<(), TrapKind> {
        let Value::HeapRef(idx) = val else {
            return Ok(());
        };
        self.retain_ref(idx)
    }

    /// Hot `rc += 1` path: one bounds-checked slot lookup and a checked increment.
    #[inline]
    fn retain_ref(&mut self, idx: u32) -> Result<(), TrapKind> {
        if let Ok(slot_pos) = usize::try_from(idx)
            && let Some(Some(slot)) = self.slots.get_mut(slot_pos)
            && let Some(rc) = slot.rc.checked_add(1)
        {
            slot.rc = rc;
            return Ok(());
        }
        self.retain_fault(idx)
    }

    /// Classify a failed retain: a dangling handle is malformed bytecode, a saturated count
    /// is an out-of-memory condition.
    #[cold]
    #[inline(never)]
    fn retain_fault(&self, idx: u32) -> Result<(), TrapKind> {
        let live = usize::try_from(idx)
            .ok()
            .and_then(|pos| self.slots.get(pos))
            .is_some_and(Option::is_some);
        Err(if live {
            TrapKind::OutOfMemory
        } else {
            TrapKind::BadBytecode
        })
    }

    /// Decrement the reference count of a `HeapRef` and reclaim it (and, iteratively, any
    /// children whose count drops to zero) without native recursion. No-op for inline values.
    #[allow(clippy::inline_always)] // scalar guard must vanish at every hot call site
    #[inline(always)]
    pub fn release(&mut self, root: Value) {
        let Value::HeapRef(idx) = root else {
            return;
        };
        self.release_ref(idx);
    }

    /// Hot `rc -= 1` path for shared objects; reclamation (`rc` reaching zero) stays cold.
    #[inline]
    fn release_ref(&mut self, idx: u32) {
        let Ok(slot_pos) = usize::try_from(idx) else {
            return;
        };
        let Some(Some(slot)) = self.slots.get_mut(slot_pos) else {
            return;
        };
        if slot.rc > 1 {
            slot.rc = slot.rc.wrapping_sub(1);
        } else {
            slot.rc = 0;
            self.free_tree(idx);
        }
    }

    /// Reclaim the zero-count object `root` and every child whose count drops to zero.
    ///
    /// Decrements shared children inline and only pushes zero-count children onto the
    /// reusable `free_work` stack, avoiding per-reclamation heap allocations.
    #[cold]
    #[inline(never)]
    fn free_tree(&mut self, root: u32) {
        self.free_slot(root);
        while let Some(idx) = self.free_work.pop() {
            self.free_slot(idx);
        }
    }

    /// Decrement a child reference count and queue it for reclamation only if it reaches zero.
    #[inline]
    fn dec_child(&mut self, idx: u32) {
        let Ok(slot_pos) = usize::try_from(idx) else {
            return;
        };
        let Some(Some(slot)) = self.slots.get_mut(slot_pos) else {
            return;
        };
        if slot.rc > 1 {
            slot.rc = slot.rc.wrapping_sub(1);
        } else if slot.rc == 1 {
            slot.rc = 0;
            self.free_work.push(idx);
        }
    }

    /// Remove slot `idx`, credit its memory, and decrement its heap children.
    fn free_slot(&mut self, idx: u32) {
        let Ok(slot_pos) = usize::try_from(idx) else {
            return;
        };
        let Some(freed) = self.slots.get_mut(slot_pos).and_then(Option::take) else {
            return;
        };
        self.meter.release_mem(freed.logical_bytes);
        self.live_objects = self.live_objects.saturating_sub(1);
        self.free_list.push(idx);
        match freed.obj {
            HeapObj::String(_) => {}
            HeapObj::List(items)
            | HeapObj::Record { fields: items, .. }
            | HeapObj::Variant { fields: items, .. } => {
                for child in items {
                    if let Value::HeapRef(c) = child {
                        self.dec_child(c);
                    }
                }
            }
            HeapObj::Map(entries) => {
                for (k, v) in entries {
                    if let Value::HeapRef(c) = k {
                        self.dec_child(c);
                    }
                    if let Value::HeapRef(c) = v {
                        self.dec_child(c);
                    }
                }
            }
        }
    }

    /// Reserve `bytes` logical memory and insert `obj` assuming its allocation fuel was
    /// already verified and charged by the hot loop. Returns `None` on OOM or bad state
    /// without mutating memory counters.
    pub(crate) fn alloc_precharged_fuel(&mut self, obj: HeapObj, bytes: u64) -> Option<Value> {
        if self.meter.reserve_mem(bytes).is_err() {
            return None;
        }
        if let Ok(value) = self.insert_charged(obj, bytes) {
            Some(value)
        } else {
            self.meter.release_mem(bytes);
            None
        }
    }

    /// Push `val` onto a uniquely owned (`rc == 1`) list, reserving one element's logical
    /// bytes. Returns `false` (leaving all state unchanged) if shared, non-list, or OOM.
    pub(crate) fn unique_list_push(&mut self, idx: u32, val: Value) -> bool {
        let Some(Some(slot)) = usize::try_from(idx)
            .ok()
            .and_then(|pos| self.slots.get_mut(pos))
        else {
            return false;
        };
        if slot.rc != 1 {
            return false;
        }
        let HeapObj::List(items) = &mut slot.obj else {
            return false;
        };
        let elem_bytes = list_logical_bytes(1).saturating_sub(list_logical_bytes(0));
        if self.meter.reserve_mem(elem_bytes).is_err() {
            return false;
        }
        items.push(val);
        slot.logical_bytes = slot.logical_bytes.saturating_add(elem_bytes);
        true
    }

    /// Elements of list `idx` for in-place mutation, only when it is uniquely owned
    /// (`rc == 1`). Element replacement keeps the list length, so logical bytes are unchanged.
    pub(crate) fn unique_list_mut(&mut self, idx: u32) -> Option<&mut [Value]> {
        let slot = self
            .slots
            .get_mut(usize::try_from(idx).ok()?)?
            .as_mut()
            .filter(|s| s.rc == 1)?;
        match &mut slot.obj {
            HeapObj::List(items) => Some(items.as_mut_slice()),
            _ => None,
        }
    }

    /// Borrow an arena object by `HeapRef` index.
    pub fn get(&self, idx: u32) -> Result<&HeapObj, TrapKind> {
        let slot_pos = usize::try_from(idx).map_err(|_| TrapKind::BadBytecode)?;
        self.slots
            .get(slot_pos)
            .and_then(Option::as_ref)
            .map(|s| &s.obj)
            .ok_or(TrapKind::BadBytecode)
    }

    /// Read the reference count of a heap object.
    pub fn rc(&self, idx: u32) -> Result<u32, TrapKind> {
        let slot_pos = usize::try_from(idx).map_err(|_| TrapKind::BadBytecode)?;
        self.slots
            .get(slot_pos)
            .and_then(Option::as_ref)
            .map(|s| s.rc)
            .ok_or(TrapKind::BadBytecode)
    }

    /// Borrow a string value whether it resides in the program constant pool or runtime heap.
    pub fn str_ref<'a>(&'a self, val: Value, program: &'a Program) -> Result<&'a str, TrapKind> {
        match val {
            Value::ConstStr(id) => {
                let idx = usize::try_from(id).map_err(|_| TrapKind::BadBytecode)?;
                program
                    .strings
                    .get(idx)
                    .map(String::as_str)
                    .ok_or(TrapKind::BadBytecode)
            }
            Value::HeapRef(idx) => match self.get(idx)? {
                HeapObj::String(s) => Ok(s.as_str()),
                _ => Err(TrapKind::BadBytecode),
            },
            _ => Err(TrapKind::BadBytecode),
        }
    }

    /// Ensure a `HeapRef` has `rc == 1` (copy-on-write). If `rc > 1`, charges fuel + memory,
    /// allocates a shallow clone with retained children, decrements the old slot's `rc`, and
    /// returns the new unique `HeapRef` index.
    pub fn make_unique(&mut self, val: Value) -> Result<u32, TrapKind> {
        let Value::HeapRef(idx) = val else {
            return Err(TrapKind::BadBytecode);
        };
        if self.rc(idx)? == 1 {
            return Ok(idx);
        }
        let cloned = self.get(idx)?.clone();
        // Retain children before allocating so the cloned container owns its own references.
        match &cloned {
            HeapObj::String(_) => {}
            HeapObj::List(items)
            | HeapObj::Record { fields: items, .. }
            | HeapObj::Variant { fields: items, .. } => {
                for &child in items {
                    self.retain(child)?;
                }
            }
            HeapObj::Map(entries) => {
                for &(k, v) in entries {
                    self.retain(k)?;
                    self.retain(v)?;
                }
            }
        }
        let new_val = match self.alloc(cloned) {
            Ok(v) => v,
            Err(trap) => {
                // Allocation failed before inserting into arena; undo child retains cleanly.
                // Note: since `cloned` was moved into `alloc`, we re-read the original slot
                // (still alive with rc > 1) and release one reference per child.
                let orig_children = self.get(idx)?.clone();
                match orig_children {
                    HeapObj::String(_) => {}
                    HeapObj::List(items)
                    | HeapObj::Record { fields: items, .. }
                    | HeapObj::Variant { fields: items, .. } => {
                        for child in items {
                            self.release(child);
                        }
                    }
                    HeapObj::Map(entries) => {
                        for (k, v) in entries {
                            self.release(k);
                            self.release(v);
                        }
                    }
                }
                return Err(trap);
            }
        };
        // Release the caller's old shared reference (output allocated before input released!).
        self.release(val);
        match new_val {
            Value::HeapRef(new_idx) => Ok(new_idx),
            _ => Err(TrapKind::BadBytecode),
        }
    }

    /// Mutably access a unique (`rc == 1`) heap object and reconcile logical byte delta.
    pub fn mutate_unique<R, F>(&mut self, idx: u32, delta_bytes: i64, f: F) -> Result<R, TrapKind>
    where
        F: FnOnce(&mut HeapObj) -> Result<R, TrapKind>,
    {
        if self.rc(idx)? != 1 {
            return Err(TrapKind::BadBytecode);
        }
        if delta_bytes > 0 {
            let inc = u64::try_from(delta_bytes).map_err(|_| TrapKind::OutOfMemory)?;
            self.meter.reserve_mem(inc)?;
        }
        let slot_pos = usize::try_from(idx).map_err(|_| TrapKind::BadBytecode)?;
        let slot = self
            .slots
            .get_mut(slot_pos)
            .and_then(Option::as_mut)
            .ok_or(TrapKind::BadBytecode)?;
        let result = f(&mut slot.obj);
        match result {
            Ok(val) => {
                let new_bytes = slot.obj.logical_bytes();
                let old_bytes = slot.logical_bytes;
                if delta_bytes <= 0 && new_bytes < old_bytes {
                    self.meter.release_mem(old_bytes.saturating_sub(new_bytes));
                }
                slot.logical_bytes = new_bytes;
                Ok(val)
            }
            Err(trap) => {
                if delta_bytes > 0
                    && let Ok(inc) = u64::try_from(delta_bytes)
                {
                    self.meter.release_mem(inc);
                }
                Err(trap)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn rc_cow_and_memory_reclamation() {
        let mut heap = Heap::new(Limits {
            fuel: 1000,
            memory_bytes: 1024,
            call_depth: 16,
        });
        let s = heap.alloc_string(String::from("hello")).unwrap();
        let list = heap.alloc_list(vec![s]).unwrap();
        assert_eq!(heap.live_objects(), 2);
        // Retain list (rc = 2), then make_unique forces COW clone
        heap.retain(list).unwrap();
        let unique_idx = heap.make_unique(list).unwrap();
        assert_eq!(heap.live_objects(), 3);
        assert_eq!(heap.rc(unique_idx).unwrap(), 1);
        // Release both handles -> arena completely empty
        heap.release(list);
        heap.release(Value::HeapRef(unique_idx));
        assert_eq!(heap.live_objects(), 0);
        assert_eq!(heap.live_bytes(), 0);
    }

    #[test]
    fn oom_rejects_before_allocation() {
        let mut heap = Heap::new(Limits {
            fuel: 1000,
            memory_bytes: 20,
            call_depth: 16,
        });
        let err = heap.alloc_string(String::from("123456")).unwrap_err();
        assert_eq!(err, TrapKind::OutOfMemory);
        assert_eq!(heap.live_objects(), 0);
        assert_eq!(heap.live_bytes(), 0);
    }
}
