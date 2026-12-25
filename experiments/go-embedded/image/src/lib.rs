//! One entry point, `morrow_entry(*mut Request) -> status`, with no OS or libc calls.
//!
//! The same machine code runs on every OS with this CPU. The host owns the memory, the stack
//! and a lock around each call. See `../README.md`.
#![no_std]
extern crate alloc;

mod arena;
mod wire;

use alloc::{boxed::Box, string::String, vec::Vec};

use morrow_bytecode::Program;
use morrow_compiler::{CompileOptions, compile_sources_with_options};
use morrow_core::{CompileLimits, HostError, HostValue, Limits, SourceSet, Trap};
use morrow_vm::{FastPlan, Host, HostCtx, HostReply, Step, Vm};
use wire::{Reader, put, put_str, put_values};

#[global_allocator]
static ARENA: arena::Arena = arena::Arena::new();

#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    #[cfg(target_arch = "aarch64")]
    // SAFETY: `brk` stops the process.
    unsafe { core::arch::asm!("brk #1", options(noreturn)) }
    #[cfg(target_arch = "x86_64")]
    // SAFETY: `ud2` stops the process.
    unsafe { core::arch::asm!("ud2", options(noreturn)) }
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
    fn call(&mut self, _: u32, _: &[HostValue], _: &mut HostCtx<'_>) -> Result<HostValue, HostError> {
        Err(HostError::new("host calls are deferred"))
    }
    fn call_step(&mut self, _: u32, _: &[HostValue], _: &mut HostCtx<'_>) -> Result<HostReply, HostError> {
        Ok(HostReply::Pending)
    }
}

const OK: u32 = 0;
const YIELDED: u32 = 1;
const HOST_CALL: u32 = 2;
const TRAP: u32 = 3;
const DIAGNOSTICS: u32 = 4;
const BAD_REQUEST: u32 = 5;

impl Request {
    fn reply(&mut self, bytes: Vec<u8>) {
        let bytes = bytes.into_boxed_slice();
        self.output_len = bytes.len();
        self.output = Box::into_raw(bytes).cast();
    }
    fn trap(&mut self, trap: &Trap) -> u32 {
        self.fuel = trap.stats.fuel_used;
        self.memory = trap.stats.mem_peak;
        let mut out = Vec::new();
        put_str(&mut out, trap.kind.as_str());
        put_str(&mut out, &trap.to_json());
        self.reply(out);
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
        morrow_std::install(&mut sources).ok()?;
        let options = CompileOptions { limits: CompileLimits::default(), include_tests: false };
        Some(match compile_sources_with_options(&sources, root, &options) {
            Ok(program) => self.load(program),
            Err(diags) => {
                let mut out = String::new();
                for d in diags {
                    out.push_str(d.code);
                    out.push_str(": ");
                    out.push_str(&d.message);
                    out.push('\n');
                }
                self.reply(out.into_bytes());
                DIAGNOSTICS
            }
        })
    }
    fn start(&mut self, mut r: Reader<'_>) -> Option<u32> {
        let loaded = self.handle as *const Loaded;
        // SAFETY: the host keeps a program alive while its runs exist.
        let program = unsafe { &(*loaded).program };
        let (export, _) = program.find_export(r.str()?)?;
        let args = r.values(40)?;
        let limits = Limits {
            fuel: self.fuel,
            memory_bytes: self.memory,
            call_depth: u32::try_from(self.depth).ok()?,
        };
        let mut vm = Vm::new();
        if let Err(trap) = vm.start(program, export, &args, limits) {
            return Some(self.trap(&trap));
        }
        self.handle = Box::into_raw(Box::new(Run { loaded, vm })) as u64;
        Some(OK)
    }
    /// Run for about `fuel` more units, then return control to the host.
    fn resume(&mut self) -> u32 {
        // SAFETY: the handle came from `start`.
        let (run, loaded) = unsafe {
            let run = self.handle as *mut Run;
            let loaded = (*run).loaded;
            (&mut *run, &*loaded)
        };
        let step = run.vm.resume_planned(&loaded.program, &loaded.plan, &mut Defer, self.fuel);
        let stats = run.vm.stats();
        (self.fuel, self.memory) = (stats.fuel_used, stats.mem_peak);
        match step {
            Ok(Step::Yielded) => YIELDED,
            Ok(Step::Done(done)) => {
                (self.fuel, self.memory) = (done.stats.fuel_used, done.stats.mem_peak);
                let mut out = Vec::new();
                put_str(&mut out, &done.value.format_canonical());
                put(&mut out, &done.value);
                self.reply(out);
                OK
            }
            Ok(Step::HostCall(call)) => {
                let mut out = Vec::new();
                let name = loaded.program.externs.get(call.extern_idx as usize);
                put_str(&mut out, name.map_or("", |e| &e.qualified_name));
                put_values(&mut out, &call.args);
                self.reply(out);
                HOST_CALL
            }
            Err(trap) => self.trap(&trap),
        }
    }
    fn provide(&mut self, mut r: Reader<'_>) -> Option<u32> {
        // SAFETY: the handle came from `start`.
        let (run, loaded) = unsafe {
            let run = self.handle as *mut Run;
            let loaded = (*run).loaded;
            (&mut *run, &*loaded)
        };
        let reply = if r.u8()? == 0 { Ok(r.value(40)?) } else { Err(HostError::new(r.str()?)) };
        Some(match run.vm.provide(&loaded.program, reply, self.fuel) {
            Ok(()) => OK,
            Err(trap) => self.trap(&trap),
        })
    }
}

/// # Safety
/// `request` must be valid, and the host must hold its lock and be on its private stack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn morrow_entry(request: *mut Request) -> u32 {
    let q = unsafe { &mut *request };
    let input: &[u8] =
        if q.input_len == 0 { &[] } else { unsafe { core::slice::from_raw_parts(q.input, q.input_len) } };
    match q.op {
        0 => {
            unsafe { ARENA.init(q.input as usize, q.input_len) };
            OK
        }
        1 => q.compile(Reader(input)).unwrap_or(BAD_REQUEST),
        2 => q.start(Reader(input)).unwrap_or(BAD_REQUEST),
        3 => q.resume(),
        4 => q.provide(Reader(input)).unwrap_or(BAD_REQUEST),
        5 => {
            let bytes = core::ptr::slice_from_raw_parts_mut(q.output, q.output_len);
            drop(unsafe { Box::from_raw(bytes) });
            OK
        }
        6 => {
            drop(unsafe { Box::from_raw(q.handle as *mut Run) });
            OK
        }
        7 => {
            drop(unsafe { Box::from_raw(q.handle as *mut Loaded) });
            OK
        }
        8 => morrow_bytecode::decode(input).map_or(BAD_REQUEST, |program| q.load(program)),
        9 => {
            let loaded = unsafe { &*(q.handle as *const Loaded) };
            q.reply(morrow_bytecode::encode(&loaded.program));
            OK
        }
        _ => BAD_REQUEST,
    }
}
