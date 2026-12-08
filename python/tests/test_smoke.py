"""Smoke tests for the Morrow Python binding.

Run from the repository root after ``cargo build -p morrow-ffi``::

    MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" PYTHONPATH=python/src \\
        python3 -m unittest discover -s python/tests -v
"""

from __future__ import annotations

import asyncio
import gc
import json
import math
import unittest

import morrow
from morrow import (
    CompileError,
    HostCallError,
    Limits,
    Linker,
    MorrowError,
    MorrowResult,
    Option,
    Program,
    Record,
    SourceSet,
    Status,
    StepDone,
    StepHostCall,
    StepYielded,
    TrapError,
    TrapKind,
    Variant,
    Vm,
)

HOST_IFACE = """\
pub extern fn lookup(key: String) -> Int
pub extern fn log(msg: String) -> Unit
pub extern fn fail(msg: String) -> Int
"""

PLUGIN = """\
import host

pub fn sum(a: String, b: String) -> Int {
    host.log(a)
    host.lookup(a) + host.lookup(b)
}

pub fn explode(msg: String) -> Int {
    host.fail(msg)
}

pub fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}

pub fn grow(n: Int) -> List<Int> {
    let mut xs: List<Int> = []
    for i in 0..n {
        xs.push(i)
    }
    xs
}
"""

VALUES = """\
pub record Point {
    x: Int,
    y: Float,
}

pub enum Shape {
    Circle(Float),
    Dot,
}

pub record All {
    unit: Unit,
    flag: Bool,
    count: Int,
    ratio: Float,
    name: String,
    tags: List<String>,
    ids: Map<Int, String>,
    names: Map<String, Int>,
    origin: Point,
    shape: Shape,
    maybe: Option<Int>,
    nothing: Option<Unit>,
    outcome: Result<Int, String>,
}

pub fn echo(a: All) -> All {
    a
}

pub fn echo_unit(u: Unit) -> Unit {
    u
}

pub fn echo_opt(o: Option<Unit>) -> Option<Unit> {
    o
}

pub fn echo_int(n: Int) -> Int {
    n
}

pub fn echo_bool(b: Bool) -> Bool {
    b
}
"""


def compile_plugin() -> Program:
    with SourceSet({"host": HOST_IFACE, "plugin": PLUGIN}) as sources:
        return sources.compile("plugin")


def deferring_linker() -> Linker:
    linker = Linker()
    for name in ("host.lookup", "host.log", "host.fail"):
        linker.defer(name)
    return linker


class AbiTests(unittest.TestCase):
    def test_abi_version(self) -> None:
        self.assertEqual(morrow.abi_version(), 1)
        self.assertEqual(morrow.ABI_VERSION, 1)

    def test_every_function_has_a_prototype(self) -> None:
        from morrow import _abi

        for name, _restype, argtypes in _abi._PROTOTYPES:
            fn = getattr(_abi.lib, name)
            self.assertEqual(fn.argtypes, argtypes, name)


class CompileTests(unittest.TestCase):
    def test_diagnostics_json(self) -> None:
        with SourceSet() as sources:
            sources.add("main", "pub fn main() -> Int {\n    false\n}\n")
            with self.assertRaises(MorrowError) as bad:
                sources.add("bad", b"\xff")
            self.assertEqual(bad.exception.status, Status.UTF8)
            with self.assertRaises(CompileError) as ctx:
                sources.compile("main")
        err = ctx.exception
        self.assertEqual(err.status, Status.COMPILE)
        self.assertIn('"ok":false', err.diagnostics_json)
        self.assertIn('"line":2', err.diagnostics_json)
        self.assertFalse(err.diagnostics["ok"])

    def test_bytecode_roundtrip(self) -> None:
        with SourceSet({"main": "pub fn main() -> Int {\n    6 * 7\n}\n"}) as sources:
            program = sources.compile("main")
        image = program.encode()
        program.close()
        with self.assertRaises(MorrowError) as ctx:
            Program.load(image[: len(image) // 2])
        self.assertEqual(ctx.exception.status, Status.BAD_BYTECODE)

        with Program.load(image) as reloaded:
            self.assertGreater(reloaded.logical_size, 0)
            self.assertEqual(reloaded.encode(), image)
            with Linker() as linker, linker.instantiate(reloaded) as instance:
                self.assertEqual(instance.call("main").value, 42)
                with self.assertRaises(MorrowError) as missing:
                    instance.call("missing")
                self.assertEqual(missing.exception.status, Status.NOT_FOUND)

    def test_closed_handle(self) -> None:
        sources = SourceSet()
        sources.close()
        sources.close()
        with self.assertRaises(MorrowError):
            sources.add("main", "")


class ValueTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        with SourceSet({"main": VALUES}) as sources:
            cls.program = sources.compile("main")
        cls.linker = Linker()
        cls.instance = cls.linker.instantiate(cls.program)

    @classmethod
    def tearDownClass(cls) -> None:
        cls.instance.close()
        cls.linker.close()
        cls.program.close()

    def echo(self, export: str, value: object) -> object:
        return self.instance.call(export, value).value

    def test_all_types_roundtrip(self) -> None:
        all_value = Record(
            "All",
            [
                None,
                True,
                -9,
                2.5,
                "py ✓",
                ["a", "b"],
                {7: "seven", 1: "one"},
                {"x": 1},
                Record("Point", [1, 0.5]),
                Variant("Shape", "Circle", [1.5]),
                Option.some(3),
                Option.none(),
                MorrowResult.err("nope"),
            ],
        )
        expected = (
            'All((), true, -9, 2.5, "py ✓", ["a", "b"], [1: "one", 7: "seven"], '
            '["x": 1], Point(1, 0.5), Shape::Circle(1.5), Some(3), None, Err("nope"))'
        )
        self.assertEqual(morrow.canonical(all_value), expected)
        result = self.echo("echo", all_value)
        assert isinstance(result, Record)
        self.assertEqual(result.type_name, "All")
        self.assertIsNone(result.fields[0])
        self.assertIs(result.fields[1], True)
        self.assertEqual(result.fields[2], -9)
        self.assertEqual(result.fields[3], 2.5)
        self.assertEqual(result.fields[4], "py ✓")
        self.assertEqual(result.fields[5], ["a", "b"])
        self.assertEqual(list(result.fields[6].items()), [(1, "one"), (7, "seven")])
        self.assertEqual(result.fields[7], {"x": 1})
        self.assertEqual(result.fields[8], Record("Point", [1, 0.5]))
        self.assertEqual(result.fields[9], Variant("Shape", "Circle", [1.5]))
        self.assertEqual(result.fields[10], Option.some(3))
        self.assertEqual(result.fields[11], Option.none())
        self.assertEqual(result.fields[12], MorrowResult.err("nope"))
        self.assertEqual(MorrowResult.ok(1), Variant("Result", "Ok", [1]))
        self.assertEqual(morrow.canonical(result), expected)

    def test_bool_is_not_int(self) -> None:
        self.assertIs(self.echo("echo_bool", True), True)
        self.assertIs(self.echo("echo_bool", False), False)
        with self.assertRaises(TrapError) as ctx:
            self.echo("echo_int", True)
        self.assertEqual(ctx.exception.kind, TrapKind.HOST_TYPE_MISMATCH)
        result = self.echo("echo_int", 5)
        self.assertIs(type(result), int)

    def test_i64_bounds(self) -> None:
        self.assertEqual(self.echo("echo_int", morrow.I64_MAX), 2**63 - 1)
        self.assertEqual(self.echo("echo_int", morrow.I64_MIN), -(2**63))
        with self.assertRaises(OverflowError):
            self.echo("echo_int", 2**63)
        with self.assertRaises(OverflowError):
            self.echo("echo_int", -(2**63) - 1)
        with self.assertRaises(OverflowError):
            morrow.canonical({2**64: "x"})

    def test_unit_vs_option_none(self) -> None:
        self.assertIsNone(self.echo("echo_unit", None))
        none = self.echo("echo_opt", Option.none())
        self.assertEqual(none, Variant("Option", "None", []))
        self.assertIsNotNone(none)
        self.assertEqual(self.echo("echo_opt", Option.some(None)), Option.some(None))
        with self.assertRaises(TrapError) as ctx:
            self.echo("echo_opt", None)
        self.assertEqual(ctx.exception.kind, TrapKind.HOST_TYPE_MISMATCH)

    def test_rejected_inputs(self) -> None:
        for bad in (math.inf, -math.inf, math.nan):
            with self.assertRaises(ValueError):
                morrow.canonical(bad)
        with self.assertRaises(TypeError):
            morrow.canonical({1: "a", "b": "c"})
        with self.assertRaises(TypeError):
            morrow.canonical({True: 1})
        with self.assertRaises(TypeError):
            morrow.canonical(object())
        with self.assertRaises(UnicodeEncodeError):
            morrow.canonical("\udc80")
        with self.assertRaises(MorrowError) as ctx:
            morrow.canonical(Record("", [1]))
        self.assertIsInstance(ctx.exception, MorrowError)


class HostCallTests(unittest.TestCase):
    def setUp(self) -> None:
        self.program = compile_plugin()
        self.lookups: list[str] = []
        self.logged: list[str] = []
        self.linker = Linker()

        @self.linker.bind("host.lookup")
        def lookup(key: str) -> int:
            self.lookups.append(key)
            return 10 if key == "a" else 32

        self.linker.bind("host.log", self.logged.append)

        def fail(msg: str) -> int:
            raise HostCallError(msg)

        self.linker.bind("host.fail", fail)

    def tearDown(self) -> None:
        self.linker.close()
        self.program.close()

    def test_link_errors(self) -> None:
        with Linker() as empty, self.assertRaises(MorrowError) as ctx:
            empty.instantiate(self.program)
        self.assertEqual(ctx.exception.status, Status.LINK)
        with self.assertRaises(MorrowError) as dup:
            self.linker.bind("host.fail", lambda msg: 0)
        self.assertEqual(dup.exception.status, Status.LINK)
        with self.assertRaises(TypeError):
            self.linker.bind("host.other", 42)  # type: ignore[arg-type]

    def test_sync_deferred_calls(self) -> None:
        with self.linker.instantiate(self.program) as instance:
            result = instance.call("sum", "a", "b")
        self.assertEqual(result.value, 42)
        self.assertEqual(self.lookups, ["a", "b"])
        self.assertEqual(self.logged, ["a"])
        self.assertGreater(result.stats.fuel_used, 0)

    def test_host_error_becomes_trap(self) -> None:
        with self.linker.instantiate(self.program) as instance, Vm() as vm:
            with self.assertRaises(TrapError) as ctx:
                vm.call(instance, "explode", "disk on fire")
            trap = ctx.exception
            self.assertEqual(trap.kind, TrapKind.HOST_ERROR)
            self.assertEqual(trap.message, "disk on fire")
            self.assertIn('"trap":"HostError"', trap.json)
            # The VM is reusable after a trap.
            self.assertEqual(vm.call(instance, "sum", "a", "b").value, 42)

    def test_unexpected_exception_cancels_and_propagates(self) -> None:
        def boom(key: str) -> int:
            raise KeyError(key)

        def linked(lookup: object) -> Linker:
            linker = Linker()
            linker.bind("host.log", lambda msg: None)
            linker.bind("host.lookup", lookup)  # type: ignore[arg-type]
            linker.defer("host.fail")
            return linker

        with linked(boom) as linker, linker.instantiate(self.program) as instance, Vm() as vm:
            with self.assertRaises(KeyError):
                vm.call(instance, "sum", "a", "b")
            with self.assertRaises(MorrowError) as ctx:
                vm.resume(1)
            self.assertEqual(ctx.exception.status, Status.INVALID_ARG)
            # An unconvertible reply is a host bug too.
            with linked(lambda key: object()) as bad, bad.instantiate(self.program) as inst2:
                with self.assertRaises(TypeError):
                    vm.call(inst2, "sum", "a", "b")
            self.assertEqual(vm.call(instance, "spin", 3).value, 3)

    def test_wrong_reply_type_traps(self) -> None:
        with Linker() as linker:
            linker.bind("host.lookup", lambda key: "not an int")
            linker.bind("host.log", lambda msg: None)
            linker.defer("host.fail")
            with linker.instantiate(self.program) as instance:
                with self.assertRaises(TrapError) as ctx:
                    instance.call("sum", "a", "b")
                self.assertEqual(ctx.exception.kind, TrapKind.HOST_TYPE_MISMATCH)
                with self.assertRaises(TrapError) as unbound:
                    instance.call("explode", "x")
                self.assertIn("no host function bound for host.fail", unbound.exception.message)

    def test_async_function_needs_call_async(self) -> None:
        async def lookup(key: str) -> int:
            return 1

        with Linker() as linker:
            linker.bind("host.lookup", lookup)
            linker.bind("host.log", lambda msg: None)
            linker.defer("host.fail")
            with linker.instantiate(self.program) as instance:
                with self.assertRaises(TypeError):
                    instance.call("sum", "a", "b")


class AsyncTests(unittest.IsolatedAsyncioTestCase):
    async def test_async_host_functions(self) -> None:
        program = compile_plugin()
        order: list[str] = []

        async def lookup(key: str) -> int:
            await asyncio.sleep(0)
            order.append(f"lookup:{key}")
            return 10 if key == "a" else 32

        async def fail(msg: str) -> int:
            await asyncio.sleep(0)
            raise HostCallError(msg)

        with Linker() as linker:
            linker.bind("host.lookup", lookup)
            linker.bind("host.log", lambda msg: order.append(f"log:{msg}"))
            linker.bind("host.fail", fail)
            with linker.instantiate(program) as instance:
                result = await instance.call_async("sum", "a", "b")
                self.assertEqual(result.value, 42)
                self.assertEqual(order, ["log:a", "lookup:a", "lookup:b"])

                with self.assertRaises(TrapError) as ctx:
                    await instance.call_async("explode", "async fire")
                self.assertEqual(ctx.exception.kind, TrapKind.HOST_ERROR)
                self.assertEqual(ctx.exception.message, "async fire")

                # Two runs interleave on separate VMs.
                sliced = await asyncio.gather(
                    instance.call_async("spin", 200, slice_fuel=25),
                    instance.call_async("sum", "b", "a"),
                )
                self.assertEqual([r.value for r in sliced], [200, 42])
                blocking = instance.call("spin", 200)
                self.assertEqual(sliced[0].stats, blocking.stats)
        program.close()

    async def test_task_cancellation_cancels_run(self) -> None:
        program = compile_plugin()
        gate = asyncio.Event()

        async def lookup(key: str) -> int:
            await gate.wait()
            return 1

        with Linker() as linker, Vm() as vm:
            linker.bind("host.lookup", lookup)
            linker.bind("host.log", lambda msg: None)
            linker.defer("host.fail")
            with linker.instantiate(program) as instance:
                task = asyncio.create_task(vm.call_async(instance, "sum", "a", "b"))
                await asyncio.sleep(0.01)
                task.cancel()
                with self.assertRaises(asyncio.CancelledError):
                    await task
                with self.assertRaises(MorrowError) as ctx:
                    vm.pending_call()
                self.assertEqual(ctx.exception.status, Status.INVALID_ARG)
                self.assertEqual(vm.call(instance, "spin", 5).value, 5)
        program.close()


class SteppedTests(unittest.TestCase):
    def setUp(self) -> None:
        self.program = compile_plugin()
        self.linker = deferring_linker()
        self.instance = self.linker.instantiate(self.program)
        self.vm = Vm()

    def tearDown(self) -> None:
        self.vm.close()
        self.instance.close()
        self.linker.close()
        self.program.close()

    def test_raw_host_calls(self) -> None:
        vm = self.vm
        vm.start(self.instance, "sum", "a", "b")
        with self.assertRaises(MorrowError) as ctx:
            vm.start(self.instance, "sum", "a", "b")
        self.assertEqual(ctx.exception.status, Status.REENTRANT)
        # The run keeps its own reference to the instance.
        self.instance.close()
        gc.collect()

        calls = []
        while True:
            step = vm.resume(1000)
            if isinstance(step, StepDone):
                break
            if isinstance(step, StepHostCall):
                calls.append((step.name, step.args))
                if step.name == "host.log":
                    self.assertTrue(vm.provide(None))
                else:
                    self.assertTrue(vm.provide(10 if step.args[0] == "a" else 32))
        self.assertEqual(step.value, 42)
        self.assertEqual(
            calls, [("host.log", ["a"]), ("host.lookup", ["a"]), ("host.lookup", ["b"])]
        )

    def test_provide_error_and_type_mismatch(self) -> None:
        vm = self.vm
        vm.start(self.instance, "sum", "a", "b")
        self.assertIsInstance(vm.resume(), StepHostCall)
        with self.assertRaises(MorrowError) as pending:
            vm.resume(1)
        self.assertEqual(pending.exception.status, Status.INVALID_ARG)
        self.assertFalse(vm.provide_error("log is full"))
        with self.assertRaises(TrapError) as ctx:
            vm.resume(1)
        self.assertEqual(ctx.exception.kind, TrapKind.HOST_ERROR)
        self.assertEqual(ctx.exception.message, "log is full")

        vm.start(self.instance, "sum", "a", "b")
        self.assertIsInstance(vm.resume(), StepHostCall)
        self.assertFalse(vm.provide(True))
        with self.assertRaises(TrapError) as mismatch:
            vm.resume(1)
        self.assertEqual(mismatch.exception.kind, TrapKind.HOST_TYPE_MISMATCH)

    def test_slicing_parity(self) -> None:
        limits = Limits()
        blocking = self.vm.call(self.instance, "spin", 250, limits=limits)
        self.vm.start(self.instance, "spin", 250, limits=limits)
        slices = 0
        while True:
            slices += 1
            step = self.vm.resume(40)
            if isinstance(step, StepDone):
                break
            self.assertIsInstance(step, StepYielded)
        self.assertGreater(slices, 5)
        self.assertEqual(step.value, 250)
        self.assertEqual(step.stats, blocking.stats)
        sliced = self.vm.call(self.instance, "spin", 250, limits=limits, slice_fuel=40)
        self.assertEqual(sliced.stats, blocking.stats)

    def test_cancel_mid_run(self) -> None:
        vm = self.vm
        vm.start(self.instance, "spin", 250)
        self.assertIsInstance(vm.resume(5), StepYielded)
        vm.cancel()
        with self.assertRaises(MorrowError) as ctx:
            vm.resume(5)
        self.assertEqual(ctx.exception.status, Status.INVALID_ARG)
        vm.start(self.instance, "sum", "a", "b")
        self.assertIsInstance(vm.resume(), StepHostCall)
        vm.cancel()
        with self.assertRaises(MorrowError):
            vm.pending_call()
        self.assertEqual(vm.call(self.instance, "spin", 250).value, 250)

    def test_out_of_fuel_and_memory(self) -> None:
        ok = self.vm.call(self.instance, "spin", 300, limits=Limits())
        with self.assertRaises(TrapError) as fuel:
            self.vm.call(self.instance, "spin", 300, limits=Limits(fuel=ok.stats.fuel_used - 1))
        self.assertEqual(fuel.exception.kind, TrapKind.OUT_OF_FUEL)
        self.assertEqual(fuel.exception.stats.fuel_used, ok.stats.fuel_used - 1)
        self.assertIn('"trap":"OutOfFuel"', fuel.exception.json)

        grown = self.vm.call(self.instance, "grow", 300, limits=Limits())
        self.assertEqual(grown.value, list(range(300)))
        with self.assertRaises(TrapError) as mem:
            self.vm.call(
                self.instance, "grow", 300, limits=Limits(memory_bytes=grown.stats.mem_peak - 1)
            )
        self.assertEqual(mem.exception.kind, TrapKind.OUT_OF_MEMORY)


class SchemaTests(unittest.TestCase):
    def test_schema_and_reaches(self) -> None:
        with compile_plugin() as program:
            self.assertEqual(program.export_reaches_json("sum"), '["host.log","host.lookup"]')
            self.assertEqual(program.export_reaches("sum"), ["host.log", "host.lookup"])
            self.assertEqual(program.export_reaches("spin"), [])
            with self.assertRaises(MorrowError) as ctx:
                program.export_reaches("missing")
            self.assertEqual(ctx.exception.status, Status.NOT_FOUND)

            text = program.schema_json()
            self.assertIn('"schema_version":1', text)
            schema = program.schema()
            self.assertEqual(schema, json.loads(text))
            self.assertEqual(schema["schema_version"], 1)
            exports = {e["name"]: e for e in schema["exports"]}
            self.assertEqual(exports["sum"]["may_call"], ["host.log", "host.lookup"])
            externs = {e["name"]: e for e in schema["externs"]}
            self.assertEqual(
                externs["host.lookup"],
                {"name": "host.lookup", "params": ["String"], "returns": "Int"},
            )

    def test_record_and_replay(self) -> None:
        with compile_plugin() as program, morrow.Linker() as linker:
            linker.bind("host.log", lambda _m: None)
            linker.bind("host.lookup", lambda k: 10 if k == "a" else 32)
            linker.defer("host.fail")
            with linker.instantiate(program) as instance, morrow.Vm() as vm:
                self.assertIsNone(vm.take_transcript_json())
                vm.set_recording(True)
                res = vm.call(instance, "sum", "a", "b")
                self.assertEqual(res.value, 42)
                transcript = vm.take_transcript_json()
                self.assertIsNotNone(transcript)
                assert transcript is not None
                self.assertIn('"export":"sum"', transcript)
                self.assertIsNone(vm.take_transcript_json())
                report = program.replay(transcript)
                self.assertTrue(report["ok"])


if __name__ == "__main__":
    unittest.main()
