// The sandbox challenge host: vet a script before load, then run its exports.
//
// `call(op, payload)` is any async RPC into a Morrow WASM worker. No DOM access, so
// Node can drive the same code against the bundled module.

import { CAPABILITIES, HOST_CONTRACT, HOST_INTERFACE } from "./attacks.js";

const SLICE_FUEL = 250000;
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
    return {
      ok: false,
      stage: "compiler",
      rendered: built.rendered || built.error || "compile failed",
      errorLines: (built.diagnostics || []).filter((d) => d.module === "main").map((d) => d.line),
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

// Run one zero-argument export to its end in a fresh VM, in fuel slices.
// `control.stop` cancels between slices; `control.onProgress` sees each yielded slice.
export async function runExport(call, handle, exportName, limits, control = {}) {
  const started = checked(await call("start", {
    handle, export: exportName, args_json: [], fuel: limits.fuel, memory: limits.memory, depth: limits.depth, defer_all: true,
  }));
  const hostLog = [];
  const result = { export: exportName, hostLog, slices: 0, hostCalls: 0 };
  if (!started.ok) return { ...result, state: "error", error: started.error || "could not start", fuel_used: 0, mem_peak: 0 };

  let final = started.state === "trap" ? started : null;
  let last = { fuel_used: 0, mem_peak: 0 };
  const begun = performance.now();
  while (!final) {
    if (control.stop && control.stop()) {
      await call("cancel", { session: started.session });
      return { ...result, state: "stopped", ...last, wallMs: performance.now() - begun };
    }
    const res = checked(await call("step", { session: started.session, slice_fuel: SLICE_FUEL }));
    if (!res.ok) return { ...result, state: "error", error: res.error || "step failed", ...last };
    result.slices++;
    last = { fuel_used: res.fuel_used, mem_peak: res.mem_peak };
    if (res.state === "yielded") {
      if (control.onProgress) control.onProgress(res);
    } else if (res.state === "host_call") {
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
  const wallMs = performance.now() - begun;
  if (final.state === "trap") {
    return {
      ...result,
      state: "trap",
      trap: final.trap.trap,
      message: final.trap.message,
      rendered: final.rendered,
      frames: (final.trap.frames || []).length + (final.trap.omitted_frames || 0),
      fuel_used: final.fuel_used,
      mem_peak: final.mem_peak,
      wallMs,
    };
  }
  return { ...result, state: "done", value: final.value_canonical, fuel_used: final.fuel_used, mem_peak: final.mem_peak, wallMs };
}

// The part of a result that must be identical on every run of the same script.
export function fingerprint(result) {
  return [result.state, result.trap || "", result.value || "", result.fuel_used, result.mem_peak].join("|");
}
