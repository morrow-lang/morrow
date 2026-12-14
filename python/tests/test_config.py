"""Strict configuration tests. Skipped unless the library has the ``config`` feature.

Run from the repository root::

    cargo build -p morrow-ffi --features config
    MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" PYTHONPATH=python/src \\
        python3 -m unittest discover -s python/tests -v
"""

from __future__ import annotations

import unittest

import morrow
from morrow import (
    CompileError,
    ConfigError,
    ConfigProgram,
    Limits,
    MorrowError,
    Record,
    SourceSet,
    Status,
    TrapError,
    TrapKind,
)

SOURCE = """\
type Port = Int where 0 < self && self < 65536
pub record Web {
    port: Port = 8080,
    host: String = "localhost",
    tags: List<String> = [],
}
pub pure fn main(web: Web) -> Web { web }
pub pure fn checked(port: Port) -> Result<Int, String> {
    if port == 1 { Err("port one is reserved") } else { Ok(port) }
}
pub pure fn spin(n: Int) -> Int {
    let mut i = 0
    while i < n {
        i += 1
    }
    i
}
"""


@unittest.skipUnless(morrow.config_supported(), "library built without the config feature")
class ConfigTest(unittest.TestCase):
    def setUp(self) -> None:
        self.config = ConfigProgram.compile({"app": SOURCE}, "app")

    def tearDown(self) -> None:
        self.config.close()

    def test_bounded_iterator(self) -> None:
        def layers():
            for _ in range(65):
                yield "sample", "{}"
            self.fail("read past the first excess layer")

        with self.assertRaises(ConfigError) as err:
            self.config.evaluate("main", layers())
        self.assertEqual(err.exception.kind, "limit")

    def test_layers_merge_over_defaults(self) -> None:
        result = self.config.evaluate(
            "main",
            [("base.json", {"web": {"port": 443, "tags": ["a"]}}),
             ("local.json", '{"web": {"host": "example.org"}}')],
        )
        self.assertEqual(result.json(), {"port": 443, "host": "example.org", "tags": ["a"]})
        self.assertIsInstance(result.value, Record)
        self.assertEqual(result.value.type_name, "Web")
        self.assertGreater(result.stats.fuel_used, 0)

        toml = self.config.evaluate("main", {"defaults": {"web": {}}}, format="toml")
        self.assertIn("port = 8080", toml.text)

    def test_errors_name_kind_path_and_layers(self) -> None:
        layers = [("base", {"web": {"port": 443}}), ("local", {"web": {"port": 444}})]
        self.assertEqual(self.config.evaluate("main", layers).json()["port"], 444)
        with self.assertRaises(ConfigError) as caught:
            self.config.evaluate("main", layers, deny_conflicts=True)
        err = caught.exception
        self.assertEqual(err.status, Status.CONFIG)
        self.assertEqual((err.kind, err.path, err.layer, err.previous_layer),
                         ("conflict", "web.port", "local", "base"))

        for doc, kind in [({"web": {"prot": 1}}, "unknown_field"),
                          ({"web": {"port": 0}}, "out_of_range"),
                          ({}, "missing_value")]:
            with self.assertRaises(ConfigError) as caught:
                self.config.evaluate("main", {"x": doc})
            self.assertEqual(caught.exception.kind, kind)

        with self.assertRaises(ConfigError) as caught:
            self.config.evaluate("checked", {"x": {"port": 1}})
        self.assertEqual(caught.exception.kind, "domain")
        self.assertEqual(caught.exception.message, "port one is reserved")

        with self.assertRaises(MorrowError) as missing:
            self.config.evaluate("missing")
        self.assertEqual(missing.exception.status, Status.NOT_FOUND)

    def test_limits_bound_the_run(self) -> None:
        with self.assertRaises(TrapError) as caught:
            self.config.evaluate("spin", {"x": {"n": 1000}},
                                 limits=Limits(fuel=50, memory_bytes=1 << 20, call_depth=64))
        self.assertEqual(caught.exception.kind, TrapKind.OUT_OF_FUEL)
        self.assertEqual(self.config.evaluate("spin", {"x": {"n": 1000}}).value, 1000)

    def test_explain_schema_and_program(self) -> None:
        effect = self.config.layer_effect(
            "main", {"base": {"web": {}}, "local": {"web": {"port": 444}}}, "local"
        )
        self.assertEqual(effect["format"], "morrow-config-layer-effect")
        self.assertFalse(effect["outputs"]["diff"]["identical"])
        explanation = self.config.explain(
            "main", [("base", {"web": {"port": 443}}), ("local", {"web": {"port": 444}})],
            "web.port")
        self.assertEqual(explanation["format"], "morrow-config-explanation")
        kinds = [(e["kind"], e["source"], e["value"]) for e in explanation["events"]]
        self.assertEqual(kinds[0][0], "default")
        self.assertEqual(kinds[-2:], [("set", "base", 443), ("set", "local", 444)])

        schema = self.config.input_schema("main")
        self.assertIn("web", schema["properties"])
        with self.assertRaises(MorrowError):
            self.config.input_schema("nope")

        with self.config.program() as program:
            names = [e["name"] for e in program.schema()["exports"]]
        self.assertIn("main", names)

    def test_compile_errors_and_sources(self) -> None:
        with self.assertRaises(CompileError):
            ConfigProgram.compile({"app": "pub pure fn main(x: Int) -> Int { y }"}, "app")
        with SourceSet({"app": SOURCE}) as sources:
            with ConfigProgram.compile(sources, "app") as config:
                self.assertEqual(config.evaluate("main", {"d": {"web": {}}}).json()["port"], 8080)
        with self.assertRaises(MorrowError):
            self.config.close()
            self.config.evaluate("main")


class ConfigAvailabilityTest(unittest.TestCase):
    def test_reports_availability(self) -> None:
        self.assertIsInstance(morrow.config_supported(), bool)
        if not morrow.config_supported():
            with self.assertRaises(MorrowError):
                ConfigProgram.compile({"app": SOURCE}, "app")


if __name__ == "__main__":
    unittest.main()
