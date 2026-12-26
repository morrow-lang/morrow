//! One entry point, `morrow_entry(*mut Request) -> status`, with no OS or libc calls.
//!
//! The same machine code runs on every OS with this CPU. The host owns the memory, the stack
//! and a lock around each call. A panic or an exhausted arena returns `STOPPED` to the host,
//! which must then discard this copy of the image. See `../README.md`.
#![no_std]
extern crate alloc;

mod arena;
mod wire;

use alloc::{boxed::Box, vec::Vec};
use core::cell::UnsafeCell;
use core::mem::offset_of;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicPtr, Ordering};

use morrow_bytecode::Program;
use morrow_compiler::{CompileOptions, compile_with_builtins};
use morrow_core::{
    CompileLimits, HostError, HostValue, Limits, SourceSet, Trap, diagnostics_to_json,
};
use morrow_vm::{FastPlan, Host, HostCtx, HostReply, Step, Vm};
use wire::{Reader, put, put_str, put_values};

#[global_allocator]
static ARENA: arena::Arena = arena::Arena::new();

/// Single-threaded engine scratch storage; the Go host holds one lock around every entry.
struct Scratch<T>(UnsafeCell<T>);
// SAFETY: the Go host serialises every entry into this mapped copy of the image.
unsafe impl<T> Sync for Scratch<T> {}

impl<T> Scratch<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }
    /// # Safety
    /// Caller must hold the host engine lock and not create overlapping mutable references.
    #[allow(clippy::mut_from_ref)]
    unsafe fn get_mut(&self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

/// Reusable reply buffer, which the host reads before it releases the engine.
static REPLY: Scratch<Vec<u8>> = Scratch::new(Vec::new());
/// Cached idle VM reused across calls so arena/stack/local capacities stay warm.
static SPARE_VM: Scratch<Option<Vm>> = Scratch::new(None);

fn take_vm() -> Vm {
    // SAFETY: serialized by the host lock; no overlapping access.
    unsafe { SPARE_VM.get_mut().take() }.unwrap_or_else(Vm::new)
}

/// A VM keeps its buffers, so only one that stayed within the default memory limit is kept.
fn recycle_vm(mut vm: Vm) {
    if vm.stats().mem_peak > Limits::default().memory_bytes {
        return;
    }
    vm.cancel();
    // SAFETY: serialized by the host lock; no overlapping access.
    let slot = unsafe { SPARE_VM.get_mut() };
    if slot.is_none() {
        *slot = Some(vm);
    }
}

/// The request being served, so that a panic can return to its caller.
static CURRENT: AtomicPtr<Request> = AtomicPtr::new(null_mut());

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    let request = CURRENT.load(Ordering::Relaxed);
    // SAFETY: `morrow_entry` saved its stack pointer and return address in `request`. The
    // host reloads every other register it needs. It never enters this image again, so the
    // abandoned frames and borrows are not observed.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!(
            "mov r12, {request}",
            "mov rsp, [r12 + {stack}]",
            "mov eax, {stopped}",
            "cld",
            "ret",
            request = in(reg) request,
            stack = const offset_of!(Request, entry_stack),
            stopped = const STOPPED,
            options(noreturn),
        )
    }
    // SAFETY: as above.
    #[cfg(target_arch = "aarch64")]
    unsafe {
        core::arch::asm!(
            "mov x20, {request}",
            "ldr x9, [x20, #{stack}]",
            "ldr x30, [x20, #{ret}]",
            "mov sp, x9",
            "mov w0, #{stopped}",
            "ret",
            request = in(reg) request,
            stack = const offset_of!(Request, entry_stack),
            ret = const offset_of!(Request, entry_return),
            stopped = const STOPPED,
            options(noreturn),
        )
    }
}

/// Mirrors `request` in `morrow.go`.
#[repr(C)]
pub struct Request {
    op: u64,
    handle: u64,
    input: *const u8,
    input_len: usize,
    output: *mut u8,
    output_len: usize,
    fuel: u64,
    memory: u64,
    depth: u64,
    /// Registers of the Go caller, which only the host's assembly reads.
    host: [u64; 2],
    /// Written by `morrow_entry` for the panic handler.
    entry_stack: u64,
    entry_return: u64,
    /// Freed bytes the arena holds.
    spare: u64,
}

struct Loaded {
    program: Program,
    plan: FastPlan,
}
struct Run {
    loaded: *const Loaded,
    vm: Vm,
}
struct Defer;
impl Host for Defer {
    fn call(
        &mut self,
        _: u32,
        _: &[HostValue],
        _: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Err(HostError::new("host calls are deferred"))
    }
    fn call_step(
        &mut self,
        _: u32,
        _: &[HostValue],
        _: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        Ok(HostReply::Pending)
    }
}

const OK: u32 = 0;
const YIELDED: u32 = 1;
const HOST_CALL: u32 = 2;
const TRAP: u32 = 3;
const DIAGNOSTICS: u32 = 4;
const BAD_REQUEST: u32 = 5;
const STOPPED: u32 = 6;

impl Request {
    fn reply_with(&mut self, fill: impl FnOnce(&mut Vec<u8>)) {
        // SAFETY: serialized by the host lock; the host copies/decodes before releasing it.
        let buf = unsafe { REPLY.get_mut() };
        buf.clear();
        fill(buf);
        if buf.is_empty() {
            self.output = null_mut();
            self.output_len = 0;
        } else {
            self.output = buf.as_mut_ptr();
            self.output_len = buf.len();
        }
    }
    fn reply_bytes(&mut self, bytes: &[u8]) {
        self.reply_with(|out| out.extend_from_slice(bytes));
    }
    fn trap(&mut self, trap: &Trap) -> u32 {
        self.fuel = trap.stats.fuel_used;
        self.memory = trap.stats.mem_peak;
        self.reply_with(|out| {
            put_str(out, trap.kind.as_str());
            put_str(out, &trap.to_json());
        });
        TRAP
    }
    fn load(&mut self, program: Program) -> u32 {
        let plan = FastPlan::compile(&program);
        self.handle = Box::into_raw(Box::new(Loaded { program, plan })) as u64;
        OK
    }
    fn compile(&mut self, mut r: Reader<'_>) -> Option<u32> {
        let mut sources = SourceSet::new();
        let root = r.str()?;
        for _ in 0..r.u32()? {
            sources.add(r.str()?, r.str()?).ok()?;
        }
        let options = CompileOptions {
            limits: CompileLimits::default(),
            include_tests: false,
        };
        Some(
            match compile_with_builtins(&sources, morrow_std::modules(), root, &options) {
                Ok(program) => {
                    let encoded = morrow_bytecode::encode(&program);
                    self.reply_bytes(&encoded);
                    OK
                }
                Err(diags) => {
                    let _ = morrow_std::install(&mut sources);
                    let json = diagnostics_to_json(&diags, Some(&sources));
                    self.reply_bytes(json.as_bytes());
                    DIAGNOSTICS
                }
            },
        )
    }
    /// Start an export and execute its first fuel slice in one entry. When the run completes
    /// or traps within the first slice, the VM is recycled immediately without boxing `Run`.
    fn call(&mut self, mut r: Reader<'_>) -> Option<u32> {
        let loaded = self.handle as *const Loaded;
        // SAFETY: the host keeps a program alive while its runs exist.
        let loaded_ref = unsafe { &*loaded };
        let slice = r.u64()?;
        let (export, _) = loaded_ref.program.find_export(r.str()?)?;
        let args = r.values(40)?;
        let limits = Limits {
            fuel: self.fuel,
            memory_bytes: self.memory,
            call_depth: u32::try_from(self.depth).ok()?,
        };
        let mut vm = take_vm();
        if let Err(trap) = vm.start(&loaded_ref.program, export, &args, limits) {
            let status = self.trap(&trap);
            recycle_vm(vm);
            return Some(status);
        }
        let step = vm.resume_planned(&loaded_ref.program, &loaded_ref.plan, &mut Defer, slice);
        let stats = vm.stats();
        (self.fuel, self.memory) = (stats.fuel_used, stats.mem_peak);
        Some(match step {
            Ok(Step::Done(done)) => {
                (self.fuel, self.memory) = (done.stats.fuel_used, done.stats.mem_peak);
                self.reply_with(|out| {
                    put_str(out, &done.value.format_canonical());
                    put(out, &done.value);
                });
                recycle_vm(vm);
                OK
            }
            Err(trap) => {
                let status = self.trap(&trap);
                recycle_vm(vm);
                status
            }
            Ok(Step::Yielded) => {
                self.handle = Box::into_raw(Box::new(Run { loaded, vm })) as u64;
                YIELDED
            }
            Ok(Step::HostCall(call)) => {
                self.handle = Box::into_raw(Box::new(Run { loaded, vm })) as u64;
                self.reply_with(|out| {
                    let name = loaded_ref.program.externs.get(call.extern_idx as usize);
                    put_str(out, name.map_or("", |e| &e.qualified_name));
                    put_values(out, &call.args);
                });
                HOST_CALL
            }
        })
    }
    /// Run for about `fuel` more units, then return control to the host. Frees `Run` and
    /// recycles its VM when the run finishes (`OK`) or traps (`TRAP`).
    fn resume(&mut self) -> u32 {
        let run_ptr = self.handle as *mut Run;
        // SAFETY: the handle came from `call` and is live until `resume`/`provide` finishes it or `opFreeRun`.
        let (run, loaded) = unsafe { (&mut *run_ptr, &*(*run_ptr).loaded) };
        let step = run
            .vm
            .resume_planned(&loaded.program, &loaded.plan, &mut Defer, self.fuel);
        let stats = run.vm.stats();
        (self.fuel, self.memory) = (stats.fuel_used, stats.mem_peak);
        match step {
            Ok(Step::Yielded) => YIELDED,
            Ok(Step::Done(done)) => {
                (self.fuel, self.memory) = (done.stats.fuel_used, done.stats.mem_peak);
                self.reply_with(|out| {
                    put_str(out, &done.value.format_canonical());
                    put(out, &done.value);
                });
                // SAFETY: `call` boxed this run; the host drops its handle on `OK`.
                recycle_vm(unsafe { Box::from_raw(run_ptr) }.vm);
                OK
            }
            Ok(Step::HostCall(call)) => {
                self.reply_with(|out| {
                    let name = loaded.program.externs.get(call.extern_idx as usize);
                    put_str(out, name.map_or("", |e| &e.qualified_name));
                    put_values(out, &call.args);
                });
                HOST_CALL
            }
            Err(trap) => {
                let status = self.trap(&trap);
                // SAFETY: `call` boxed this run; the host drops its handle on `TRAP`.
                recycle_vm(unsafe { Box::from_raw(run_ptr) }.vm);
                status
            }
        }
    }
    fn provide(&mut self, mut r: Reader<'_>) -> Option<u32> {
        let run_ptr = self.handle as *mut Run;
        // SAFETY: the handle came from `call`.
        let (run, loaded) = unsafe { (&mut *run_ptr, &*(*run_ptr).loaded) };
        let reply = if r.u8()? == 0 {
            Ok(r.value(40)?)
        } else {
            Err(HostError::new(r.str()?))
        };
        Some(match run.vm.provide(&loaded.program, reply, self.fuel) {
            Ok(()) => OK,
            Err(trap) => {
                let status = self.trap(&trap);
                // SAFETY: `call` boxed this run; the host drops its handle on `TRAP`.
                recycle_vm(unsafe { Box::from_raw(run_ptr) }.vm);
                status
            }
        })
    }
}

/// Save what the panic handler needs to return, then serve the request.
///
/// # Safety
/// `request` must be valid, and the host must hold its lock and be on its private stack.
#[unsafe(naked)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_entry(request: *mut Request) -> u32 {
    #[cfg(target_arch = "x86_64")]
    core::arch::naked_asm!(
        "mov [rdi + {stack}], rsp",
        "jmp {serve}",
        stack = const offset_of!(Request, entry_stack),
        serve = sym serve,
    );
    #[cfg(target_arch = "aarch64")]
    core::arch::naked_asm!(
        "mov x9, sp",
        "str x9, [x0, #{stack}]",
        "str x30, [x0, #{ret}]",
        "b {serve}",
        stack = const offset_of!(Request, entry_stack),
        ret = const offset_of!(Request, entry_return),
        serve = sym serve,
    );
}

/// # Safety
/// As for [`morrow_entry`]. Handles must come from this copy of the image.
unsafe extern "C" fn serve(request: *mut Request) -> u32 {
    CURRENT.store(request, Ordering::Relaxed);
    // SAFETY: the host passes a valid request and does not touch it during the call.
    let q = unsafe { &mut *request };
    let input: &[u8] = if q.input_len == 0 {
        &[]
    } else {
        // SAFETY: the host pins `input_len` readable bytes at `input`.
        unsafe { core::slice::from_raw_parts(q.input, q.input_len) }
    };
    let status = match q.op {
        0 => {
            // SAFETY: the first request hands over the arena before anything allocates.
            unsafe { ARENA.init(q.input as usize, q.input_len) };
            OK
        }
        1 => q.compile(Reader(input)).unwrap_or(BAD_REQUEST),
        2 => q.call(Reader(input)).unwrap_or(BAD_REQUEST),
        3 => q.resume(),
        4 => q.provide(Reader(input)).unwrap_or(BAD_REQUEST),
        5 => {
            // SAFETY: `call` leaked this box when it suspended.
            recycle_vm(unsafe { Box::from_raw(q.handle as *mut Run) }.vm);
            OK
        }
        6 => {
            // SAFETY: `load` leaked this box, and the host has freed its runs.
            drop(unsafe { Box::from_raw(q.handle as *mut Loaded) });
            OK
        }
        7 => morrow_bytecode::decode(input).map_or(BAD_REQUEST, |program| q.load(program)),
        // Tests use this to prove that a panic stays inside the image.
        8 => panic!(),
        _ => BAD_REQUEST,
    };
    // The reply buffer is reused, so it counts as freed too.
    // SAFETY: the host's lock covers this call.
    q.spare = unsafe { ARENA.spare() + REPLY.get_mut().capacity() } as u64;
    status
}
