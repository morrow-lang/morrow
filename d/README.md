# Morrow for D

`d/source/morrow/` wraps the Morrow C99 ABI (`c/include/morrow.h`, ABI version 1) in zero-dependency D modules.

- `morrow.c` declares the raw `extern(C)` enums, structs, opaque handles, and functions.
- `morrow` provides move-only RAII structs (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`, `Value`) that free their C handles in `~this()`.
- `ValueRef` is a borrowed, read-only view that stays valid while its owner lives.
- Host functions never cross the C boundary as function pointers. `Linker.bind` stores a D delegate and defers the extern, and `Vm.call` dispatches each call through the stepped API.

## Build and run the tests

Build the Rust FFI library first, then compile and run the smoke test suite from the repository root:

```sh
cargo build -p morrow-ffi
mise x ldc@1.43.0 -- ldc2 -w -Id/source -od=/tmp/morrow_d_obj \
  d/source/morrow/c.d d/source/morrow/package.d d/tests/smoke_test.d \
  target/debug/libmorrow_ffi.a -L-lpthread -L-ldl -L-lm \
  -of=/tmp/morrow_d_smoke && /tmp/morrow_d_smoke
```

On macOS, drop `-L-lpthread -L-ldl -L-lm`. To link the shared library instead, replace `target/debug/libmorrow_ffi.a` with `-L-Ltarget/debug -L-lmorrow_ffi -L-rpath=target/debug`.

## Example

```d
import morrow;
import std.stdio : writeln;

auto sources = SourceSet.create();
sources.add("host", "pub extern fn lookup(key: String) -> Int\n");
sources.add("main", "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n");
auto program = sources.compile("main");

auto linker = Linker.create();
linker.bind("host.lookup", (const(ValueRef)[] args) {
    if (args[0].asStr() != "a") {
        throw new HostCallException("unknown key");
    }
    return Value.integer(41);
});

auto instance = linker.instantiate(program);
auto vm = Vm.create();
auto limits = Limits(100_000, 1024 * 1024, 64);
auto outcome = vm.call(instance, "f", null, &limits);
writeln(outcome.value.view.asInt(), " (fuel ", outcome.stats.fuelUsed, ")");
```

Throw `HostCallException` inside a bound delegate to fail the host call with a `TrapKind.hostError` trap.

## Stepped runs and deferred host calls

Use `Linker.deferExtern` with `Vm.start`, `Vm.resume`, `Vm.provide`, `Vm.provideError`, and `Vm.cancel` to run a program in fuel slices or handle host calls directly:

```d
auto linker = Linker.create();
linker.deferExtern("host.lookup");
auto instance = linker.instantiate(program);

auto vm = Vm.create();
vm.start(instance, "f");
while (true) {
    auto step = vm.resume(1_000);
    if (step.kind == StepKind.done) {
        writeln(step.value.view.asInt());
        break;
    } else if (step.kind == StepKind.hostCall) {
        vm.provide(Value.integer(41), 0);
    }
}
```

## Schema, reachability, and flight recording

- `program.schemaJson()` returns the JSON capability manifest with exports, externs, types, and the bytecode SHA-256.
- `program.exportReachesJson("f")` returns a sorted JSON array of externs reachable from export `"f"`.
- `vm.setRecording(true)` records subsequent runs. Call `vm.takeTranscriptJson()` after a run finishes, then verify it offline with `program.replayJson(transcript)`.

## Ownership rules

- `Value.push`, `Value.insert`, `Value.record`, `Value.variant`, and `Vm.provide` take ownership of the passed `Value` handles, even if the call throws. Pass lvalues with `std.algorithm.mutation.move`.
- `ValueRef` borrows from its owning `Value` or VM argument. Call `.clone()` to keep an owned copy.
- Handles are not thread-safe. Create one `Vm` per thread.
