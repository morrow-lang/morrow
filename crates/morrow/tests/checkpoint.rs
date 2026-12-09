//! `MRCK` v1 execution checkpoints: round trips through bytes and hostile-input rejection.
//!
//! The tests carry their own small parser and encoder of the documented layout, so each
//! hostile case can forge exactly one field of a genuine checkpoint and re-encode it.

#![cfg(all(feature = "compiler", feature = "snapshot"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::panic,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::unreachable,
    clippy::tuple_array_conversions,
    clippy::assert_is_empty
)]

use std::sync::Arc;

use morrow::{
    CHECKPOINT_HEADER_LEN, CheckpointError, Host, HostCtx, HostError, HostReply, HostValue, Limits,
    Linker, NoopHost, Outcome, PendingCall, Program, RestoredState, Step, Trap, Vm, compile_single,
};

const SOURCE: &str = r#"
record Point {
    x: Int,
    y: Float,
    label: String,
}

enum Shape {
    Dot(Point),
    Blank,
}

extern fn ask(n: Int, tags: List<String>, place: Map<String, Int>, p: Point, s: Option<Shape>) -> Int
extern fn danger() -> Int

fn grow(acc: List<Shape>, i: Int) -> List<Shape> {
    let mut out = acc
    let mut k = 0
    while k < 3 {
        k += 1
    }
    out.push(Shape::Dot(Point(x: i + k, y: 0.5, label: f"p{i}")))
    out
}

fn sneaky() -> Int {
    danger()
}

pub fn other() -> Int {
    sneaky()
}

pub fn main(n: Int) -> Int {
    let shared = [1, 2, 3]
    let alias = shared
    let mut shapes = [Shape::Blank]
    let mut place = ["b": 2, "a": 1]
    let mut total = 0
    for i in 0..n {
        shapes = grow(shapes, i)
        place.insert(f"k{i}", i)
        total += ask(i, ["x", f"t{i}"], place, Point(x: i, y: 1.5, label: "q"), Some(Shape::Blank))
    }
    total + alias.len() + shared.len() + shapes.len()
}
"#;

const LIMITS: Limits = Limits {
    fuel: 200_000,
    memory_bytes: 1 << 20,
    call_depth: 32,
};

fn program() -> Arc<Program> {
    compile_single("ck", SOURCE).unwrap_or_else(|e| panic!("{e}"))
}

fn export(program: &Program, name: &str) -> u32 {
    program.find_export(name).unwrap().0
}

fn reply(args: &[HostValue]) -> HostValue {
    let HostValue::Int(n) = args[0] else {
        panic!("bad args {args:?}")
    };
    let HostValue::Map(place) = &args[2] else {
        panic!("bad args {args:?}")
    };
    HostValue::Int(n * 10 + i64::try_from(place.len()).unwrap())
}

/// Answers `ask` synchronously, or defers every call.
struct TestHost {
    defer: bool,
}

impl Host for TestHost {
    fn call(
        &mut self,
        _extern_idx: u32,
        args: &[HostValue],
        _ctx: &mut HostCtx<'_>,
    ) -> Result<HostValue, HostError> {
        Ok(reply(args))
    }

    fn call_step(
        &mut self,
        extern_idx: u32,
        args: &[HostValue],
        ctx: &mut HostCtx<'_>,
    ) -> Result<HostReply, HostError> {
        if self.defer {
            Ok(HostReply::Pending)
        } else {
            self.call(extern_idx, args, ctx).map(HostReply::Value)
        }
    }
}

fn blocking(program: &Program, n: i64) -> Result<Outcome, Trap> {
    Vm::new().call(
        program,
        &mut TestHost { defer: false },
        export(program, "main"),
        &[HostValue::Int(n)],
        LIMITS,
    )
}

/// Start `main(n)` with a deferring host and resume with `slice` until `stop` accepts the
/// current suspension. Returns the suspended VM and its pending call, if any.
fn suspend_at(
    program: &Program,
    n: i64,
    slice: u64,
    mut stop: impl FnMut(&Vm, Option<&PendingCall>) -> bool,
) -> (Vm, Option<PendingCall>) {
    let mut vm = Vm::new();
    vm.start(
        program,
        export(program, "main"),
        &[HostValue::Int(n)],
        LIMITS,
    )
    .unwrap();
    let mut host = TestHost { defer: true };
    loop {
        match vm.resume(program, &mut host, slice).unwrap() {
            Step::Yielded => {
                if stop(&vm, None) {
                    return (vm, None);
                }
            }
            Step::HostCall(call) => {
                if stop(&vm, Some(&call)) {
                    return (vm, Some(call));
                }
                vm.provide(program, Ok(reply(&call.args)), 0).unwrap();
            }
            Step::Done(_) => panic!("run finished before the wanted suspension"),
        }
    }
}

/// Drive a (possibly restored) run to the end, answering deferred calls.
fn finish(program: &Program, vm: &mut Vm, mut state: RestoredState) -> Result<Outcome, Trap> {
    let mut host = TestHost { defer: true };
    loop {
        if let RestoredState::HostCall(call) = &state {
            vm.provide(program, Ok(reply(&call.args)), 0)?;
        }
        state = match vm.resume(program, &mut host, 7)? {
            Step::Done(outcome) => return Ok(outcome),
            Step::Yielded => RestoredState::Yielded,
            Step::HostCall(call) => RestoredState::HostCall(call),
        };
    }
}

// ---------------------------------------------------------------------------------------
// Test-side codec of the documented layout
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Val {
    Unit,
    Bool(u8),
    Int(i64),
    Float(u64),
    Str(u32),
    Empty(u16, u8),
    Ref(u32),
}

#[derive(Debug, Clone, PartialEq)]
enum Obj {
    Str(Vec<u8>),
    List(Vec<Val>),
    Map(Vec<(Val, Val)>),
    Record(u16, Vec<Val>),
    Variant(u16, u8, Vec<Val>),
}

#[derive(Debug, Clone, PartialEq)]
struct Ck {
    header: Vec<u8>,
    fuel_limit: u64,
    fuel_used: u64,
    mem_limit: u64,
    mem_peak: u64,
    depth_limit: u32,
    export_idx: u32,
    /// `(func_idx, pc, stack_len)`.
    frames: Vec<(u32, u32, u32)>,
    objects: Vec<Obj>,
    /// Per frame: locals then stack values.
    values: Vec<(Vec<Val>, Vec<Val>)>,
    /// Raw pending section (extern index, argument count, encoded arguments).
    pending: Vec<u8>,
}

struct R<'a>(&'a [u8]);

impl R<'_> {
    fn take(&mut self, n: usize) -> Vec<u8> {
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        a.to_vec()
    }
    fn u8(&mut self) -> u8 {
        self.take(1)[0]
    }
    fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.take(2).try_into().unwrap())
    }
    fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.take(4).try_into().unwrap())
    }
    fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.take(8).try_into().unwrap())
    }
    fn val(&mut self) -> Val {
        match self.u8() {
            0 => Val::Unit,
            1 => Val::Bool(self.u8()),
            2 => Val::Int(self.u64() as i64),
            3 => Val::Float(self.u64()),
            4 => Val::Str(self.u32()),
            5 => Val::Empty(self.u16(), self.u8()),
            6 => Val::Ref(self.u32()),
            t => panic!("tag {t}"),
        }
    }
    fn vals(&mut self, n: usize) -> Vec<Val> {
        (0..n).map(|_| self.val()).collect()
    }
}

fn parse(program: &Program, bytes: &[u8]) -> Ck {
    let mut r = R(bytes);
    let header = r.take(CHECKPOINT_HEADER_LEN);
    let fuel_limit = r.u64();
    let fuel_used = r.u64();
    let mem_limit = r.u64();
    let mem_peak = r.u64();
    let depth_limit = r.u32();
    let export_idx = r.u32();
    let frames: Vec<_> = (0..r.u32()).map(|_| (r.u32(), r.u32(), r.u32())).collect();
    let objects = (0..r.u32())
        .map(|_| match r.u8() {
            0 => {
                let n = r.u32() as usize;
                Obj::Str(r.take(n))
            }
            1 => {
                let n = r.u32() as usize;
                Obj::List(r.vals(n))
            }
            2 => {
                let n = r.u32() as usize;
                Obj::Map((0..n).map(|_| (r.val(), r.val())).collect())
            }
            3 => {
                let t = r.u16();
                let n = r.u32() as usize;
                Obj::Record(t, r.vals(n))
            }
            4 => {
                let t = r.u16();
                let v = r.u8();
                let n = r.u32() as usize;
                Obj::Variant(t, v, r.vals(n))
            }
            t => panic!("object tag {t}"),
        })
        .collect();
    let values = frames
        .iter()
        .map(|&(f, _, stack_len)| {
            let locals = program.funcs[f as usize].local_count as usize;
            (r.vals(locals), r.vals(stack_len as usize))
        })
        .collect();
    let pending = r.0.to_vec();
    Ck {
        header,
        fuel_limit,
        fuel_used,
        mem_limit,
        mem_peak,
        depth_limit,
        export_idx,
        frames,
        objects,
        values,
        pending,
    }
}

fn put_val(out: &mut Vec<u8>, v: Val) {
    match v {
        Val::Unit => out.push(0),
        Val::Bool(b) => out.extend([1, b]),
        Val::Int(n) => {
            out.push(2);
            out.extend(n.to_le_bytes());
        }
        Val::Float(bits) => {
            out.push(3);
            out.extend(bits.to_le_bytes());
        }
        Val::Str(i) => {
            out.push(4);
            out.extend(i.to_le_bytes());
        }
        Val::Empty(t, v) => {
            out.push(5);
            out.extend(t.to_le_bytes());
            out.push(v);
        }
        Val::Ref(i) => {
            out.push(6);
            out.extend(i.to_le_bytes());
        }
    }
}

fn put_len(out: &mut Vec<u8>, n: usize) {
    out.extend(u32::try_from(n).unwrap().to_le_bytes());
}

impl Ck {
    fn encode(&self) -> Vec<u8> {
        let mut out = self.header.clone();
        for v in [
            self.fuel_limit,
            self.fuel_used,
            self.mem_limit,
            self.mem_peak,
        ] {
            out.extend(v.to_le_bytes());
        }
        out.extend(self.depth_limit.to_le_bytes());
        out.extend(self.export_idx.to_le_bytes());
        put_len(&mut out, self.frames.len());
        for &(f, pc, n) in &self.frames {
            for v in [f, pc, n] {
                out.extend(v.to_le_bytes());
            }
        }
        put_len(&mut out, self.objects.len());
        for obj in &self.objects {
            match obj {
                Obj::Str(b) => {
                    out.push(0);
                    put_len(&mut out, b.len());
                    out.extend(b);
                }
                Obj::List(vs) => {
                    out.push(1);
                    put_len(&mut out, vs.len());
                    for &v in vs {
                        put_val(&mut out, v);
                    }
                }
                Obj::Map(es) => {
                    out.push(2);
                    put_len(&mut out, es.len());
                    for &(k, v) in es {
                        put_val(&mut out, k);
                        put_val(&mut out, v);
                    }
                }
                Obj::Record(t, vs) => {
                    out.push(3);
                    out.extend(t.to_le_bytes());
                    put_len(&mut out, vs.len());
                    for &v in vs {
                        put_val(&mut out, v);
                    }
                }
                Obj::Variant(t, i, vs) => {
                    out.push(4);
                    out.extend(t.to_le_bytes());
                    out.push(*i);
                    put_len(&mut out, vs.len());
                    for &v in vs {
                        put_val(&mut out, v);
                    }
                }
            }
        }
        for (locals, stack) in &self.values {
            for &v in locals {
                put_val(&mut out, v);
            }
            for &v in stack {
                put_val(&mut out, v);
            }
        }
        out.extend(&self.pending);
        fix_len(&mut out);
        out
    }

    fn set_pending_flag(&mut self, on: bool) {
        let flags = u16::from(on);
        self.header[10..12].copy_from_slice(&flags.to_le_bytes());
    }

    fn find_obj(&self, pred: impl Fn(&Obj) -> bool) -> usize {
        self.objects.iter().position(pred).expect("no such object")
    }

    /// First local or stack slot holding an `Int`.
    fn int_slot(&mut self) -> &mut Val {
        self.values
            .iter_mut()
            .flat_map(|(l, s)| l.iter_mut().chain(s.iter_mut()))
            .find(|v| matches!(v, Val::Int(_)))
            .expect("no Int slot")
    }
}

/// Patch `total_len` to the actual length.
fn fix_len(bytes: &mut [u8]) {
    let len = u32::try_from(bytes.len()).unwrap();
    bytes[12..16].copy_from_slice(&len.to_le_bytes());
}

// ---------------------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------------------

struct Fixture {
    program: Arc<Program>,
    /// Waiting on `ask`, with a rich heap.
    pending: (Vec<u8>, PendingCall),
    /// Yielded inside `grow`, two frames deep.
    nested: Vec<u8>,
}

fn fixture() -> Fixture {
    let program = program();
    let (vm, call) = suspend_at(&program, 4, u64::MAX, |_, call| {
        call.is_some_and(|c| matches!(c.args[0], HostValue::Int(2)))
    });
    let call = call.unwrap();
    let pending = vm.snapshot(&program, Some(&call)).unwrap();
    let (vm, _) = suspend_at(&program, 4, 1, |vm, call| {
        call.is_none()
            && parse(&program, &vm.snapshot(&program, None).unwrap())
                .frames
                .len()
                == 2
    });
    let nested = vm.snapshot(&program, None).unwrap();
    Fixture {
        program,
        pending: (pending, call),
        nested,
    }
}

/// Restore `bytes` into an idle VM that already ran something, requiring the error and an
/// untouched VM.
fn reject(program: &Program, bytes: &[u8], max: Limits) -> CheckpointError {
    let mut vm = Vm::new();
    let probe = compile_single("probe", "pub fn main() -> Int { 41 + 1 }").unwrap();
    vm.call(&probe, &mut NoopHost, 0, &[], Limits::default())
        .unwrap();
    let before = vm.stats();
    let err = vm
        .restore(program, bytes, max)
        .expect_err("hostile checkpoint was accepted");
    assert!(!vm.is_suspended(), "failed restore left a run behind");
    assert_eq!(vm.live_objects(), 0);
    assert_eq!(vm.live_bytes(), 0);
    assert_eq!(vm.stats(), before, "failed restore changed the VM");
    err
}

fn invalid(program: &Program, bytes: &[u8]) -> String {
    match reject(program, bytes, LIMITS) {
        CheckpointError::Invalid(message) => message,
        other => panic!("expected Invalid, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------------------
// Round trips
// ---------------------------------------------------------------------------------------

#[test]
fn every_suspension_round_trips_bit_for_bit() {
    let program = program();
    for n in [0, 1, 3] {
        let reference = blocking(&program, n);
        for slice in [1, 2, 5, 13, u64::MAX] {
            let mut vm = Vm::new();
            vm.start(
                &program,
                export(&program, "main"),
                &[HostValue::Int(n)],
                LIMITS,
            )
            .unwrap();
            let mut state = RestoredState::Yielded;
            let mut host = TestHost { defer: true };
            let result = loop {
                // Freeze and thaw at every single suspension.
                let pending = match &state {
                    RestoredState::HostCall(call) => Some(call.clone()),
                    RestoredState::Yielded => None,
                };
                let bytes = vm.snapshot(&program, pending.as_ref()).unwrap();
                assert_eq!(parse(&program, &bytes).encode(), bytes, "test codec drift");
                let mut thawed = Vm::new();
                let restored = thawed.restore(&program, &bytes, LIMITS).unwrap();
                assert_eq!(restored, state);
                assert_eq!(thawed.live_bytes(), vm.live_bytes());
                assert_eq!(thawed.live_objects(), vm.live_objects());
                assert_eq!(thawed.snapshot(&program, pending.as_ref()).unwrap(), bytes);
                vm.cancel();
                vm = thawed;
                if let Some(call) = &pending
                    && let Err(trap) = vm.provide(&program, Ok(reply(&call.args)), 0)
                {
                    break Err(trap);
                }
                state = match vm.resume(&program, &mut host, slice) {
                    Ok(Step::Done(outcome)) => break Ok(outcome),
                    Ok(Step::Yielded) => RestoredState::Yielded,
                    Ok(Step::HostCall(call)) => RestoredState::HostCall(call),
                    Err(trap) => break Err(trap),
                };
            };
            assert_eq!(result, reference, "n={n} slice={slice}");
            assert_eq!(vm.live_objects(), 0);
        }
    }
}

#[test]
fn instance_helpers_round_trip_a_deferred_call() {
    let program = program();
    let mut linker = Linker::<u32>::new();
    linker.defer("ask").unwrap();
    linker
        .bind("danger", |_, _, _| Ok(HostValue::Int(0)))
        .unwrap();
    let instance = linker.instantiate(&program).unwrap();
    let mut vm = Vm::new();
    instance
        .start(&mut vm, "main", &[HostValue::Int(2)], LIMITS)
        .unwrap();
    let Step::HostCall(call) = instance.resume(&mut vm, &mut 0, u64::MAX).unwrap() else {
        panic!("expected a host call")
    };
    let bytes = instance.snapshot(&vm, Some(&call)).unwrap();
    vm.cancel();

    // A fresh process: new VM, new linker, same program bytes.
    let mut vm = Vm::new();
    let state = instance.restore(&mut vm, &bytes, LIMITS).unwrap();
    assert_eq!(state, RestoredState::HostCall(call));
    let outcome = finish(&program, &mut vm, state).unwrap();
    assert_eq!(Ok(outcome), blocking(&program, 2));
}

#[test]
fn snapshot_rejects_idle_vms_and_mismatched_pending_calls() {
    let program = program();
    let vm = Vm::new();
    assert_eq!(
        vm.snapshot(&program, None),
        Err(CheckpointError::NotSuspended)
    );
    let (vm, call) = suspend_at(&program, 2, u64::MAX, |_, call| call.is_some());
    let call = call.unwrap();
    assert_eq!(
        vm.snapshot(&program, None),
        Err(CheckpointError::PendingMismatch)
    );
    let wrong_idx = PendingCall {
        extern_idx: 1,
        args: Vec::new(),
    };
    assert_eq!(
        vm.snapshot(&program, Some(&wrong_idx)),
        Err(CheckpointError::PendingMismatch)
    );
    let mut wrong_args = call.clone();
    wrong_args.args[0] = HostValue::String("not an Int".into());
    assert_eq!(
        vm.snapshot(&program, Some(&wrong_args)),
        Err(CheckpointError::PendingMismatch)
    );
    let (yielded, _) = suspend_at(&program, 2, 3, |_, call| call.is_none());
    assert_eq!(
        yielded.snapshot(&program, Some(&call)),
        Err(CheckpointError::PendingMismatch)
    );
    // A finished run cannot be frozen either.
    let mut vm = Vm::new();
    vm.call(
        &program,
        &mut TestHost { defer: false },
        export(&program, "main"),
        &[HostValue::Int(1)],
        LIMITS,
    )
    .unwrap();
    assert_eq!(
        vm.snapshot(&program, None),
        Err(CheckpointError::NotSuspended)
    );
}

#[test]
fn restore_into_a_busy_vm_is_rejected_without_touching_its_run() {
    let fx = fixture();
    let program = &fx.program;
    let (mut vm, call) = suspend_at(program, 4, u64::MAX, |_, call| call.is_some());
    let call = call.unwrap();
    assert_eq!(
        vm.restore(program, &fx.nested, LIMITS),
        Err(CheckpointError::Busy)
    );
    let outcome = finish(program, &mut vm, RestoredState::HostCall(call)).unwrap();
    assert_eq!(Ok(outcome), blocking(program, 4));
}

// ---------------------------------------------------------------------------------------
// Hostile checkpoints
// ---------------------------------------------------------------------------------------

#[test]
fn header_tampering_is_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = &fx.pending.0;

    let mut bad = good.clone();
    bad[0] ^= 1;
    assert_eq!(reject(p, &bad, LIMITS), CheckpointError::BadMagic);
    assert_eq!(reject(p, b"MR", LIMITS), CheckpointError::BadMagic);

    let mut bad = good.clone();
    bad[4..6].copy_from_slice(&2u16.to_le_bytes());
    assert_eq!(
        reject(p, &bad, LIMITS),
        CheckpointError::UnsupportedVersion(2)
    );

    let mut bad = good.clone();
    bad[6..8].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(
        reject(p, &bad, LIMITS),
        CheckpointError::FuelScheduleMismatch(9)
    );

    let mut bad = good.clone();
    bad[8..10].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(
        reject(p, &bad, LIMITS),
        CheckpointError::BuiltinTableMismatch(9)
    );

    let mut bad = good.clone();
    bad[10] |= 2;
    assert!(invalid(p, &bad).contains("flags"));

    let mut bad = good.clone();
    bad[CHECKPOINT_HEADER_LEN - 1] ^= 0x80;
    assert_eq!(reject(p, &bad, LIMITS), CheckpointError::ProgramMismatch);

    let other = compile_single("ck", &SOURCE.replace("p{i}", "q{i}")).unwrap();
    assert_eq!(
        reject(&other, good, LIMITS),
        CheckpointError::ProgramMismatch
    );
}

#[test]
fn truncated_and_trailing_bytes_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = &fx.pending.0;

    // Without fixing `total_len`, any length change is a mismatch.
    let short = &good[..good.len() - 1];
    assert!(matches!(
        reject(p, short, LIMITS),
        CheckpointError::LengthMismatch { .. }
    ));
    // With `total_len` patched, every cut point is detected as truncation.
    for cut in (CHECKPOINT_HEADER_LEN..good.len()).step_by(7) {
        let mut bad = good[..cut].to_vec();
        fix_len(&mut bad);
        assert_eq!(
            reject(p, &bad, LIMITS),
            CheckpointError::Truncated,
            "cut {cut}"
        );
    }
    let mut bad = good.clone();
    bad.push(0);
    fix_len(&mut bad);
    assert_eq!(reject(p, &bad, LIMITS), CheckpointError::TrailingBytes);
}

#[test]
fn cycles_forward_dangling_and_unreachable_objects_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.pending.0);
    assert_eq!(good.encode(), fx.pending.0);

    // A list that contains itself.
    let mut ck = good.clone();
    let list = ck.find_obj(|o| matches!(o, Obj::List(v) if !v.is_empty()));
    let Obj::List(items) = &mut ck.objects[list] else {
        unreachable!()
    };
    items[0] = Val::Ref(u32::try_from(list).unwrap());
    assert!(invalid(p, &ck.encode()).contains("earlier object"));

    // A forward reference to a later object.
    let mut ck = good.clone();
    let Obj::List(items) = &mut ck.objects[list] else {
        unreachable!()
    };
    items[0] = Val::Ref(u32::try_from(list + 1).unwrap());
    assert!(invalid(p, &ck.encode()).contains("earlier object"));

    // A local that points past the heap.
    let mut ck = good.clone();
    let count = u32::try_from(ck.objects.len()).unwrap();
    *ck.int_slot() = Val::Ref(count);
    assert!(invalid(p, &ck.encode()).contains("earlier object"));

    // An object nothing refers to (a leaked or smuggled allocation).
    let mut ck = good;
    ck.objects.push(Obj::Str(b"smuggled".to_vec()));
    ck.mem_peak = ck.mem_limit;
    assert!(invalid(p, &ck.encode()).contains("unreachable"));
}

#[test]
fn forged_frames_cannot_widen_reachability() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.nested);
    assert_eq!(good.frames.len(), 2);
    let sneaky = p
        .funcs
        .iter()
        .position(|f| f.name.ends_with("sneaky"))
        .unwrap();
    let other = export(p, "other");

    // Top frame swapped for `sneaky`, which reaches `danger` that `main` never calls.
    let mut ck = good.clone();
    ck.frames[1].0 = u32::try_from(sneaky).unwrap();
    ck.frames[1].1 = 0;
    ck.frames[1].2 = 0;
    ck.values[1] = (Vec::new(), Vec::new());
    assert!(invalid(p, &ck.encode()).contains("next frame"));

    // Root frame relabelled as another export.
    let mut ck = good.clone();
    ck.export_idx = other;
    assert!(invalid(p, &ck.encode()).contains("root frame"));

    // Root frame that is not an export at all.
    let mut ck = good.clone();
    ck.export_idx = u32::try_from(sneaky).unwrap();
    assert!(invalid(p, &ck.encode()).contains("export"));

    // A parent frame moved off its call instruction.
    let mut ck = good.clone();
    ck.frames[0].1 += 1;
    let _ = invalid(p, &ck.encode());

    // More frames than the recorded call depth allows.
    let mut ck = good.clone();
    ck.depth_limit = 1;
    assert!(invalid(p, &ck.encode()).contains("call depth"));

    // A pc outside the function.
    let mut ck = good;
    ck.frames[1].1 = 100_000;
    assert!(invalid(p, &ck.encode()).contains("outside"));
}

#[test]
fn wrong_stack_heights_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    for bytes in [&fx.nested, &fx.pending.0] {
        let good = parse(p, bytes);
        for frame in 0..good.frames.len() {
            let mut ck = good.clone();
            ck.frames[frame].2 += 1;
            ck.values[frame].1.push(Val::Unit);
            assert!(invalid(p, &ck.encode()).contains("height"), "frame {frame}");
        }
    }
    // Clearing the pending flag leaves the top frame one value short of a yielded height.
    let mut ck = parse(p, &fx.pending.0);
    ck.set_pending_flag(false);
    ck.pending.clear();
    assert!(invalid(p, &ck.encode()).contains("height"));
}

#[test]
fn non_canonical_floats_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.pending.0);
    for bits in [
        (-0.0f64).to_bits(),
        f64::NAN.to_bits(),
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
    ] {
        let mut ck = good.clone();
        *ck.int_slot() = Val::Float(bits);
        assert!(invalid(p, &ck.encode()).contains("float"), "bits {bits:#x}");

        let mut ck = good.clone();
        let rec = ck.find_obj(|o| matches!(o, Obj::Record(..)));
        let Obj::Record(_, fields) = &mut ck.objects[rec] else {
            unreachable!()
        };
        fields[1] = Val::Float(bits);
        assert!(invalid(p, &ck.encode()).contains("float"), "bits {bits:#x}");
    }
}

#[test]
fn unsorted_or_duplicate_map_keys_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.pending.0);
    let map = good.find_obj(|o| matches!(o, Obj::Map(e) if e.len() >= 2));

    let mut ck = good.clone();
    let Obj::Map(entries) = &mut ck.objects[map] else {
        unreachable!()
    };
    entries.swap(0, 1);
    assert!(invalid(p, &ck.encode()).contains("ascending"));

    let mut ck = good.clone();
    let Obj::Map(entries) = &mut ck.objects[map] else {
        unreachable!()
    };
    entries[1].0 = entries[0].0;
    assert!(invalid(p, &ck.encode()).contains("ascending"));

    let mut ck = good;
    let Obj::Map(entries) = &mut ck.objects[map] else {
        unreachable!()
    };
    entries[0].0 = Val::Int(1);
    assert!(invalid(p, &ck.encode()).contains("Int and String"));
}

#[test]
fn malformed_heap_objects_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.pending.0);

    // Invalid UTF-8.
    let mut ck = good.clone();
    let s = ck.find_obj(|o| matches!(o, Obj::Str(_)));
    ck.objects[s] = Obj::Str(vec![0xff, 0xfe]);
    assert!(invalid(p, &ck.encode()).contains("UTF-8"));

    // Record with a missing field, and with a type id that is not a record.
    let rec = good.find_obj(|o| matches!(o, Obj::Record(..)));
    let mut ck = good.clone();
    let Obj::Record(_, fields) = &mut ck.objects[rec] else {
        unreachable!()
    };
    fields.pop();
    assert!(invalid(p, &ck.encode()).contains("record"));
    let mut ck = good.clone();
    let Obj::Record(t, _) = &mut ck.objects[rec] else {
        unreachable!()
    };
    *t = 0;
    assert!(invalid(p, &ck.encode()).contains("record"));

    // A payload-bearing variant with no payload on the heap (must be inline instead).
    let var = good.find_obj(|o| matches!(o, Obj::Variant(..)));
    let mut ck = good.clone();
    let Obj::Variant(_, _, fields) = &mut ck.objects[var] else {
        unreachable!()
    };
    fields.clear();
    assert!(invalid(p, &ck.encode()).contains("variant"));

    // An inline payload-free value naming a variant that carries a payload.
    let mut ck = good.clone();
    let Obj::Variant(t, i, _) = ck.objects[var].clone() else {
        unreachable!()
    };
    *ck.int_slot() = Val::Empty(t, i);
    assert!(invalid(p, &ck.encode()).contains("payload"));

    // Unknown tags and booleans other than 0 or 1.
    let mut ck = good.clone();
    *ck.int_slot() = Val::Bool(2);
    assert!(invalid(p, &ck.encode()).contains("bool"));
    let mut ck = good;
    *ck.int_slot() = Val::Str(u32::MAX);
    assert!(invalid(p, &ck.encode()).contains("string index"));
}

#[test]
fn nesting_deeper_than_the_cap_is_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let mut ck = parse(p, &fx.pending.0);
    ck.mem_peak = ck.mem_limit;
    let base = ck.objects.len();
    ck.objects.push(Obj::List(Vec::new()));
    for i in 0..70 {
        ck.objects
            .push(Obj::List(vec![Val::Ref(u32::try_from(base + i).unwrap())]));
    }
    *ck.int_slot() = Val::Ref(u32::try_from(ck.objects.len() - 1).unwrap());
    assert_eq!(
        reject(p, &ck.encode(), LIMITS),
        CheckpointError::LimitExceeded("heap nesting depth")
    );
}

#[test]
fn limits_cannot_be_escalated() {
    let fx = fixture();
    let p = &fx.program;
    let good = &fx.pending.0;

    // The host's ceilings win over what the checkpoint recorded.
    for (max, what) in [
        (
            Limits {
                fuel: 1000,
                ..LIMITS
            },
            "fuel limit",
        ),
        (
            Limits {
                memory_bytes: 1000,
                ..LIMITS
            },
            "memory limit",
        ),
        (
            Limits {
                call_depth: 4,
                ..LIMITS
            },
            "call depth limit",
        ),
    ] {
        assert_eq!(reject(p, good, max), CheckpointError::LimitExceeded(what));
    }

    // Forged limits past the VM's hard bounds are rejected even under a lax host.
    let lax = Limits {
        fuel: u64::MAX,
        memory_bytes: u64::MAX,
        call_depth: u32::MAX,
    };
    let base = parse(p, good);
    let mut ck = base.clone();
    ck.mem_limit = u64::MAX;
    assert_eq!(
        reject(p, &ck.encode(), lax),
        CheckpointError::LimitExceeded("memory limit")
    );
    let mut ck = base.clone();
    ck.depth_limit = u32::MAX;
    assert_eq!(
        reject(p, &ck.encode(), lax),
        CheckpointError::LimitExceeded("call depth limit")
    );

    // Inconsistent counters.
    let mut ck = base.clone();
    ck.fuel_used = ck.fuel_limit + 1;
    assert!(invalid(p, &ck.encode()).contains("fuel used"));
    let mut ck = base.clone();
    ck.mem_peak = ck.mem_limit + 1;
    assert!(invalid(p, &ck.encode()).contains("peak memory"));
    // A peak below what the frames and objects need.
    let mut ck = base;
    ck.mem_peak = 64;
    assert!(invalid(p, &ck.encode()).contains("peak"));
}

#[test]
fn wrong_pending_arguments_are_rejected() {
    let fx = fixture();
    let p = &fx.program;
    let good = parse(p, &fx.pending.0);
    assert!(!good.pending.is_empty());

    // Unknown extern, wrong extern for the call site, wrong arity, wrong first argument tag.
    let mut ck = good.clone();
    ck.pending[0..4].copy_from_slice(&99u32.to_le_bytes());
    assert!(invalid(p, &ck.encode()).contains("extern"));
    let mut ck = good.clone();
    ck.pending[0..4].copy_from_slice(&1u32.to_le_bytes());
    assert!(invalid(p, &ck.encode()).contains("argument count"));
    let mut ck = good.clone();
    ck.pending[4..8].copy_from_slice(&4u32.to_le_bytes());
    assert!(invalid(p, &ck.encode()).contains("argument count"));
    let mut ck = good.clone();
    ck.pending[8] = 4; // String tag where `n: Int` is declared
    assert!(invalid(p, &ck.encode()).contains("declared type"));

    // A pending section on a frame that is not waiting on that extern.
    let mut ck = parse(p, &fx.nested);
    ck.set_pending_flag(true);
    ck.pending = good.pending;
    let _ = invalid(p, &ck.encode());
}

#[test]
fn genuine_restore_survives_a_round_trip_through_a_fresh_program_instance() {
    // Decode and re-encode the program as a host loading bytecode in a new process would.
    let fx = fixture();
    let reloaded = morrow::load_program(&morrow::encode(&fx.program)).unwrap();
    let mut vm = Vm::new();
    let state = vm.restore(&reloaded, &fx.pending.0, LIMITS).unwrap();
    assert_eq!(state, RestoredState::HostCall(fx.pending.1.clone()));
    let outcome = finish(&reloaded, &mut vm, state).unwrap();
    assert_eq!(Ok(outcome), blocking(&fx.program, 4));
}
