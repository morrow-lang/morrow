import { decode, encode, unit, none, some, ok, err, record, variant } from "./values.js";
import { loadWasm } from "./wasm.js";

function checked(reply) {
  if (reply.ok) return reply;
  if (reply.diagnostics) throw new MorrowCompileError(reply);
  throw new Error(reply.rendered || reply.error);
}

function limitFields(limits) {
  if (!limits) return undefined;
  const { fuel, memoryBytes, callDepth } = limits;
  const fields = {};
  if (fuel !== undefined) {
    if (!Number.isSafeInteger(fuel) || fuel < 0) throw new RangeError("Invalid Morrow limit fuel");
    fields.fuel = fuel;
  }
  if (memoryBytes !== undefined) {
    if (!Number.isSafeInteger(memoryBytes) || memoryBytes < 0) {
      throw new RangeError("Invalid Morrow limit memory");
    }
    fields.memory = memoryBytes;
  }
  if (callDepth !== undefined) {
    if (!Number.isSafeInteger(callDepth) || callDepth < 0) {
      throw new RangeError("Invalid Morrow limit depth");
    }
    fields.depth = callDepth;
  }
  return fields;
}

function schemaWithExactConsts(schema, tagged, bigInt) {
  if (!Array.isArray(tagged)) throw new Error("Morrow WASM lacks tagged value support");
  return { ...schema, consts: schema.consts.map((c, i) => ({ ...c, value: decode(tagged[i], bigInt) })) };
}

function signature(schema, name) {
  const entry = schema.exports.find((entry) => entry.name === name);
  if (!entry) throw new Error(`Unknown Morrow export ${name}`);
  return entry;
}

export class MorrowCompileError extends Error {
  constructor({ diagnostics, rendered, fixes }) {
    super(rendered || "Morrow compilation failed");
    this.name = "MorrowCompileError";
    this.diagnostics = diagnostics;
    this.rendered = rendered;
    this.fixes = fixes;
  }
}

export class MorrowTrapError extends Error {
  constructor({ trap, rendered, fuelUsed, memPeak }) {
    super(rendered || trap.message);
    this.name = "MorrowTrapError";
    this.trap = trap;
    this.rendered = rendered;
    this.fuelUsed = fuelUsed;
    this.memPeak = memPeak;
  }
}

export class Morrow {
  static unit = unit;
  static none = none;
  static some = some;
  static ok = ok;
  static err = err;
  static record = record;
  static variant = variant;

  static async load(source, { bigInt = false } = {}) {
    const { request, importsCount } = await loadWasm(source);
    return new Morrow(request, importsCount, bigInt);
  }

  #rpc;
  #bigInt;

  constructor(request, importsCount, bigInt) {
    this.#rpc = request;
    this.#bigInt = bigInt;
    const version = checked(request({ op: "version" }));
    this.importsCount = importsCount;
    this.version = version.version;
    this.stdModules = version.std_modules;
  }

  compile(modules, root = "main") {
    const built = checked(this.#rpc({ op: "compile", root, sources: modules, tagged: true }));
    const schema = schemaWithExactConsts(built.schema, built.consts_tagged, this.#bigInt);
    return new Program(this.#rpc, built.handle, built.sha256, schema, this.#bigInt);
  }

  check(modules, root = "main") {
    const reply = this.#rpc({ op: "check", root, sources: modules, tagged: true });
    if (!reply.ok && reply.diagnostics) return reply;
    checked(reply);
    const { schema_json, consts_tagged, ...result } = reply;
    return { ...result, schema: schemaWithExactConsts(schema_json, consts_tagged, this.#bigInt) };
  }

  format(source) {
    return checked(this.#rpc({ op: "format", source })).source;
  }

  applyFixes(modules, root = "main") {
    return checked(this.#rpc({ op: "apply_fixes", root, sources: modules }));
  }

  runTests(modules, root = "main", limits) {
    return checked(this.#rpc({ op: "run_tests", root, sources: modules, ...limitFields(limits) }));
  }

  evalConfig(modules, { root = "main", export: name = "main", args = [], limits } = {}) {
    let args_tagged;
    if (args.length) {
      const { schema } = checked(this.check(modules, root));
      const { params } = signature(schema, name);
      args_tagged = args.map((value, i) => encode(value, params[i], schema.types));
    }
    return checked(this.#rpc({ op: "config_eval", root, sources: modules, export: name, args_tagged, ...limitFields(limits) }));
  }

  evalConfigLayers(modules, layers, { root = "main", export: name = "main", denyConflicts = false, explain, limits } = {}) {
    return checked(this.#rpc({
      op: "config_eval", root, sources: modules, export: name, layers,
      deny_conflicts: denyConflicts, explain, ...limitFields(limits),
    }));
  }

  diffConfig(oldJson, newJson) {
    return checked(this.#rpc({ op: "config_diff", old_json: oldJson, new_json: newJson }));
  }

  reachDiff({ oldSource, oldReachJson, newSource, libs, root = "main", export: name } = {}) {
    return checked(this.#rpc({
      op: "reach_diff", root, libs, old_source: oldSource, old_reach_json: oldReachJson,
      new_source: newSource, export: name,
    }));
  }
}

export class Program {
  #rpc;
  #handle;
  #bigInt;
  #exports;

  constructor(request, handle, sha256, schema, bigInt) {
    this.#rpc = request;
    this.#handle = handle;
    this.#bigInt = bigInt;
    this.#exports = new Map(schema.exports.map((entry) => [entry.name, entry]));
    this.sha256 = sha256;
    this.schema = schema;
  }

  #signature(name) {
    const entry = this.#exports.get(name);
    if (!entry) throw new Error(`Unknown Morrow export ${name}`);
    return entry;
  }

  get consts() { return this.schema.consts; }

  reaches(name) { return this.#signature(name).may_call; }

  verifyContract(contractJson) {
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    checked(this.#rpc({ op: "verify_contract", handle: this.#handle, contract: contractJson }));
  }

  start(name, args = [], { limits, bigInt = this.#bigInt } = {}) {
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    const { params } = this.#signature(name);
    const args_tagged = args.map((v, i) => encode(v, params[i], this.schema.types));
    const reply = checked(this.#rpc({
      op: "start", handle: this.#handle, export: name, tagged: true, args_tagged, ...limitFields(limits),
    }));
    if (reply.state === "trap") throw new MorrowTrapError(trapped(reply));
    return new Session(this.#rpc, reply.session, this.schema, bigInt);
  }

  restore(checkpoint, { limits, bigInt = this.#bigInt } = {}) {
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    const reply = checked(this.#rpc({
      op: "vm_restore", handle: this.#handle, checkpoint, tagged: true, ...limitFields(limits),
    }));
    const { step, pending } = decodeStep(reply, this.schema, bigInt);
    return { session: new Session(this.#rpc, reply.session, this.schema, bigInt, pending), step };
  }

  replay(transcript, { bigInt = this.#bigInt } = {}) {
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    const reply = checked(this.#rpc({
      op: "replay", handle: this.#handle, transcript_json: transcript, tagged: true,
    }));
    const meta = { verified: Boolean(reply.verified), callsReplayed: reply.calls_replayed };
    if (reply.state === "trap") return { ...meta, ...trapped(reply) };
    return {
      ...meta,
      state: "done",
      value: decode(reply.value_tagged, bigInt),
      canonical: reply.value_canonical,
      ...stats(reply),
    };
  }

  async call(name, args = [], { hosts = {}, limits, bigInt = this.#bigInt, sliceFuel = 100_000, signal } = {}) {
    signal?.throwIfAborted();
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    if (!Number.isSafeInteger(sliceFuel) || sliceFuel < 1) {
      throw new RangeError("sliceFuel must be a positive safe integer");
    }
    const { params } = this.#signature(name);
    const args_tagged = args.map((v, i) => encode(v, params[i], this.schema.types));
    const firstReply = checked(this.#rpc({
      op: "start_step", handle: this.#handle, export: name, tagged: true, args_tagged,
      slice_fuel: sliceFuel, ...limitFields(limits),
    }));
    let { step, pending } = decodeStep(firstReply, this.schema, bigInt);
    if (step.state === "done") return step;
    if (step.state === "trap") throw new MorrowTrapError(step);
    const session = new Session(this.#rpc, firstReply.session, this.schema, bigInt, pending);
    let yielded = performance.now();
    try {
      for (;;) {
        if (step.state === "host_call") {
          const host = Object.hasOwn(hosts, step.name) ? hosts[step.name] : undefined;
          let reply;
          try {
            reply = await hostReply(host, step, signal);
          } catch (error) {
            signal?.throwIfAborted();
            const trap = session.provideError(error instanceof Error ? error.message : String(error));
            if (trap) throw new MorrowTrapError(trap);
            throw error;
          }
          signal?.throwIfAborted();
          const trap = session.provide(reply);
          if (trap) throw new MorrowTrapError(trap);
        }
        // Let timers and UI events run at least every 8 ms, half a frame at 60 Hz.
        if (performance.now() - yielded >= 8) {
          await new Promise((resolve) => setTimeout(resolve, 0));
          yielded = performance.now();
        }
        signal?.throwIfAborted();
        step = session.step(sliceFuel);
        if (step.state === "done") return step;
        if (step.state === "trap") throw new MorrowTrapError(step);
      }
    } finally {
      session.cancel();
    }
  }

  verifyContractReport(contractJson) {
    if (this.#handle === undefined) throw new Error("Morrow program has been disposed");
    return checked(this.#rpc({ op: "verify_contract", handle: this.#handle, contract_json: contractJson }));
  }

  dispose() {
    if (this.#handle === undefined) return;
    checked(this.#rpc({ op: "drop", handle: this.#handle }));
    this.#handle = undefined;
  }

  [Symbol.dispose]() { this.dispose(); }
}

async function hostReply(host, step, signal) {
  if (typeof host !== "function") throw new Error(`No host function registered for ${step.name}`);
  if (!signal) return host(...step.args);
  let onAbort;
  const abort = new Promise((_, reject) => {
    onAbort = () => reject(signal.reason);
    signal.addEventListener("abort", onAbort, { once: true });
  });
  const reply = Promise.resolve().then(() => {
    signal.throwIfAborted();
    return host(...step.args);
  });
  try {
    return await Promise.race([abort, reply]);
  } finally {
    signal.removeEventListener("abort", onAbort);
  }
}

const stats = (reply) => ({ fuelUsed: reply.fuel_used, memPeak: reply.mem_peak });
const trapped = (reply) => ({ state: "trap", trap: reply.trap, rendered: reply.rendered, ...stats(reply) });

function decodeStep(reply, schema, bigInt) {
  switch (reply.state) {
    case "yielded":
      return { step: { state: "yielded", fuelRemaining: reply.fuel_remaining, ...stats(reply) }, pending: undefined };
    case "host_call": {
      const pending = schema.externs.find((entry) => entry.name === reply.extern_name);
      const args = reply.args_tagged.map((v) => decode(v, bigInt));
      return { step: { state: "host_call", name: reply.extern_name, args, ...stats(reply) }, pending };
    }
    case "done":
      return {
        step: { state: "done", value: decode(reply.value_tagged, bigInt), canonical: reply.value_canonical, ...stats(reply) },
        pending: undefined,
      };
    case "trap":
      return { step: trapped(reply), pending: undefined };
    default:
      throw new Error(`Unknown Morrow session state ${reply.state}`);
  }
}

export class Session {
  #rpc;
  #id;
  #schema;
  #bigInt;
  #pending;

  constructor(request, id, schema, bigInt, pending) {
    this.#rpc = request;
    this.#id = id;
    this.#schema = schema;
    this.#bigInt = bigInt;
    this.#pending = pending;
  }

  #request(op, fields = {}) {
    if (this.#id === undefined) throw new Error("Morrow session is closed");
    const reply = checked(this.#rpc({ op, session: this.#id, ...fields }));
    if (op === "cancel" || (op !== "vm_snapshot" && (reply.state === "done" || reply.state === "trap"))) {
      this.#id = undefined;
    }
    return reply;
  }

  step(sliceFuel = 1000) {
    if (!Number.isSafeInteger(sliceFuel) || sliceFuel < 1) throw new RangeError("sliceFuel must be a positive safe integer");
    const reply = this.#request("step", { slice_fuel: sliceFuel });
    const { step, pending } = decodeStep(reply, this.#schema, this.#bigInt);
    this.#pending = pending;
    return step;
  }

  snapshot() {
    const reply = this.#request("vm_snapshot");
    return { state: reply.state, checkpoint: reply.checkpoint, checkpointBytes: reply.checkpoint_bytes };
  }

  #provide(fields) {
    const reply = this.#request("provide", fields);
    this.#pending = undefined;
    return reply.state === "trap" ? trapped(reply) : undefined;
  }

  provide(value) {
    return this.#provide({ value_tagged: encode(value, this.#pending?.return, this.#schema.types) });
  }

  provideError(error) { return this.#provide({ error }); }

  cancel() {
    if (this.#id !== undefined) this.#request("cancel");
  }
}
