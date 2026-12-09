// Client for /wasm-worker.js: one Web Worker running the zero-import Morrow module.
//
// Every call resolves with the runtime's JSON reply and never rejects. A call that gets
// no reply within its timeout resolves `{ ok: false, timedOut: true }`; the caller then
// terminates the worker and starts a fresh one.

const WORKER_URL = "/wasm-worker.js";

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

  // Stop the worker thread. Calls still waiting resolve with an error.
  terminate() {
    if (!this.alive) return;
    this.alive = false;
    this.worker.terminate();
    this.failAll("the WASM worker was terminated");
  }
}
