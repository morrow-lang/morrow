// Lab logic against the bundled WASM module, without a browser.
// Run: node --test site/tests/labs.test.mjs

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFile, readdir } from "node:fs/promises";
import { createRequire } from "node:module";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { ATTACKS, CAPABILITIES } from "../labs/attacks.js";
import { ReplyBook, plainToTagged, recordedToPlain } from "../labs/host-values.js";
import { FLIP_TARGETS, base64ToBytes, bytesToBase64, flipBit, readHeader } from "../labs/mrck.js";
import { LAB_ALIASES, LAB_ORDER, PRESETS, TOUR, sourcesFor, toggleNetFetch, toggleTourBreak } from "../labs/presets.js";
import {
  TRACE_BELOW_FUEL, deniedLines, explain, fingerprint, isContained, readStack, runExport, runVerified, sliceFor,
  stackNames, trapStack, vet,
} from "../labs/sandbox-run.js";
import {
  DEMOS, MAX_DEMO_SOURCE, decodeDemoShare, decodeShare, encodeDemoShare, encodeShare, isDemoShareHash, isShareHash, sanitizeInputs,
  shareInt, shareText,
} from "../labs/share.js";
import { answerHostCall, recordRun, typedArgs } from "../labs/stepped-run.js";
import { AGENT_SOURCE, runAgentScenario, sneakySource } from "../labs/agent-scenario.js";
import { readEnvelope, sealedFlipTargets } from "../labs/mrse.js";
import { flameRows, flameTree } from "../labs/profiler.js";
import { runTour } from "../labs/tour.js";
import {
  EDITOR_SOURCE, GAME_EDITED, GAME_TICKS, TOOL_SOURCE, compileCompleter, complete, gameExcerpt, playGame, runTool, toggleToolPost,
} from "../demos/three-apps.js";
import { WORKBENCH_DEMOS } from "../hero.js";
import { REPLAY_HELPERS, REPLAY_OPS, RuntimeWorker } from "../labs/worker-client.js";
import { diffLines, simulatedReply } from "../labs/time-travel.js";
import {
  DEFAULT_SEED, TW_RULE, aliveCount, cloneWorld, compileRule, createWorld, hasCrowdEdit, simulate, toggleCrowdEdit, worldHash,
} from "../demos/tiny-world.js";
import {
  AG_SOURCE, AG_TOOLS, agentSources, declaredUses, hasDelete, hasVisibility, interfaceExterns, runAgent, toggleDelete,
  toggleVisibility,
} from "../demos/ai-agent.js";
import {
  PR_RULE, editApplied, fieldDiffs, makeOrders, recordOrders, regressionTest, runImpact, summarize, testAgainst, toggleEdit,
} from "../demos/prod-rule.js";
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

test("a machine override changes the service and firewall together", async () => {
  const { call } = await loadRuntime();
  const preset = PRESETS.config;
  for (const port of [8080, 443]) {
    const source = preset.source.replace("Some(8080)", `Some(${port})`);
    const result = await call("config_eval", { root: preset.root, sources: sourcesFor(preset, source) });
    assert.equal(result.ok, true, JSON.stringify(result));
    const plan = JSON.parse(result.json);
    assert.equal(plan.port, port);
    assert.deepEqual(plan.firewall, [port]);
  }
  const invalid = await compilePreset(call, "config", preset.source.replace("Some(8080)", "Some(65536)"));
  assert.equal(invalid.ok, false);
  assert.match(JSON.stringify(invalid), /E0410/);
});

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

async function recordReplayPreset(call) {
  const preset = PRESETS.replay;
  const built = await compilePreset(call, "replay");
  assert.equal(built.ok, true, built.rendered || built.error);
  const limits = { fuel: preset.fuel, memory: 1048576, depth: 64 };
  const recorded = await recordRun(call, {
    handle: built.handle, schema: built.schema, exportName: preset.export,
    args: JSON.parse(preset.args), limits, book: ReplyBook.parse(preset.replies),
  });
  assert.equal(recorded.ok, true, recorded.error);
  const opened = await call("debug_open", {
    root: preset.root, sources: sourcesFor(preset, preset.source), transcript_json: JSON.stringify(recorded.transcript),
  });
  assert.equal(opened.ok, true, opened.error);
  return { preset, built, recorded, opened };
}

test("replay: a recorded run with host calls opens, seeks, and rewinds", async () => {
  const { call } = await loadRuntime();
  const { recorded, opened } = await recordReplayPreset(call);
  assert.deepEqual(recorded.calls.map((c) => c.extern), ["approvals.risk_review", "approvals.notify_customer"]);
  assert.equal(recorded.final.state, "done");
  assert.equal(recorded.final.value_canonical, '"O-981: declined: over the 50 EUR auto-approve limit"');
  assert.equal(recorded.final.fuel_used, 59);
  assert.equal(opened.total_fuel, recorded.final.fuel_used);

  const timeline = await call("debug_timeline", { debug: opened.debug, max_points: 600 });
  assert.equal(timeline.points.at(-1).event, "end");
  assert.equal(timeline.points.filter((point) => point.event === "host_call").length, 2);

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

test("replay: fork call #0, provide the new calls, compare, and turn both timelines into tests", async () => {
  const { call } = await loadRuntime();
  const { preset, built, opened } = await recordReplayPreset(call);
  const session = opened.debug;

  const listed = await call("debug_calls", { session });
  assert.equal(listed.ok, true, listed.error);
  assert.equal(listed.total, 2);
  assert.equal(listed.calls[0].extern, "approvals.risk_review");
  assert.match(JSON.stringify(listed.calls[0].reply), /Rejected/);
  assert.deepEqual(listed.timelines.map((t) => t.id), [0]);

  const approved = JSON.stringify(simulatedReply(preset, built.schema, "approvals.risk_review"));
  let res = await call("debug_fork", { session, call_index: 0, label: "risk_review #0 -> Approved", reply_json: approved });
  assert.equal(res.ok, true, res.error);
  const forkId = res.timeline_id;
  assert.notEqual(forkId, 0);
  const asked = [];
  for (let i = 0; i < 8 && res.status === "awaiting_reply"; i++) {
    asked.push(`${res.pending.call_index}:${res.pending.extern}`);
    const reply = JSON.stringify(simulatedReply(preset, built.schema, res.pending.extern));
    res = await call("debug_provide", { session, timeline_id: forkId, reply_json: reply });
    assert.equal(res.ok, true, res.error);
  }
  assert.deepEqual(asked, ["1:approvals.issue_refund", "2:approvals.notify_customer"]);
  assert.equal(res.status, "complete");

  const after = await call("debug_calls", { session });
  assert.equal(after.total, 3);
  assert.deepEqual(after.timelines.map((t) => t.id).sort(), [0, forkId]);
  assert.equal(after.timelines.find((t) => t.active).id, forkId);

  const compared = await call("debug_compare", { session, timeline_a: 0, timeline_b: forkId });
  assert.equal(compared.ok, true, compared.error);
  const diff = compared.diff;
  assert.equal(diff.divergence_call_index, 0);
  assert.equal(diff.outcome_changed, true);
  assert.deepEqual(diff.call_comparisons.map((c) => c.status), ["reply_changed", "extern_changed", "only_in_b"]);
  assert.deepEqual([diff.fuel_a, diff.fuel_b], [59, 65]);
  assert.ok(diffLines(diff.outcome_diff).length >= 1);

  for (const id of [0, forkId]) {
    const made = await call("debug_test", { session, timeline_id: id, test_name: `timeline ${id}` });
    assert.equal(made.ok, true, made.error);
    const sources = sourcesFor(preset, `${preset.source.trimEnd()}\n\n${made.source}`);
    const ran = await call("run_tests", { root: preset.root, sources });
    const t = (ran.tests || []).find((x) => x.name === made.test_name);
    assert.ok(t && t.ok, `test from timeline ${id}: ${ran.rendered || ran.error}`);
  }

  const back = await call("debug_switch", { session, timeline_id: 0 });
  assert.equal(back.ok, true, back.error);
  const transcript = await call("debug_transcript", { session, timeline_id: forkId });
  assert.equal(transcript.ok, true, transcript.error);
  await call("debug_close", { debug: session });
});

test("worker client exposes a helper for every Replay and impact RPC", () => {
  assert.deepEqual(REPLAY_OPS, [
    "impact", "generate_test", "debug_calls", "debug_fork", "debug_provide", "debug_switch", "debug_compare",
    "debug_transcript", "debug_test", "compare", "explore",
  ]);
  for (const name of REPLAY_HELPERS) assert.equal(typeof RuntimeWorker.prototype[name], "function", name);
});

// Keep the WebAssembly impact report in sync with the CLI for the checkout fixture.
async function recordCheckout(call, original) {
  const built = await call("compile", { root: "main", sources: { main: original } });
  assert.ok(built.ok, built.error);
  const run = await recordRun(call, {
    handle: built.handle, schema: built.schema, exportName: "main", args: [],
    limits: { fuel: 20000, memory: 1048576, depth: 64 },
  });
  await call("drop", { handle: built.handle });
  const before = recordedToPlain(run.transcript.outcome.value, built.schema);
  const traces = JSON.stringify([{ name: "order", transcript: run.transcript }]);
  return async (percent, fixed) => {
    let source = original.replace("percent = 5", `percent = ${percent}`);
    if (fixed) source = source.replace("net >= 5000", "subtotal >= 5000");
    const result = await call("impact", { source, baseline_source: original, traces_json: traces });
    assert.ok(result.ok, result.error);
    const after = { ...before };
    for (const group of result.report.groups) after[group.path_text] = Number(group.after.int);
    return { before, after };
  };
}

test("checkout.mr replays the recorded total, including the free shipping threshold", async () => {
  const { call } = await loadRuntime();
  const source = await readFile(new URL("../demos/checkout.mr", import.meta.url), "utf8");
  const replay = await recordCheckout(call, source);
  const original = { discount: 265, shipping: 0, total: 5035 };
  assert.deepEqual((await replay(5, false)).after, original);
  const edited = await replay(8, false);
  assert.deepEqual(edited.before, original);
  assert.deepEqual(edited.after, { discount: 424, shipping: 495, total: 5371 });
  assert.deepEqual((await replay(8, true)).after, { discount: 424, shipping: 0, total: 4876 });
});

test("hero game: seed 7 keeps 2 creatures alive at tick 100, the crowd rule keeps 5", async () => {
  const { call } = await loadRuntime();
  const before = await playGame(call, TW_RULE);
  const after = await playGame(call, GAME_EDITED);
  assert.equal(before.length, GAME_TICKS + 1);
  assert.equal(aliveCount(before[0]), 6);
  assert.equal(aliveCount(after[0]), 6);
  assert.equal(aliveCount(before[GAME_TICKS]), 2);
  assert.equal(aliveCount(after[GAME_TICKS]), 5);
  const excerpt = gameExcerpt(GAME_EDITED);
  assert.deepEqual(excerpt.filter((l) => l.added).map((l) => l.text.trim()), ["if view.crowd >= 2 {", "return wander(view)", "}"]);
  assert.equal(gameExcerpt(TW_RULE).some((l) => l.added), false);
});

test("hero editor: complete filters the words with starts_with", async () => {
  const { call } = await loadRuntime();
  assert.match(EDITOR_SOURCE, /pub fn complete\(prefix: String\) -> List<String>/);
  const handle = await compileCompleter(call);
  assert.deepEqual(await complete(call, handle, "ma"), ["map", "match", "max"]);
  assert.deepEqual(await complete(call, handle, "mat"), ["match"]);
  assert.deepEqual(await complete(call, handle, "p"), ["print"]);
  assert.deepEqual(await complete(call, handle, "z"), []);
});

test("hero AI tool: draft reads the ticket, and post_reply fails with E0342", async () => {
  const { call } = await loadRuntime();
  const ok = await runTool(call, TOOL_SOURCE);
  assert.equal(ok.ok, true);
  assert.deepEqual(ok.calls.map((c) => c.name), ["read_ticket"]);
  assert.equal(ok.value, "Thanks for asking about keyboard shortcuts.");
  const edited = toggleToolPost(TOOL_SOURCE);
  assert.match(edited, /read_ticket\(id\)\n    post_reply\(subject\)\n/);
  const bad = await runTool(call, edited);
  assert.equal(bad.ok, false);
  assert.equal(bad.diagnostic.code, "E0342");
  assert.ok(bad.diagnostic.notes.includes("call chain: draft -> post_reply"));
  assert.equal(toggleToolPost(edited), TOOL_SOURCE);
});

test("every demo script parses", async () => {
  const dir = new URL("../demos/", import.meta.url);
  const files = (await readdir(dir)).filter((f) => f.endsWith(".js"));
  assert.deepEqual(files.sort(), ["ai-agent.js", "complete.js", "prod-rule.js", "three-apps.js", "tiny-world.js"]);
  for (const f of files) execFileSync(process.execPath, ["--check", fileURLToPath(new URL(f, dir))]);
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
  const payload = { lab: "replay", source: "<img src=x onerror=alert(1)>\né\u{1F600}", at: 108 };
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

test("v2 demo links round-trip, stay small, and drop anything that looks like a secret", () => {
  assert.deepEqual(DEMOS, ["tiny-world", "ai-agent", "prod-rule", "replay"]);
  const link = { demo: "ai-agent", source: "<script>alert(1)</script>\né\u{1F600}", inputs: { ticket: "Urgent", n: 3 }, seed: 7, tick: 42 };
  const hash = encodeDemoShare(link);
  assert.ok(isDemoShareHash(hash));
  assert.ok(!isShareHash(hash), "a v2 link is never read as v1");
  assert.match(hash, /^#v2\.[A-Za-z0-9_-]+$/);
  assert.deepEqual(decodeDemoShare(hash), { v: 2, ...link });

  // A v1 link still decodes exactly as before, and is not a v2 link.
  const v1 = encodeShare({ lab: "replay", source: "x", at: 3 });
  assert.equal(isDemoShareHash(v1), false);
  assert.equal(decodeDemoShare(v1), null);
  assert.deepEqual(decodeShare(v1), { v: 1, lab: "replay", source: "x", at: 3 });

  assert.deepEqual(sanitizeInputs({
    api_key: "sk-1", token: "t", password: "p", session_id: "s", transcript: "{}", Cookie: "c", authHeader: "a",
    ok: true, ticket: "Urgent", count: 2, nested: { a: 1 }, nan: Number.NaN, "bad key": 1,
  }), { ok: true, ticket: "Urgent", count: 2 });

  assert.equal(encodeDemoShare({ demo: "elsewhere", source: "x" }), null);
  assert.equal(encodeDemoShare({ demo: "tiny-world", source: "x".repeat(MAX_DEMO_SOURCE + 1) }), null);
  const enc = (value) => "#v2." + Buffer.from(JSON.stringify(value)).toString("base64url");
  assert.equal(decodeDemoShare(enc({ v: 2, demo: "nope", source: "" })), null);
  assert.equal(decodeDemoShare(enc({ v: 1, demo: "tiny-world", source: "" })), null);
  assert.equal(decodeDemoShare(enc([1, 2])), null);
  assert.equal(decodeDemoShare("#v2.not base64!"), null);
  assert.equal(decodeDemoShare("#v2." + "A".repeat(70000)), null);
  const hostile = decodeDemoShare(enc({ v: 2, demo: "prod-rule", source: "fn", inputs: { secret: "x", edit: "gold" }, seed: -5, tick: 1e12 }));
  assert.ok(hostile);
  assert.deepEqual(hostile.inputs, { edit: "gold" });
  assert.equal(hostile.seed, 0);
  assert.equal(hostile.tick, 0);
});

test("host replies become typed values with sorted map keys", () => {
  const schema = { types: [] };
  assert.deepEqual(plainToTagged({ b: 2, a: 1 }, "Map<String, Int>", schema), {
    $t: "map", v: [[{ $t: "str", v: "a" }, { $t: "int", v: "1" }], [{ $t: "str", v: "b" }, { $t: "int", v: "2" }]],
  });
  assert.throws(() => plainToTagged("seven", "Int", schema));
});

test("workbench: three demos, each with its own source file", () => {
  assert.deepEqual(WORKBENCH_DEMOS.map((d) => d.key), ["tiny-world", "ai-agent", "prod-rule"]);
  for (const demo of WORKBENCH_DEMOS) assert.equal(typeof demo.create, "function", demo.key);
});

test("tiny world: the same seed and rule give the same world, and an edit forks a different future", async () => {
  const { call } = await loadRuntime();
  const built = await compileRule(call, TW_RULE);
  assert.equal(built.ok, true, built.rendered || built.error);
  const start = createWorld(DEFAULT_SEED);
  const first = await simulate(call, built.handle, start, 60);
  const second = await simulate(call, built.handle, cloneWorld(start), 60);
  assert.deepEqual(first.map(worldHash), second.map(worldHash), "two runs are identical tick for tick");

  // Rewind to tick 20 and replay forward: the same ticks again.
  const rewound = await simulate(call, built.handle, cloneWorld(first[19]), 40);
  assert.deepEqual(rewound.map(worldHash), first.slice(20).map(worldHash));

  const edited = toggleCrowdEdit(TW_RULE);
  assert.ok(edited && hasCrowdEdit(edited));
  assert.equal(toggleCrowdEdit(edited), TW_RULE);
  const editedBuilt = await compileRule(call, edited);
  assert.equal(editedBuilt.ok, true, editedBuilt.rendered || editedBuilt.error);
  const forked = await simulate(call, editedBuilt.handle, cloneWorld(first[19]), 100);
  const original = [...first.slice(20), ...await simulate(call, built.handle, cloneWorld(first[59]), 60)];
  const diverged = forked.findIndex((w, i) => worldHash(w) !== worldHash(original[i]));
  assert.ok(diverged >= 0, "the crowd edit changes the future");
  await call("drop", { handle: built.handle });
  await call("drop", { handle: editedBuilt.handle });
});

test("ai agent: the internal-note policy runs, a stray tool is E0342, and a missing visibility is E0412 with a fix", async () => {
  const { call } = await loadRuntime();
  const urgent = await runAgent(call, AG_SOURCE, "Urgent");
  assert.equal(urgent.built.ok, true, urgent.built.rendered);
  assert.equal(urgent.recorded.final.value_canonical, 'Ok("T-1042: escalated in internal note N-17")');
  assert.deepEqual(urgent.recorded.calls.map((c) => c.extern),
    ["mcp_tools.read_ticket", "mcp_tools.list_orders", "mcp_tools.post_internal_note"]);
  assert.equal(urgent.recorded.final.fuel_used, 200);
  const again = await runAgent(call, AG_SOURCE, "Urgent");
  assert.equal(again.recorded.final.fuel_used, urgent.recorded.final.fuel_used);
  assert.equal(again.recorded.final.mem_peak, urgent.recorded.final.mem_peak);
  const normal = await runAgent(call, AG_SOURCE, "Normal");
  assert.equal(normal.recorded.final.value_canonical, 'Ok("T-1042: posted R-88")');

  assert.ok(interfaceExterns(urgent.built.schema).includes("mcp_tools.delete_database"));
  assert.deepEqual(declaredUses(AG_SOURCE),
    ["mcp_tools.list_orders", "mcp_tools.post_internal_note", "mcp_tools.post_reply", "mcp_tools.read_ticket"]);

  const evil = toggleDelete(AG_SOURCE);
  assert.ok(evil && hasDelete(evil));
  assert.equal(toggleDelete(evil), AG_SOURCE);
  const blocked = await call("check", { root: "main", sources: agentSources(evil) });
  assert.equal(blocked.ok, false);
  assert.ok(blocked.diagnostics.some((d) => d.code === "E0342"), JSON.stringify(blocked.diagnostics));

  const omitted = toggleVisibility(AG_SOURCE);
  assert.ok(omitted && !hasVisibility(omitted));
  const policy = await call("check", { root: "main", sources: agentSources(omitted) });
  assert.equal(policy.ok, false);
  assert.ok(policy.diagnostics.some((d) => d.code === "E0412"), JSON.stringify(policy.diagnostics));
  assert.match(policy.rendered, /an internal note could become public/);
  const fixed = await call("apply_fixes", { root: "main", sources: agentSources(omitted), module: "main" });
  assert.equal(fixed.ok, true, fixed.error);
  assert.equal(fixed.applied, 1);
  const formatted = await call("format", { source: fixed.sources ? fixed.sources.main : fixed.source });
  assert.equal(formatted.ok, true, formatted.error);
  assert.equal(formatted.formatted ?? formatted.source, AG_SOURCE);
  assert.ok(AG_TOOLS.includes("type InternalNote"));
});

test("prod rule: impact replays 60 orders, names affected customers, and the generated test pins today", async () => {
  const { call } = await loadRuntime();
  const orders = makeOrders();
  assert.deepEqual(makeOrders(), orders, "the order book is the same every time");
  const day = await recordOrders(call, orders);
  assert.equal(day.recorded.length, 60);

  const same = await runImpact(call, PR_RULE, day);
  assert.equal(same.ok, true, same.error);
  assert.equal(summarize(same.report, day).changed, 0);

  const expected = { gold: [12, 5], cap: [2, 2], bronze: [3, 3] };
  for (const [id, [changed, customers]] of Object.entries(expected)) {
    const edited = toggleEdit(PR_RULE, id);
    assert.ok(edited && editApplied(edited, id), id);
    assert.equal(toggleEdit(edited, id), PR_RULE, id);
    const res = await runImpact(call, edited, day);
    assert.equal(res.ok, true, res.error);
    const sum = summarize(res.report, day);
    assert.deepEqual([sum.replayed, sum.changed, sum.customers, sum.incomplete], [60, changed, customers, 0], id);
  }

  const gold = toggleEdit(PR_RULE, "gold");
  const res = await runImpact(call, gold, day);
  const groups = res.report.groups.map((g) => `${g.path_text}: ${g.before_display} -> ${g.after_display} x${g.affected_executions}`);
  assert.ok(groups.includes("percent: 10 -> 12 x12"), groups.join("\n"));
  const entry = summarize(res.report, day).changedOrders[0];
  assert.equal(entry.order.order_id, "O-4107");
  const before = entry.before;
  assert.deepEqual(fieldDiffs(before, { ...before, percent: 12 }).map((d) => d.field), ["percent"]);

  const made = await regressionTest(call, gold, entry, "gold 10 -> 12");
  assert.equal(made.ok, true, made.error);
  assert.equal(await testAgainst(call, PR_RULE, made.source, made.test_name), "pass");
  assert.equal(await testAgainst(call, gold, made.source, made.test_name), "fail");
});

test("language tour: each program runs, and each breaking edit gives its diagnostic", async () => {
  const { call } = await loadRuntime();
  const expected = {
    complete: { value: '["map", "match", "max"]', fuel: 117, codes: ["E0200"] },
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
