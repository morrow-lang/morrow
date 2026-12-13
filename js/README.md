# Morrow for JavaScript and TypeScript

Run sandboxed Morrow programs from Node.js, Bun, Deno, or a browser. The package uses an ES module, TypeScript declarations, and WebAssembly with zero host imports.

## Install

```sh
npm install @morrow-lang/morrow
```

The package ships `morrow.wasm`, so `Morrow.load()` works with no arguments and no environment variables.

## Quickstart from a checkout

Build the WebAssembly module from the repository root.

```sh
cargo build --target wasm32-unknown-unknown --profile size -p morrow-wasm
cp target/wasm32-unknown-unknown/size/morrow_wasm.wasm js/morrow.wasm
```

Save this example as `js/demo.mjs` to try it from the checkout. The module path is relative to the script.

```js
import { Morrow } from "./src/morrow.js";

const runtime = await Morrow.load(new URL("./morrow.wasm", import.meta.url));
const program = runtime.compile({
  main: "pub fn echo(value: Int) -> Int { value }",
});

try {
  const { value, fuelUsed } = await program.call("echo", [9223372036854775807n]);
  console.log(value, fuelUsed);
} finally {
  program.dispose();
}
```

| Runtime | Run the example |
| --- | --- |
| Node.js | `node js/demo.mjs` |
| Bun | `bun js/demo.mjs` |
| Deno | `deno run --allow-read=js/morrow.wasm js/demo.mjs` |
| Browser | Serve the `js/` directory and include `<script type="module" src="./demo.mjs"></script>`. |

Import from `@morrow-lang/morrow` when using the installed package. `Morrow.load()` looks for `morrow.wasm` in the package root. On Node.js and Bun, `MORROW_WASM` overrides that location. You can also pass bytes, a compiled `WebAssembly.Module`, a fetch `Response`, or a URL. Node.js and Bun accept filesystem paths. Deno needs read permission for file URLs and network permission for HTTP URLs.

## Values and host functions

Pass a `bigint` for an `Int` outside JavaScript’s safe integer range. Morrow returns those integers as `bigint`. Pass `{ bigInt: true }` to `Morrow.load`, `program.call`, or `program.start` to receive every `Int` as `bigint`.

Use arrays for lists and `Map` for maps. Use `Morrow.unit` for `Unit`, `Morrow.none` for an absent option, and `Morrow.some(value)` for a present option. Use `Morrow.ok(value)` and `Morrow.err(value)` for results. Use `Morrow.record(type, fields)` and `Morrow.variant(type, name, payload)` with arrays in declaration order.

`program.call` drives the sandbox to completion. Register functions under the extern names listed by `program.reaches(exportName)`.

```js
const result = await program.call("complete", ["/tmp"], {
  hosts: { "host.lookup": async (cwd) => lookup(cwd) },
  limits: { fuel: 100_000, memoryBytes: 1_048_576, callDepth: 64 },
  sliceFuel: 1000,
  signal: controller.signal,
});
```

A host function can return a value or a promise. A thrown error or rejected promise becomes a `MorrowTrapError` with `trap`, `rendered`, `fuelUsed`, and `memPeak`. Aborting cancels the VM and rejects with the signal’s reason. A pending host operation needs its own cancellation if it performs external work.

Use `program.start` to control stepping yourself. Call `session.step(sliceFuel)` and inspect its `state`. On `host_call`, call `session.provide(value)` or `session.provideError(message)` before stepping again. Read `value` from `done` or `trap` from a trapped step. Call `session.cancel()` if you stop early. Dispose the program when you finish starting new sessions.

## Compiler and config tools

- `runtime.check(modules)` returns diagnostics or the program schema. `runtime.compile(modules)` throws `MorrowCompileError` with `diagnostics`, `rendered`, and structured `fixes`.
- `runtime.format(source)` formats source text. `runtime.applyFixes(modules)` returns the updated root source and the count of automatic edits.
- `program.schema` lists exports, externs, and types. `program.consts` lists public constants. `runtime.runTests(modules)` runs Morrow tests with their declared mocks.
- `runtime.evalConfig(modules, { export: "main" })` returns JSON, YAML, TOML, and KDL text plus `json_schema`. Pass the original JSON text to `runtime.diffConfig(oldJson, newJson)` to compare snapshots.

## Tests

```sh
export MORROW_WASM="$PWD/target/wasm32-unknown-unknown/size/morrow_wasm.wasm"
node --test js/test/smoke.test.mjs
mise x bun@1.4.2 -- bun test js/test/smoke.test.mjs
```
