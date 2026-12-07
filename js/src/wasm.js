export async function loadWasm(source) {
  const mod = source instanceof WebAssembly.Module ? source : await WebAssembly.compile(await wasmBytes(source));
  const importsCount = WebAssembly.Module.imports(mod).length;
  if (importsCount !== 0) throw new Error("Morrow WASM must have zero imports");
  const { exports: abi } = new WebAssembly.Instance(mod);
  if (abi.morrow_abi?.() !== 1) throw new Error("Unsupported Morrow WASM ABI");
  return { request: (request) => rpc(abi, request), importsCount };
}

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true });
const defaultWasm = new URL("../morrow.wasm", import.meta.url);

async function wasmBytes(source) {
  const deno = globalThis.Deno;
  const process = globalThis.process;
  const node = !deno && (process?.versions?.node || process?.versions?.bun);
  source ??= (node && process.env.MORROW_WASM) || defaultWasm;
  if (source instanceof Uint8Array || source instanceof ArrayBuffer) return source;
  if (typeof source === "string" && /^(https?:|file:|data:|blob:)/i.test(source)) {
    source = new URL(source);
  }
  if (node && (typeof source === "string" || source?.protocol === "file:")) {
    const { readFile } = await import("node:fs/promises");
    return readFile(source);
  }
  if (deno && source?.protocol === "file:") return deno.readFile(source);
  const response = source instanceof Response ? source : await fetch(source);
  if (!response.ok) throw new Error(`Could not load Morrow WASM (HTTP ${response.status})`);
  return response.arrayBuffer();
}

function rpc(abi, request) {
  const input = encoder.encode(JSON.stringify(request));
  const ptr = abi.morrow_alloc(input.length) >>> 0;
  if (!ptr) throw new Error("Could not allocate Morrow WASM request");
  try {
    new Uint8Array(abi.memory.buffer, ptr, input.length).set(input);
    const packed = abi.morrow_call(ptr, input.length);
    if (!packed) throw new Error("Could not allocate Morrow WASM response");
    const out = Number(packed >> 32n & 0xffff_ffffn);
    const length = Number(packed & 0xffff_ffffn);
    try {
      const text = decoder.decode(new Uint8Array(abi.memory.buffer, out, length));
      return request.op === "config_diff" ? parseConfigDiff(text) : JSON.parse(text);
    } finally {
      abi.morrow_free(out, length);
    }
  } finally {
    abi.morrow_free(ptr, input.length);
  }
}

function parseConfigDiff(text) {
  // Mark string values and wide integer tokens before JSON.parse sees them.
  // Leave property names and fractional or exponential number tokens intact.
  const tokens = /"(?:[^"\\]|\\.)*"(\s*:)?|(-?\d+)(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  const marked = text.replace(tokens, (token, property, integer) => {
    if (property) return token;
    if (token.startsWith('"')) return `"s${token.slice(1)}`;
    if (token === integer && !Number.isSafeInteger(Number(integer))) return `"i${integer}"`;
    return token;
  });
  return JSON.parse(marked, (_, value) => {
    if (typeof value !== "string") return value;
    return value.startsWith("i") ? BigInt(value.slice(1)) : value.slice(1);
  });
}
