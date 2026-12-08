# Embedding Morrow in JavaScript and TypeScript (WASM)

`@morrow-lang/morrow` (`js/`) runs Morrow's zero-import WebAssembly module (`morrow_wasm.wasm`) across Node.js, Bun, Deno, and browsers with zero npm dependencies.

## Async call with timeout and host handlers

```js
import { Morrow } from "@morrow-lang/morrow";

const runtime = await Morrow.load();
const program = runtime.compile({
  host: "pub extern fn lookup_flag(name: String) -> Bool",
  main: 'import host\npub fn check() -> Bool { host.lookup_flag("beta") }',
});

try {
  const { value, fuelUsed, memPeak } = await program.call("check", [], {
    hosts: {
      "host.lookup_flag": async (name) => name === "beta",
    },
    limits: { fuel: 50_000, memoryBytes: 512 * 1024, callDepth: 32 },
    signal: AbortSignal.timeout(250),
  });
  console.log({ value, fuelUsed, memPeak });
} finally {
  program.dispose();
}
```

## Notes

- **Exact 64-bit integers:** integers outside JS's safe integer range round-trip as `bigint`. Pass `{ bigInt: true }` to receive every Morrow `Int` as `bigint`.
- **Zero WASM imports:** `WebAssembly.Module.imports(module).length === 0`, so untrusted scripts can run inside browsers or edge workers with no WASI shim.
- **Custom WASM path:** pass a `URL`, path, `ArrayBuffer`, or `WebAssembly.Module` to `Morrow.load(source)`, or set `MORROW_WASM` in Node.js.
- **Always call `program.dispose()`** (or use `try / finally`) to free compiled handles inside WASM linear memory.
