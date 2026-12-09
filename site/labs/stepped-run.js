// Drive the stepped VM to the end of a run, answering every deferred host call.
//
// `call(op, payload)` is any async RPC into a Morrow WASM worker, so the same code runs
// in the page and in Node checks.

import { buildTranscript, plainToTagged } from "./host-values.js";

function argsLabel(count, expected) {
  return `export expects ${expected} argument${expected === 1 ? "" : "s"}, got ${count}`;
}

// Turn plain JSON arguments into typed values for `exportName`.
export function typedArgs(schema, exportName, args) {
  const entry = (schema.exports || []).find((x) => x.name === exportName);
  if (!entry) throw new Error(`unknown export \`${exportName}\``);
  if (!Array.isArray(args)) throw new Error("arguments must be a JSON array");
  if (args.length !== entry.params.length) throw new Error(argsLabel(args.length, entry.params.length));
  return args.map((arg, i) => {
    try {
      return plainToTagged(arg, entry.params[i], schema);
    } catch (err) {
      throw new Error(`argument ${i}: ${err.message}`);
    }
  });
}

// Answer the pending host call of `session` from `book`. Returns the recorded call and
// the `provide` response.
export async function answerHostCall(call, session, pending, schema, book) {
  const ext = (schema.externs || []).find((x) => x.name === pending.extern_name);
  const recorded = { extern: pending.extern_name, args: pending.args_tagged || [] };
  const plain = book.next(pending.extern_name);
  if (plain === undefined || !ext) {
    recorded.error = `no reply configured for ${pending.extern_name}`;
    return { recorded, response: await call("provide", { session, error: recorded.error }) };
  }
  let reply;
  try {
    reply = plainToTagged(plain, ext.return, schema);
  } catch (err) {
    throw new Error(`reply for ${pending.extern_name} does not fit ${ext.return}: ${err.message}`);
  }
  recorded.reply = reply;
  recorded.plain = plain;
  return { recorded, response: await call("provide", { session, value_tagged: reply }) };
}

// Run `exportName` to completion and record everything a transcript needs.
// Resolves { ok: true, calls, final, transcript } or { ok: false, error }.
export async function recordRun(call, { handle, schema, exportName, args, limits, book, slice = 2000 }) {
  let tagged;
  try {
    tagged = typedArgs(schema, exportName, args);
  } catch (err) {
    return { ok: false, error: err.message };
  }
  const started = await call("start", {
    handle,
    export: exportName,
    args_tagged: tagged,
    fuel: limits.fuel,
    memory: limits.memory,
    depth: limits.depth,
    defer_all: true,
    tagged: true,
  });
  if (!started.ok) return { ok: false, error: started.error || "could not start the run" };

  const calls = [];
  let final = started.state === "trap" ? started : null;
  const session = started.session;
  while (!final) {
    const res = await call("step", { session, slice_fuel: slice });
    if (!res.ok) return { ok: false, error: res.error || "step failed" };
    if (res.state === "yielded") continue;
    if (res.state !== "host_call") {
      final = res;
      break;
    }
    let answered;
    try {
      answered = await answerHostCall(call, session, res, schema, book);
    } catch (err) {
      await call("cancel", { session });
      return { ok: false, error: err.message };
    }
    calls.push(answered.recorded);
    if (!answered.response.ok) {
      await call("cancel", { session });
      return { ok: false, error: `the runtime rejected the reply for ${res.extern_name}: ${answered.response.error}` };
    }
    if (answered.response.state === "trap") final = answered.response;
  }

  const outcome = final.state === "trap"
    ? { trap: final.trap.trap, message: final.trap.message }
    : { value: final.value_tagged };
  const transcript = buildTranscript({
    programSha256: schema.program_sha256,
    exportName,
    args: tagged,
    limits,
    calls,
    outcome,
    stats: { fuel_used: final.fuel_used, mem_peak: final.mem_peak },
  });
  return { ok: true, calls, final, transcript };
}
