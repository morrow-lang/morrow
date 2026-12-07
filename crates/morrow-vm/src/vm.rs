use alloc::string::String;
use alloc::vec::Vec;
use core::mem;

use morrow_bytecode::{BuiltinId, ConstValue, FuncDesc, Op, Program, unpack_variant};
use morrow_core::costs::{
    alloc_fuel, frame_logical_bytes, list_logical_bytes, map_logical_bytes, map_lookup_fuel,
    map_mutate_fuel, string_logical_bytes, work_fuel,
};
use morrow_core::limits::{MAX_CALL_DEPTH, MAX_FRAME_SLOTS, MAX_RUN_MEMORY_BYTES, MAX_TRAP_FRAMES};
use morrow_core::{
    HostError, HostValue, Limits, OPTION_TYPE_ID, RESULT_TYPE_ID, RunStats, Trap, TrapFrame,
    TrapKind, TypeDef, TypeId, canonicalize_float, format_float_canonical,
};

use crate::builtins::{
    self, checked_index, ensure_alloc, int_value, key_cmp, key_fuel_bytes, len_u64, list_items,
    map_entries, none, record_fields, search_entries, some_owned, str_len, values_equal,
    variant_fields, variant_tag,
};
use crate::heap::{Heap, HeapObj, Value};
use crate::host::{
    Host, HostCtx, HostReply, Outcome, PendingCall, Step, export_host_value, export_uncharged,
    import_host_value, measure_export,
};

#[path = "json_codec.rs"]
mod json_codec;

// Raw opcode bytes dispatched directly by the hot loop in `Interp::run`.
const OP_NOP: u8 = Op::Nop.to_byte();
const OP_UNIT: u8 = Op::Unit.to_byte();
const OP_TRUE: u8 = Op::True.to_byte();
const OP_FALSE: u8 = Op::False.to_byte();
const OP_CONST: u8 = Op::Const.to_byte();
const OP_POP: u8 = Op::Pop.to_byte();
const OP_DUP: u8 = Op::Dup.to_byte();
const OP_LOAD: u8 = Op::Load.to_byte();
const OP_STORE: u8 = Op::Store.to_byte();
const OP_TAKE: u8 = Op::Take.to_byte();
const OP_JUMP: u8 = Op::Jump.to_byte();
const OP_JUMP_IF_FALSE: u8 = Op::JumpIfFalse.to_byte();
const OP_JUMP_IF_TRUE: u8 = Op::JumpIfTrue.to_byte();
const OP_CALL: u8 = Op::Call.to_byte();
const OP_RET: u8 = Op::Ret.to_byte();
const OP_ADD_I: u8 = Op::AddI.to_byte();
const OP_SUB_I: u8 = Op::SubI.to_byte();
const OP_MUL_I: u8 = Op::MulI.to_byte();
const OP_DIV_I: u8 = Op::DivI.to_byte();
const OP_REM_I: u8 = Op::RemI.to_byte();
const OP_NEG_I: u8 = Op::NegI.to_byte();
const OP_LT_I: u8 = Op::LtI.to_byte();
const OP_LE_I: u8 = Op::LeI.to_byte();
const OP_NOT: u8 = Op::Not.to_byte();
const OP_EQ: u8 = Op::Eq.to_byte();
const OP_LIST_GET: u8 = Op::ListGet.to_byte();
const OP_LIST_SET: u8 = Op::ListSet.to_byte();

/// One active call frame. Locals and operand stack live in shared vectors; the frame records
/// where its segment starts.
#[derive(Debug, Clone, Copy)]
struct Frame {
    func_idx: u32,
    /// Next instruction to execute.
    pc: u32,
    /// Instruction currently (or most recently) executing; reported in traps.
    last_pc: u32,
    code_start: usize,
    code_len: u32,
    locals_base: usize,
    local_count: usize,
    stack_base: usize,
    max_stack: usize,
    bytes: u64,
}

/// Everything a suspended run needs to continue: frames, locals, operand stack, and the
/// host call it may be waiting on. Heap values referenced here are owned by the run.
#[derive(Debug, Default)]
struct RunState {
    frames: Vec<Frame>,
    stack: Vec<Value>,
    locals: Vec<Value>,
    call_depth_limit: u32,
    export_idx: u32,
    /// Extern index of a deferred host call awaiting `Vm::provide`.
    pending_extern: Option<u32>,
}

impl RunState {
    fn clear(&mut self) {
        self.frames.clear();
        self.stack.clear();
        self.locals.clear();
        self.call_depth_limit = 0;
        self.export_idx = 0;
        self.pending_extern = None;
    }
}

/// Reusable, deterministic Morrow stack virtual machine.
///
/// A run is either driven to completion by [`Vm::call`] or stepped explicitly with
/// [`Vm::start`], [`Vm::resume`], [`Vm::provide`], and [`Vm::cancel`]. Slicing a run at any
/// fuel interval, or deferring host calls, yields exactly the same value or trap, fuel use,
/// and peak memory as a blocking call.
#[derive(Debug, Default)]
pub struct Vm {
    heap: Heap,
    /// `true` between a successful `start` and the end of that run.
    active: bool,
    run: RunState,
}

/// Trap for API misuse that never touches the current run (if any).
fn misuse(message: &str) -> Trap {
    Trap {
        kind: TrapKind::HostError,
        message: String::from(message),
        frames: Vec::new(),
        omitted_frames: 0,
        stats: RunStats::default(),
    }
}

/// Result of driving the interpreter loop until it has to stop.
enum Flow {
    Continue,
    Yielded,
    Pending(PendingCall),
    Done(HostValue),
}

impl Vm {
    pub const fn new() -> Self {
        Self {
            heap: Heap::new(Limits {
                fuel: 100_000,
                memory_bytes: 1024 * 1024,
                call_depth: 64,
            }),
            active: false,
            run: RunState {
                frames: Vec::new(),
                stack: Vec::new(),
                locals: Vec::new(),
                call_depth_limit: 0,
                export_idx: 0,
                pending_extern: None,
            },
        }
    }

    /// Expose arena live object count (`0` whenever no run is active).
    pub const fn live_objects(&self) -> u64 {
        self.heap.live_objects()
    }

    /// Expose arena live logical bytes (`0` whenever no run is active).
    pub const fn live_bytes(&self) -> u64 {
        self.heap.live_bytes()
    }

    /// Whether a run is in progress (started and not yet finished, trapped, or cancelled).
    pub const fn is_suspended(&self) -> bool {
        self.active
    }

    /// Fuel and memory counters for the active (or most recent) run.
    pub const fn stats(&self) -> RunStats {
        self.heap.meter.stats()
    }

    const fn interp<'a>(&'a mut self, program: &'a Program) -> Interp<'a> {
        let RunState {
            frames,
            stack,
            locals,
            call_depth_limit,
            ..
        } = &mut self.run;
        Interp {
            program,
            heap: &mut self.heap,
            stack,
            locals,
            frames,
            max_depth: *call_depth_limit,
        }
    }

    /// Build a trap from the current run, release everything it owns, and end the run.
    fn abort(&mut self, program: &Program, fault: Fault) -> Trap {
        let mut interp = self.interp(program);
        let trap = interp.trap(fault);
        interp.unwind();
        self.run.clear();
        self.active = false;
        trap
    }

    /// Begin a run of an exported function without executing any instruction.
    ///
    /// Charges the root frame and imports `args`. On failure the arena is left empty and no
    /// run is active. Rejected (without touching the current run) if a run is in progress.
    pub fn start(
        &mut self,
        program: &Program,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<(), Trap> {
        if self.active {
            return Err(misuse("VM already has an active run"));
        }
        let limits = Limits {
            fuel: limits.fuel,
            memory_bytes: limits.memory_bytes.min(MAX_RUN_MEMORY_BYTES),
            call_depth: limits.call_depth.min(MAX_CALL_DEPTH),
        };
        self.heap.reset(limits);
        self.run.clear();
        self.run.call_depth_limit = limits.call_depth;
        self.run.export_idx = export_idx;
        let started = self.interp(program).start(export_idx, args);
        match started {
            Ok(()) => {
                self.active = true;
                Ok(())
            }
            Err(fault) => Err(self.abort(program, fault)),
        }
    }

    /// Execute the active run until it finishes, traps, needs a deferred host reply, or has
    /// used at least `slice_fuel` fuel in this slice.
    ///
    /// At least one instruction runs per call. Yielding charges no fuel. On `Done` or a trap
    /// the run ends and the arena is empty.
    pub fn resume(
        &mut self,
        program: &Program,
        host: &mut dyn Host,
        slice_fuel: u64,
    ) -> Result<Step, Trap> {
        if !self.active {
            return Err(misuse("VM has no active run"));
        }
        if self.run.pending_extern.is_some() {
            return Err(misuse(
                "VM is waiting for a host reply; call `provide` before `resume`",
            ));
        }
        let deadline = self.heap.meter.stats().fuel_used.saturating_add(slice_fuel);
        let flow = self.interp(program).run(host, deadline);
        match flow {
            Ok(Flow::Done(value)) => {
                let stats = self.heap.meter.stats();
                self.run.clear();
                self.active = false;
                Ok(Step::Done(Outcome { value, stats }))
            }
            Ok(Flow::Pending(call)) => {
                self.run.pending_extern = Some(call.extern_idx);
                Ok(Step::HostCall(call))
            }
            Ok(Flow::Yielded | Flow::Continue) => Ok(Step::Yielded),
            Err(fault) => Err(self.abort(program, fault)),
        }
    }

    /// Deliver the reply to the pending deferred host call.
    ///
    /// Charges `host_fuel` first (the fuel a synchronous host would have charged through
    /// `HostCtx::charge_fuel`), then imports the reply against the extern's return type.
    /// Any failure ends the run with an empty arena. Rejected (without touching the run) if
    /// no host call is pending.
    pub fn provide(
        &mut self,
        program: &Program,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Trap> {
        if !self.active {
            return Err(misuse("VM has no active run"));
        }
        let Some(extern_idx) = self.run.pending_extern else {
            return Err(misuse("VM is not waiting for a host reply"));
        };
        self.run.pending_extern = None;
        let provided = self.interp(program).provide(extern_idx, reply, host_fuel);
        provided.map_err(|fault| self.abort(program, fault))
    }

    /// Abandon the active run, releasing every value it owns. A no-op when idle.
    pub fn cancel(&mut self) {
        let RunState {
            frames,
            stack,
            locals,
            ..
        } = &mut self.run;
        unwind(&mut self.heap, frames, stack, locals);
        self.run.clear();
        self.active = false;
    }

    /// Execute an exported function by index with explicit arguments and resource limits.
    ///
    /// Whether the call returns or traps, every value it created is released before this
    /// method returns, so `live_objects()` and `live_bytes()` are both `0` afterwards. A host
    /// that returns `HostReply::Pending` here makes the call trap with `HostError`.
    pub fn call(
        &mut self,
        program: &Program,
        host: &mut dyn Host,
        export_idx: u32,
        args: &[HostValue],
        limits: Limits,
    ) -> Result<Outcome, Trap> {
        self.start(program, export_idx, args, limits)?;
        loop {
            match self.resume(program, host, u64::MAX)? {
                Step::Done(outcome) => return Ok(outcome),
                Step::Yielded => {}
                Step::HostCall(pending) => {
                    let fault = Fault {
                        kind: TrapKind::HostError,
                        message: Some(alloc::format!(
                            "extern {} returned a pending reply during a blocking call",
                            pending.extern_idx
                        )),
                    };
                    return Err(self.abort(program, fault));
                }
            }
        }
    }
}

/// Release every frame and any stray value so the arena ends empty.
fn unwind(
    heap: &mut Heap,
    frames: &mut Vec<Frame>,
    stack: &mut Vec<Value>,
    locals: &mut Vec<Value>,
) {
    while let Some(frame) = frames.pop() {
        heap.meter.release_mem(frame.bytes);
    }
    while let Some(v) = stack.pop() {
        heap.release(v);
    }
    while let Some(v) = locals.pop() {
        heap.release(v);
    }
}

/// Internal trap carrier: a kind plus an optional message overriding the default text.
struct Fault {
    kind: TrapKind,
    message: Option<String>,
}

impl From<TrapKind> for Fault {
    fn from(kind: TrapKind) -> Self {
        Self {
            kind,
            message: None,
        }
    }
}

const fn default_message(kind: TrapKind) -> &'static str {
    match kind {
        TrapKind::OutOfFuel => "fuel limit exhausted",
        TrapKind::OutOfMemory => "memory limit exceeded",
        TrapKind::CallDepthExceeded => "call depth limit exceeded",
        TrapKind::IntegerOverflow => "integer overflow",
        TrapKind::DivisionByZero => "division by zero",
        TrapKind::FloatNotFinite => "float result is not finite",
        TrapKind::IndexOutOfBounds => "index out of bounds",
        TrapKind::KeyNotFound => "key not found",
        TrapKind::HostError => "host function failed",
        TrapKind::HostTypeMismatch => "host value does not match the declared type",
        TrapKind::BadBytecode => "malformed bytecode",
        TrapKind::AssertionFailed => "assertion failed",
    }
}

const fn bad<T>() -> Result<T, TrapKind> {
    Err(TrapKind::BadBytecode)
}

fn to_usize(n: u32) -> Result<usize, TrapKind> {
    usize::try_from(n).map_err(|_| TrapKind::BadBytecode)
}

/// Validated layout of a function's frame.
struct Layout {
    code_start: usize,
    code_len: u32,
    local_count: usize,
    max_stack: usize,
    bytes: u64,
}

/// Validate `func`'s frame layout for a call with `argc` arguments.
fn layout_of(program: &Program, func: &FuncDesc, argc: usize) -> Result<Layout, TrapKind> {
    let slots = func
        .local_count
        .checked_add(func.max_stack)
        .ok_or(TrapKind::BadBytecode)?;
    let local_count = to_usize(func.local_count)?;
    if slots > MAX_FRAME_SLOTS || local_count < argc {
        return bad();
    }
    let code_start = to_usize(func.code_start)?;
    let code_end = code_start
        .checked_add(to_usize(func.code_len)?)
        .ok_or(TrapKind::BadBytecode)?;
    if code_end > program.code.len() {
        return bad();
    }
    Ok(Layout {
        code_start,
        code_len: func.code_len,
        local_count,
        max_stack: to_usize(func.max_stack)?,
        bytes: frame_logical_bytes(func.local_count, func.max_stack),
    })
}

struct Interp<'a> {
    program: &'a Program,
    heap: &'a mut Heap,
    stack: &'a mut Vec<Value>,
    locals: &'a mut Vec<Value>,
    frames: &'a mut Vec<Frame>,
    max_depth: u32,
}

impl<'a> Interp<'a> {
    // -----------------------------------------------------------------------------------
    // Frames
    // -----------------------------------------------------------------------------------

    fn layout(&self, func_idx: u32, argc: usize) -> Result<Layout, TrapKind> {
        let func = self
            .program
            .funcs
            .get(to_usize(func_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        layout_of(self.program, func, argc)
    }

    fn check_depth(&self) -> Result<(), TrapKind> {
        let depth = u32::try_from(self.frames.len()).unwrap_or(u32::MAX);
        if depth >= self.max_depth {
            return Err(TrapKind::CallDepthExceeded);
        }
        Ok(())
    }

    /// Charge the frame, move the top `argc` stack values into its first locals, and push it.
    fn enter(&mut self, func_idx: u32, argc: usize, args_on_stack: bool) -> Result<(), TrapKind> {
        let layout = self.layout(func_idx, argc)?;
        self.heap.meter.charge_fuel(alloc_fuel(layout.bytes))?;
        self.heap.meter.reserve_mem(layout.bytes)?;
        let locals_base = self.locals.len();
        if args_on_stack {
            let start = self
                .stack
                .len()
                .checked_sub(argc)
                .ok_or(TrapKind::BadBytecode)?;
            self.locals.extend(self.stack.drain(start..));
        }
        let locals_end = locals_base
            .checked_add(layout.local_count)
            .ok_or(TrapKind::BadBytecode)?;
        self.locals.resize(locals_end, Value::Unit);
        self.frames.push(Frame {
            func_idx,
            pc: 0,
            last_pc: 0,
            code_start: layout.code_start,
            code_len: layout.code_len,
            locals_base,
            local_count: layout.local_count,
            stack_base: self.stack.len(),
            max_stack: layout.max_stack,
            bytes: layout.bytes,
        });
        Ok(())
    }

    /// Release the innermost frame's operand stack, locals, and logical memory.
    fn leave_frame(&mut self) {
        if let Some(frame) = self.frames.pop() {
            while self.stack.len() > frame.stack_base {
                if let Some(v) = self.stack.pop() {
                    self.heap.release(v);
                }
            }
            while self.locals.len() > frame.locals_base {
                if let Some(v) = self.locals.pop() {
                    self.heap.release(v);
                }
            }
            self.heap.meter.release_mem(frame.bytes);
        }
    }

    /// Release every frame and any stray value so the arena ends empty.
    fn unwind(&mut self) {
        unwind(self.heap, self.frames, self.stack, self.locals);
    }

    fn trap(&self, fault: Fault) -> Trap {
        let mut frames = Vec::new();
        for frame in self.frames.iter().rev().take(MAX_TRAP_FRAMES) {
            let func_name = self
                .program
                .funcs
                .get(usize::try_from(frame.func_idx).unwrap_or(usize::MAX))
                .map(|f| f.name.clone())
                .unwrap_or_default();
            let (module, line, col) = self
                .program
                .lookup_debug(frame.func_idx, frame.last_pc)
                .map_or((None, 0, 0), |(m, l, c)| (m.map(String::from), l, c));
            frames.push(TrapFrame {
                func_id: frame.func_idx,
                func_name,
                pc: frame.last_pc,
                module,
                line,
                col,
            });
        }
        let omitted = self.frames.len().saturating_sub(MAX_TRAP_FRAMES);
        Trap {
            kind: fault.kind,
            message: fault
                .message
                .unwrap_or_else(|| String::from(default_message(fault.kind))),
            frames,
            omitted_frames: u32::try_from(omitted).unwrap_or(u32::MAX),
            stats: self.heap.meter.stats(),
        }
    }

    // -----------------------------------------------------------------------------------
    // Operand stack (bounded by the current frame's segment)
    // -----------------------------------------------------------------------------------

    fn frame(&self) -> Result<&Frame, TrapKind> {
        self.frames.last().ok_or(TrapKind::BadBytecode)
    }

    fn depth(&self) -> Result<usize, TrapKind> {
        let base = self.frame()?.stack_base;
        self.stack
            .len()
            .checked_sub(base)
            .ok_or(TrapKind::BadBytecode)
    }

    fn require(&self, n: usize) -> Result<(), TrapKind> {
        if self.depth()? < n { bad() } else { Ok(()) }
    }

    /// Push an owned value. On overflow the value is released before trapping.
    fn push(&mut self, v: Value) -> Result<(), TrapKind> {
        let fits = self
            .frames
            .last()
            .is_some_and(|f| self.stack.len().saturating_sub(f.stack_base) < f.max_stack);
        if fits {
            self.stack.push(v);
            Ok(())
        } else {
            self.heap.release(v);
            bad()
        }
    }

    fn pop(&mut self) -> Result<Value, TrapKind> {
        self.require(1)?;
        self.stack.pop().ok_or(TrapKind::BadBytecode)
    }

    fn top_pos(&self, n: usize) -> Result<usize, TrapKind> {
        if n >= self.depth()? {
            return bad();
        }
        self.stack
            .len()
            .checked_sub(n)
            .and_then(|p| p.checked_sub(1))
            .ok_or(TrapKind::BadBytecode)
    }

    /// Value `n` slots below the top (0 = top), without changing ownership.
    fn peek(&self, n: usize) -> Result<Value, TrapKind> {
        let pos = self.top_pos(n)?;
        self.stack.get(pos).copied().ok_or(TrapKind::BadBytecode)
    }

    fn peek_int(&self, n: usize) -> Result<i64, TrapKind> {
        match self.peek(n)? {
            Value::Int(i) => Ok(i),
            _ => bad(),
        }
    }

    /// Overwrite slot `n` below the top (ownership of the old value is the caller's concern).
    fn set_peek(&mut self, n: usize, v: Value) -> Result<(), TrapKind> {
        let pos = self.top_pos(n)?;
        let slot = self.stack.get_mut(pos).ok_or(TrapKind::BadBytecode)?;
        *slot = v;
        Ok(())
    }

    /// Copy of the top `n` values, bottom first.
    fn top_values(&self, n: usize) -> Result<&[Value], TrapKind> {
        self.require(n)?;
        let start = self
            .stack
            .len()
            .checked_sub(n)
            .ok_or(TrapKind::BadBytecode)?;
        self.stack.get(start..).ok_or(TrapKind::BadBytecode)
    }

    /// Remove the top `n` values whose ownership moved elsewhere (no RC change).
    fn forget(&mut self, n: usize) -> Result<(), TrapKind> {
        self.require(n)?;
        let new_len = self
            .stack
            .len()
            .checked_sub(n)
            .ok_or(TrapKind::BadBytecode)?;
        self.stack.truncate(new_len);
        Ok(())
    }

    /// Pop and release the top `n` values.
    fn discard(&mut self, n: usize) -> Result<(), TrapKind> {
        self.require(n)?;
        for _ in 0..n {
            if let Some(v) = self.stack.pop() {
                self.heap.release(v);
            }
        }
        Ok(())
    }

    fn pop_typed<T>(&mut self, f: impl FnOnce(Value) -> Option<T>) -> Result<T, TrapKind> {
        let v = self.pop()?;
        if let Some(out) = f(v) {
            Ok(out)
        } else {
            self.heap.release(v);
            bad()
        }
    }

    fn pop_int(&mut self) -> Result<i64, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Int(n) => Some(n),
            _ => None,
        })
    }

    fn pop_float(&mut self) -> Result<f64, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Float(f) => Some(f),
            _ => None,
        })
    }

    fn pop_bool(&mut self) -> Result<bool, TrapKind> {
        self.pop_typed(|v| match v {
            Value::Bool(b) => Some(b),
            _ => None,
        })
    }

    fn local_pos(&self, slot: u32) -> Result<usize, TrapKind> {
        let frame = self.frame()?;
        let slot = to_usize(slot)?;
        if slot >= frame.local_count {
            return bad();
        }
        frame
            .locals_base
            .checked_add(slot)
            .ok_or(TrapKind::BadBytecode)
    }

    fn local_mut(&mut self, slot: u32) -> Result<&mut Value, TrapKind> {
        let pos = self.local_pos(slot)?;
        self.locals.get_mut(pos).ok_or(TrapKind::BadBytecode)
    }

    // -----------------------------------------------------------------------------------
    // Execution
    // -----------------------------------------------------------------------------------

    fn start(&mut self, export_idx: u32, args: &[HostValue]) -> Result<(), Fault> {
        let program = self.program;
        let func = usize::try_from(export_idx)
            .ok()
            .and_then(|i| program.funcs.get(i))
            .filter(|f| f.is_export)
            .ok_or_else(|| Fault {
                kind: TrapKind::HostError,
                message: Some(alloc::format!("export index {export_idx} not found")),
            })?;
        if args.len() != func.sig.params.len() {
            return Err(Fault {
                kind: TrapKind::HostTypeMismatch,
                message: Some(alloc::format!(
                    "export `{}` expects {} arguments, got {}",
                    func.name,
                    func.sig.params.len(),
                    args.len()
                )),
            });
        }
        self.check_depth()?;
        self.enter(export_idx, args.len(), false)?;
        let base = self.frame()?.locals_base;
        for (i, (arg, ty)) in args.iter().zip(&func.sig.params).enumerate() {
            let v = import_host_value(arg, ty, program, self.heap)?;
            let pos = base.checked_add(i).ok_or(TrapKind::BadBytecode)?;
            let Some(slot) = self.locals.get_mut(pos) else {
                self.heap.release(v);
                return Err(TrapKind::BadBytecode.into());
            };
            *slot = v;
        }
        Ok(())
    }

    /// Run until the root frame returns, a deferred host call is requested, or fuel used
    /// reaches `deadline` (checked before each instruction after the first).
    ///
    /// The current frame's code slice, pc, and segment bounds, plus the fuel counter, live
    /// in locals and are written back only when control leaves the hot loop. Fast paths
    /// handle only the success case of common instructions and charge exactly what `step`
    /// would; any other case (including every trap) re-runs the instruction through `step`
    /// with the frame and meter flushed, so traps, fuel, and memory are unchanged.
    #[allow(clippy::too_many_lines, clippy::cognitive_complexity)] // one flat hot loop
    fn run(&mut self, host: &mut dyn Host, deadline: u64) -> Result<Flow, Fault> {
        let program = self.program;
        let limit = self.heap.meter.fuel_limit();
        let mut used = self.heap.meter.fuel_used();
        let entry_exhausted = used >= limit;
        // Fuel at which the loop takes the slow fuel check. The first instruction always
        // runs unless fuel is exhausted, so an already reached deadline is pushed past it.
        let stop = if entry_exhausted {
            used
        } else if deadline <= used {
            used.saturating_add(1)
        } else {
            limit.min(deadline)
        };

        let mut code: &[u32];
        let mut pc: usize = 0;
        let mut last_pc: usize = 0;
        let mut locals_base: usize;
        let mut local_count: usize;
        let mut stack_base: usize;
        let mut stack_limit: usize;
        let mut frame_bytes: u64;

        macro_rules! flush {
            () => {{
                if let Some(f) = self.frames.last_mut() {
                    f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                    f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
                }
                self.heap.meter.set_fuel_used(used);
            }};
        }
        macro_rules! fail {
            ($kind:expr) => {{
                flush!();
                return Err(Fault::from($kind));
            }};
        }
        macro_rules! load_frame {
            () => {{
                let Some(&f) = self.frames.last() else {
                    fail!(TrapKind::BadBytecode);
                };
                pc = to_usize(f.pc).unwrap_or(usize::MAX);
                last_pc = to_usize(f.last_pc).unwrap_or(usize::MAX);
                let Some(frame_code) = to_usize(f.code_len)
                    .ok()
                    .and_then(|len| f.code_start.checked_add(len))
                    .and_then(|end| program.code.get(f.code_start..end))
                else {
                    fail!(TrapKind::BadBytecode);
                };
                code = frame_code;
                locals_base = f.locals_base;
                local_count = f.local_count;
                stack_base = f.stack_base;
                stack_limit = f.stack_base.saturating_add(f.max_stack);
                frame_bytes = f.bytes;
            }};
        }

        load_frame!();
        loop {
            if used >= stop {
                if !entry_exhausted && used >= deadline {
                    flush!();
                    return Ok(Flow::Yielded);
                }
                if used >= limit {
                    // Fetch and decode like any instruction, then fail its 1-fuel charge.
                    let Some(&word) = code.get(pc) else {
                        fail!(TrapKind::BadBytecode);
                    };
                    last_pc = pc;
                    pc = pc.wrapping_add(1);
                    let [op_byte, ..] = word.to_le_bytes();
                    if Op::from_byte(op_byte).is_none() {
                        fail!(TrapKind::BadBytecode);
                    }
                    flush!();
                    let charged = self.heap.meter.charge_fuel(1);
                    return Err(charged.err().unwrap_or(TrapKind::OutOfFuel).into());
                }
            }
            let Some(&word) = code.get(pc) else {
                fail!(TrapKind::BadBytecode);
            };
            last_pc = pc;
            pc = pc.wrapping_add(1);
            used = used.wrapping_add(1);
            let [op_byte, ..] = word.to_le_bytes();
            let operand = word >> 8;
            let slot = to_usize(operand).unwrap_or(usize::MAX);

            let handled = match op_byte {
                OP_LOAD => 'f: {
                    if slot >= local_count || self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = self.locals.get(locals_base.wrapping_add(slot)) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.push(v);
                    true
                }
                OP_STORE => 'f: {
                    if slot >= local_count || self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(dst) = self.locals.get_mut(locals_base.wrapping_add(slot)) else {
                        break 'f false;
                    };
                    let Some(v) = self.stack.pop() else {
                        break 'f false;
                    };
                    let old = mem::replace(dst, v);
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    true
                }
                OP_TAKE => 'f: {
                    if slot >= local_count || self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let Some(src) = self.locals.get_mut(locals_base.wrapping_add(slot)) else {
                        break 'f false;
                    };
                    let v = mem::replace(src, Value::Unit);
                    self.stack.push(v);
                    true
                }
                OP_POP => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    if let Some(v) = self.stack.pop()
                        && v.is_heap()
                    {
                        self.heap.release(v);
                    }
                    true
                }
                OP_DUP => 'f: {
                    let len = self.stack.len();
                    if len <= stack_base || len >= stack_limit {
                        break 'f false;
                    }
                    let Some(&v) = self.stack.last() else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.push(v);
                    true
                }
                OP_NOP => true,
                OP_UNIT | OP_TRUE | OP_FALSE => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    self.stack.push(match op_byte {
                        OP_TRUE => Value::Bool(true),
                        OP_FALSE => Value::Bool(false),
                        _ => Value::Unit,
                    });
                    true
                }
                OP_CONST => 'f: {
                    if self.stack.len() >= stack_limit {
                        break 'f false;
                    }
                    let v = match program.consts.get(slot) {
                        Some(ConstValue::Int(n)) => Value::Int(*n),
                        Some(ConstValue::Float(x)) => match canonicalize_float(*x) {
                            Ok(x) => Value::Float(x),
                            Err(_) => break 'f false,
                        },
                        Some(ConstValue::String(id))
                            if to_usize(*id).is_ok_and(|i| i < program.strings.len()) =>
                        {
                            Value::ConstStr(*id)
                        }
                        _ => break 'f false,
                    };
                    self.stack.push(v);
                    true
                }
                OP_JUMP => 'f: {
                    if slot >= code.len() {
                        break 'f false;
                    }
                    pc = slot;
                    true
                }
                OP_JUMP_IF_FALSE | OP_JUMP_IF_TRUE => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(&Value::Bool(b)) = self.stack.last() else {
                        break 'f false;
                    };
                    let jump = b == (op_byte == OP_JUMP_IF_TRUE);
                    if jump && slot >= code.len() {
                        break 'f false;
                    }
                    self.stack.pop();
                    if jump {
                        pc = slot;
                    }
                    true
                }
                OP_ADD_I | OP_SUB_I | OP_MUL_I | OP_DIV_I | OP_REM_I | OP_LT_I | OP_LE_I => 'f: {
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., Value::Int(a), Value::Int(b)] = *self.stack.as_slice() else {
                        break 'f false;
                    };
                    let r = match op_byte {
                        OP_ADD_I => a.checked_add(b).map(Value::Int),
                        OP_SUB_I => a.checked_sub(b).map(Value::Int),
                        OP_MUL_I => a.checked_mul(b).map(Value::Int),
                        OP_DIV_I => a.checked_div(b).map(Value::Int),
                        OP_REM_I if b != 0 => Some(Value::Int(a.checked_rem(b).unwrap_or(0))),
                        OP_LT_I => Some(Value::Bool(a < b)),
                        OP_LE_I => Some(Value::Bool(a <= b)),
                        _ => None,
                    };
                    let Some(r) = r else {
                        break 'f false;
                    };
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = r;
                    }
                    true
                }
                OP_NEG_I => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(top) = self.stack.last_mut() else {
                        break 'f false;
                    };
                    let Value::Int(a) = *top else {
                        break 'f false;
                    };
                    let Some(r) = a.checked_neg() else {
                        break 'f false;
                    };
                    *top = Value::Int(r);
                    true
                }
                OP_NOT => 'f: {
                    if self.stack.len() <= stack_base {
                        break 'f false;
                    }
                    let Some(top) = self.stack.last_mut() else {
                        break 'f false;
                    };
                    let Value::Bool(b) = *top else {
                        break 'f false;
                    };
                    *top = Value::Bool(!b);
                    true
                }
                OP_EQ => 'f: {
                    // Structural equality charges 1 fuel per visited pair against the limit.
                    if used >= limit {
                        break 'f false;
                    }
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let eq = match *self.stack.as_slice() {
                        [.., Value::Int(a), Value::Int(b)] => a == b,
                        [.., Value::Bool(a), Value::Bool(b)] => a == b,
                        _ => break 'f false,
                    };
                    used = used.wrapping_add(1);
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = Value::Bool(eq);
                    }
                    true
                }
                OP_LIST_GET => 'f: {
                    if self.stack.len() < stack_base.saturating_add(2) {
                        break 'f false;
                    }
                    let [.., list @ Value::HeapRef(list_idx), Value::Int(i)] =
                        *self.stack.as_slice()
                    else {
                        break 'f false;
                    };
                    let Ok(HeapObj::List(items)) = self.heap.get(list_idx) else {
                        break 'f false;
                    };
                    let Some(&v) = checked_index(i, items.len()).and_then(|i| items.get(i)) else {
                        break 'f false;
                    };
                    if v.is_heap() && self.heap.retain(v).is_err() {
                        break 'f false;
                    }
                    self.stack.pop();
                    if let Some(top) = self.stack.last_mut() {
                        *top = v;
                    }
                    self.heap.release(list);
                    true
                }
                OP_LIST_SET => 'f: {
                    if self.stack.len() < stack_base.saturating_add(3) {
                        break 'f false;
                    }
                    let [.., Value::HeapRef(list_idx), Value::Int(i), val] = *self.stack.as_slice()
                    else {
                        break 'f false;
                    };
                    let Some(items) = self.heap.unique_list_mut(list_idx) else {
                        break 'f false;
                    };
                    let Some(dst) = checked_index(i, items.len()).and_then(|i| items.get_mut(i))
                    else {
                        break 'f false;
                    };
                    let old = mem::replace(dst, val);
                    self.stack.pop();
                    self.stack.pop();
                    if old.is_heap() {
                        self.heap.release(old);
                    }
                    true
                }
                OP_CALL => 'f: {
                    let Some(func) = program.funcs.get(slot) else {
                        break 'f false;
                    };
                    let argc = func.sig.params.len();
                    let Some(args_start) = self
                        .stack
                        .len()
                        .checked_sub(argc)
                        .filter(|&s| s >= stack_base)
                    else {
                        break 'f false;
                    };
                    if u32::try_from(self.frames.len()).unwrap_or(u32::MAX) >= self.max_depth {
                        break 'f false;
                    }
                    let Ok(layout) = layout_of(program, func, argc) else {
                        break 'f false;
                    };
                    let extra = alloc_fuel(layout.bytes);
                    if limit.saturating_sub(used) < extra
                        || self.heap.meter.reserve_mem(layout.bytes).is_err()
                    {
                        break 'f false;
                    }
                    used = used.wrapping_add(extra);
                    if let Some(f) = self.frames.last_mut() {
                        f.pc = u32::try_from(pc).unwrap_or(u32::MAX);
                        f.last_pc = u32::try_from(last_pc).unwrap_or(u32::MAX);
                    }
                    let new_locals_base = self.locals.len();
                    if let Some(args) = self.stack.get(args_start..) {
                        self.locals.extend_from_slice(args);
                    }
                    self.stack.truncate(args_start);
                    self.locals.resize(
                        new_locals_base.saturating_add(layout.local_count),
                        Value::Unit,
                    );
                    self.frames.push(Frame {
                        func_idx: operand,
                        pc: 0,
                        last_pc: 0,
                        code_start: layout.code_start,
                        code_len: layout.code_len,
                        locals_base: new_locals_base,
                        local_count: layout.local_count,
                        stack_base: args_start,
                        max_stack: layout.max_stack,
                        bytes: layout.bytes,
                    });
                    load_frame!();
                    true
                }
                OP_RET => 'f: {
                    // Only a nested frame returns here; the root return exports its value.
                    let Some(parent) = self
                        .frames
                        .len()
                        .checked_sub(2)
                        .and_then(|i| self.frames.get(i))
                    else {
                        break 'f false;
                    };
                    // The result lands where the callee's operand segment began.
                    if self.stack.len() <= stack_base
                        || stack_base >= parent.stack_base.saturating_add(parent.max_stack)
                    {
                        break 'f false;
                    }
                    let Some(r) = self.stack.pop() else {
                        break 'f false;
                    };
                    self.frames.pop();
                    while self.stack.len() > stack_base {
                        if let Some(v) = self.stack.pop()
                            && v.is_heap()
                        {
                            self.heap.release(v);
                        }
                    }
                    while self.locals.len() > locals_base {
                        if let Some(v) = self.locals.pop()
                            && v.is_heap()
                        {
                            self.heap.release(v);
                        }
                    }
                    self.heap.meter.release_mem(frame_bytes);
                    self.stack.push(r);
                    load_frame!();
                    true
                }
                _ => false,
            };
            if handled {
                continue;
            }
            let Some(op) = Op::from_byte(op_byte) else {
                // Decoding fails before the instruction is charged.
                used = used.wrapping_sub(1);
                fail!(TrapKind::BadBytecode);
            };
            flush!();
            match self.step(op, operand, host)? {
                Flow::Continue => {}
                flow => return Ok(flow),
            }
            used = self.heap.meter.fuel_used();
            load_frame!();
        }
    }

    /// Complete a deferred host call: charge the host's fuel, then import its reply.
    fn provide(
        &mut self,
        extern_idx: u32,
        reply: Result<HostValue, HostError>,
        host_fuel: u64,
    ) -> Result<(), Fault> {
        let program = self.program;
        let ext = program
            .externs
            .get(to_usize(extern_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.meter.charge_fuel(host_fuel)?;
        let hv = reply.map_err(|e| Fault {
            kind: TrapKind::HostError,
            message: Some(e.message),
        })?;
        let v = import_host_value(&hv, &ext.sig.ret, program, self.heap)?;
        self.push(v)?;
        Ok(())
    }

    #[allow(clippy::too_many_lines)] // one flat arm per opcode keeps dispatch auditable
    fn step(&mut self, op: Op, operand: u32, host: &mut dyn Host) -> Result<Flow, Fault> {
        match op {
            Op::Nop => {}
            Op::Unit => self.push(Value::Unit)?,
            Op::True => self.push(Value::Bool(true))?,
            Op::False => self.push(Value::Bool(false))?,
            Op::Const => self.op_const(operand)?,
            Op::Pop => {
                let v = self.pop()?;
                self.heap.release(v);
            }
            Op::Dup => {
                let v = self.peek(0)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::Load => {
                let v = *self.local_mut(operand)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::Store => {
                let v = self.pop()?;
                match self.local_mut(operand) {
                    Ok(slot) => {
                        let old = mem::replace(slot, v);
                        self.heap.release(old);
                    }
                    Err(kind) => {
                        self.heap.release(v);
                        return Err(kind.into());
                    }
                }
            }
            Op::Take => {
                let old = mem::replace(self.local_mut(operand)?, Value::Unit);
                self.push(old)?;
            }
            Op::Jump => self.jump(operand)?,
            Op::JumpIfFalse => {
                if !self.pop_bool()? {
                    self.jump(operand)?;
                }
            }
            Op::JumpIfTrue => {
                if self.pop_bool()? {
                    self.jump(operand)?;
                }
            }
            Op::Call => self.op_call(operand)?,
            Op::CallHost => return self.op_call_host(operand, host),
            Op::Builtin => self.op_builtin(operand)?,
            Op::Ret => return self.op_ret(),
            Op::Trap => {
                return Err(TrapKind::from_code(operand)
                    .unwrap_or(TrapKind::BadBytecode)
                    .into());
            }
            Op::AddI | Op::SubI | Op::MulI | Op::DivI | Op::RemI => {
                let b = self.pop_int()?;
                let a = self.pop_int()?;
                let r = int_binop(op, a, b)?;
                self.push(Value::Int(r))?;
            }
            Op::NegI => {
                let a = self.pop_int()?;
                let r = a.checked_neg().ok_or(TrapKind::IntegerOverflow)?;
                self.push(Value::Int(r))?;
            }
            Op::LtI | Op::LeI => {
                let b = self.pop_int()?;
                let a = self.pop_int()?;
                let r = if op == Op::LtI { a < b } else { a <= b };
                self.push(Value::Bool(r))?;
            }
            Op::AddF | Op::SubF | Op::MulF | Op::DivF => {
                let b = self.pop_float()?;
                let a = self.pop_float()?;
                let r = match op {
                    Op::AddF => a + b,
                    Op::SubF => a - b,
                    Op::MulF => a * b,
                    _ => a / b,
                };
                self.push(Value::Float(canonicalize_float(r)?))?;
            }
            Op::NegF => {
                let a = self.pop_float()?;
                self.push(Value::Float(canonicalize_float(-a)?))?;
            }
            Op::LtF | Op::LeF => {
                let b = self.pop_float()?;
                let a = self.pop_float()?;
                let r = if op == Op::LtF { a < b } else { a <= b };
                self.push(Value::Bool(r))?;
            }
            Op::Not => {
                let b = self.pop_bool()?;
                self.push(Value::Bool(!b))?;
            }
            Op::Eq => self.op_eq()?,
            Op::LtS | Op::LeS => self.op_str_cmp(op == Op::LtS)?,
            Op::Concat => self.op_concat(operand)?,
            Op::ToDisplay => self.op_to_display()?,
            Op::MakeRecord => self.op_make_record(operand)?,
            Op::FieldGet => self.op_field_get(operand)?,
            Op::FieldSet => self.op_field_set(operand)?,
            Op::FieldTake => self.op_field_take(operand)?,
            Op::MakeVariant => self.op_make_variant(operand)?,
            Op::IsVariant => {
                let (_, tag) = variant_tag(self.heap, self.peek(0)?)?;
                self.push(Value::Bool(u32::from(tag) == operand))?;
            }
            Op::VariantGet => {
                let fields = variant_fields(self.heap, self.peek(0)?)?;
                let v = *fields
                    .get(to_usize(operand)?)
                    .ok_or(TrapKind::BadBytecode)?;
                self.heap.retain(v)?;
                self.push(v)?;
            }
            Op::MakeList => self.op_make_list(operand)?,
            Op::ListLen => {
                let list = self.peek(0)?;
                let len = int_value(list_items(self.heap, list)?.len())?;
                self.discard(1)?;
                self.push(len)?;
            }
            Op::ListGet => self.op_list_get()?,
            Op::ListSet => self.op_list_set()?,
            Op::ListTake => self.op_list_take()?,
            Op::ListPush => self.op_list_push()?,
            Op::ListPop => self.op_list_pop()?,
            Op::MakeMap => self.op_make_map(operand)?,
            Op::MapLen => {
                let map = self.peek(0)?;
                let len = int_value(map_entries(self.heap, map)?.len())?;
                self.discard(1)?;
                self.push(len)?;
            }
            Op::MapGet => self.op_map_get()?,
            Op::MapInsert => self.op_map_insert()?,
            Op::MapTake => self.op_map_take()?,
            Op::MapRemove => self.op_map_remove()?,
            Op::MapEntryAt => self.op_map_entry_at()?,
            Op::AssertEq => self.op_assert_eq()?,
            Op::JsonDecode => self.op_json_decode(operand)?,
            Op::JsonEncode => self.op_json_encode(operand)?,
        }
        Ok(Flow::Continue)
    }

    fn jump(&mut self, target: u32) -> Result<(), TrapKind> {
        let frame = self.frames.last_mut().ok_or(TrapKind::BadBytecode)?;
        if target >= frame.code_len {
            return bad();
        }
        frame.pc = target;
        Ok(())
    }

    fn op_const(&mut self, idx: u32) -> Result<(), TrapKind> {
        let program = self.program;
        let v = match program.consts.get(to_usize(idx)?) {
            Some(ConstValue::Int(n)) => Value::Int(*n),
            Some(ConstValue::Float(f)) => Value::Float(canonicalize_float(*f)?),
            Some(ConstValue::String(id)) => {
                if to_usize(*id)? >= program.strings.len() {
                    return bad();
                }
                Value::ConstStr(*id)
            }
            None => return bad(),
        };
        self.push(v)
    }

    fn op_call(&mut self, func_idx: u32) -> Result<(), TrapKind> {
        let func = self
            .program
            .funcs
            .get(to_usize(func_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        let argc = func.sig.params.len();
        self.require(argc)?;
        self.check_depth()?;
        self.enter(func_idx, argc, true)
    }

    fn op_call_host(&mut self, extern_idx: u32, host: &mut dyn Host) -> Result<Flow, Fault> {
        let program = self.program;
        let ext = program
            .externs
            .get(to_usize(extern_idx)?)
            .ok_or(TrapKind::BadBytecode)?;
        let params = &ext.sig.params;
        let arg_count = params.len();
        let mut total = 0u64;
        let mut complete = true;
        for (&v, ty) in self.top_values(arg_count)?.iter().zip(params) {
            if !measure_export(v, ty, program, self.heap, &mut total)? {
                complete = false;
                break;
            }
        }
        self.heap
            .meter
            .charge_fuel(1u64.saturating_add(work_fuel(total)))?;
        if !complete {
            return Err(TrapKind::OutOfFuel.into());
        }
        let mut host_args = Vec::with_capacity(arg_count);
        for (&v, ty) in self.top_values(arg_count)?.iter().zip(params) {
            host_args.push(export_uncharged(v, ty, program, self.heap)?);
        }
        self.discard(arg_count)?;
        let mut ctx = HostCtx::new(&mut self.heap.meter);
        let result = host.call_step(extern_idx, &host_args, &mut ctx);
        let exhausted = ctx.fuel_exhausted();
        if exhausted {
            return Err(TrapKind::OutOfFuel.into());
        }
        let reply = result.map_err(|e| Fault {
            kind: TrapKind::HostError,
            message: Some(e.message),
        })?;
        let hv = match reply {
            HostReply::Value(hv) => hv,
            HostReply::Pending => {
                return Ok(Flow::Pending(PendingCall {
                    extern_idx,
                    args: host_args,
                }));
            }
        };
        drop(host_args);
        let v = import_host_value(&hv, &ext.sig.ret, program, self.heap)?;
        self.push(v)?;
        Ok(Flow::Continue)
    }

    fn op_builtin(&mut self, id: u32) -> Result<(), TrapKind> {
        let builtin = BuiltinId::from_id(id).ok_or(TrapKind::BadBytecode)?;
        let n = to_usize(builtin.arity())?;
        let mut buf = [Value::Unit; 3];
        let dest = buf.get_mut(..n).ok_or(TrapKind::BadBytecode)?;
        dest.copy_from_slice(self.top_values(n)?);
        self.forget(n)?;
        let args = buf.get(..n).ok_or(TrapKind::BadBytecode)?;
        let r = builtins::call_builtin(builtin, self.program, self.heap, args)?;
        self.push(r)
    }

    fn op_ret(&mut self) -> Result<Flow, Fault> {
        let func_idx = self.frame()?.func_idx;
        let r = self.pop()?;
        if self.frames.len() > 1 {
            self.leave_frame();
            self.push(r)?;
            return Ok(Flow::Continue);
        }
        let program = self.program;
        let exported = match program.funcs.get(to_usize(func_idx)?) {
            Some(func) => export_host_value(r, &func.sig.ret, program, self.heap),
            None => bad(),
        };
        self.heap.release(r);
        let value = exported?;
        self.leave_frame();
        if self.heap.live_objects() != 0 || self.heap.live_bytes() != 0 {
            return Err(Fault {
                kind: TrapKind::BadBytecode,
                message: Some(String::from(
                    "arena not empty after the root frame returned",
                )),
            });
        }
        Ok(Flow::Done(value))
    }

    fn op_assert_eq(&mut self) -> Result<(), Fault> {
        let right = self.peek(0)?;
        let left = self.peek(1)?;
        let eq = values_equal(self.heap, self.program, left, right)?;
        self.discard(2)?;
        if eq {
            Ok(())
        } else {
            Err(Fault {
                kind: TrapKind::AssertionFailed,
                message: Some(String::from("assertion failed: left != right")),
            })
        }
    }

    fn type_ref(&self, idx: u32) -> Result<&'a morrow_core::TypeRef, TrapKind> {
        self.program
            .type_refs
            .get(to_usize(idx)?)
            .ok_or(TrapKind::BadBytecode)
    }

    fn op_json_decode(&mut self, type_ref_idx: u32) -> Result<(), TrapKind> {
        let ty = self.type_ref(type_ref_idx)?;
        let input = self.peek(0)?;
        let result = json_codec::decode(self.program, self.heap, input, ty)?;
        self.forget(1)?;
        self.heap.release(input);
        self.push(result)
    }

    fn op_json_encode(&mut self, type_ref_idx: u32) -> Result<(), TrapKind> {
        let ty = self.type_ref(type_ref_idx)?;
        let value = self.peek(0)?;
        let out = json_codec::encode(self.program, self.heap, value, ty)?;
        self.forget(1)?;
        self.heap.release(value);
        self.push(out)
    }

    fn op_eq(&mut self) -> Result<(), TrapKind> {
        let b = self.peek(0)?;
        let a = self.peek(1)?;
        let eq = values_equal(self.heap, self.program, a, b)?;
        self.discard(2)?;
        self.push(Value::Bool(eq))
    }

    fn op_str_cmp(&mut self, strict: bool) -> Result<(), TrapKind> {
        let rhs = self.peek(0)?;
        let lhs = self.peek(1)?;
        let min =
            str_len(self.heap, self.program, lhs)?.min(str_len(self.heap, self.program, rhs)?);
        self.heap.meter.charge_fuel(work_fuel(len_u64(min)))?;
        let lhs_bytes = self.heap.str_ref(lhs, self.program)?.as_bytes();
        let rhs_bytes = self.heap.str_ref(rhs, self.program)?.as_bytes();
        let r = if strict {
            lhs_bytes < rhs_bytes
        } else {
            lhs_bytes <= rhs_bytes
        };
        self.discard(2)?;
        self.push(Value::Bool(r))
    }

    fn op_concat(&mut self, count: u32) -> Result<(), TrapKind> {
        let n = to_usize(count)?;
        let parts = self.top_values(n)?;
        let mut total = 0usize;
        for &part in parts {
            total = total
                .checked_add(str_len(self.heap, self.program, part)?)
                .ok_or(TrapKind::OutOfMemory)?;
        }
        ensure_alloc(self.heap, string_logical_bytes(len_u64(total)))?;
        let mut out = String::with_capacity(total);
        for &part in self.top_values(n)? {
            out.push_str(self.heap.str_ref(part, self.program)?);
        }
        let v = self.heap.alloc_string(out)?;
        if let Err(kind) = self.discard(n) {
            self.heap.release(v);
            return Err(kind);
        }
        self.push(v)
    }

    fn op_to_display(&mut self) -> Result<(), TrapKind> {
        let text = match self.peek(0)? {
            Value::Int(n) => alloc::format!("{n}"),
            Value::Bool(b) => String::from(if b { "true" } else { "false" }),
            Value::Float(f) => format_float_canonical(f),
            v @ (Value::ConstStr(_) | Value::HeapRef(_)) => {
                // Strings pass through unchanged; anything else on the heap is malformed.
                self.heap.str_ref(v, self.program)?;
                return Ok(());
            }
            _ => return bad(),
        };
        ensure_alloc(self.heap, string_logical_bytes(len_u64(text.len())))?;
        let v = self.heap.alloc_string(text)?;
        self.forget(1)?;
        self.push(v)
    }

    /// Allocate an object whose children are the top `n` stack values. The values stay on
    /// the stack (and owned by it) until the allocation succeeds.
    fn alloc_from_stack(
        &mut self,
        n: usize,
        build: impl FnOnce(Vec<Value>) -> HeapObj,
    ) -> Result<(), TrapKind> {
        let items = self.top_values(n)?.to_vec();
        let obj = build(items);
        ensure_alloc(self.heap, obj.logical_bytes())?;
        let v = self.heap.alloc(obj)?;
        self.forget(n)?;
        self.push(v)
    }

    fn op_make_record(&mut self, type_id: u32) -> Result<(), TrapKind> {
        let tid = u16::try_from(type_id).map_err(|_| TrapKind::BadBytecode)?;
        let Some(TypeDef::Record { fields, .. }) = self.program.types.get(TypeId(tid)) else {
            return bad();
        };
        self.alloc_from_stack(fields.len(), |fields| HeapObj::Record {
            type_id: tid,
            fields,
        })
    }

    fn op_field_get(&mut self, field: u32) -> Result<(), TrapKind> {
        let rec = self.peek(0)?;
        let v = *record_fields(self.heap, rec)?
            .get(to_usize(field)?)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(1)?;
        self.heap.release(rec);
        self.push(v)
    }

    /// Make the container `n` slots below the top unique (COW) and update that slot.
    fn unique_at(&mut self, n: usize) -> Result<u32, TrapKind> {
        let v = self.peek(n)?;
        let idx = self.heap.make_unique(v)?;
        self.set_peek(n, Value::HeapRef(idx))?;
        Ok(idx)
    }

    fn op_field_set(&mut self, field: u32) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        let field = to_usize(field)?;
        if field >= record_fields(self.heap, self.peek(1)?)?.len() {
            return bad();
        }
        let idx = self.unique_at(1)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Record { fields, .. } => fields
                .get_mut(field)
                .map(|slot| mem::replace(slot, val))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.forget(1)?;
        self.heap.release(old);
        Ok(())
    }

    fn op_field_take(&mut self, field: u32) -> Result<(), TrapKind> {
        let field = to_usize(field)?;
        if field >= record_fields(self.heap, self.peek(0)?)?.len() {
            return bad();
        }
        let idx = self.unique_at(0)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Record { fields, .. } => fields
                .get_mut(field)
                .map(|slot| mem::replace(slot, Value::Unit))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.push(old)
    }

    fn variant_arity(&self, type_id: u16, variant_idx: u8) -> Result<usize, TrapKind> {
        match (type_id, variant_idx) {
            (t, 0) if t == OPTION_TYPE_ID.0 => Ok(0),
            (t, 1) if t == OPTION_TYPE_ID.0 => Ok(1),
            (t, 0 | 1) if t == RESULT_TYPE_ID.0 => Ok(1),
            _ => match self.program.types.get(TypeId(type_id)) {
                Some(TypeDef::Enum { variants, .. }) => variants
                    .get(usize::from(variant_idx))
                    .map(|v| v.payload.len())
                    .ok_or(TrapKind::BadBytecode),
                _ => bad(),
            },
        }
    }

    fn op_make_variant(&mut self, packed: u32) -> Result<(), TrapKind> {
        let (type_id, variant_idx) = unpack_variant(packed).ok_or(TrapKind::BadBytecode)?;
        let arity = self.variant_arity(type_id, variant_idx)?;
        if arity == 0 {
            return self.push(Value::EmptyVariant {
                type_id,
                variant_idx,
            });
        }
        self.alloc_from_stack(arity, |fields| HeapObj::Variant {
            type_id,
            variant_idx,
            fields,
        })
    }

    fn op_make_list(&mut self, count: u32) -> Result<(), TrapKind> {
        let n = to_usize(count)?;
        self.alloc_from_stack(n, HeapObj::List)
    }

    /// Bounds-checked list index for the list `list_depth` slots below an `Int` index on top.
    fn list_index(&self, list_depth: usize, idx_depth: usize) -> Result<usize, TrapKind> {
        let idx = self.peek_int(idx_depth)?;
        let len = list_items(self.heap, self.peek(list_depth)?)?.len();
        checked_index(idx, len).ok_or(TrapKind::IndexOutOfBounds)
    }

    fn op_list_get(&mut self) -> Result<(), TrapKind> {
        let i = self.list_index(1, 0)?;
        let list = self.peek(1)?;
        let v = *list_items(self.heap, list)?
            .get(i)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(2)?;
        self.heap.release(list);
        self.push(v)
    }

    fn swap_list_elem(&mut self, idx: u32, i: usize, val: Value) -> Result<Value, TrapKind> {
        self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::List(items) => items
                .get_mut(i)
                .map(|slot| mem::replace(slot, val))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })
    }

    fn op_list_set(&mut self) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        let i = self.list_index(2, 1)?;
        let idx = self.unique_at(2)?;
        let old = self.swap_list_elem(idx, i, val)?;
        self.forget(2)?;
        self.heap.release(old);
        Ok(())
    }

    fn op_list_take(&mut self) -> Result<(), TrapKind> {
        let i = self.list_index(1, 0)?;
        let idx = self.unique_at(1)?;
        let old = self.swap_list_elem(idx, i, Value::Unit)?;
        self.forget(1)?;
        self.push(old)
    }

    fn op_list_push(&mut self) -> Result<(), TrapKind> {
        let val = self.peek(0)?;
        list_items(self.heap, self.peek(1)?)?;
        let idx = self.unique_at(1)?;
        let growth = i64::try_from(list_logical_bytes(1).saturating_sub(list_logical_bytes(0)))
            .map_err(|_| TrapKind::OutOfMemory)?;
        self.heap.mutate_unique(idx, growth, |obj| match obj {
            HeapObj::List(items) => {
                items.push(val);
                Ok(())
            }
            _ => bad(),
        })?;
        self.forget(1)
    }

    fn op_list_pop(&mut self) -> Result<(), TrapKind> {
        list_items(self.heap, self.peek(0)?)?;
        let idx = self.unique_at(0)?;
        let Some(&last) = list_items(self.heap, Value::HeapRef(idx))?.last() else {
            return self.push(none());
        };
        // Allocate the `Some` wrapper before shrinking the list (outputs before inputs).
        let opt = some_owned_borrowed(self.heap, last)?;
        self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::List(items) => items.pop().map(drop).ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.push(opt)
    }

    fn op_make_map(&mut self, pair_count: u32) -> Result<(), TrapKind> {
        let n = to_usize(pair_count)?
            .checked_mul(2)
            .ok_or(TrapKind::BadBytecode)?;
        let flat = self.top_values(n)?;
        let mut entries: Vec<(Value, Value)> = Vec::new();
        let mut losers: Vec<Value> = Vec::new();
        let (pairs, rest) = flat.as_chunks::<2>();
        if !rest.is_empty() {
            return bad();
        }
        for &[k, v] in pairs {
            match search_entries(self.heap, self.program, &entries, k)? {
                Ok(pos) => {
                    let slot = entries.get_mut(pos).ok_or(TrapKind::BadBytecode)?;
                    let (old_k, old_v) = mem::replace(slot, (k, v));
                    losers.push(old_k);
                    losers.push(old_v);
                }
                Err(pos) => {
                    // Validate the key type even for the first entry.
                    key_cmp(self.heap, self.program, k, k)?;
                    entries.insert(pos, (k, v));
                }
            }
        }
        let obj = HeapObj::Map(entries);
        ensure_alloc(self.heap, obj.logical_bytes())?;
        let m = self.heap.alloc(obj)?;
        self.forget(n)?;
        for loser in losers {
            self.heap.release(loser);
        }
        self.push(m)
    }

    /// Charge a map lookup/mutation for the map `map_depth` below and key `key_depth` below.
    fn map_charge(
        &mut self,
        map_depth: usize,
        key_depth: usize,
        mutate: bool,
    ) -> Result<(), TrapKind> {
        let key = self.peek(key_depth)?;
        let len = len_u64(map_entries(self.heap, self.peek(map_depth)?)?.len());
        let key_bytes = key_fuel_bytes(self.heap, self.program, key)?;
        let fuel = if mutate {
            map_mutate_fuel(len, key_bytes)
        } else {
            map_lookup_fuel(len, key_bytes)
        };
        self.heap.meter.charge_fuel(fuel)
    }

    fn map_find(&self, map: Value, key: Value) -> Result<Result<usize, usize>, TrapKind> {
        let entries = map_entries(self.heap, map)?;
        search_entries(self.heap, self.program, entries, key)
    }

    fn op_map_get(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, false)?;
        let key = self.peek(0)?;
        let map = self.peek(1)?;
        let pos = self
            .map_find(map, key)?
            .map_err(|_| TrapKind::KeyNotFound)?;
        let (_, v) = *map_entries(self.heap, map)?
            .get(pos)
            .ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(v)?;
        self.forget(2)?;
        self.heap.release(key);
        self.heap.release(map);
        self.push(v)
    }

    fn op_map_insert(&mut self) -> Result<(), TrapKind> {
        self.map_charge(2, 1, true)?;
        let val = self.peek(0)?;
        let key = self.peek(1)?;
        let idx = self.unique_at(2)?;
        match self.map_find(Value::HeapRef(idx), key)? {
            Ok(pos) => {
                let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
                    HeapObj::Map(entries) => entries
                        .get_mut(pos)
                        .map(|slot| mem::replace(&mut slot.1, val))
                        .ok_or(TrapKind::BadBytecode),
                    _ => bad(),
                })?;
                self.forget(2)?;
                // The existing key stays; the duplicate key from the stack is dropped.
                self.heap.release(key);
                self.heap.release(old);
            }
            Err(pos) => {
                let growth =
                    i64::try_from(map_logical_bytes(1).saturating_sub(map_logical_bytes(0)))
                        .map_err(|_| TrapKind::OutOfMemory)?;
                self.heap.mutate_unique(idx, growth, |obj| match obj {
                    HeapObj::Map(entries) if pos <= entries.len() => {
                        entries.insert(pos, (key, val));
                        Ok(())
                    }
                    _ => bad(),
                })?;
                self.forget(2)?;
            }
        }
        Ok(())
    }

    fn op_map_take(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, false)?;
        let key = self.peek(0)?;
        let pos = self
            .map_find(self.peek(1)?, key)?
            .map_err(|_| TrapKind::KeyNotFound)?;
        let idx = self.unique_at(1)?;
        let old = self.heap.mutate_unique(idx, 0, |obj| match obj {
            HeapObj::Map(entries) => entries
                .get_mut(pos)
                .map(|slot| mem::replace(&mut slot.1, Value::Unit))
                .ok_or(TrapKind::BadBytecode),
            _ => bad(),
        })?;
        self.forget(1)?;
        self.heap.release(key);
        self.push(old)
    }

    fn op_map_remove(&mut self) -> Result<(), TrapKind> {
        self.map_charge(1, 0, true)?;
        let key = self.peek(0)?;
        let idx = self.unique_at(1)?;
        let opt = match self.map_find(Value::HeapRef(idx), key)? {
            Ok(pos) => {
                let (_, v) = *map_entries(self.heap, Value::HeapRef(idx))?
                    .get(pos)
                    .ok_or(TrapKind::BadBytecode)?;
                // Allocate the `Some` wrapper before shrinking the map (outputs before inputs).
                let opt = some_owned_borrowed(self.heap, v)?;
                let removed_key = self.heap.mutate_unique(idx, 0, |obj| match obj {
                    HeapObj::Map(entries) if pos < entries.len() => Ok(entries.remove(pos).0),
                    _ => bad(),
                })?;
                self.heap.release(removed_key);
                opt
            }
            Err(_) => none(),
        };
        self.forget(1)?;
        self.heap.release(key);
        self.push(opt)
    }

    fn op_map_entry_at(&mut self) -> Result<(), TrapKind> {
        let idx = self.peek_int(0)?;
        let map = self.peek(1)?;
        let entries = map_entries(self.heap, map)?;
        let i = checked_index(idx, entries.len()).ok_or(TrapKind::IndexOutOfBounds)?;
        let (k, v) = *entries.get(i).ok_or(TrapKind::BadBytecode)?;
        self.heap.retain(k)?;
        if let Err(kind) = self.heap.retain(v) {
            self.heap.release(k);
            return Err(kind);
        }
        self.forget(2)?;
        self.heap.release(map);
        // The two pushes reuse the slots just vacated, so neither can overflow.
        self.push(k)?;
        self.push(v)
    }
}

/// `Some(v)` where `v` is still owned by a container that is about to give it up. On
/// failure nothing changes because the wrapper never took ownership.
fn some_owned_borrowed(heap: &mut Heap, v: Value) -> Result<Value, TrapKind> {
    heap.retain(v)?;
    match some_owned(heap, v) {
        Ok(opt) => {
            // Ownership moves from the container to the wrapper: drop the extra count.
            heap.release(v);
            Ok(opt)
        }
        // `some_owned` already released the extra count on failure.
        Err(kind) => Err(kind),
    }
}

fn int_binop(op: Op, a: i64, b: i64) -> Result<i64, TrapKind> {
    match op {
        Op::AddI => a.checked_add(b).ok_or(TrapKind::IntegerOverflow),
        Op::SubI => a.checked_sub(b).ok_or(TrapKind::IntegerOverflow),
        Op::MulI => a.checked_mul(b).ok_or(TrapKind::IntegerOverflow),
        Op::DivI => {
            if b == 0 {
                return Err(TrapKind::DivisionByZero);
            }
            a.checked_div(b).ok_or(TrapKind::IntegerOverflow)
        }
        Op::RemI => {
            if b == 0 {
                return Err(TrapKind::DivisionByZero);
            }
            Ok(a.checked_rem(b).unwrap_or(0))
        }
        _ => bad(),
    }
}
