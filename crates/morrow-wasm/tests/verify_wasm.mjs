import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";

const path = process.argv[2] ?? new URL(
  "../../../target/wasm32-unknown-unknown/size/morrow_wasm.wasm",
  import.meta.url,
);
const wasm = readFileSync(path);
const module = new WebAssembly.Module(wasm);
assert.equal(WebAssembly.Module.imports(module).length, 0);
assert.deepEqual(
  WebAssembly.Module.exports(module).map(({ name }) => name).sort(),
  ["memory", "morrow_abi", "morrow_alloc", "morrow_call", "morrow_free"],
);
const { exports: abi } = new WebAssembly.Instance(module, {});
assert.equal(abi.morrow_abi(), 1);
const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });

function callBuffer(ptr, len) {
  const packed = abi.morrow_call(ptr, len);
  const outPtr = Number(packed >> 32n & 0xffff_ffffn);
  const outLen = Number(packed & 0xffff_ffffn);
  assert.notEqual(outPtr, 0);
  try {
    return JSON.parse(decoder.decode(new Uint8Array(abi.memory.buffer, outPtr, outLen)));
  } finally {
    abi.morrow_free(outPtr, outLen);
  }
}

function rpcBytes(bytes) {
  const ptr = abi.morrow_alloc(bytes.length);
  assert.notEqual(ptr, 0);
  try {
    new Uint8Array(abi.memory.buffer, ptr, bytes.length).set(bytes);
    return callBuffer(ptr, bytes.length);
  } finally {
    abi.morrow_free(ptr, bytes.length);
  }
}

function rpc(request) {
  return rpcBytes(encoder.encode(JSON.stringify(request)));
}

const good = (request) => {
  const response = rpc(request);
  assert.equal(response.ok, true, JSON.stringify(response));
  return response;
};

const bad = (request, pattern) => {
  const response = rpc(request);
  assert.equal(response.ok, false, JSON.stringify(response));
  assert.match(response.error, pattern);
};

assert.equal(callBuffer(0, 0).ok, false);
assert.match(rpcBytes(Uint8Array.of(0xff)).error, /UTF-8/);
assert.match(rpcBytes(encoder.encode('{"op":"version","op":"start"}')).error, /duplicate/);
assert.match(rpcBytes(encoder.encode("[".repeat(130) + "]".repeat(130))).error, /nesting/);
bad({ op: "unknown" }, /unknown operation/);

const version = good({ op: "version" });
assert.match(version.version, /^\d+\.\d+\.\d+/);
assert.equal(version.abi, 1);
assert.ok(version.std_modules.includes("std.regex"));

const root = "main";
const sources = {
  main: `import host
pub const LABEL = "demo"

pub fn complete(prefix: String) -> List<Int> {
    host.lookup(prefix)
}

pub fn square(n: Int) -> Int { n * n }

test "square works" {
    assert_eq(square(3), 9)
}

test "reports a failure" {
    assert_eq(square(2), 5)
}
`,
  host: "pub extern fn lookup(prefix: String) -> List<Int>\n",
};

const checked = good({ op: "check", root, sources });
assert.deepEqual(checked.diagnostics, []);
assert.equal(checked.rendered, "");
assert.equal(checked.schema_json.exports.find(({ name }) => name === "square").name, "square");

const typo = 'pub fn main() -> Int { "abc".byte_lne() }';
const invalid = rpc({ op: "check", root, sources: { main: typo } });
assert.equal(invalid.ok, false);
assert.match(invalid.rendered, /byte_lne/);
assert.ok(invalid.fixes.some(({ edits }) => edits.some(({ new_text }) => new_text === "byte_len")));
const diag = invalid.diagnostics.find(({ message }) => message.includes("byte_lne"));
for (const field of ["line", "col", "end_line", "end_col"]) assert.ok(diag[field] > 0);
assert.match(diag.code, /^E\d+$/);
assert.ok(diag.fixes.length > 0);
assert.equal(good({ op: "apply_fixes", root, sources: { main: typo } }).applied, 0);

const immutable = {
  a: "pub fn helper() -> Int { 1 }",
  main: "import a\npub fn main() -> Int {\n    let x = a.helper()\n    x = 2\n    x\n}",
};
const fixed = good({ op: "apply_fixes", root, sources: immutable });
assert.equal(fixed.applied, 1);
assert.match(fixed.source, /let mut x/);
good({ op: "check", root, sources: { ...immutable, main: fixed.source } });

const formatted = good({ op: "format", source: "pub fn main()->Int{1}" }).source;
assert.match(formatted, /pub fn main\(\) -> Int \{/);
assert.equal(good({ op: "format", source: formatted }).source, formatted);
assert.equal(rpc({ op: "format", source: "pub fn {" }).ok, false);

const built = good({ op: "compile", root, sources });
const { handle, schema, sha256 } = built;
assert.equal(sha256, schema.program_sha256);
assert.match(sha256, /^[0-9a-f]{64}$/);
assert.ok(built.bytecode_bytes > 0);
assert.deepEqual(schema.exports.find(({ name }) => name === "complete").may_call, ["host.lookup"]);
assert.deepEqual(schema.exports.find(({ name }) => name === "square").may_call, []);
assert.ok(schema.externs.some(({ name }) => name === "host.lookup"));
assert.ok(schema.consts.some(({ name, value }) => name === "LABEL" && value === "demo"));
assert.equal(checked.schema_json.program_sha256, sha256);

const tests = good({ op: "run_tests", root, sources, fuel: 100000, memory: 1048576 });
assert.equal(tests.passed, 1);
assert.equal(tests.failed, 1);
const [passed, failed] = tests.tests;
assert.equal(passed.name, "square works");
assert.equal(passed.ok, true);
assert.equal(passed.error, null);
assert.ok(passed.fuel_used > 0);
assert.ok(passed.mem_peak > 0);
assert.equal(failed.ok, false);
assert.equal(failed.error.trap, "AssertionFailed");

const start = {
  op: "start", handle, export: "complete", args_json: '["\\u00e9\\ud83d\\ude00"]',
  fuel: 100000, memory: 1048576, depth: 64, defer_all: true,
};
const { session } = good(start);
bad({ op: "provide", session, value_json: "[]" }, /not waiting/);
let current = good({ op: "step", session, slice_fuel: 1 });
assert.equal(current.state, "yielded");
assert.ok(current.fuel_used > 0 && current.mem_peak > 0);
assert.equal(current.fuel_remaining, start.fuel - current.fuel_used);
const yieldedFuel = current.fuel_used;
current = good({ op: "step", session, slice_fuel: 50 });
assert.equal(current.state, "host_call");
assert.equal(current.extern_name, "host.lookup");
assert.deepEqual(current.args_json, ["é😀"]);
assert.ok(current.fuel_used > yieldedFuel && current.mem_peak > 0);
bad({ op: "step", session }, /waiting/);
bad({ op: "provide", session, value_json: '"wrong"' }, /List<Int>/);
good({ op: "provide", session, value_json: "[7, 9]", error: null, extra_fuel: 3 });
const done = good({ op: "step", session, slice_fuel: 50 });
assert.equal(done.state, "done");
assert.deepEqual(done.value_json, [7, 9]);
assert.equal(done.value_canonical, "[7, 9]");
assert.ok(done.fuel_used >= current.fuel_used + 3);
bad({ op: "step", session }, /unknown session/);

const transcript = {
  version: 1, program_sha256: sha256, export: start.export,
  args: [{ string: "é😀" }],
  limits: { fuel: start.fuel, memory_bytes: start.memory, call_depth: start.depth },
  calls: [{
    extern: current.extern_name, args: [{ string: "é😀" }],
    host_fuel: 3, reply: { ok: { list: [{ int: "7" }, { int: "9" }] } },
  }],
  outcome: { value: { list: [{ int: "7" }, { int: "9" }] } },
  stats: { fuel_used: done.fuel_used, mem_peak: done.mem_peak },
};
const replay = good({ op: "replay", handle, transcript_json: JSON.stringify(transcript) });
assert.equal(replay.verified, true);
assert.equal(replay.calls_replayed, 1);
assert.deepEqual(replay.value_json, done.value_json);
transcript.calls[0].host_fuel++;
bad({ op: "replay", handle, transcript_json: transcript }, /fuel|stats/i);

const errored = good(start).session;
assert.equal(good({ op: "step", session: errored }).state, "host_call");
const hostTrap = good({ op: "provide", session: errored, error: "lookup unavailable" });
assert.equal(hostTrap.trap.trap, "HostError");
assert.match(hostTrap.rendered, /lookup unavailable/);
bad({ op: "step", session: errored }, /unknown session/);

const denied = good({ ...start, defer_all: false }).session;
assert.equal(good({ op: "step", session: denied }).trap.trap, "HostError");
const exhaustedAtStart = good({ ...start, memory: 0 });
assert.equal(exhaustedAtStart.trap.trap, "OutOfMemory");
assert.equal(exhaustedAtStart.session, undefined);

const cancelled = good(start).session;
assert.equal(good({ op: "step", session: cancelled }).state, "host_call");
good({ op: "cancel", session: cancelled });
bad({ op: "provide", session: cancelled, value_json: "[]" }, /unknown session/);
const kept = good({ op: "start", handle, export: "square", args_json: [4] }).session;
good({ op: "drop", handle });
assert.equal(good({ op: "step", session: kept }).value_json, 16);
bad(start, /unknown program handle/);

const forever = good({
  op: "compile", root, sources: { main: "pub fn main() -> Int {\n    while true {}\n    0\n}" },
}).handle;
function exhaust(slice) {
  const { session } = good({ op: "start", handle: forever, export: "main", fuel: 100 });
  for (let i = 0; i <= 100; i++) {
    const stepped = good({ op: "step", session, slice_fuel: slice });
    if (stepped.state === "trap") return stepped;
    assert.equal(stepped.state, "yielded");
    assert.equal(stepped.fuel_remaining, 100 - stepped.fuel_used);
  }
  assert.fail("loop did not exhaust its fuel");
}
const trapped = exhaust(1);
assert.equal(trapped.trap.trap, "OutOfFuel");
assert.match(trapped.rendered, /fuel/i);
assert.equal(trapped.fuel_used, 100);
assert.deepEqual(exhaust(31), trapped);
good({ op: "drop", handle: forever });

const bench = good({ op: "bench_sandboxes", count: 3 });
assert.equal(bench.count, 3);
assert.ok(bench.total_fuel > 0);
assert.equal(good({ op: "bench_sandboxes", count: 1 }).total_fuel * 3, bench.total_fuel);
assert.equal(good({ op: "bench_sandboxes", count: 10001 }).count, 10000);

// v0.9: deterministic profiles and their diff.
const fibSources = (body) => ({ main: `fn fib(n: Int) -> Int {\n${body}\n}\n\npub fn main(n: Int) -> Int {\n    fib(n)\n}\n` });
const naive = fibSources("    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }");
const looped = fibSources("    let mut a = 0\n    let mut b = 1\n    for _ in 0..n {\n        let next = a + b\n        a = b\n        b = next\n    }\n    a");
const profileOf = (sources) => good({ op: "profile_run", root, sources, export: "main", args_json: [10] });
const base = profileOf(naive);
assert.equal(base.report.format, "morrow-profile");
assert.equal(base.attributed_fuel, base.report.total_fuel);
assert.equal(profileOf(naive).profile_json, base.profile_json);
const head = profileOf(looped);
const profileDiff = good({ op: "profile_diff", base_json: base.profile_json, head_json: head.profile_json });
assert.ok(profileDiff.diff.fuel.new < profileDiff.diff.fuel.old);

// v0.9: sealed checkpoints refuse a wrong key and a flipped bit before restore.
const asker = good({ op: "compile", root, sources: { main: "extern fn ask() -> Int\n\npub fn main() -> Int {\n    ask() + 1\n}\n" } }).handle;
const waiting = good({ op: "start", handle: asker, export: "main" }).session;
assert.equal(good({ op: "step", session: waiting }).state, "host_call");
const sealed = good({ op: "checkpoint_seal", session: waiting, key: "k", key_id: "k1", workflow_id: "wf", created_at_ms: 7 });
assert.equal(good({ op: "checkpoint_inspect_sealed", sealed: sealed.sealed }).workflow_id, "wf");
bad({ op: "checkpoint_open", handle: asker, sealed: sealed.sealed, key: "other" }, /authentication failed/);
const flipped = Buffer.from(sealed.sealed, "base64");
flipped[20] ^= 1;
bad({ op: "checkpoint_open", handle: asker, sealed: flipped.toString("base64"), key: "k" }, /authentication failed/);
const opened = good({ op: "checkpoint_open", handle: asker, sealed: sealed.sealed, key: "k", expected_workflow_id: "wf" });
assert.equal(opened.state, "host_call");
good({ op: "provide", session: opened.session, value_json: 41 });
assert.equal(good({ op: "step", session: opened.session }).value_json, 42);

// v0.9: MCP tools become a typed interface.
const mcp = good({
  op: "interface_from_mcp",
  tools_json: { tools: [{ name: "post_reply", inputSchema: { type: "object", properties: { body: { type: "string" } }, required: ["body"] } }] },
});
assert.match(mcp.source, /pub extern fn post_reply\(/);

// Morrow Replay: open a recording, list its calls, fork at a reply, answer the new
// question, compare the timelines, and export the fork as a test that passes.
const replaySources = {
  main: "extern fn ask(n: Int) -> Int\n\npub fn main() -> Int {\n    let a = ask(1)\n    let b = ask(a)\n    a + b\n}\n",
};
const asked = good({ op: "compile", root, sources: replaySources });
const recording = good({ op: "start", handle: asked.handle, export: "main", defer_all: true }).session;
const firstAsk = good({ op: "step", session: recording });
assert.equal(firstAsk.state, "host_call");
assert.deepEqual(firstAsk.args_json, [1]);
good({ op: "provide", session: recording, value_json: 2 });
const secondAsk = good({ op: "step", session: recording });
assert.equal(secondAsk.state, "host_call");
assert.deepEqual(secondAsk.args_json, [2]);
good({ op: "provide", session: recording, value_json: 3 });
const recorded = good({ op: "step", session: recording });
assert.equal(recorded.value_json, 5);
const askTranscript = {
  version: 1, program_sha256: asked.sha256, export: "main", args: [],
  limits: { fuel: 1000000, memory_bytes: 16777216, call_depth: 256 },
  calls: [
    { extern: firstAsk.extern_name, args: [{ int: "1" }], host_fuel: 0, reply: { ok: { int: "2" } } },
    { extern: secondAsk.extern_name, args: [{ int: "2" }], host_fuel: 0, reply: { ok: { int: "3" } } },
  ],
  outcome: { value: { int: "5" } },
  stats: { fuel_used: recorded.fuel_used, mem_peak: recorded.mem_peak },
};
good({ op: "replay", handle: asked.handle, transcript_json: askTranscript });
good({ op: "drop", handle: asked.handle });

const debugOpened = good({ op: "debug_open", root, sources: replaySources, transcript_json: JSON.stringify(askTranscript) });
const debug = debugOpened.debug;
assert.equal(debugOpened.timeline_id, 0);
assert.equal(debugOpened.host_calls, 2);
const recordedCalls = good({ op: "debug_calls", session: debug });
assert.equal(recordedCalls.total, 2);
assert.deepEqual(recordedCalls.provenance, ["recorded", "recorded"]);
assert.equal(recordedCalls.timelines.length, 1);
assert.ok(recordedCalls.retained_checkpoint_bytes > 0);

// Answer the first ask with 10 instead of 2. The second ask now has new arguments,
// so the fork pauses there until it gets its own reply.
const debugForked = good({ op: "debug_fork", session: debug, label: "bigger first answer", call_index: 0, reply_json: 10 });
assert.equal(debugForked.timeline_id, 1);
assert.equal(debugForked.status, "awaiting_reply");
assert.equal(debugForked.pending.call_index, 1);
bad({ op: "debug_compare", session: debug, timeline_a: 0, timeline_b: 1 }, /./);
bad({ op: "debug_provide", session: debug, timeline_id: 1, reply_json: '"wrong"' }, /ask/);
const debugProvided = good({ op: "debug_provide", session: debug, timeline_id: 1, reply_json: 1 });
assert.equal(debugProvided.status, "complete");
assert.equal(debugProvided.active_timeline, 1);

const debugCompared = good({ op: "debug_compare", session: debug, timeline_a: 0, timeline_b: 1 });
assert.equal(debugCompared.diff.divergence_call_index, 0);
assert.equal(debugCompared.diff.outcome_changed, true);
assert.deepEqual(debugCompared.diff.call_comparisons.map(({ status }) => status), ["reply_changed", "both_changed"]);

const debugTest = good({ op: "debug_test", session: debug, timeline_id: 1, test_name: "bigger first answer" });
assert.equal(debugTest.test_name, "bigger first answer");
const forkTests = good({
  op: "run_tests", root, sources: { main: `${replaySources.main}\n${debugTest.source}` },
  fuel: 100000, memory: 1048576,
});
assert.equal(forkTests.failed, 0, JSON.stringify(forkTests));
assert.equal(forkTests.passed, 1);
good({ op: "debug_close", debug });
bad({ op: "debug_calls", session: debug }, /unknown debug session/);

console.log(`Verified all RPC operations, 5 exports, and 0 imports. WASM: ${wasm.length} bytes raw, ${gzipSync(wasm, { level: 9 }).length} bytes gzip.`);
