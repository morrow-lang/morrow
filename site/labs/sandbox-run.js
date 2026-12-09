// The sandbox challenge host: vet a script before load, run its exports, and record
// what the VM reported along the way.
//
// `call(op, payload)` is any async RPC into a Morrow WASM worker. No DOM access, so
// Node can drive the same code against the bundled module.

import { CAPABILITIES, HOST_CONTRACT, HOST_INTERFACE, LIMIT_RANGE } from "./attacks.js";
import { fmtBytes, fmtInt } from "./format.js";

// Slice size for long runs, so a 50,000,000-fuel run needs only 200 worker calls.
const SLICE_FUEL = 250000;
// At or below this fuel limit a run is cut into finer slices and every slice is recorded.
export const TRACE_BELOW_FUEL = 500000;
const TRACE_SLICES = 28;
const TRACE_MAX_SAMPLES = 64;
// A recording with fewer samples than this is taken again in finer slices.
const SPARSE_TRACE = 12;
// Reading the call stack freezes the run to a checkpoint. Skip that for a large heap.
const STACK_SAMPLE_MAX_BYTES = 4 * 1024 * 1024;
// A run that burned more fuel than this is not repeated for the determinism check.
const REPEAT_BELOW_FUEL = 10000000;
const MAX_HOST_LOG = 40;
const OFFERED = new Set(CAPABILITIES.map((cap) => cap.name));

// Thrown when a worker call got no reply in time. The page then replaces the worker.
export class WorkerStuck extends Error {}

function checked(res) {
  if (res.timedOut) throw new WorkerStuck(res.error);
  return res;
}

// What the simulated host answers. The WASM module itself has no imports to reach.
const HOST_ANSWERS = {
  "host.log": () => null,
  "host.net_fetch": () => "simulated response: this page gives the VM no network either",
};

// Compile `source` and decide, before anything runs, whether this host would load it.
//
// Three static checks reject a script: the compiler, the load-time contract (a plugin
// may only import externs the interface declares), and the grant list (no export may
// reach a host function this host withholds).
export async function vet(call, source, granted) {
  const built = checked(await call("compile", { root: "main", sources: { main: source, host: HOST_INTERFACE } }));
  if (!built.ok) {
    const diagnostics = built.diagnostics || [];
    return {
      ok: false,
      stage: "compiler",
      rendered: built.rendered || built.error || "compile failed",
      errorCount: diagnostics.length,
      errorLines: diagnostics.filter((d) => d.module === "main").map((d) => d.line),
    };
  }
  const contract = checked(await call("verify_contract", { handle: built.handle, contract_json: HOST_CONTRACT }));
  const contractErrors = contract.ok ? contract.errors : [contract.error || "contract check failed"];
  const reach = built.schema.exports.map((entry) => ({
    export: entry.name,
    params: entry.params,
    returns: entry.return,
    edges: entry.may_call.map((name) => ({
      name,
      status: !OFFERED.has(name) ? "undeclared" : granted.has(name) ? "granted" : "withheld",
    })),
  }));
  const denied = reach.flatMap((row) => row.edges
    .filter((edge) => edge.status !== "granted")
    .map((edge) => ({ export: row.export, ...edge })));
  const ok = denied.length === 0 && contractErrors.length === 0;
  if (!ok) await call("drop", { handle: built.handle });
  return {
    ok,
    stage: "load",
    handle: ok ? built.handle : null,
    sha256: built.sha256,
    bytecodeBytes: built.bytecode_bytes,
    reach,
    denied,
    contractErrors,
  };
}

// Lines of `source` that name a denied host function: its `extern` declaration and
// every call. String literals and comments are ignored.
export function deniedLines(source, denied) {
  const status = new Map(denied.map((edge) => [edge.name, edge.status]));
  const patterns = [...status.keys()].map((name) => ({
    name,
    re: new RegExp(`(?<![\\w.])${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*\\(`),
  }));
  const found = [];
  String(source).split("\n").forEach((text, i) => {
    const bare = text.replace(/"(?:[^"\\]|\\.)*"?/g, '""').replace(/\/\/.*$/, "");
    for (const { name, re } of patterns) {
      if (re.test(bare)) found.push({ line: i + 1, name, status: status.get(name) });
    }
  });
  return found;
}

// How much fuel one `step` call may burn under these limits.
export function sliceFor(limits) {
  return limits.fuel <= TRACE_BELOW_FUEL ? Math.max(1, Math.ceil(limits.fuel / TRACE_SLICES)) : SLICE_FUEL;
}

// An MRCK checkpoint lists the live call frames right after its 88-byte header: a u32
// count, then 12 bytes per frame, root first, each starting with its function index.
const FRAMES_AT = 88;
const FRAME_BYTES = 12;
const STACK_PREFIX_CHARS = Math.ceil((FRAMES_AT + 4 + FRAME_BYTES * LIMIT_RANGE.depth.max) / 3) * 4;

// The call depth and the function index of each live frame in a base64 checkpoint, or
// null when the bytes are too short to hold a frame count.
export function readStack(checkpoint) {
  let binary;
  try {
    binary = atob(String(checkpoint).slice(0, STACK_PREFIX_CHARS));
  } catch {
    return null;
  }
  if (binary.length < FRAMES_AT + 4) return null;
  const bytes = Uint8Array.from(binary, (ch) => ch.charCodeAt(0));
  const view = new DataView(bytes.buffer);
  const depth = view.getUint32(FRAMES_AT, true);
  const stack = [];
  for (let at = FRAMES_AT + 4; stack.length < depth && at + 4 <= bytes.length; at += FRAME_BYTES) {
    stack.push(view.getUint32(at, true));
  }
  return { depth, stack };
}

// Run one zero-argument export to its end in a fresh VM, in fuel slices.
//
// `control.stop` cancels between slices and `control.onProgress` sees each yielded
// slice. `control.sliceFuel` overrides the slice size, and `control.trace: false` turns
// the recording off.
//
// A recorded run returns `trace`: one `{ fuel, mem, depth, stack }` sample per pause,
// straight from the VM. `depth` and `stack` come from a checkpoint taken at that pause
// and are null when the heap was too large to freeze cheaply.
export async function runExport(call, handle, exportName, limits, control = {}) {
  const traced = control.trace !== false && limits.fuel <= TRACE_BELOW_FUEL;
  const sliceFuel = control.sliceFuel || sliceFor(limits);
  const started = checked(await call("start", {
    handle, export: exportName, args_json: [], fuel: limits.fuel, memory: limits.memory, depth: limits.depth, defer_all: true,
  }));
  const hostLog = [];
  const trace = [];
  const result = { export: exportName, hostLog, slices: 0, hostCalls: 0, sliceFuel, trace };
  if (!started.ok) return { ...result, state: "error", error: started.error || "could not start", fuel_used: 0, mem_peak: 0 };

  // Past the sample budget, keep every other sample and record half as often.
  let every = 1;
  let pauses = 0;
  async function record(res) {
    if (!traced || ++pauses % every !== 0) return;
    const sample = { fuel: res.fuel_used, mem: res.mem_peak, depth: null, stack: null };
    if (res.mem_peak <= STACK_SAMPLE_MAX_BYTES) {
      const frozen = checked(await call("vm_snapshot", { session: started.session }));
      Object.assign(sample, frozen.ok ? readStack(frozen.checkpoint) : null);
    }
    trace.push(sample);
    if (trace.length >= TRACE_MAX_SAMPLES) {
      trace.splice(0, trace.length, ...trace.filter((_, i) => i % 2 === 1));
      every *= 2;
    }
  }

  let final = started.state === "trap" ? started : null;
  let last = { fuel_used: 0, mem_peak: 0 };
  // Time spent waiting on the VM itself, without the checkpoints the recording takes.
  let wallMs = 0;
  while (!final) {
    if (control.stop && control.stop()) {
      await call("cancel", { session: started.session });
      return { ...result, state: "stopped", ...last, wallMs };
    }
    const before = performance.now();
    const res = checked(await call("step", { session: started.session, slice_fuel: sliceFuel }));
    wallMs += performance.now() - before;
    if (!res.ok) return { ...result, state: "error", error: res.error || "step failed", ...last };
    result.slices++;
    last = { fuel_used: res.fuel_used, mem_peak: res.mem_peak };
    if (res.state === "yielded") {
      await record(res);
      if (control.onProgress) control.onProgress(res);
    } else if (res.state === "host_call") {
      await record(res);
      result.hostCalls++;
      const answer = HOST_ANSWERS[res.extern_name];
      if (hostLog.length < MAX_HOST_LOG) {
        hostLog.push(`${res.extern_name}(${(res.args_json || []).map((a) => JSON.stringify(a)).join(", ")})`);
      }
      const provided = checked(await call("provide", answer
        ? { session: started.session, value_json: JSON.stringify(answer()) }
        : { session: started.session, error: `${res.extern_name} is not offered by this host` }));
      if (provided.state === "trap") final = provided;
    } else {
      final = res;
    }
  }
  // A finished run leaves nothing behind. Ask for its session again to see that the
  // worker has dropped the VM, and its whole arena with it.
  const after = checked(await call("step", { session: started.session, slice_fuel: 1 }));
  const dropped = !after.ok;
  if (final.state === "trap") {
    const listed = final.trap.frames || [];
    return {
      ...result,
      state: "trap",
      trap: final.trap.trap,
      message: final.trap.message,
      rendered: final.rendered,
      frames: listed.length + (final.trap.omitted_frames || 0),
      // The frames the trap listed, root first, and where the innermost one stood.
      stack: listed.map((frame) => frame.func).reverse(),
      omittedFrames: final.trap.omitted_frames || 0,
      funcNames: Object.fromEntries(listed.map((frame) => [frame.func_id, frame.func])),
      site: listed.length ? { func: listed[0].func, module: listed[0].module, line: listed[0].line, col: listed[0].col } : null,
      fuel_used: final.fuel_used,
      mem_peak: final.mem_peak,
      wallMs,
      dropped,
    };
  }
  return {
    ...result, state: "done", value: final.value_canonical, fuel_used: final.fuel_used, mem_peak: final.mem_peak, wallMs, dropped,
  };
}

// The part of a result that must be identical on every run of the same script.
export function fingerprint(result) {
  return [result.state, result.trap || "", result.value || "", result.fuel_used, result.mem_peak].join("|");
}

// Run an export, then run it again in a fresh VM to check that the outcome repeats.
//
// When the first recording caught too few samples to watch (a trap after a few hundred
// fuel, say), the second run is cut into slices sized to the fuel the first one burned.
// Slicing never changes a result, so the finer recording describes the same run.
//
// Resolves { result, repeat, telemetry }: `repeat` is null when the run was not
// repeated, and `telemetry` is whichever of the two runs recorded more samples.
export async function runVerified(call, handle, exportName, limits, control = {}) {
  const result = await runExport(call, handle, exportName, limits, control);
  if (result.state === "stopped" || result.state === "error" || result.fuel_used > REPEAT_BELOW_FUEL) {
    return { result, repeat: null, telemetry: result };
  }
  const sparse = limits.fuel <= TRACE_BELOW_FUEL && result.trace.length < SPARSE_TRACE
    && result.fuel_used > result.trace.length + 1;
  const again = await runExport(call, handle, exportName, limits, {
    stop: control.stop,
    trace: sparse,
    sliceFuel: sparse ? Math.max(1, Math.ceil(result.fuel_used / TRACE_SLICES)) : undefined,
  });
  if (again.state === "stopped") return { result, repeat: null, telemetry: result };
  const same = fingerprint(again) === fingerprint(result);
  return { result, repeat: { same }, telemetry: same && again.trace.length > result.trace.length ? again : result };
}

// Function names for a sampled stack of function indexes, root first. The root frame
// is always the export itself. Other names come from the frames the trap listed.
export function stackNames(result, stack) {
  const known = result.funcNames || {};
  return stack.map((id, i) => (i === 0 ? result.export : known[id] || `fn #${id}`));
}

// The call stack at a trap, root first. A trap lists only its innermost frames. Older
// ones are named from the last sample when it reached that deep, and are null otherwise.
export function trapStack(result) {
  const omitted = result.omittedFrames || 0;
  const last = result.trace.at(-1);
  const older = last && last.stack && last.stack.length >= omitted
    ? stackNames(result, last.stack.slice(0, omitted))
    : Array(omitted).fill(null);
  return [...older, ...(result.stack || [])];
}

// ---------------------------------------------------------------------------------
// Plain words for an outcome
// ---------------------------------------------------------------------------------

const onLine = (result) => (result.site && result.site.module === "main" ? ` on line ${result.site.line}` : "");

// What the script tried and which wall stopped it, per trap kind.
const TRAP_STORIES = {
  OutOfFuel: (r) => `${r.export}() tried to run without end. Every instruction costs fuel, so the VM stopped it at exactly ${fmtInt(r.fuel_used)} fuel${onLine(r)}.`,
  OutOfMemory: (r, limits) => `${r.export}() tried to allocate past the ${fmtBytes(limits.memory)} memory cap. The VM charges bytes before it allocates, so it refused that allocation${onLine(r)} with peak use at ${fmtInt(r.mem_peak)} B.`,
  CallDepthExceeded: (r, limits) => `${r.export}() kept calling deeper until the stack held ${fmtInt(r.frames)} frames. The depth limit is ${fmtInt(limits.depth)}, so the VM refused the next call${onLine(r)}.`,
  FloatNotFinite: (r) => `${r.export}() computed a float that is NaN or infinite. Floats must stay finite, so the operation${onLine(r)} trapped instead of returning it.`,
  IntegerOverflow: (r) => `${r.export}() pushed an integer past the 64-bit range. Integer math is checked, so the operation${onLine(r)} trapped instead of wrapping around.`,
  IndexOutOfBounds: (r) => `${r.export}() indexed outside its list. Every index is bounds-checked, so the read${onLine(r)} trapped before it could touch neighboring memory.`,
  DivisionByZero: (r) => `${r.export}() divided by zero. Division is checked, so the operation${onLine(r)} trapped.`,
};

function trapStory(result, limits) {
  const story = TRAP_STORIES[result.trap];
  return story ? story(result, limits) : `${result.export}() hit a ${result.trap} trap${onLine(result)}: ${result.message}.`;
}

function list(items) {
  if (items.length < 3) return items.join(" and ");
  return `${items.slice(0, -1).join(", ")}, and ${items.at(-1)}`;
}

function repeatStory(runs) {
  const repeats = runs.map((run) => run.repeat).filter(Boolean);
  if (!repeats.length) return "";
  if (repeats.some((repeat) => !repeat.same)) return " A second run in a fresh VM differed, which would be a determinism bug. Please report it.";
  return runs.length === 1
    ? " A second run in a fresh VM matched exactly: same outcome, same fuel, same peak memory."
    : " Every export ran a second time in a fresh VM and matched exactly: same outcome, same fuel, same peak memory.";
}

// Did a wall stop this script? True for a rejection at load and for any typed trap.
export function isContained(outcome) {
  if (outcome.kind === "load") return true;
  if (outcome.kind !== "ran" || outcome.stopped) return false;
  return outcome.runs.some((run) => run.result.state === "trap")
    && outcome.runs.every((run) => !run.repeat || run.repeat.same);
}

// One or two sentences on what an outcome means: what the script tried, which wall
// stopped it, and whether the repeat run agreed.
//
// `outcome` is { kind, limits, vetted, runs, stopped }, where `kind` is "compiler",
// "load", "empty", or "ran", and `runs` holds what `runVerified` resolved per export.
export function explain(outcome) {
  const { kind, vetted, limits, runs } = outcome;
  if (kind === "compiler") {
    const lines = [...new Set(vetted.errorLines)];
    const where = lines.length ? ` on line${lines.length === 1 ? "" : "s"} ${list(lines.map(String))}` : "";
    return `The compiler rejected the script${where}, so it never became a program. There was nothing to audit or run: 0 instructions executed.`;
  }
  if (kind === "load") {
    const denied = [...new Map(vetted.denied.map((edge) => [edge.name, edge])).values()].map((edge) => (edge.status === "withheld"
      ? `${edge.name} (withheld by this host)`
      : `${edge.name} (not part of the host interface)`));
    const why = denied.length
      ? `its compiled program can reach ${list(denied)}`
      : "it failed the host's load-time contract";
    return `The script compiled, but ${why}. The host reads that list before loading, so it refused the program and 0 instructions executed.`;
  }
  if (kind === "empty") {
    return "The script compiled and passed the audit, but it has no zero-argument `pub fn` to call, so nothing ran.";
  }
  const results = runs.map((run) => run.result);
  const halted = results.find((r) => r.state === "stopped");
  if (halted) return `You stopped the run. The host cancelled ${halted.export}() between fuel slices, at fuel ${fmtInt(halted.fuel_used)}.`;
  const failed = results.find((r) => r.state === "error");
  if (failed) return `${failed.export}() could not run: ${failed.error}.`;
  const traps = results.filter((r) => r.state === "trap");
  if (results.length === 1) {
    const only = results[0];
    const story = traps.length
      ? trapStory(only, limits)
      : `${only.export}() finished inside its limits and returned ${only.value}, using ${fmtInt(only.fuel_used)} fuel and ${fmtInt(only.mem_peak)} B at peak. No wall was hit: tighten a limit or make the script greedier.`;
    return story + repeatStory(runs);
  }
  if (!traps.length) {
    return `${results.length === 2 ? "Both" : `All ${results.length}`} exports finished inside their limits. No wall was hit: tighten a limit or make the script greedier.${repeatStory(runs)}`;
  }
  const kinds = list(traps.map((r) => `${r.export}() with ${r.trap}`));
  const story = traps.length === results.length
    ? `${results.length === 2 ? "Both" : `All ${results.length}`} exports trapped: ${kinds}. Each one ran in its own fresh VM and ended in a typed trap, so no value came back to the host.`
    : `${traps.length} of ${results.length} exports trapped: ${kinds}. The rest finished inside their limits.`;
  return story + repeatStory(runs);
}
