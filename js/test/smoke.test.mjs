import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { test } from "node:test";

import { Morrow, MorrowCompileError, MorrowTrapError } from "@morrow-lang/morrow";

// `MORROW_WASM` or a bundled `js/morrow.wasm` (as published) is what `Morrow.load()` finds on
// its own; otherwise fall back to the workspace build.
const bundled = new URL("../morrow.wasm", import.meta.url);
const usesDefault = Boolean(process.env.MORROW_WASM) || existsSync(bundled);
const wasm = process.env.MORROW_WASM || (usesDefault ? bundled : new URL(
  "../../target/wasm32-unknown-unknown/size/morrow_wasm.wasm",
  import.meta.url,
));
const runtime = await Morrow.load(usesDefault ? undefined : wasm);
const min = -9223372036854775808n;
const max = 9223372036854775807n;
const loop = { main: "pub fn main() -> Int {\n    while true {}\n    0\n}" };

test("loads the zero-import ABI from paths, bytes, modules, URLs, and responses", async () => {
  const bytes = await readFile(wasm);
  const mod = await WebAssembly.compile(bytes);
  const { buffer, byteOffset, byteLength } = bytes;
  const url = new URL(`data:application/wasm;base64,${bytes.toString("base64")}`);
  const runtimes = await Promise.all([
    Morrow.load(wasm), Morrow.load(bytes), Morrow.load(buffer.slice(byteOffset, byteOffset + byteLength)),
    Morrow.load(mod), Morrow.load(new Response(bytes)), Morrow.load(url), Morrow.load(url.href),
  ]);
  for (const loaded of [runtime, ...runtimes]) {
    assert.equal(loaded.importsCount, 0);
    assert.match(loaded.version, /^\d+\.\d+\.\d+/);
    assert.ok(loaded.stdModules.includes("std.regex"));
  }
  assert.deepEqual(WebAssembly.Module.exports(mod).map(({ name }) => name).sort(),
    ["memory", "morrow_abi", "morrow_alloc", "morrow_call", "morrow_free"]);
  const importing = new Uint8Array([
    0, 97, 115, 109, 1, 0, 0, 0, // WASM header
    2, 8, 1, 1, 120, 1, 121, 3, 127, 0, // One imported immutable i32 global
  ]);
  await assert.rejects(() => Morrow.load(importing), /zero imports/);
});

test("compiles, checks, formats, and applies machine-applicable fixes", async () => {
  const sources = {
    alpha: "pub fn helper() -> Int { 1 }",
    main: "import alpha\npub fn main() -> Int {\n    let x = alpha.helper()\n    x = 2\n    x\n}",
  };
  assert.throws(() => runtime.compile(sources), (error) => {
    assert.ok(error instanceof MorrowCompileError);
    assert.match(error.rendered, /immutable/);
    assert.ok(error.diagnostics[0].line > 0);
    assert.ok(error.fixes[0].edits.some(({ new_text }) => new_text.includes("mut")));
    return true;
  });
  assert.equal(runtime.check(sources).ok, false);
  const fixed = runtime.applyFixes(sources);
  assert.equal(fixed.applied, 1);
  assert.match(fixed.source, /let mut x/);
  const valid = { ...sources, main: runtime.format(fixed.source) };
  const report = runtime.check(valid);
  assert.equal(report.ok, true);
  assert.deepEqual(report.diagnostics, []);
  const program = runtime.compile(valid);
  assert.equal(program.sha256, report.schema.program_sha256);
  assert.equal((await program.call("main")).value, 2);
  program[Symbol.dispose]();
  program.dispose();
  assert.throws(() => program.start("main"), /disposed/);
});

test("round-trips signed Int bounds and preserves exact exported constants", async () => {
  const program = runtime.compile({ main: `
    pub const MAX = 9223372036854775807
    pub fn echo(x: Int) -> Int { x }
  ` });
  try {
    assert.match(program.sha256, /^[0-9a-f]{64}$/);
    assert.equal(program.consts.find(({ name }) => name === "MAX").value, max);
    for (const value of [min, max, Number.MAX_SAFE_INTEGER, Number.MIN_SAFE_INTEGER, 42]) {
      assert.equal((await program.call("echo", [value])).value, value);
    }
    assert.equal((await program.call("echo", [42], { bigInt: true })).value, 42n);
    await assert.rejects(() => program.call("echo", [Number(max)]), /Use bigint/);
    await assert.rejects(() => program.call("echo", [max + 1n]), /64-bit range/);
  } finally {
    program.dispose();
  }
});

test("converts Unicode text with the embedded casing tables", async () => {
  const program = runtime.compile({ main: `
    pub pure fn cases(s: String) -> List<String> {
      [s.to_uppercase(), s.to_lowercase(), s.toggle_case(), s.to_ascii_upper()]
    }
  ` });
  try {
    assert.deepEqual((await program.call("cases", ["Größe İ ΟΣ"])).value,
      ["GRÖSSE İ ΟΣ", "größe i\u0307 ος", "gRÖSSE i\u0307 οσ", "GRößE İ ΟΣ"]);
  } finally {
    program.dispose();
  }
});

test("bounds labels and navigates graphemes by UTF-8 byte offset", async () => {
  const program = runtime.compile({ main: `
    import std.text
    import std.unicode

    pub fn label(s: String) -> String { text.truncate(s, 4, "…") }
    pub fn cursor(s: String) -> List<Int> {
        [unicode.next_grapheme(s, 0), unicode.next_word_start(s, 0, false)]
    }
  ` });
  try {
    assert.equal((await program.call("label", ["文".repeat(100_000)])).value, "文文文…");
    assert.deepEqual((await program.call("cursor", ["e\u0301中。"])).value, [3, 6]);
    assert.deepEqual((await program.call("cursor", ["👩🏽‍💻!字"])).value, [15, 16]);
  } finally {
    program.dispose();
  }
});

test("round-trips Unit, Option, Result, records, variants, lists, and maps", async () => {
  const program = runtime.compile({ main: `
    enum Choice { Empty, Value(Int) }
    record Payload {
        flag: Bool,
        items: List<Float>,
        scores: Map<Int, String>,
        labels: Map<String, Int>,
        unit: Unit,
        nothing: Option<Unit>,
        something: Option<Unit>,
        good: Result<Choice, String>,
        bad: Result<Int, List<Option<Float>>>,
    }
    pub fn echo(x: Payload) -> Payload { x }
  ` });
  try {
    const payload = Morrow.record("Payload", [
      true,
      [1, 3.14],
      new Map([[max, "max"], [min, "min"], [4, "four"]]),
      new Map([["$map", max]]),
      Morrow.unit,
      Morrow.none,
      Morrow.some(Morrow.unit),
      Morrow.ok(Morrow.variant("Choice", "Value", [max])),
      Morrow.err([Morrow.some(5)]),
    ]);
    const result = await program.call("echo", [payload]);
    assert.deepEqual(result.value, payload);
    assert.equal(result.value.fields[4], Morrow.unit);
    assert.equal(result.value.fields[5], Morrow.none);
    assert.notEqual(Morrow.unit, Morrow.none);
    const allBigInts = await program.call("echo", [payload], { bigInt: true });
    assert.equal(allBigInts.value.fields[2].get(4n), "four");
    assert.deepEqual(allBigInts.value.fields[1], [1, 3.14]);
    await assert.rejects(() => program.call("echo", [Morrow.record("Other", [])]), /Payload/);
  } finally {
    program.dispose();
  }
});

const hostModules = {
  main: 'import host\npub fn complete(cwd: String) -> List<Int> { host.lookup(cwd) }',
  host: "pub extern fn lookup(cwd: String) -> List<Int>",
};

test("awaits async host replies and reports rejected, thrown, and missing host functions", async () => {
  const program = runtime.compile(hostModules);
  try {
    const complete = await program.call("complete", ["/tmp/café"], {
      hosts: { "host.lookup": async (cwd) => {
        assert.equal(cwd, "/tmp/café");
        await Promise.resolve();
        return [min, max];
      } },
    });
    assert.deepEqual(complete.value, [min, max]);
    const sync = await program.call("complete", ["/tmp"], { hosts: { "host.lookup": () => [8] } });
    assert.deepEqual(sync.value, [8]);
    for (const hosts of [
      { "host.lookup": async () => { throw new Error("offline"); } },
      { "host.lookup": () => { throw new Error("offline"); } },
      {},
    ]) {
      await assert.rejects(program.call("complete", ["/tmp"], { hosts }), (error) => {
        assert.ok(error instanceof MorrowTrapError);
        assert.equal(error.trap.trap, "HostError");
        assert.match(error.rendered, /offline|No host function/);
        assert.ok(error.fuelUsed > 0 && error.memPeak > 0);
        return true;
      });
    }
  } finally {
    program.dispose();
  }
});

test("steps a raw session, retries a rejected reply, and releases closed sessions", () => {
  const program = runtime.compile(hostModules);
  const session = program.start("complete", ["cwd"]);
  const failing = program.start("complete", ["cwd"]);
  const cancelled = program.start("complete", ["cwd"]);
  program.dispose();

  assert.equal(session.step(1).state, "yielded");
  const pending = session.step();
  assert.equal(pending.state, "host_call");
  assert.equal(pending.name, "host.lookup");
  assert.deepEqual(pending.args, ["cwd"]);
  assert.throws(() => session.step(), /waiting/);
  assert.throws(() => session.provide(Morrow.none), /List<Int>/);
  session.provide([max]);
  assert.deepEqual(session.step().value, [max]);
  assert.throws(() => session.step(), /closed/);
  assert.equal(failing.step().state, "host_call");
  assert.equal(failing.provideError("offline").trap.trap, "HostError");
  cancelled.cancel();
  cancelled.cancel();
  assert.throws(() => cancelled.step(), /closed/);
});

test("cancels a running VM and a call awaiting a host reply", async () => {
  const program = runtime.compile(loop);
  const pending = runtime.compile(hostModules);
  try {
    const vmAbort = new AbortController();
    const reason = new Error("cancelled loop");
    const running = program.call("main", [], { limits: { fuel: 1_000_000 }, sliceFuel: 7, signal: vmAbort.signal });
    setTimeout(() => vmAbort.abort(reason), 0);
    await assert.rejects(running, (error) => error === reason);

    const hostAbort = new AbortController();
    let entered;
    const hostStarted = new Promise((resolve) => { entered = resolve; });
    const waiting = pending.call("complete", ["cwd"], {
      signal: hostAbort.signal,
      hosts: { "host.lookup": async () => {
        entered();
        return new Promise(() => {});
      } },
    });
    await hostStarted;
    hostAbort.abort();
    await assert.rejects(waiting, { name: "AbortError" });
    assert.deepEqual((await pending.call("complete", ["cwd"],
      { hosts: { "host.lookup": () => [max] } })).value, [max]);
    await assert.rejects(pending.call("complete", ["cwd"], { signal: hostAbort.signal }), { name: "AbortError" });
  } finally {
    pending.dispose();
    program.dispose();
  }
});

test("keeps result, fuel, and memory identical across slices", async () => {
  const program = runtime.compile({ main: `
    pub fn main() -> Int {
        let mut i = 0
        let mut total = 0
        while i < 80 {
            total += i
            i += 1
        }
        total
    }
  ` });
  try {
    const small = await program.call("main", [], { sliceFuel: 7 });
    const large = await program.call("main", [], { sliceFuel: 1000 });
    assert.equal(small.value, 3160);
    assert.ok(small.fuelUsed > 7 && small.memPeak > 0);
    assert.deepEqual(small, large);
  } finally {
    program.dispose();
  }
});

test("reports OutOfFuel with deterministic counters", async () => {
  const program = runtime.compile(loop);
  try {
    await assert.rejects(() => program.call("main", [], { limits: { fuel: 100 } }), (error) => {
      assert.ok(error instanceof MorrowTrapError);
      assert.equal(error.trap.trap, "OutOfFuel");
      assert.equal(error.fuelUsed, 100);
      assert.ok(error.memPeak > 0);
      assert.match(error.rendered, /fuel/i);
      return true;
    });
  } finally {
    program.dispose();
  }
});

test("evaluates config into JSON, YAML, TOML, KDL, and JSON Schema and diffs snapshots", () => {
  const modules = { config: `
    record App { port: Int, title: String }
    pub fn make(port: Int) -> App { App(port: port, title: "demo") }
  ` };
  const config = runtime.evalConfig(modules, { root: "config", export: "make", args: [8080] });
  assert.deepEqual(JSON.parse(config.json), { port: 8080, title: "demo" });
  assert.deepEqual(JSON.parse(config.json_pretty), JSON.parse(config.json));
  assert.match(config.yaml, /port: 8080/);
  assert.match(config.toml, /port = 8080/);
  assert.match(config.kdl, /8080/);
  assert.equal(config.json_schema.$defs.App.properties.port.type, "integer");
  const exact = runtime.evalConfig(modules, { root: "config", export: "make", args: [max] });
  assert.match(exact.json, /9223372036854775807/);
  const diff = runtime.diffConfig(config.json, '{"port":8081,"title":"demo"}');
  assert.equal(diff.diff.identical, false);
  assert.equal(diff.diff.changes[0].path, "/port");
  assert.equal(diff.diff.changes[0].value, 8081);
  assert.match(diff.rendered, /8080 -> 8081/);
});

test("keeps wide integers exact in nested config diff values", () => {
  const diff = runtime.diffConfig(
    '{"old":9223372036854775807}',
    '{"value":{"9007199254740993":[-9223372036854775808,"i9223372036854775807","quote: \\"","s",1.25e2]}}',
  );
  assert.deepEqual(diff.diff.changes, [
    { path: "/old", op: "remove", old_value: max },
    { path: "/value", op: "add", value: { "9007199254740993": [min, "i9223372036854775807", 'quote: "', "s", 125] } },
  ]);
});

test("runs Morrow tests with mocks and describes reachable externs and constants", () => {
  const sources = { ...hostModules, main: `
    ${hostModules.main}
    pub const LABEL = "demo"
    pub fn pure() -> Int { 1 }
    test "mock lookup" {
        mock host.lookup = |cwd| [cwd.byte_len()]
        assert_eq(complete("abc"), [3])
    }
    test "fails" {
        assert_eq(pure(), 2)
    }
  ` };
  const program = runtime.compile(sources);
  try {
    assert.deepEqual(program.reaches("complete"), ["host.lookup"]);
    assert.deepEqual(program.reaches("pure"), []);
    assert.deepEqual(program.schema.externs[0], { name: "host.lookup", params: ["String"], return: "List<Int>" });
    assert.deepEqual(program.consts, [{ name: "LABEL", type: "String", value: "demo" }]);
    const report = runtime.runTests(sources, "main", { fuel: 10000 });
    assert.equal(report.passed, 1);
    assert.equal(report.failed, 1);
    assert.equal(report.tests.find(({ name }) => name === "mock lookup").ok, true);
    assert.equal(report.tests.find(({ name }) => name === "fails").error.trap, "AssertionFailed");
  } finally {
    program.dispose();
  }
});

test("diffs static capabilities and verifies plugins against a canonical contract", () => {
  const host = "pub extern fn log(msg: String) -> Unit\npub extern fn fetch(url: String) -> Int\n";
  const v1 = "import host\npub fn main() -> Int { host.log(\"a\")\n 1 }\n";
  const v2 = "import host\npub fn main() -> Int { host.fetch(\"x\") }\n";
  const same = runtime.reachDiff({ oldSource: v1, newSource: v1, libs: { host } });
  assert.equal(same.widened, false);
  assert.equal(same.changed, false);
  const widened = runtime.reachDiff({ oldSource: v1, newSource: v2, libs: { host } });
  assert.equal(widened.widened, true);
  assert.deepEqual(widened.diff.added_edges, [{ export: "main", extern: "host.fetch" }]);
  const rebased = runtime.reachDiff({
    oldReachJson: JSON.stringify(widened.new_reach), newSource: v2, libs: { host },
  });
  assert.equal(rebased.changed, false);

  const contract = JSON.stringify({
    schema_version: 1, interface: "host",
    exports: [{ name: "main", signature: "() -> Int", types: {} }],
    externs: [{ name: "host.log", signature: "(String) -> Unit", types: {} }],
    consts: [],
  });
  const program = runtime.compile({ main: v2, host });
  try {
    const result = program.verifyContractReport(contract);
    assert.equal(result.valid, false);
    assert.deepEqual(result.errors, [
      "plugin imports extern `host.fetch`, which the `host` interface does not declare",
    ]);
  } finally {
    program.dispose();
  }
});

test("recursive records preserve nested children through WASM", async () => {
  const program = runtime.compile({ main: `
    pub record Section { name: String, children: List<Section> = [] }
    const NAMES = ["Files", "Help"]
    pub fn add(s: Section) -> Section {
        Section(..s, children: s.children.concat([Section(name: NAMES[1])]))
    }
  ` });
  try {
    const leaf = Morrow.record("Section", ["Files", []]);
    const input = Morrow.record("Section", ["Start", [leaf]]);
    const help = Morrow.record("Section", ["Help", []]);
    assert.deepEqual((await program.call("add", [input])).value,
      Morrow.record("Section", ["Start", [leaf, help]]));
  } finally {
    program.dispose();
  }
});

test("strict layers keep sparse edits and report input history", () => {
  const modules = { main: `
    type Port = Int where self > 0 && self <= 65535
    record Web { port: Port = 80, banner: Option<String> = Some("default") }
    patch Edit for Web
    pub pure fn main(web: Web) -> Web { web }
    pub pure fn edit(change: Edit) -> Edit { change }
  ` };
  const host = { name: "host", json: '{"web":{"port":443}}' };
  const layers = [{ name: "base", json: '{"web":{"port":80}}' }, host];
  const result = runtime.evalConfigLayers(modules, layers, { explain: "web.port" });
  assert.equal(runtime.evalConfigLayers(modules, layers, { explain: null }).json, result.json);
  assert.deepEqual(JSON.parse(result.json), { port: 443, banner: "default" });
  assert.equal(result.input_schema.$defs.Web.properties.port.maximum, 65535);
  assert.equal(result.explanation.path, "web.port");
  assert.throws(() => runtime.evalConfigLayers(modules, layers, { denyConflicts: true }), /conflict/);
  assert.throws(() => runtime.evalConfigLayers(modules, [{ name: "bad", json: '{"web":{"port":0}}' }]), /web.port/);
  for (const change of [{}, { banner: null }, { banner: "x" }]) {
    const layer = { name: "profile", json: JSON.stringify({ change }) };
    const edit = runtime.evalConfigLayers(modules, [layer], { export: "edit" });
    assert.deepEqual(JSON.parse(edit.json), change);
  }
});

test("snapshots, restores across host calls, and replays recorded transcripts", async () => {
  const program = runtime.compile({
    host: "pub extern fn lookup(key: String) -> Int",
    main: `
      import host
      pub fn run(key: String) -> Int uses [host.lookup] {
          let mut total = host.lookup(key)
          let mut i = 0
          while i < 10 {
              total = total + i
              i = i + 1
          }
          total
      }
    `,
  });
  try {
    // Pause at a host call, snapshot, restore into a new session, answer the host call,
    // snapshot again while yielded, restore again, and finish.
    const first = program.start("run", ["alpha"], { limits: { fuel: 10_000 } });
    let step = first.step(100);
    assert.equal(step.state, "host_call");
    assert.equal(step.name, "host.lookup");
    assert.deepEqual(step.args, ["alpha"]);

    const snapHost = first.snapshot();
    assert.equal(snapHost.state, "host_call");
    assert.ok(snapHost.checkpointBytes > 0);
    first.cancel();

    const restoredHost = program.restore(snapHost.checkpoint, { limits: { fuel: 10_000 } });
    assert.equal(restoredHost.step.state, "host_call");
    assert.equal(restoredHost.step.name, "host.lookup");
    assert.equal(restoredHost.session.provide(100), undefined);

    const yielded = restoredHost.session.step(5);
    assert.equal(yielded.state, "yielded");
    const snapYielded = restoredHost.session.snapshot();
    assert.equal(snapYielded.state, "yielded");
    restoredHost.session.cancel();

    const restoredYielded = program.restore(snapYielded.checkpoint, { limits: { fuel: 10_000 } });
    assert.equal(restoredYielded.step.state, "yielded");
    const done = restoredYielded.session.step(10_000);
    assert.equal(done.state, "done");
    assert.equal(done.value, 145);

    // Replay a recorded v1 transcript offline without live host functions.
    const transcript = {
      version: 1,
      program_sha256: program.sha256,
      export: "run",
      args: [{ string: "alpha" }],
      limits: { fuel: 10_000, memory_bytes: 1_048_576, call_depth: 64 },
      calls: [{ extern: "host.lookup", args: [{ string: "alpha" }], host_fuel: 0, reply: { ok: { int: 100 } } }],
      outcome: { value: { int: 145 } },
      stats: { fuel_used: done.fuelUsed, mem_peak: done.memPeak },
    };
    const replayed = program.replay(JSON.stringify(transcript));
    assert.equal(replayed.verified, true);
    assert.equal(replayed.callsReplayed, 1);
    assert.equal(replayed.state, "done");
    assert.equal(replayed.value, 145);
    assert.equal(replayed.fuelUsed, done.fuelUsed);
    assert.equal(replayed.memPeak, done.memPeak);

    const replayedBigInt = program.replay(transcript, { bigInt: true });
    assert.equal(replayedBigInt.value, 145n);
  } finally {
    program.dispose();
  }
});
