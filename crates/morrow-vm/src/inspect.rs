//! Side-effect-free inspection of a paused or trapped run, for debuggers.
//!
//! Everything here reads the VM through `&self`: no reference count changes, no fuel or
//! memory charges, and no allocation inside the run's arena. Values are converted into
//! self-describing [`DebugValue`] trees whose size is bounded by a node budget and a depth
//! limit, so a hostile or simply huge heap cannot blow up a debugger.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use morrow_bytecode::{Program, instruction_text};
use morrow_core::json::JsonWriter;
use morrow_core::{OPTION_TYPE_ID, RESULT_TYPE_ID, TypeDef, TypeId, format_float_canonical};

use crate::heap::{Heap, HeapObj, Value};
use crate::vm::{Frame, Vm};

/// Deepest value nesting rendered before a subtree is replaced by [`DebugValue::Truncated`].
pub const MAX_VALUE_DEPTH: usize = 16;

/// Longest string payload (in bytes) rendered in full; longer strings are cut at a char
/// boundary and marked with a `…(+N bytes)` suffix.
pub const MAX_STRING_BYTES: usize = 1024;

/// Coarse state of the VM as seen by a debugger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmStatus {
    /// Paused in the middle of a run (used by debuggers for a stop inside a run).
    Running,
    /// Suspended between `resume` slices.
    Yielded,
    /// Waiting for the reply to a deferred host call.
    HostCall,
    /// Idle: the last run returned (or no run has started).
    Finished,
    /// Idle: the last run trapped (a postmortem inspection is available).
    Trapped,
}

impl VmStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Yielded => "yielded",
            Self::HostCall => "host_call",
            Self::Finished => "finished",
            Self::Trapped => "trapped",
        }
    }
}

/// Self-describing, bounded snapshot of one runtime value.
#[derive(Debug, Clone, PartialEq)]
pub enum DebugValue {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    /// String payload, possibly cut to [`MAX_STRING_BYTES`] with a `…(+N bytes)` suffix.
    String(String),
    List(Vec<Self>),
    Map(Vec<(Self, Self)>),
    Record {
        type_name: String,
        fields: Vec<(String, Self)>,
    },
    Variant {
        type_name: String,
        variant: String,
        fields: Vec<Self>,
    },
    /// Elements or a subtree left out because the node budget or depth limit ran out.
    Truncated {
        omitted: u64,
    },
}

impl DebugValue {
    /// Short kind name (`Int`, `List`, ...).
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Unit => "Unit",
            Self::Bool(_) => "Bool",
            Self::Int(_) => "Int",
            Self::Float(_) => "Float",
            Self::String(_) => "String",
            Self::List(_) => "List",
            Self::Map(_) => "Map",
            Self::Record { .. } => "Record",
            Self::Variant { .. } => "Variant",
            Self::Truncated { .. } => "Truncated",
        }
    }

    /// Morrow-like source text (`[1, 2]`, `Point(x: 1, y: 2)`, `Some(3)`, ...).
    pub fn display(&self) -> String {
        let mut out = String::new();
        self.write_display(&mut out);
        out
    }

    fn write_display(&self, out: &mut String) {
        match self {
            Self::Unit => out.push_str("()"),
            Self::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Self::Int(n) => {
                let _ = write!(out, "{n}");
            }
            Self::Float(f) => out.push_str(&format_float_canonical(*f)),
            Self::String(s) => {
                let mut w = JsonWriter::new();
                w.push_str(s);
                out.push_str(w.as_str());
            }
            Self::List(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_display(out);
                }
                out.push(']');
            }
            Self::Map(entries) => {
                if entries.is_empty() {
                    out.push_str("[:]");
                    return;
                }
                out.push('[');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if let Self::Truncated { .. } = k {
                        k.write_display(out);
                        continue;
                    }
                    k.write_display(out);
                    out.push_str(": ");
                    v.write_display(out);
                }
                out.push(']');
            }
            Self::Record { type_name, fields } => {
                out.push_str(type_name);
                out.push('(');
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(name);
                    out.push_str(": ");
                    value.write_display(out);
                }
                out.push(')');
            }
            Self::Variant {
                type_name,
                variant,
                fields,
            } => {
                if type_name != "Option" && type_name != "Result" {
                    out.push_str(type_name);
                    out.push_str("::");
                }
                out.push_str(variant);
                if !fields.is_empty() {
                    out.push('(');
                    for (i, field) in fields.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        field.write_display(out);
                    }
                    out.push(')');
                }
            }
            Self::Truncated { omitted } => {
                let _ = write!(out, "…({omitted} more)");
            }
        }
    }

    /// Whether the value has children a debugger can expand.
    pub const fn is_compound(&self) -> bool {
        matches!(
            self,
            Self::List(_) | Self::Map(_) | Self::Record { .. } | Self::Variant { .. }
        )
    }

    /// Serialize as tagged JSON: `{"kind":"Int","value":"42"}`,
    /// `{"kind":"List","items":[..]}`, `{"kind":"Map","entries":[[k,v],..]}`,
    /// `{"kind":"Record","type":T,"fields":[{"name":n,"value":v},..]}`,
    /// `{"kind":"Variant","type":T,"variant":V,"fields":[..]}`,
    /// `{"kind":"Truncated","omitted":n}`. Integers are decimal strings (exact in JS).
    pub fn write_json(&self, w: &mut JsonWriter) {
        w.push_raw("{\"kind\":");
        w.push_str(self.kind());
        match self {
            Self::Unit => {}
            Self::Bool(b) => {
                w.push_raw(",\"value\":");
                w.push_bool(*b);
            }
            Self::Int(n) => {
                w.push_raw(",\"value\":");
                let mut text = String::new();
                let _ = write!(text, "{n}");
                w.push_str(&text);
            }
            Self::Float(f) => {
                w.push_raw(",\"value\":");
                w.push_str(&format_float_canonical(*f));
            }
            Self::String(s) => {
                w.push_raw(",\"value\":");
                w.push_str(s);
            }
            Self::List(items) => {
                w.push_raw(",\"items\":[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    item.write_json(w);
                }
                w.push_char(']');
            }
            Self::Map(entries) => {
                w.push_raw(",\"entries\":[");
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    w.push_char('[');
                    k.write_json(w);
                    w.push_char(',');
                    v.write_json(w);
                    w.push_char(']');
                }
                w.push_char(']');
            }
            Self::Record { type_name, fields } => {
                w.push_raw(",\"type\":");
                w.push_str(type_name);
                w.push_raw(",\"fields\":[");
                for (i, (name, value)) in fields.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    w.push_raw("{\"name\":");
                    w.push_str(name);
                    w.push_raw(",\"value\":");
                    value.write_json(w);
                    w.push_char('}');
                }
                w.push_char(']');
            }
            Self::Variant {
                type_name,
                variant,
                fields,
            } => {
                w.push_raw(",\"type\":");
                w.push_str(type_name);
                w.push_raw(",\"variant\":");
                w.push_str(variant);
                w.push_raw(",\"fields\":[");
                for (i, field) in fields.iter().enumerate() {
                    if i > 0 {
                        w.push_char(',');
                    }
                    field.write_json(w);
                }
                w.push_char(']');
            }
            Self::Truncated { omitted } => {
                w.push_raw(",\"omitted\":");
                w.push_u64(*omitted);
            }
        }
        w.push_char('}');
    }

    /// Tagged JSON text (see [`DebugValue::write_json`]).
    pub fn to_json(&self) -> String {
        let mut w = JsonWriter::new();
        self.write_json(&mut w);
        w.into_string()
    }
}

/// One call frame of an inspected run.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameView {
    pub func_idx: u32,
    pub func_name: String,
    /// Next instruction the frame will execute.
    pub pc: u32,
    /// Instruction the frame executed most recently (a caller's pending `call`).
    pub last_pc: u32,
    /// Instruction the frame is *at*: `pc` for the innermost frame of a paused run,
    /// `last_pc` for callers and for the crashing frame of a trap.
    pub at_pc: u32,
    /// Disassembly of the instruction at `at_pc`.
    pub op_text: String,
    pub source: Option<String>,
    /// Source byte span `(start, end)` of `at_pc`, when debug info exists.
    pub span: Option<(u32, u32)>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    /// Every local slot of the frame, by slot index (named or not).
    pub locals: Vec<DebugValue>,
    /// The frame's operand stack, bottom first.
    pub stack: Vec<DebugValue>,
}

/// Complete, bounded snapshot of a VM's run state.
#[derive(Debug, Clone, PartialEq)]
pub struct VmInspection {
    pub status: VmStatus,
    pub fuel_used: u64,
    pub fuel_limit: u64,
    pub mem_live: u64,
    pub mem_peak: u64,
    pub mem_limit: u64,
    /// Extern index of a deferred host call awaiting `Vm::provide`.
    pub pending_extern: Option<u32>,
    /// Frames, innermost first.
    pub frames: Vec<FrameView>,
}

/// Cheap position of the innermost frame, for building debugger timelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmPosition {
    /// Number of active frames (1 = only the export).
    pub depth: u32,
    pub func_idx: u32,
    /// Next instruction of the innermost frame.
    pub pc: u32,
}

/// Bounded conversion of runtime values into [`DebugValue`] trees.
struct Snapshotter<'a> {
    program: &'a Program,
    heap: &'a Heap,
    budget: usize,
}

impl Snapshotter<'_> {
    const fn take(&mut self) -> bool {
        if self.budget == 0 {
            return false;
        }
        self.budget = self.budget.saturating_sub(1);
        true
    }

    fn value(&mut self, v: Value, depth: usize) -> DebugValue {
        if !self.take() {
            return DebugValue::Truncated { omitted: 1 };
        }
        match v {
            Value::Unit => DebugValue::Unit,
            Value::Bool(b) => DebugValue::Bool(b),
            Value::Int(n) => DebugValue::Int(n),
            Value::Float(f) => DebugValue::Float(f),
            Value::ConstStr(idx) => {
                DebugValue::String(clip(self.program.string(idx).unwrap_or("<bad string>")))
            }
            Value::EmptyVariant {
                type_id,
                variant_idx,
            } => {
                let (type_name, variant) = variant_names(self.program, type_id, variant_idx);
                DebugValue::Variant {
                    type_name,
                    variant,
                    fields: Vec::new(),
                }
            }
            Value::HeapRef(idx) => self.heap_value(idx, depth),
        }
    }

    fn heap_value(&mut self, idx: u32, depth: usize) -> DebugValue {
        let Ok(obj) = self.heap.get(idx) else {
            return DebugValue::String(String::from("<dangling reference>"));
        };
        if let HeapObj::String(s) = obj {
            return DebugValue::String(clip(s));
        }
        if depth >= MAX_VALUE_DEPTH {
            return DebugValue::Truncated { omitted: 1 };
        }
        let next = depth.saturating_add(1);
        match obj {
            HeapObj::String(s) => DebugValue::String(clip(s)),
            HeapObj::List(items) => DebugValue::List(self.values(items, next)),
            HeapObj::Map(entries) => {
                let mut out = Vec::new();
                for (i, &(k, v)) in entries.iter().enumerate() {
                    if self.budget < 2 {
                        out.push((truncated(entries.len(), i), DebugValue::Unit));
                        break;
                    }
                    let key = self.value(k, next);
                    let value = self.value(v, next);
                    out.push((key, value));
                }
                DebugValue::Map(out)
            }
            HeapObj::Record { type_id, fields } => {
                let def = self.program.types.get(TypeId(*type_id));
                let names: &[morrow_core::FieldDef] = match def {
                    Some(TypeDef::Record { fields, .. }) => fields,
                    _ => &[],
                };
                let type_name = def.map_or_else(
                    || alloc::format!("<type {type_id}>"),
                    |d| String::from(d.name()),
                );
                let values = self.values(fields, next);
                let fields = values
                    .into_iter()
                    .enumerate()
                    .map(|(i, value)| {
                        let name = names
                            .get(i)
                            .map_or_else(|| alloc::format!("#{i}"), |f| f.name.clone());
                        (name, value)
                    })
                    .collect();
                DebugValue::Record { type_name, fields }
            }
            HeapObj::Variant {
                type_id,
                variant_idx,
                fields,
            } => {
                let (type_name, variant) = variant_names(self.program, *type_id, *variant_idx);
                DebugValue::Variant {
                    type_name,
                    variant,
                    fields: self.values(fields, next),
                }
            }
        }
    }

    fn values(&mut self, items: &[Value], depth: usize) -> Vec<DebugValue> {
        let mut out = Vec::new();
        for (i, &item) in items.iter().enumerate() {
            if self.budget == 0 {
                out.push(truncated(items.len(), i));
                break;
            }
            out.push(self.value(item, depth));
        }
        out
    }
}

fn truncated(len: usize, done: usize) -> DebugValue {
    DebugValue::Truncated {
        omitted: u64::try_from(len.saturating_sub(done)).unwrap_or(u64::MAX),
    }
}

fn clip(s: &str) -> String {
    if s.len() <= MAX_STRING_BYTES {
        return String::from(s);
    }
    let mut cut = MAX_STRING_BYTES;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut = cut.saturating_sub(1);
    }
    let head = s.get(..cut).unwrap_or_default();
    alloc::format!("{head}…(+{} bytes)", s.len().saturating_sub(cut))
}

fn variant_names(program: &Program, type_id: u16, variant_idx: u8) -> (String, String) {
    if type_id == OPTION_TYPE_ID.0 {
        let v = if variant_idx == 0 { "None" } else { "Some" };
        return (String::from("Option"), String::from(v));
    }
    if type_id == RESULT_TYPE_ID.0 {
        let v = if variant_idx == 0 { "Ok" } else { "Err" };
        return (String::from("Result"), String::from(v));
    }
    match program.types.get(TypeId(type_id)) {
        Some(TypeDef::Enum { name, variants }) => {
            let v = variants
                .get(usize::from(variant_idx))
                .map_or_else(|| alloc::format!("#{variant_idx}"), |v| v.name.clone());
            (name.clone(), v)
        }
        Some(def) => (String::from(def.name()), alloc::format!("#{variant_idx}")),
        None => (
            alloc::format!("<type {type_id}>"),
            alloc::format!("#{variant_idx}"),
        ),
    }
}

impl Vm {
    /// Snapshot the active (or, after a trap with postmortem capture on, the crashed) run.
    ///
    /// Pure: never changes reference counts, fuel, or memory accounting. `max_nodes` bounds
    /// the total number of value nodes rendered across all frames; the innermost frame is
    /// rendered first so it gets the budget first.
    pub fn inspect(&self, program: &Program, max_nodes: usize) -> VmInspection {
        if !self.active {
            if let Some(post) = &self.postmortem {
                return post.clone();
            }
            return self.capture_inspection(program, max_nodes, VmStatus::Finished, false);
        }
        let status = if self.run.pending_extern.is_some() {
            VmStatus::HostCall
        } else {
            VmStatus::Yielded
        };
        self.capture_inspection(program, max_nodes, status, false)
    }

    /// Capture a postmortem inspection (budget `max_nodes`) whenever a later run traps,
    /// before the trap unwinds the run. `None` turns capture off (the default).
    pub const fn set_postmortem_capture(&mut self, max_nodes: Option<usize>) {
        self.postmortem_nodes = max_nodes;
    }

    /// State of the most recent run at the instruction that trapped, if it trapped while
    /// postmortem capture was on. Cleared by the next `start`.
    pub const fn last_trap_inspection(&self) -> Option<&VmInspection> {
        self.postmortem.as_ref()
    }

    /// Position of the innermost frame of the active run (`None` when idle). Cheap.
    pub fn position(&self) -> Option<VmPosition> {
        if !self.active {
            return None;
        }
        let frame = self.run.frames.last()?;
        Some(VmPosition {
            depth: u32::try_from(self.run.frames.len()).unwrap_or(u32::MAX),
            func_idx: frame.func_idx,
            pc: frame.pc,
        })
    }

    /// Logical memory currently live in the run.
    pub const fn mem_live(&self) -> u64 {
        self.heap.meter.live_bytes()
    }

    pub(crate) fn inspect_at_trap(&self, program: &Program, max_nodes: usize) -> VmInspection {
        self.capture_inspection(program, max_nodes, VmStatus::Trapped, true)
    }

    fn capture_inspection(
        &self,
        program: &Program,
        max_nodes: usize,
        status: VmStatus,
        crashed: bool,
    ) -> VmInspection {
        let meter = &self.heap.meter;
        let counters = meter.stats();
        let mut snap = Snapshotter {
            program,
            heap: &self.heap,
            budget: max_nodes,
        };
        let frames = &self.run.frames;
        let mut views = Vec::with_capacity(frames.len());
        let count = frames.len();
        for (rev, frame) in frames.iter().enumerate().rev() {
            let innermost = rev.saturating_add(1) == count;
            // A caller's operand stack ends where its callee's begins.
            let stack_end = frames
                .get(rev.saturating_add(1))
                .map_or(self.run.stack.len(), |callee| callee.stack_base);
            let at_pc = if innermost && !crashed {
                frame.pc
            } else {
                frame.last_pc
            };
            views.push(self.frame_view(program, &mut snap, frame, at_pc, stack_end));
        }
        VmInspection {
            status,
            fuel_used: counters.fuel_used,
            fuel_limit: meter.fuel_limit(),
            mem_live: meter.live_bytes(),
            mem_peak: counters.mem_peak,
            mem_limit: meter.mem_limit(),
            pending_extern: self.run.pending_extern,
            frames: views,
        }
    }

    fn frame_view(
        &self,
        program: &Program,
        snap: &mut Snapshotter<'_>,
        frame: &Frame,
        at_pc: u32,
        stack_end: usize,
    ) -> FrameView {
        let func_name = usize::try_from(frame.func_idx)
            .ok()
            .and_then(|i| program.funcs.get(i))
            .map(|f| f.name.clone())
            .unwrap_or_default();
        let word = usize::try_from(frame.func_idx)
            .ok()
            .and_then(|i| program.funcs.get(i))
            .and_then(|f| f.code_start.checked_add(at_pc))
            .and_then(|i| usize::try_from(i).ok())
            .and_then(|i| program.code.get(i))
            .copied();
        let op_text = word.map_or_else(String::new, |w| instruction_text(program, w));
        let loc = program.lookup_debug_location(frame.func_idx, at_pc);
        let locals_end = frame.locals_base.saturating_add(frame.local_count());
        let locals = self
            .run
            .locals
            .get(frame.locals_base..locals_end)
            .unwrap_or_default();
        let stack = self
            .run
            .stack
            .get(frame.stack_base..stack_end)
            .unwrap_or_default();
        FrameView {
            func_idx: frame.func_idx,
            func_name,
            pc: frame.pc,
            last_pc: frame.last_pc,
            at_pc,
            op_text,
            source: loc.and_then(|l| l.source_name).map(String::from),
            span: loc.map(|l| (l.span_start, l.span_end)),
            line: loc.map(|l| l.line),
            col: loc.map(|l| l.col),
            locals: snap.values(locals, 0),
            stack: snap.values(stack, 0),
        }
    }
}
