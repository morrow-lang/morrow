// {{name}}: a TypeScript application that embeds Morrow plugins.
//
// The host loads plugins/sample.mr through a transactional live reloader, calls it through
// the typed bindings in src/bindings.ts, and records every call as a replayable transcript in
// traces/latest.json.
//
//     npm start              load the plugin, call it once, record the call
//     npm start -- --watch   keep running and reload the plugin whenever the file changes

import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { Morrow, MorrowCompileError, MorrowTrapError } from "@morrow-lang/morrow";
import type { Done, HostFunction, MorrowValue, Program } from "@morrow-lang/morrow";
import * as bindings from "./bindings.ts";

/** The plugin this host loads and watches. */
const PLUGIN_PATH = "plugins/sample.mr";
/**
 * Module name of the plugin: its file stem, as `morrow replay` names it, so the transcripts
 * this host records replay with the CLI.
 */
const PLUGIN_MODULE = "sample";
/** The typed host interface the bindings were generated from. */
const INTERFACE_PATH = "interfaces/host.mr";
/** Where every call is recorded. */
const LATEST_TRACE = "traces/latest.json";
/** Budget of every call: the same values as `[limits]` in morrow.toml. */
const LIMITS = { fuel: 100_000, memoryBytes: 1_048_576, callDepth: 64 } as const;

// @@HOST@@

/** The plugin generation that currently serves calls. */
interface Active {
  readonly generation: number;
  readonly program: Program;
}

/**
 * Transactional live reloading: a candidate replaces the active plugin only after it
 * compiles, matches the interface contract, stays inside the capability ceiling, and passes
 * its own tests. If any step fails, the previous generation keeps serving.
 */
class Reloader {
  readonly path: string;
  readonly runtime: Morrow;
  active: Active | undefined;
  #fingerprint: string | undefined;

  constructor(path: string, runtime: Morrow) {
    this.path = path;
    this.runtime = runtime;
  }

  /** The new generation, or `undefined` if the file is unchanged. Throws on a rejection. */
  reload(): number | undefined {
    const source = readFileSync(this.path, "utf8");
    const fingerprint = createHash("sha256").update(source).digest("hex");
    if (fingerprint === this.#fingerprint) return undefined;
    this.#fingerprint = fingerprint;
    const program = checkCandidate(this.runtime, source);
    const generation = (this.active?.generation ?? 0) + 1;
    this.active?.program.dispose();
    this.active = { generation, program };
    return generation;
  }
}

/** Every check a candidate must pass before it may serve calls. */
function checkCandidate(runtime: Morrow, source: string): Program {
  // The plugin first, then the interface: the order `morrow check` loads them in. The
  // program digest in every transcript depends on it.
  const modules = { [PLUGIN_MODULE]: source, host: readFileSync(INTERFACE_PATH, "utf8") };
  // 1. Compile the production program.
  const program = runtime.compile(modules, PLUGIN_MODULE);
  try {
    // 2. Its exports and externs must match the interface the bindings were generated from.
    bindings.verify(program);
    // 3. The export may only reach host functions inside this host's ceiling. The analysis
    //    reads the bytecode and runs nothing.
    const denied = program.reaches(EXPORT).filter((name) => !CAPABILITY_CEILING.includes(name));
    if (denied.length > 0) {
      throw new Error(`\`${EXPORT}\` may call host functions outside this host's ceiling: ${denied.join(", ")}`);
    }
    // 4. The plugin's own `test` blocks must pass, with their mocks, inside the sandbox.
    const report = runtime.runTests(modules, PLUGIN_MODULE, LIMITS);
    const failed = report.tests.filter((test) => !test.ok).map((test) => test.name);
    if (failed.length > 0) throw new Error(`failing tests: ${failed.join(", ")}`);
    return program;
  } catch (err) {
    program.dispose();
    throw err;
  }
}

type Tagged = {
  readonly $t: string;
  readonly v: MorrowValue;
  readonly type: string;
  readonly name: string;
  readonly fields: readonly MorrowValue[];
  readonly payload: readonly MorrowValue[];
};

/** A value in the transcript format of `morrow replay`. */
function transcriptValue(value: MorrowValue): unknown {
  if (typeof value === "bigint") return { int: String(value) };
  if (typeof value === "number") return { float: value };
  if (typeof value === "boolean") return { bool: value };
  if (typeof value === "string") return { string: value };
  if (Array.isArray(value)) return { list: value.map(transcriptValue) };
  if (value instanceof Map) {
    return { map: [...value].map(([key, item]) => [transcriptValue(key), transcriptValue(item)]) };
  }
  const tagged = value as Tagged;
  const variant = (type: string, name: string, fields: readonly MorrowValue[]) => ({
    variant: { type, name, fields: fields.map(transcriptValue) },
  });
  switch (tagged.$t) {
    case "unit":
      return { unit: null };
    case "none":
      return variant("Option", "None", []);
    case "some":
      return variant("Option", "Some", [tagged.v]);
    case "ok":
      return variant("Result", "Ok", [tagged.v]);
    case "err":
      return variant("Result", "Err", [tagged.v]);
    case "record":
      return { record: { type: tagged.name, fields: tagged.fields.map(transcriptValue) } };
    case "variant":
      return variant(tagged.type, tagged.name, tagged.payload);
  }
  throw new TypeError(`not a Morrow value: ${String(value)}`);
}

/**
 * Run `exportName` as a stepped session, answer its host calls from `hosts`, and return the
 * result with a transcript in the format `morrow impact` and `morrow replay` read. The
 * WebAssembly runtime has no recorder of its own, so the host writes the transcript itself.
 *
 * The WebAssembly runtime registers modules in name order and the `morrow` CLI registers the
 * plugin first, so the two compile byte-different programs with different digests. Every
 * call, value, and counter matches, so `morrow impact --against traces/` replays these
 * transcripts, but `morrow replay` refuses them on the digest check.
 */
async function recordCall(
  program: Program,
  exportName: string,
  args: readonly MorrowValue[],
  hosts: Readonly<Record<string, HostFunction>>,
): Promise<{ done: Done; transcript: string }> {
  const session = program.start(exportName, args, { bigInt: true, limits: LIMITS });
  const calls: unknown[] = [];
  for (;;) {
    const step = session.step(10_000);
    if (step.state === "yielded") continue;
    if (step.state === "trap") throw new MorrowTrapError(step);
    if (step.state === "done") {
      const transcript = {
        version: 1,
        program_sha256: program.sha256,
        export: exportName,
        args: args.map(transcriptValue),
        limits: { fuel: LIMITS.fuel, memory_bytes: LIMITS.memoryBytes, call_depth: LIMITS.callDepth },
        calls,
        outcome: { value: transcriptValue(step.value) },
        stats: { fuel_used: step.fuelUsed, mem_peak: step.memPeak },
      };
      return { done: step, transcript: JSON.stringify(transcript) };
    }
    const call = { extern: step.name, args: step.args.map(transcriptValue), host_fuel: 0 };
    const fn = hosts[step.name];
    let trapped;
    try {
      if (fn === undefined) throw new Error(`no host function \`${step.name}\``);
      const reply = await fn(...step.args);
      calls.push({ ...call, reply: { ok: transcriptValue(reply) } });
      trapped = session.provide(reply);
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      calls.push({ ...call, reply: { err: message } });
      trapped = session.provideError(message);
    }
    if (trapped) throw new MorrowTrapError(trapped);
  }
}

/** Call the active plugin with the sample request and record the call. */
async function serve(active: Active): Promise<void> {
  const { done, transcript } = await recordCall(active.program, EXPORT, sampleArgs(), bindings.hosts(new Host()));
  console.log(`generation ${active.generation}: ${describe(done)} (${done.fuelUsed} fuel)`);
  mkdirSync(dirname(LATEST_TRACE), { recursive: true });
  writeFileSync(LATEST_TRACE, transcript + "\n");
  console.log(`recorded ${LATEST_TRACE}; check it with \`morrow impact --against traces/ ${PLUGIN_PATH}\``);
}

function message(err: unknown): string {
  if (err instanceof MorrowCompileError || err instanceof MorrowTrapError) return err.rendered;
  return err instanceof Error ? err.message : String(err);
}

const runtime = await Morrow.load();
const reloader = new Reloader(PLUGIN_PATH, runtime);
const watch = process.argv.slice(2).includes("--watch");
do {
  let generation: number | undefined;
  try {
    generation = reloader.reload();
  } catch (err) {
    const keeping = reloader.active ? `\nkeeping generation ${reloader.active.generation}` : "";
    console.error(`rejected ${PLUGIN_PATH}: ${message(err)}${keeping}`);
  }
  if (generation !== undefined && reloader.active) {
    console.log(`loaded ${PLUGIN_PATH} as generation ${generation}`);
    await serve(reloader.active).catch((err) => console.error(`call failed: ${message(err)}`));
  }
  if (watch) await new Promise((resolve) => setTimeout(resolve, 500));
} while (watch);
process.exitCode = reloader.active ? 0 : 1;
