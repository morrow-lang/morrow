// Morrow browser runtime worker.
//
// Loads the zero-import morrow_wasm module once and answers JSON RPC requests
// off the UI thread. Shared by playground.js and config.js.
//
// Incoming: { id, op, payload }
//   op === "init"  -> { id, ok: true, abi, importsCount, wasmBytes, version, stdModules, elapsedMs }
//   any other op   -> { id, ...result, elapsedMs }  (result from morrow_call({ op, ...payload }))
//   on failure     -> { id, ok: false, error }
"use strict";

const WASM_FILE = "morrow_wasm-0.7.0-r2.wasm";
const WASM_URLS = [`/assets/${WASM_FILE}`, `assets/${WASM_FILE}`];

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8");

let runtimePromise = null;

async function fetchWasmBytes() {
  let lastError = null;
  for (const url of WASM_URLS) {
    try {
      const res = await fetch(url);
      if (!res.ok) {
        lastError = new Error(`GET ${url} returned HTTP ${res.status}`);
        continue;
      }
      return new Uint8Array(await res.arrayBuffer());
    } catch (err) {
      lastError = err;
    }
  }
  throw lastError || new Error("could not fetch the Morrow WASM module");
}

function rawCall(abi, request) {
  const bytes = encoder.encode(JSON.stringify(request));
  const len = bytes.length;
  const inPtr = abi.morrow_alloc(len);
  if (!inPtr && len > 0) throw new Error("morrow_alloc failed for the request buffer");
  try {
    new Uint8Array(abi.memory.buffer).set(bytes, inPtr);
    const res = abi.morrow_call(inPtr, len);
    const outPtr = Number(res >> 32n);
    const outLen = Number(res & 0xffffffffn);
    if (!outPtr) throw new Error("morrow_call failed to allocate a response");
    try {
      // The module may grow its memory during the call, so take a fresh view.
      const view = new Uint8Array(abi.memory.buffer).subarray(outPtr, outPtr + outLen);
      return JSON.parse(decoder.decode(view));
    } finally {
      abi.morrow_free(outPtr, outLen);
    }
  } finally {
    if (inPtr) abi.morrow_free(inPtr, len);
  }
}

function init() {
  if (!runtimePromise) {
    runtimePromise = (async () => {
      const bytes = await fetchWasmBytes();
      const mod = await WebAssembly.compile(bytes);
      const importsCount = WebAssembly.Module.imports(mod).length;
      if (importsCount !== 0) {
        throw new Error(`expected a zero-import module, found ${importsCount} imports`);
      }
      const instance = await WebAssembly.instantiate(mod, {});
      const abi = instance.exports;
      const version = rawCall(abi, { op: "version" });
      return { abi, importsCount, wasmBytes: bytes.length, version };
    })();
    // A failed load can be retried by the next init.
    runtimePromise.catch(() => { runtimePromise = null; });
  }
  return runtimePromise;
}

self.onmessage = async (event) => {
  const data = event.data || {};
  const id = data.id;
  const op = data.op;
  const payload = data.payload || {};
  try {
    const t0 = performance.now();
    const rt = await init();
    if (op === "init") {
      self.postMessage({
        id,
        ok: true,
        abi: rt.abi.morrow_abi(),
        importsCount: rt.importsCount,
        wasmBytes: rt.wasmBytes,
        version: rt.version.version,
        stdModules: rt.version.std_modules || [],
        elapsedMs: performance.now() - t0,
      });
      return;
    }
    const start = performance.now();
    const result = rawCall(rt.abi, { op, ...payload });
    const elapsedMs = performance.now() - start;
    self.postMessage({ id, ...result, elapsedMs });
  } catch (err) {
    self.postMessage({ id, ok: false, error: String(err && err.message ? err.message : err) });
  }
};
