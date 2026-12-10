// Lab logic against the bundled WASM module, without a browser.
// Run: node --test site/tests/labs.test.mjs

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { test } from "node:test";

import { ATTACKS, CAPABILITIES } from "../labs/attacks.js";
import { ReplyBook, plainToTagged } from "../labs/host-values.js";
import { FLIP_TARGETS, base64ToBytes, bytesToBase64, flipBit, readHeader } from "../labs/mrck.js";
import { LAB_ALIASES, LAB_ORDER, PRESETS, TOUR, sourcesFor, toggleNetFetch, toggleTourBreak } from "../labs/presets.js";
import {
  TRACE_BELOW_FUEL, deniedLines, explain, fingerprint, isContained, readStack, runExport, runVerified, sliceFor,
  stackNames, trapStack, vet,
} from "../labs/sandbox-run.js";
import { decodeShare, encodeShare, isShareHash, shareInt, shareText } from "../labs/share.js";
import { answerHostCall, recordRun, typedArgs } from "../labs/stepped-run.js";
import { AGENT_SOURCE, runAgentScenario, sneakySource } from "../labs/agent-scenario.js";
import { readEnvelope, sealedFlipTargets } from "../labs/mrse.js";
import { flameRows, flameTree } from "../labs/profiler.js";
import { runTour } from "../labs/tour.js";
import { HERO_SOURCE, HERO_TOOLS, diagnosticLines, runHero, toggleDelete } from "../hero.js";
import { ATTACK_COUNTERS } from "./expected.mjs";
import { loadRuntime } from "./wasm.mjs";

const DEFAULT_LIMITS = { fuel: 100000, memory: 1048576, depth: 64 };

const granted = () => new Set(CAPABILITIES.filter((cap) => cap.granted).map((cap) => cap.name));
const attackById = (id) => ATTACKS.find((entry) => entry.id === id);

// Vet and run an attack the way the sandbox page does, and return its outcome.
async function sandboxOutcome(call, attack, source = attack.source) {
  const limits = { ...DEFAULT_LIMITS, ...attack.limits };
  const vetted = await vet(call, source, granted());
  const base = { limits, vetted, runs: [], stopped: false };
  if (!vetted.ok) return { ...base, kind: vetted.stage === "compiler" ? "compiler" : "load" };
  const runs = [];
  for (const row of vetted.reach) runs.push(await runVerified(call, vetted.handle, row.export, limits));
  return { ...base, kind: "ran", runs };
}

async function compilePreset(call, key, source = PRESETS[key].source) {
  const preset = PRESETS[key];
  return call("compile", { root: preset.root, sources: sourcesFor(preset, source) });
}

test("the module imports nothing from its host", async () => {
  const runtime = await loadRuntime();
  assert.deepEqual(runtime.imports, []);
  const version = await runtime.call("version");
  assert.match(version.version, /^\d+\.\d+\.\d+/);
});

test("every lab preset compiles, except the one that shows diagnostics", async () => {
  const { call } = await loadRuntime();
  assert.deepEqual(Object.keys(PRESETS).sort(), [...LAB_ORDER].sort());
  for (const alias of Object.values(LAB_ALIASES)) assert.ok(LAB_ORDER.includes(alias));
  for (const key of LAB_ORDER) {
    const built = await compilePreset(call, key);
    if (key === "diagnostics") {
      assert.equal(built.ok, false);
      assert.ok(built.diagnostics.length >= 1);
    } else {
      assert.equal(built.ok, true, `${key}: ${built.rendered || built.error}`);
    }
  }
});

test("time travel: a recorded run with host calls opens, seeks, and rewinds", async () => {
  const { call } = await loadRuntime();
  const preset = PRESETS["time-travel"];
  const built = await compilePreset(call, "time-travel");
  const limits = { fuel: preset.fuel, memory: 1048576, depth: 64 };
  const recorded = await recordRun(call, {
    handle: built.handle, schema: built.schema, exportName: preset.export,
    args: JSON.parse(preset.args), limits, book: ReplyBook.parse(preset.replies),
  });
  assert.equal(recorded.ok, true, recorded.error);
  assert.equal(recorded.calls.length, 3);
  assert.equal(recorded.final.state, "done");

  const opened = await call("debug_open", {
    root: preset.root, sources: sourcesFor(preset, preset.source), transcript_json: JSON.stringify(recorded.transcript),
  });
  assert.equal(opened.ok, true, opened.error);
  assert.equal(opened.total_fuel, recorded.final.fuel_used);

  const timeline = await call("debug_timeline", { debug: opened.debug, max_points: 600 });
  assert.equal(timeline.points.at(-1).event, "end");
  assert.equal(timeline.points.filter((point) => point.event === "host_call").length, 3);

  // Two stops at the same step are identical apart from why the debugger stopped there.
  const sameStop = ({ reason, ...rest }) => rest;
  const locals = (stop) => Object.fromEntries(stop.frames[0].locals.map((local) => [local.name, local.text]));
  const middle = await call("debug_seek", { debug: opened.debug, step: Math.floor(opened.last_step / 2) });
  const later = await call("debug_seek", { debug: opened.debug, step: opened.last_step - 1 });
  assert.notDeepEqual(locals(later.stop), locals(middle.stop));
  const rewound = await call("debug_seek", { debug: opened.debug, step: middle.stop.step });
  assert.deepEqual(sameStop(rewound.stop), sameStop(middle.stop));

  const back = await call("debug_step", { debug: opened.debug, kind: "back" });
  assert.equal(back.stop.step, middle.stop.step - 1);
  const forward = await call("debug_step", { debug: opened.debug, kind: "forward" });
  assert.deepEqual(sameStop(forward.stop), sameStop(middle.stop));
  await call("debug_close", { debug: opened.debug });
});

test("checkpoint: a frozen run finishes identically in a second instance", async () => {
  const preset = PRESETS.checkpoint;
  const limits = { fuel: preset.fuel, memory: preset.memory, depth: preset.depth };
  const args = JSON.parse(preset.args);

  // The uninterrupted reference run.
  const reference = await loadRuntime();
  const refBuilt = await compilePreset(reference.call, "checkpoint");
  const plain = await recordRun(reference.call, {
    handle: refBuilt.handle, schema: refBuilt.schema, exportName: preset.export, args, limits,
    book: ReplyBook.parse(preset.replies),
  });
  assert.equal(plain.final.state, "done");

  // Instance A runs to the second host call, then freezes.
  const a = await loadRuntime();
  const aBuilt = await compilePreset(a.call, "checkpoint");
  const book = ReplyBook.parse(preset.replies);
  const started = await a.call("start", {
    handle: aBuilt.handle, export: preset.export, args_tagged: typedArgs(aBuilt.schema, preset.export, args),
    ...limits, defer_all: true, tagged: true,
  });
  let res = started;
  let answered = 0;
  while (answered < 1 || res.state !== "host_call") {
    res = await a.call("step", { session: started.session, slice_fuel: 25 });
    assert.ok(res.state === "yielded" || res.state === "host_call", res.state);
    if (res.state === "host_call" && answered < 1) {
      res = (await answerHostCall(a.call, started.session, res, aBuilt.schema, book)).response;
      answered++;
    }
  }
  const frozen = await a.call("vm_snapshot", { session: started.session });
  assert.equal(frozen.ok, true, frozen.error);
  const bytes = base64ToBytes(frozen.checkpoint);
  assert.equal(bytes.length, frozen.checkpoint_bytes);
  const header = readHeader(bytes);
  assert.equal(header.magic, "MRCK");
  assert.equal(header.totalLen, bytes.length);
  assert.equal(header.programSha256, aBuilt.schema.program_sha256);
  assert.equal(header.pendingHostCall, true);

  // Instance B has never seen the run. It thaws the bytes and finishes.
  const b = await loadRuntime();
  const bBuilt = await compilePreset(b.call, "checkpoint");
  const restore = (checkpoint, max = limits) => b.call("vm_restore", {
    handle: bBuilt.handle, checkpoint, ...max, defer_all: true, tagged: true,
  });

  for (const target of FLIP_TARGETS.filter((entry) => entry.rejected)) {
    const refused = await restore(bytesToBase64(flipBit(bytes, target.offset, target.mask)));
    assert.equal(refused.ok, false, `${target.id} flip must be rejected`);
    assert.match(refused.error, /^invalid checkpoint: /);
  }
  const lowCeiling = await restore(frozen.checkpoint, { ...limits, fuel: Math.floor(limits.fuel / 2) });
  assert.equal(lowCeiling.ok, false);
  assert.match(lowCeiling.error, /fuel limit exceeds the allowed limit/);

  const restored = await restore(frozen.checkpoint);
  assert.equal(restored.ok, true, restored.error);
  let step = restored;
  while (step.state !== "done" && step.state !== "trap") {
    if (step.state === "host_call") {
      const provided = (await answerHostCall(b.call, restored.session, step, bBuilt.schema, book)).response;
      assert.equal(provided.ok, true, provided.error);
      if (provided.state === "trap") assert.fail(provided.rendered);
    }
    step = await b.call("step", { session: restored.session, slice_fuel: 25 });
    assert.equal(step.ok, true, step.error);
  }
  assert.equal(step.state, "done", JSON.stringify(step));
  assert.equal(step.value_canonical, plain.final.value_canonical);
  assert.equal(step.fuel_used, plain.final.fuel_used);
  assert.equal(step.mem_peak, plain.final.mem_peak);
});

test("capabilities: adding a host call widens the reach diff", async () => {
  const { call } = await loadRuntime();
  const preset = PRESETS.capabilities;
  const same = await call("reach_diff", { old_source: preset.source, new_source: preset.source, libs: preset.libs });
  assert.equal(same.widened, false);
  assert.equal(same.changed, false);

  const widenedSource = toggleNetFetch(preset.source);
  assert.notEqual(widenedSource, null);
  const widened = await call("reach_diff", { old_source: preset.source, new_source: widenedSource, libs: preset.libs });
  assert.equal(widened.widened, true);
  assert.match(widened.rendered, /^\+ \w+ -> host\.net_fetch$/m);
  assert.equal(toggleNetFetch(widenedSource), preset.source);
});

test("sandbox: every attack ends in its typed trap with exact, repeatable counters", async () => {
  const { call } = await loadRuntime();
  for (const attack of ATTACKS.filter((entry) => entry.id !== "capability-escape")) {
    const vetted = await vet(call, attack.source, granted());
    assert.equal(vetted.ok, true, attack.id);
    const limits = { ...DEFAULT_LIMITS, ...attack.limits };
    assert.deepEqual(Object.keys(ATTACK_COUNTERS[attack.id]), Object.keys(attack.expect));
    for (const [name, want] of Object.entries(ATTACK_COUNTERS[attack.id])) {
      assert.equal(attack.expect[name], want.trap);
      const first = await runExport(call, vetted.handle, name, limits);
      const second = await runExport(call, vetted.handle, name, limits);
      assert.equal(first.state, "trap", `${attack.id}.${name}`);
      assert.deepEqual(
        { trap: first.trap, fuel: first.fuel_used, mem: first.mem_peak }, want, `${attack.id}.${name}`,
      );
      assert.equal(fingerprint(second), fingerprint(first));
    }
  }
});

test("sandbox: the fuel limit decides exactly where a runaway loop stops", async () => {
  const { call } = await loadRuntime();
  const attack = ATTACKS.find((entry) => entry.id === "infinite-loop");
  const vetted = await vet(call, attack.source, granted());
  for (const fuel of [1, 777, 1234567]) {
    const result = await runExport(call, vetted.handle, "main", { ...DEFAULT_LIMITS, fuel });
    assert.equal(result.trap, "OutOfFuel");
    assert.equal(result.fuel_used, fuel);
  }
});

test("sandbox: a script that reaches an ungranted host function is rejected before load", async () => {
  const { call } = await loadRuntime();
  const attack = ATTACKS.find((entry) => entry.id === "capability-escape");
  assert.deepEqual(attack.expect, { main: "rejected" });
  const vetted = await vet(call, attack.source, granted());
  assert.equal(vetted.ok, false);
  assert.equal(vetted.stage, "load");
  assert.equal(vetted.handle, null);
  assert.deepEqual(
    vetted.denied.map((edge) => `${edge.name}:${edge.status}`).sort(),
    ["host.net_fetch:withheld", "read_file:undeclared"],
  );
  assert.match(vetted.contractErrors.join("\n"), /imports extern `read_file`, which the contract does not declare/);
});

test("sandbox: a recorded run keeps every real slice, its call depth, and the trap site", async () => {
  const { call } = await loadRuntime();
  const attack = attackById("infinite-loop");
  const vetted = await vet(call, attack.source, granted());
  const limits = { ...DEFAULT_LIMITS, ...attack.limits };
  assert.equal(sliceFor(limits), Math.ceil(limits.fuel / 28));
  const result = await runExport(call, vetted.handle, "main", limits);

  // 28 slices of 1,786 fuel: 27 pauses and the trap. Each pause is one sample.
  assert.equal(result.sliceFuel, 1786);
  assert.equal(result.slices, 28);
  assert.equal(result.trace.length, 27);
  let before = 0;
  for (const sample of result.trace) {
    assert.ok(sample.fuel > before && sample.fuel < limits.fuel, `fuel ${sample.fuel} after ${before}`);
    assert.ok(sample.fuel - before <= result.sliceFuel + 2, "a slice never runs far past its fuel");
    assert.equal(sample.mem, 80);
    assert.equal(sample.depth, 1);
    assert.equal(sample.stack.length, 1);
    before = sample.fuel;
  }
  assert.deepEqual(result.site, { func: "main", module: "main", line: 5, col: 9 });
  assert.deepEqual(result.stack, ["main"]);
  assert.equal(result.frames, 1);
  assert.equal(result.dropped, true, "the worker dropped the VM when the run ended");

  // Recording must not change the run: the same export unrecorded ends identically.
  const plain = await runExport(call, vetted.handle, "main", limits, { trace: false });
  assert.deepEqual(plain.trace, []);
  assert.equal(fingerprint(plain), fingerprint(result));
});

test("sandbox: a run too short to watch is recorded again in finer slices, with the same result", async () => {
  const { call } = await loadRuntime();

  const overflow = await sandboxOutcome(call, attackById("stack-overflow"));
  const [stack] = overflow.runs;
  assert.equal(stack.result.trace.length, 0, "381 fuel fits inside the first 3,572-fuel slice");
  assert.deepEqual(stack.repeat, { same: true });
  assert.notEqual(stack.telemetry, stack.result);
  assert.equal(fingerprint(stack.telemetry), fingerprint(stack.result));
  assert.equal(stack.telemetry.sliceFuel, Math.ceil(381 / 28));
  const depths = stack.telemetry.trace.map((sample) => sample.depth);
  assert.ok(depths.length >= 20, `only ${depths.length} depth samples`);
  assert.deepEqual(depths, [...depths].sort((a, b) => a - b), "the stack only grows");
  assert.equal(new Set(depths).size, depths.length);
  assert.equal(depths.at(-1), 64);
  // Each sample holds the real stack: main at the root, then ping and pong in turn.
  for (const sample of stack.telemetry.trace) {
    const names = stackNames(stack.telemetry, sample.stack);
    assert.equal(names.length, sample.depth);
    assert.equal(names[0], "main");
    names.slice(1).forEach((name, i) => assert.equal(name, i % 2 === 0 ? "ping" : "pong"));
  }
  assert.equal(stack.telemetry.frames, 64);
  assert.equal(stack.telemetry.omittedFrames, 32);
  const atTrap = trapStack(stack.telemetry);
  assert.equal(atTrap.length, 64);
  assert.deepEqual(atTrap.slice(0, 3), ["main", "ping", "pong"]);
  assert.deepEqual(stack.telemetry.site, { func: "ping", module: "main", line: 3, col: 5 });

  const bomb = await sandboxOutcome(call, attackById("memory-bomb"));
  const [memory] = bomb.runs;
  const peaks = memory.telemetry.trace.map((sample) => sample.mem);
  assert.deepEqual(peaks, [73840, 147568, 295024, 589936], "each doubling shows up as its own sample");
  assert.equal(memory.telemetry.mem_peak, ATTACK_COUNTERS["memory-bomb"].main.mem);
  assert.equal(memory.telemetry.site.line, 5);
  assert.equal(memory.telemetry.dropped, true);

  // The lines each attack is stopped on, as the page marks them in the editor.
  const sites = {};
  for (const id of ["infinite-loop", "memory-bomb", "stack-overflow", "number-poisoning", "out-of-bounds"]) {
    const outcome = id === "stack-overflow" ? overflow : id === "memory-bomb" ? bomb : await sandboxOutcome(call, attackById(id));
    sites[id] = outcome.runs.map((run) => run.result.site.line);
    assert.equal(isContained(outcome), true, id);
  }
  assert.deepEqual(sites, {
    "infinite-loop": [5], "memory-bomb": [5], "stack-overflow": [3], "number-poisoning": [4, 10, 16], "out-of-bounds": [7, 16],
  });
});

test("sandbox: runs above the recording threshold keep the coarse slice and record nothing", async () => {
  const { call } = await loadRuntime();
  assert.equal(TRACE_BELOW_FUEL, 500000);
  assert.equal(sliceFor({ fuel: 500000 }), 17858);
  assert.equal(sliceFor({ fuel: 500001 }), 250000);
  assert.equal(sliceFor({ fuel: 50000000 }), 250000);
  assert.equal(sliceFor({ fuel: 1 }), 1);

  const attack = attackById("infinite-loop");
  const vetted = await vet(call, attack.source, granted());
  const long = await runExport(call, vetted.handle, "main", { ...DEFAULT_LIMITS, fuel: 2000000 });
  assert.equal(long.trap, "OutOfFuel");
  assert.equal(long.fuel_used, 2000000);
  assert.equal(long.slices, 8);
  assert.deepEqual(long.trace, []);
});

test("sandbox: a checkpoint prefix gives the live call stack, and junk gives nothing", async () => {
  const { call } = await loadRuntime();
  const attack = attackById("stack-overflow");
  const vetted = await vet(call, attack.source, granted());
  const started = await call("start", { handle: vetted.handle, export: "main", args_json: [], ...DEFAULT_LIMITS, defer_all: true });
  const paused = await call("step", { session: started.session, slice_fuel: 40 });
  assert.equal(paused.state, "yielded");
  const frozen = await call("vm_snapshot", { session: started.session });
  const live = readStack(frozen.checkpoint);
  assert.ok(live.depth > 2 && live.depth < 64, `depth ${live.depth}`);
  assert.equal(live.stack.length, live.depth);
  await call("cancel", { session: started.session });

  assert.equal(readStack(""), null);
  assert.equal(readStack("not base64 at all!"), null);
  assert.equal(readStack(Buffer.from("MRCK too short").toString("base64")), null);
});

test("sandbox: the plain-words summary names what was tried and which wall stopped it", async () => {
  const { call } = await loadRuntime();
  const repeat = " A second run in a fresh VM matched exactly: same outcome, same fuel, same peak memory.";
  assert.equal(explain(await sandboxOutcome(call, attackById("infinite-loop"))),
    `main() tried to run without end. Every instruction costs fuel, so the VM stopped it at exactly 50,000 fuel on line 5.${repeat}`);
  assert.equal(explain(await sandboxOutcome(call, attackById("memory-bomb"))),
    `main() tried to allocate past the 1.00 MiB memory cap. The VM charges bytes before it allocates, so it refused that allocation on line 5 with peak use at 589,936 B.${repeat}`);
  assert.equal(explain(await sandboxOutcome(call, attackById("stack-overflow"))),
    `main() kept calling deeper until the stack held 64 frames. The depth limit is 64, so the VM refused the next call on line 3.${repeat}`);
  assert.match(explain(await sandboxOutcome(call, attackById("number-poisoning"))),
    /^All 3 exports trapped: not_a_number\(\) with FloatNotFinite, infinity\(\) with FloatNotFinite, and overflow\(\) with IntegerOverflow\. .* Every export ran a second time in a fresh VM and matched exactly/);
  assert.match(explain(await sandboxOutcome(call, attackById("out-of-bounds"))),
    /^Both exports trapped: read_past_end\(\) with IndexOutOfBounds and read_before_start\(\) with IndexOutOfBounds\./);

  const escape = await sandboxOutcome(call, attackById("capability-escape"));
  assert.equal(escape.kind, "load");
  assert.equal(isContained(escape), true);
  assert.equal(explain(escape), "The script compiled, but its compiled program can reach host.net_fetch (withheld by this host) "
    + "and read_file (not part of the host interface). The host reads that list before loading, so it refused the program and 0 instructions executed.");
  assert.deepEqual(deniedLines(attackById("capability-escape").source, escape.vetted.denied), [
    { line: 4, name: "read_file", status: "undeclared" },
    { line: 8, name: "read_file", status: "undeclared" },
    { line: 9, name: "host.net_fetch", status: "withheld" },
  ]);
  // A name inside a string or a comment is not a call, and neither is a longer name.
  assert.deepEqual(deniedLines('let s = "read_file("\n// read_file(x)\nmy_read_file(x)\nother.read_file(x)\nread_file (x)',
    [{ name: "read_file", status: "undeclared" }]).map((entry) => entry.line), [5]);

  const broken = await sandboxOutcome(call, attackById("infinite-loop"), "pub fn main() -> Int { nope }");
  assert.equal(broken.kind, "compiler");
  assert.equal(broken.vetted.errorCount, 1);
  assert.equal(isContained(broken), false);
  assert.match(explain(broken), /^The compiler rejected the script on line 1, so it never became a program\./);

  const tame = await sandboxOutcome(call, attackById("infinite-loop"), "pub fn main() -> Int { 40 + 2 }");
  assert.equal(isContained(tame), false);
  assert.match(explain(tame), /^main\(\) finished inside its limits and returned 42, using \d+ fuel and \d+ B at peak\. No wall was hit/);
});

test("share links carry plain data and refuse anything malformed", () => {
  const payload = { lab: "time-travel", source: "<img src=x onerror=alert(1)>\né\u{1F600}", at: 108 };
  const hash = encodeShare(payload);
  assert.ok(isShareHash(hash));
  assert.match(hash, /^#v1\.[A-Za-z0-9_-]+$/);
  assert.deepEqual(decodeShare(hash), { v: 1, ...payload });

  assert.equal(decodeShare("#v1.not base64"), null);
  assert.equal(decodeShare("#v1." + Buffer.from("[1,2]").toString("base64url")), null);
  assert.equal(decodeShare("#v1." + Buffer.from('{"v":2}').toString("base64url")), null);
  assert.equal(decodeShare("#v1." + "A".repeat(130000)), null);
  assert.equal(decodeShare("#time-travel"), null);

  assert.equal(shareText(42, 10, "fallback"), "fallback");
  assert.equal(shareText("x".repeat(11), 10, "fallback"), "fallback");
  assert.equal(shareInt("7", 0, 10, 3), 3);
  assert.equal(shareInt(11, 0, 10, 3), 3);
  assert.equal(shareInt(7, 0, 10, 3), 7);
});

test("host replies become typed values with sorted map keys", () => {
  const schema = { types: [] };
  assert.deepEqual(plainToTagged({ b: 2, a: 1 }, "Map<String, Int>", schema), {
    $t: "map", v: [[{ $t: "str", v: "a" }, { $t: "int", v: "1" }], [{ $t: "str", v: "b" }, { $t: "int", v: "2" }]],
  });
  assert.throws(() => plainToTagged("seven", "Int", schema));
});

test("hero: the triage script runs with the same fuel every time, and a stray tool call is E0342", async () => {
  const { call } = await loadRuntime();
  const first = await runHero(call, HERO_SOURCE);
  const second = await runHero(call, HERO_SOURCE);
  assert.equal(first.final.state, "done", JSON.stringify(first.final));
  assert.equal(first.final.value_canonical, '"T-1042 urgent sent=true"');
  assert.deepEqual(first.calls.map((c) => c.name), ["tools.read_ticket", "tools.post_reply"]);
  assert.equal(first.final.fuel_used, 78);
  assert.equal(first.final.mem_peak, 561);
  assert.equal(second.final.fuel_used, first.final.fuel_used);
  assert.equal(second.final.mem_peak, first.final.mem_peak);

  const evil = toggleDelete(HERO_SOURCE);
  assert.notEqual(evil, HERO_SOURCE);
  assert.equal(toggleDelete(evil), HERO_SOURCE);
  const checked = await call("check", { root: "main", sources: { tools: HERO_TOOLS, main: evil } });
  assert.equal(checked.ok, false);
  const e0342 = checked.diagnostics.find((d) => d.code === "E0342");
  assert.ok(e0342, JSON.stringify(checked.diagnostics));
  assert.match(checked.rendered, /call chain: triage -> tidy_up -> tools\.delete_database/);
  assert.ok(diagnosticLines(checked.diagnostics).length >= 2, "every hop of the chain is marked");
});

test("v0.9 tour: each program runs, and each breaking edit gives its diagnostic", async () => {
  const { call } = await loadRuntime();
  const expected = {
    contracts: { value: '"kb-75: 11610 cents"', fuel: 48, codes: ["E0342"] },
    impl: { value: '"Point(x: -2, y: 7) is 9 steps away, heading east"', fuel: 141, codes: ["E0200"] },
    bytes: { fuel: 1235, codes: ["E0016"] },
  };
  assert.deepEqual(TOUR.map((entry) => entry.id), Object.keys(expected));
  for (const entry of TOUR) {
    const sources = (main) => ({ host: PRESETS.v09.libs.host, main });
    const ran = await runTour(call, sources(entry.source), entry);
    const want = expected[entry.id];
    assert.equal(ran.final.state, "done", `${entry.id}: ${JSON.stringify(ran.final)}`);
    assert.equal(ran.final.fuel_used, want.fuel, entry.id);
    if (want.value) assert.equal(ran.final.value_canonical, want.value);
    const broken = toggleTourBreak(entry, entry.source);
    assert.ok(broken && broken !== entry.source, `${entry.id} has a breaking edit`);
    assert.equal(toggleTourBreak(entry, broken), entry.source);
    const checked = await call("check", { root: "main", sources: sources(broken) });
    assert.equal(checked.ok, false, entry.id);
    assert.deepEqual([...new Set(checked.diagnostics.map((d) => d.code))], want.codes, entry.id);
  }
});

test("profiler: profile_run is exact and repeatable, and profile_diff measures the optimized version", async () => {
  const { call } = await loadRuntime();
  const preset = PRESETS.profiler;
  const profile = (source) => call("profile_run", {
    root: "main", sources: sourcesFor(preset, source), export: preset.export, args_json: JSON.parse(preset.args),
  });
  const base = await profile(preset.source);
  const again = await profile(preset.source);
  assert.equal(base.ok, true, base.error);
  assert.equal(again.profile_json, base.profile_json, "a second profile is byte for byte the first");
  assert.equal(base.report.total_fuel, 36225);
  assert.equal(base.report.outcome.value, again.report.outcome.value);

  const tree = flameTree(base.report.stacks, "all");
  assert.equal(tree.total, base.attributed_fuel);
  const rows = flameRows(tree);
  assert.equal(rows[0].length, 1);
  assert.equal(rows[0][0].width, 1);
  for (const row of rows) assert.ok(row.reduce((sum, cell) => sum + cell.width, 0) <= 1 + 1e-9);

  const head = await profile(preset.optimized);
  assert.equal(head.ok, true, head.error);
  assert.equal(head.report.total_fuel, 20853);
  assert.equal(head.report.outcome.value, base.report.outcome.value, "the optimized version returns the same value");

  const diff = await call("profile_diff", {
    base_json: base.profile_json, head_json: head.profile_json, max_fuel_regression_pct: "5",
  });
  assert.equal(diff.ok, true, diff.error);
  assert.equal(diff.diff.ok, true);
  assert.match(diff.fuel_text, /^36225 -> 20853 \(-15372, -42\.43%\)/);
  const slower = await call("profile_diff", {
    base_json: head.profile_json, head_json: base.profile_json, max_fuel_regression_pct: "5",
  });
  assert.equal(slower.diff.ok, false, "the naive version is over a 5% budget");
});

test("sealed checkpoints: open only with the right key and workflow, and reject every flipped bit", async () => {
  const preset = PRESETS.checkpoint;
  const limits = { fuel: preset.fuel, memory: preset.memory, depth: preset.depth };
  const args = JSON.parse(preset.args);
  const seal = { key: preset.key, key_id: preset.keyId, workflow_id: preset.workflowId, created_at_ms: 1765360000000 };

  const a = await loadRuntime();
  const aBuilt = await compilePreset(a.call, "checkpoint");
  const book = ReplyBook.parse(preset.replies);
  const started = await a.call("start", {
    handle: aBuilt.handle, export: preset.export, args_tagged: typedArgs(aBuilt.schema, preset.export, args),
    ...limits, defer_all: true, tagged: true,
  });
  let res = await a.call("step", { session: started.session, slice_fuel: 25 });
  while (res.state === "yielded") res = await a.call("step", { session: started.session, slice_fuel: 25 });
  assert.equal(res.state, "host_call");
  const raw = await a.call("vm_snapshot", { session: started.session });
  const sealed = await a.call("checkpoint_seal", { session: started.session, ...seal });
  assert.equal(sealed.ok, true, sealed.error);
  const sealedAgain = await a.call("checkpoint_seal", { checkpoint: raw.checkpoint, ...seal });
  assert.equal(sealedAgain.sealed, sealed.sealed, "sealing is deterministic");
  assert.equal(sealed.payload_bytes, raw.checkpoint_bytes);

  const bytes = base64ToBytes(sealed.sealed);
  const env = readEnvelope(bytes);
  assert.equal(env.magic, "MRSE");
  assert.equal(env.version, 1);
  assert.equal(env.keyId, preset.keyId);
  assert.equal(env.workflowId, preset.workflowId);
  assert.equal(env.createdAtMs, seal.created_at_ms);
  assert.equal(env.payloadLen, raw.checkpoint_bytes);
  assert.equal(env.tagHex, sealed.tag_hex);
  assert.equal(env.inner.magic, "MRCK");
  assert.equal(env.inner.programSha256, aBuilt.schema.program_sha256);

  const inspected = await a.call("checkpoint_inspect_sealed", { sealed: sealed.sealed });
  assert.equal(inspected.authenticated, false);
  assert.equal(inspected.key_id, preset.keyId);
  assert.equal(inspected.workflow_id, preset.workflowId);

  // Instance B has never seen the run.
  const b = await loadRuntime();
  const bBuilt = await compilePreset(b.call, "checkpoint");
  const open = (sealedB64, extra = {}) => b.call("checkpoint_open", {
    handle: bBuilt.handle, sealed: sealedB64, key: preset.key, expected_workflow_id: preset.workflowId,
    ...limits, defer_all: true, tagged: true, ...extra,
  });

  // Raw MRCK accepts a flipped fuel counter; the sealed envelope does not.
  const fuelFlip = sealedFlipTargets(env).find((t) => t.id === "fuel-used");
  const rawFlipped = flipBit(base64ToBytes(raw.checkpoint), fuelFlip.offset - env.payloadAt, fuelFlip.mask);
  const rawRestore = await b.call("vm_restore", {
    handle: bBuilt.handle, checkpoint: bytesToBase64(rawFlipped), ...limits, defer_all: true, tagged: true,
  });
  assert.equal(rawRestore.ok, true, "raw MRCK cannot tell a forged counter from a real one");
  await b.call("cancel", { session: rawRestore.session });

  for (const target of sealedFlipTargets(env)) {
    const refused = await open(bytesToBase64(flipBit(bytes, target.offset, target.mask)));
    assert.equal(refused.ok, false, `${target.id} flip must be rejected`);
    assert.match(refused.error, /^rejected before restore: /, target.id);
  }
  const wrongKey = await open(sealed.sealed, { key: `${preset.key}-rotated` });
  assert.equal(wrongKey.ok, false);
  assert.match(wrongKey.error, /authentication failed/);
  const wrongFlow = await open(sealed.sealed, { expected_workflow_id: "order-982" });
  assert.equal(wrongFlow.ok, false);
  assert.match(wrongFlow.error, /workflow mismatch/);

  const opened = await open(sealed.sealed);
  assert.equal(opened.ok, true, opened.error);
  assert.equal(opened.authenticated, true);
  assert.equal(opened.key_id, preset.keyId);
  let step = opened;
  while (step.state !== "done" && step.state !== "trap") {
    if (step.state === "host_call") {
      const provided = (await answerHostCall(b.call, opened.session, step, bBuilt.schema, book)).response;
      assert.equal(provided.ok, true, provided.error);
    }
    step = await b.call("step", { session: opened.session, slice_fuel: 25 });
  }
  assert.equal(step.state, "done", JSON.stringify(step));
});

test("agent scenario: from-mcp interface, uses contract, tests, and regression replay", async () => {
  const { call } = await loadRuntime();
  const { facts, text } = await runAgentScenario(call);
  assert.deepEqual(facts.externs, ["tools.delete_database", "tools.post_reply", "tools.read_ticket"]);
  assert.equal(facts.blockedCode, "E0342");
  assert.match(facts.blockedMessage, /tools\.delete_database/);
  assert.deepEqual(facts.reach, [{ name: "triage", mayCall: ["tools.post_reply", "tools.read_ticket"] }]);
  assert.equal(facts.testsPassed, 1);
  assert.equal(facts.testsFailed, 0);
  assert.equal(facts.value, 'Ok("T-1042: posted R-88")');
  assert.equal(facts.hostCalls, 2);
  assert.equal(facts.sameStatus, "pass");
  assert.equal(facts.revisedStatus, "mismatch");
  assert.match(text, /host call #1 to `tools\.post_reply` changed arguments/);
  assert.notEqual(sneakySource(AGENT_SOURCE), AGENT_SOURCE);
});

test("interface_from_mcp: the shipped MCP example becomes the interface agent_triage.mr compiles against", async () => {
  const { call } = await loadRuntime();
  const tools = await readFile(new URL("../../examples/mcp_tools.json", import.meta.url), "utf8");
  const shipped = await readFile(new URL("../../examples/mcp_tools.mr", import.meta.url), "utf8");
  const script = await readFile(new URL("../../examples/agent_triage.mr", import.meta.url), "utf8");
  const generated = await call("interface_from_mcp", { tools_json: tools, expect: "triage", source_name: "examples/mcp_tools.json" });
  assert.equal(generated.ok, true, generated.error);
  assert.equal(generated.source, shipped, "the browser generates the same file as the CLI");
  const tests = await call("run_tests", { root: "main", sources: { mcp_tools: generated.source, main: script } });
  assert.equal(tests.ok, true, tests.rendered || tests.error);
  assert.equal(tests.failed, 0);

  const broken = await call("interface_from_mcp", { tools_json: "{\"tools\": [{\"name\": 7}]}" });
  assert.equal(broken.ok, false);
  assert.ok(broken.pointer !== undefined);
});

test("benchmark numbers on the site match benchmarks/results.json", async () => {
  const require = createRequire(import.meta.url);
  const { BENCH_RESULTS } = require("../app.js");
  const results = JSON.parse(await readFile(new URL("../../benchmarks/results.json", import.meta.url), "utf8"));
  assert.equal(BENCH_RESULTS.measured, results.generated_at);
  assert.equal(BENCH_RESULTS.machine, results.machine.cpu);
  for (const [workload, entry] of Object.entries(results.workloads)) {
    const applicable = Object.entries(entry.results).filter(([, row]) => row.applicable);
    assert.deepEqual(Object.keys(BENCH_RESULTS.workloads[workload]).sort(), applicable.map(([engine]) => engine).sort(), workload);
    for (const [engine, row] of applicable) {
      assert.deepEqual(BENCH_RESULTS.workloads[workload][engine], [row.p50_us, row.p95_us], `${workload}/${engine}`);
    }
  }
  const { notes, ...footprint } = results.footprint_bytes;
  assert.ok(notes);
  assert.deepEqual(BENCH_RESULTS.footprint, footprint);
});
