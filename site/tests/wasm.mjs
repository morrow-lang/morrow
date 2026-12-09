// Load the bundled Morrow WASM module in Node and answer the same `call(op, payload)`
// RPC the browser worker answers. Each `loadRuntime()` is a separate instance with its
// own memory, like a separate Web Worker.

import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

const SITE = new URL("../", import.meta.url);

// The page and these checks must run the same file, so read its name from the worker.
export async function wasmFile() {
  const worker = await readFile(new URL("wasm-worker.js", SITE), "utf8");
  const found = /const WASM_FILE = "([^"]+)"/.exec(worker);
  if (!found) throw new Error("wasm-worker.js no longer names its WASM file");
  return fileURLToPath(new URL(`assets/${found[1]}`, SITE));
}

export async function loadRuntime() {
  const bytes = await readFile(await wasmFile());
  const module = await WebAssembly.compile(bytes);
  const imports = WebAssembly.Module.imports(module);
  const abi = (await WebAssembly.instantiate(module, {})).exports;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder("utf-8");

  function rawCall(request) {
    const input = encoder.encode(JSON.stringify(request));
    const inPtr = abi.morrow_alloc(input.length);
    new Uint8Array(abi.memory.buffer).set(input, inPtr);
    const packed = abi.morrow_call(inPtr, input.length);
    const outPtr = Number(packed >> 32n);
    const outLen = Number(packed & 0xffffffffn);
    const text = decoder.decode(new Uint8Array(abi.memory.buffer).subarray(outPtr, outPtr + outLen));
    abi.morrow_free(outPtr, outLen);
    abi.morrow_free(inPtr, input.length);
    return JSON.parse(text);
  }

  return {
    imports,
    wasmBytes: bytes.length,
    call: async (op, payload = {}) => rawCall({ op, ...payload }),
  };
}
