# Morrow for Nim

`nim/src/` wraps the Morrow C99 ABI (`c/include/morrow.h`, ABI version 1) in zero-dependency Nim 2 modules.

- `morrow/c_abi` declares the raw `{.importc, cdecl.}` enums, structs, opaque handles, and functions.
- `morrow` provides move-only RAII types (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`, `Value`) that release their C handles deterministically in `=destroy`.
- `ValueRef` is a borrowed, read-only view valid while its owning handle lives.
- Host functions never cross the C boundary as function pointers. `bindHost` stores a Nim closure and defers the extern, and `call` dispatches each host call through the stepped API.

## Build and run the tests

Build the Rust FFI library first, then compile and run the smoke tests from the repository root:

```sh
cargo build -p morrow-ffi
mise x nim@2.4.2 -- nim c -r --path:nim/src \
  --passL:target/debug/libmorrow_ffi.a --passL:-lpthread --passL:-ldl --passL:-lm \
  --out:/tmp/morrow_nim_smoke nim/tests/smoke_test.nim
```

On macOS, drop `--passL:-lpthread --passL:-ldl --passL:-lm`. To link the shared library instead, replace `--passL:target/debug/libmorrow_ffi.a` with `--passL:-Ltarget/debug --passL:-lmorrow_ffi --passL:-Wl,-rpath,target/debug`.

## Example

```nim
import std/options
import morrow

var sources = newSourceSet()
sources.add("host", "pub extern fn lookup(key: String) -> Int\n")
sources.add("main", "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n")
let program = sources.compile("main")

var linker = newLinker()
linker.bindHost("host.lookup", proc(args: openArray[ValueRef]): Value =
  if args[0].asStr() != "a":
    raise newException(HostCallError, "unknown key")
  newInt(41)
)

let instance = linker.instantiate(program)
var vm = newVm()
let outcome = vm.call(instance, "f", [], some(defaultLimits()))
echo outcome.value.view().asInt(), " (fuel ", outcome.stats.fuelUsed, ")"
```

Raise `HostCallError` inside a bound closure to fail the call with a `mtkHostError` trap.

## Stepped runs and deferred host calls

Use `deferExtern` with `start`, `resume`, `provide`, `provideError`, and `cancel` to run a program in fuel slices or handle host calls directly:

```nim
var linker = newLinker()
linker.deferExtern("host.lookup")
let instance = linker.instantiate(program)

var vm = newVm()
vm.start(instance, "f")
while true:
  let step = vm.resume(1_000'u64)
  case step.kind
  of mskDone:
    echo step.value.view().asInt()
    break
  of mskYielded:
    continue
  of mskHostCall:
    discard vm.provide(newInt(41), 0)
```

## Schema, reachability, and flight recording

- `program.schemaJson()` returns the JSON capability manifest with exports, externs, types, and the bytecode SHA-256.
- `program.exportReachesJson("f")` returns a sorted JSON array of externs reachable from export `"f"`.
- `vm.setRecording(true)` records subsequent runs. Call `vm.takeTranscriptJson()` after a run finishes, then verify it offline with `program.replayJson(transcript)`.

## Ownership rules

- `push`, `insert`, `newRecord`, `newVariant`, and `provide` take ownership of the passed `Value` handles, even if the call raises. Pass variables with `move(...)`.
- `ValueRef` borrows from its owning `Value` or VM argument. Call `clone()` to keep an owned copy.
- Handles are not thread-safe. Create one `Vm` per thread.
