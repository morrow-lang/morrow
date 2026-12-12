// Client for /wasm-worker.js: one Web Worker running the zero-import Morrow module.
//
// Every call resolves with the runtime's JSON reply and never rejects. A call that gets
// no reply within its timeout resolves `{ ok: false, timedOut: true }`; the caller then
// terminates the worker and starts a fresh one.

const WORKER_URL = "/wasm-worker.js";

// RPC ops added in v0.10 to v0.13, each with a camelCase helper on RuntimeWorker:
// `worker.debugFork({ session, call_index, reply_json })` sends `debug_fork`.
export const REPLAY_OPS = [
  "impact", "generate_test",
  "debug_calls", "debug_fork", "debug_provide", "debug_switch", "debug_compare", "debug_transcript", "debug_test",
  "compare", "explore",
];

const camel = (op) => op.replace(/_([a-z])/g, (_, ch) => ch.toUpperCase());

export class RuntimeWorker {
  constructor() {
    this.pending = new Map();
    this.nextId = 1;
    this.alive = true;
    this.worker = new Worker(WORKER_URL);
    this.worker.onmessage = (event) => {
      const message = event.data || {};
      const waiting = this.pending.get(message.id);
      if (!waiting) return;
      this.pending.delete(message.id);
      clearTimeout(waiting.timer);
      waiting.resolve(message);
    };
    this.worker.onerror = (event) => {
      this.failAll(event && event.message ? event.message : "the WASM worker failed to load");
    };
  }

  failAll(error) {
    for (const waiting of this.pending.values()) {
      clearTimeout(waiting.timer);
      waiting.resolve({ ok: false, error });
    }
    this.pending.clear();
  }

  // Send one RPC. `timeoutMs` arms the watchdog for this call.
  call(op, payload, timeoutMs) {
    if (!this.alive) return Promise.resolve({ ok: false, error: "the WASM worker was terminated" });
    const id = this.nextId++;
    return new Promise((resolve) => {
      const waiting = { resolve, timer: 0 };
      if (timeoutMs) {
        waiting.timer = setTimeout(() => {
          this.pending.delete(id);
          resolve({ ok: false, timedOut: true, error: `no reply from the worker within ${timeoutMs} ms` });
        }, timeoutMs);
      }
      this.pending.set(id, waiting);
      this.worker.postMessage({ id, op, payload: payload || {} });
    });
  }

  init(timeoutMs) {
    return this.call("init", {}, timeoutMs);
  }

  // Impact analysis over recorded runs, and a test generated from one transcript.
  impact(payload, timeoutMs) { return this.call("impact", payload, timeoutMs); }
  generateTest(payload, timeoutMs) { return this.call("generate_test", payload, timeoutMs); }

  // Morrow Replay: list host calls, fork, answer, switch, compare, and export timelines.
  debugCalls(payload, timeoutMs) { return this.call("debug_calls", payload, timeoutMs); }
  debugFork(payload, timeoutMs) { return this.call("debug_fork", payload, timeoutMs); }
  debugProvide(payload, timeoutMs) { return this.call("debug_provide", payload, timeoutMs); }
  debugSwitch(payload, timeoutMs) { return this.call("debug_switch", payload, timeoutMs); }
  debugCompare(payload, timeoutMs) { return this.call("debug_compare", payload, timeoutMs); }
  debugTranscript(payload, timeoutMs) { return this.call("debug_transcript", payload, timeoutMs); }
  debugTest(payload, timeoutMs) { return this.call("debug_test", payload, timeoutMs); }

  // Differential comparison of two programs and branch exploration of one.
  compare(payload, timeoutMs) { return this.call("compare", payload, timeoutMs); }
  explore(payload, timeoutMs) { return this.call("explore", payload, timeoutMs); }

  // Stop the worker thread. Calls still waiting resolve with an error.
  terminate() {
    if (!this.alive) return;
    this.alive = false;
    this.worker.terminate();
    this.failAll("the WASM worker was terminated");
  }
}

// Every REPLAY_OPS entry has its helper.
export const REPLAY_HELPERS = REPLAY_OPS.map(camel);
