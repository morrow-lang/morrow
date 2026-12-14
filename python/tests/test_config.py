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
    CONFIG_SESSION_DEFAULT_BYTES,
    CompileError,
    ConfigCacheStats,
    ConfigError,
    ConfigProgram,
    ConfigSession,
    Limits,
    MorrowError,
    Option,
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
pub extern fn host_read() -> Int
pub fn impure() -> Int { host_read() }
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

    def test_cached_patches_distinguish_omission_and_clear(self) -> None:
        source = """
record Web { banner: Option<String> }
patch Edit for Web
pub pure fn main(edit: Edit) -> Edit { edit }
"""
        with ConfigProgram.compile({"app": source}, "app") as config, config.session(3) as session:
            for hit in (False, True):
                for edit in ({}, {"banner": None}, {"banner": "ready"}):
                    layers = {"machine": {"edit": edit}}
                    self.assertEqual(config.evaluate("main", layers).json(), edit)
                    cached = session.evaluate("main", layers)
                    self.assertEqual(cached.json(), edit)
                    self.assertEqual(cached.cache_hit, hit)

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

        self.assertIn("$schema", self.config.output_schema("main"))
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

    def test_session_caches_layers_exact_limits_and_stats(self) -> None:
        self.assertEqual(CONFIG_SESSION_DEFAULT_BYTES, 16 << 20)
        layers = [
            ("base.json", {"web": {"port": 443}}),
            ("local.json", {"web": {"host": "example.org"}}),
        ]
        base_limits = Limits(fuel=100_000, memory_bytes=1 << 20, call_depth=64)
        with self.config.session(8) as session:
            first = session.evaluate("main", layers, limits=base_limits)
            self.assertFalse(first.cache_hit)
            self.assertGreater(first.stats.fuel_used, 0)

            second = session.evaluate("main", layers, limits=base_limits, format="yaml")
            self.assertTrue(second.cache_hit)
            self.assertEqual(second.stats, first.stats)
            self.assertIn("port: 443", second.text)

            for varied in (
                Limits(fuel=base_limits.fuel + 1, memory_bytes=base_limits.memory_bytes, call_depth=64),
                Limits(fuel=base_limits.fuel, memory_bytes=base_limits.memory_bytes // 2, call_depth=64),
                Limits(fuel=base_limits.fuel, memory_bytes=base_limits.memory_bytes, call_depth=32),
            ):
                miss = session.evaluate("main", layers, limits=varied)
                self.assertFalse(miss.cache_hit)
                self.assertEqual(miss.stats, first.stats)
                hit = session.evaluate("main", layers, limits=varied)
                self.assertTrue(hit.cache_hit)
                self.assertEqual(hit.stats, first.stats)

            stats = session.stats()
            self.assertIsInstance(stats, ConfigCacheStats)
            self.assertEqual((stats.hits, stats.misses, stats.cached_results), (4, 4, 4))
            self.assertGreater(stats.retained_bytes, 0)

            session.clear()
            cleared = session.stats()
            self.assertEqual((cleared.cached_results, cleared.retained_bytes), (0, 0))
            self.assertEqual((cleared.hits, cleared.misses), (4, 4))
            after = session.evaluate("main", layers, limits=base_limits)
            self.assertFalse(after.cache_hit)
            self.assertEqual(after.stats, first.stats)

    def test_session_refuses_impure_and_never_caches_traps_or_domain_errors(self) -> None:
        with self.config.session(8) as session:
            with self.assertRaises(ConfigError) as impure:
                session.evaluate("impure")
            self.assertEqual(impure.exception.kind, "impure_export")
            self.assertEqual(session.stats().refused, 1)

            with self.assertRaises(ConfigError) as domain:
                session.evaluate("checked", {"x": {"port": 1}})
            self.assertEqual(domain.exception.kind, "domain")
            self.assertEqual(session.stats().cached_results, 0)

            ok = session.evaluate("spin", {"x": {"n": 500}})
            self.assertFalse(ok.cache_hit)
            self.assertEqual(ok.value, 500)
            hit = session.evaluate("spin", {"x": {"n": 500}})
            self.assertTrue(hit.cache_hit)
            self.assertEqual(hit.stats, ok.stats)

            tight = Limits(fuel=ok.stats.fuel_used // 2, memory_bytes=1 << 20, call_depth=64)
            with self.assertRaises(TrapError) as trapped:
                session.evaluate("spin", {"x": {"n": 500}}, limits=tight)
            self.assertEqual(trapped.exception.kind, TrapKind.OUT_OF_FUEL)
            self.assertEqual(session.stats().cached_results, 1)

    def test_session_bounds_capacity_bytes_and_zero_capacity(self) -> None:
        with ConfigProgram.compile(
            {"app": "pub pure fn echo(x: String) -> String { x }"}, "app"
        ) as cfg:
            with cfg.session(2) as lru:
                for val, want_hit in [("a", False), ("b", False), ("a", True), ("c", False), ("a", True), ("b", False)]:
                    res = lru.evaluate("echo", {"l": {"x": val}})
                    self.assertEqual(res.cache_hit, want_hit)
                st = lru.stats()
                self.assertEqual((st.cached_results, st.evictions), (2, 2))

            with cfg.session(0) as disabled:
                self.assertFalse(disabled.evaluate("echo", {"l": {"x": "a"}}).cache_hit)
                self.assertFalse(disabled.evaluate("echo", {"l": {"x": "a"}}).cache_hit)
                self.assertEqual(disabled.stats().cached_results, 0)

            with cfg.session(64, max_bytes=400) as budgeted:
                for val, want_hit in [
                    ("abc", False),
                    ("def", False),
                    ("a very large input", False),
                    ("def", True),
                ]:
                    res = budgeted.evaluate("echo", {"l": {"x": val}})
                    self.assertEqual(res.cache_hit, want_hit)
                    self.assertLessEqual(budgeted.stats().retained_bytes, 400)
                st = budgeted.stats()
                self.assertEqual((st.evictions, st.oversized), (1, 1))

            with self.assertRaises(ValueError):
                cfg.session(-1)
            with self.assertRaises(ValueError):
                cfg.session(1, max_bytes=-1)
            with self.assertRaises(OverflowError):
                cfg.session(1 << 64)
            with self.assertRaises(OverflowError):
                cfg.session(1, max_bytes=1 << 64)
            with self.assertRaises(TypeError):
                cfg.session(True)

    def test_session_from_program_and_typed_call_distinguishes_nested_none(self) -> None:
        with SourceSet(
            {"app": "pub pure fn main(x: Option<Option<String>>) -> Bool { x.is_some() }"}
        ) as sources:
            program = sources.compile("app")
        try:
            session = ConfigSession.from_program(program, 4)
        finally:
            program.close()
        with session:
            with self.assertRaises(MorrowError) as err:
                session.evaluate("main")
            self.assertEqual(err.exception.status, Status.INVALID_ARG)

            for arg, expected in [(Option.none(), False), (Option.some(Option.none()), True)]:
                miss = session.call("main", arg, format="json")
                self.assertFalse(miss.cache_hit)
                self.assertEqual(miss.value, expected)
                self.assertEqual(miss.json(), expected)

                hit = session.call("main", arg)
                self.assertTrue(hit.cache_hit)
                self.assertEqual(hit.value, expected)
                self.assertEqual(hit.stats, miss.stats)
                self.assertEqual(hit.text, "")
        with self.assertRaises(MorrowError):
            session.stats()


class ConfigAvailabilityTest(unittest.TestCase):
    def test_reports_availability(self) -> None:
        self.assertIsInstance(morrow.config_supported(), bool)
        if not morrow.config_supported():
            with self.assertRaises(MorrowError):
                ConfigProgram.compile({"app": SOURCE}, "app")
            with SourceSet({"app": "pub pure fn f() -> Int { 1 }"}) as sources:
                with sources.compile("app") as program:
                    with self.assertRaises(MorrowError):
                        ConfigSession.from_program(program, 2)


if __name__ == "__main__":
    unittest.main()
