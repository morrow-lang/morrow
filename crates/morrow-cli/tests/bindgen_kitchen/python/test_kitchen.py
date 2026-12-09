"""Kitchen-sink tests for generated Python bindings (`kitchen_bindings.py`)."""

import asyncio
import os
import unittest

import morrow

import kitchen_bindings as k

INT_MAX = 9223372036854775807
INT_MIN = -9223372036854775808
BAD_PLUGIN = (
    "import kitchen\n"
    "pub const VERSION: Int = 1\n"
    "pub fn run(input: kitchen.Item, shape: kitchen.Shape) -> Int { 1 }\n"
)


def load(plugin_source):
    with open(os.environ["KITCHEN_IFACE"]) as f:
        iface = f.read()
    with morrow.SourceSet({"kitchen": iface, "plugin": plugin_source}) as sources:
        return sources.compile("plugin")


def load_plugin():
    with open(os.environ["KITCHEN_PLUGIN"]) as f:
        return load(f.read())


def item(cls="k"):
    return k.Item(
        cls, 3, True, 2.5, ["a"], {"x": 1},
        k.MorrowOption.some(None), k.MorrowOption.none(), {2: 0.5},
        None, -1, "e", False, INT_MIN,
    )


class Host:
    def __init__(self):
        self.logs = []

    def lookup(self, key, limit):
        if key == "missing":
            return k.MorrowErr("no such key")
        return k.MorrowOk(item(key))

    def log(self, message):
        self.logs.append(message)

    def nested(self, value):
        assert isinstance(value, k.MorrowOption)
        if value.is_some and value.value is None:
            return k.MorrowOption.some(None)
        return k.MorrowOption.none()

    def scores(self):
        return {"b": 2, "a": 1}

    def paint(self, color, shape):
        if isinstance(shape, k.ShapeRect):
            raise morrow.HostCallError("no rectangles")
        return [color, k.Color.RED]


class AsyncHost(Host):
    async def lookup(self, key, limit):
        await asyncio.sleep(0)
        return Host.lookup(self, key, limit)

    def paint(self, color, shape):
        return [color]


class KitchenTest(unittest.TestCase):
    def test_blocking(self):
        host = Host()
        instance = k.instantiate(load_plugin(), host)
        out = k.run(instance, item(), k.ShapeTagged(item(), ["t"]))
        self.assertIsInstance(out, k.MorrowOk)
        report = out.value
        self.assertEqual(report.color, k.Color.BLUE)
        self.assertEqual(report.big, INT_MAX)
        self.assertEqual(report.maybe, k.MorrowOption.some(None))
        self.assertEqual(report.unit_opt, k.MorrowOption.some(None))
        self.assertEqual(report.nested, [{"a": 1, "b": None}])
        self.assertEqual(report.outcome, k.MorrowOk(item("k")))
        self.assertEqual(report.shape, k.ShapeTagged(item(), ["t"]))
        self.assertEqual(host.logs, ["run"])
        for value in [k.MorrowOption.none(), k.MorrowOption.some(None), k.MorrowOption.some(7)]:
            self.assertEqual(k.echo(instance, value, k.Color.GREEN), value)
        self.assertEqual(k.biggest(instance), INT_MIN)
        self.assertIsNone(k.touch(instance, None, k.MorrowOption.some(None)))
        out = k.run(instance, item("missing"), k.ShapeEmpty())
        self.assertEqual(out.value.outcome, k.MorrowErr("no such key"))
        with self.assertRaises(morrow.TrapError) as trapped:
            k.run(instance, item(), k.ShapeRect(1.0, 2.0))
        self.assertEqual(trapped.exception.kind, morrow.TrapKind.HOST_ERROR)

    def test_async(self):
        instance = k.instantiate(load_plugin(), AsyncHost())
        out = asyncio.run(k.run_async(instance, item("a"), k.ShapeRect(1.0, 2.0)))
        self.assertEqual(out.value.shape, k.ShapeRect(1.0, 2.0))
        self.assertEqual(out.value.outcome, k.MorrowOk(item("a")))
        # A coroutine host cannot serve a blocking call.
        with self.assertRaises(TypeError):
            k.run(instance, item(), k.ShapeEmpty())

    def test_stepped(self):
        instance = k.instantiate_deferred(load_plugin())
        names = []
        with morrow.Vm() as vm:
            k.start_run(vm, instance, item("s"), k.ShapeCircle(1.5))
            while True:
                step = vm.resume()
                if isinstance(step, morrow.StepDone):
                    out = k.decode_run_return(step.value)
                    break
                call = k.decode_pending_call(step)
                names.append(call.extern_name)
                if isinstance(call, k.LogCall):
                    call.provide(vm)
                elif isinstance(call, k.LookupCall):
                    call.provide(vm, k.MorrowOk(item(call.key)))
                elif isinstance(call, k.NestedCall):
                    call.provide(vm, k.MorrowOption.none())
                elif isinstance(call, k.PaintCall):
                    call.provide(vm, [call.color])
                elif isinstance(call, k.ScoresCall):
                    call.provide(vm, {})
        self.assertEqual(out.value.outcome, k.MorrowOk(item("s")))
        self.assertEqual(len(names), 5)

    def test_verify_rejects_a_mismatched_plugin(self):
        with self.assertRaises(morrow.MorrowError) as caught:
            k.verify(load(BAD_PLUGIN))
        self.assertEqual(caught.exception.status, morrow.Status.LINK)
        self.assertIn("export `run` has signature", str(caught.exception))
        self.assertEqual(len(k.CONTRACT_SHA256), 64)


if __name__ == "__main__":
    unittest.main()
