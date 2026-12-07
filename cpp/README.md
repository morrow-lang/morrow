# Morrow for C++

`cpp/include/morrow.hpp` is a single C++20 header that wraps the Morrow C ABI (`c/include/morrow.h`). It needs no exceptions and no RTTI, so it builds with `-fno-exceptions -fno-rtti`.

- Every fallible call returns `morrow::Result<T>`. It holds either a value or a `morrow::Error { status, message, trap }`.
- `SourceSet`, `Program`, `Linker`, `Instance`, `Vm`, and `Value` are move-only handles that free their C handle when they go out of scope. `ValueRef` is a borrowed, read-only view.
- Host functions are plain C++ callables. The library never receives a C function pointer.

## Build and run the tests

Build the Rust library first, then compile the smoke test with either compiler from the repository root:

```sh
cargo build -p morrow-ffi
g++ -std=c++20 -Wall -Wextra -Wpedantic -Werror -fno-exceptions -fno-rtti \
    -Ic/include -Icpp/include cpp/tests/smoke.cpp target/debug/libmorrow_ffi.a \
    -lpthread -ldl -lm -o /tmp/morrow_cpp_gcc && /tmp/morrow_cpp_gcc
clang++ -std=c++20 -Wall -Wextra -Wpedantic -Werror -fno-exceptions -fno-rtti \
    -Ic/include -Icpp/include cpp/tests/smoke.cpp target/debug/libmorrow_ffi.a \
    -lpthread -ldl -lm -o /tmp/morrow_cpp_clang && /tmp/morrow_cpp_clang
```

On macOS, drop `-lpthread -ldl -lm`.

## Example

```cpp
#include "morrow.hpp"

morrow::SourceSet sources;
(void)sources.add("host", "pub extern fn lookup(key: String) -> Int\n");
(void)sources.add("main", "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n");
auto program = sources.compile("main");
if (!program) {
    std::puts(program.error().message.c_str()); // diagnostics JSON
    return 1;
}

morrow::Linker linker;
(void)linker.bind("host.lookup", [](std::span<const morrow::ValueRef> args) -> morrow::Result<morrow::Value> {
    auto key = args[0].as_str();
    if (!key) {
        return morrow::host_error("lookup needs a string");
    }
    return morrow::Value::integer(41);
});
auto instance = linker.instantiate(*program);

morrow::Vm vm;
auto outcome = vm.call(*instance, "f");
if (outcome) {
    std::printf("%lld (fuel %llu)\n", static_cast<long long>(outcome->value.ref().as_int().value()),
                static_cast<unsigned long long>(outcome->stats.fuel_used));
} else if (outcome.error().trap) {
    std::puts(outcome.error().trap->json.c_str());
}
```

A host function returns `morrow::host_error(message)` to fail its call. The run then traps with `MORROW_TRAP_HOST_ERROR` and that message.

## How host calls work

`Linker::bind` stores the callable in the linker and declares the extern with `morrow_linker_defer`. `Linker::instantiate` gives the instance a snapshot of those callables. `Vm::call` runs the export with the stepped ABI: it calls `morrow_vm_start`, then `morrow_vm_resume` in a loop. When the program calls a deferred extern, `Vm::call` copies the name and arguments, runs the callable, and answers with `morrow_vm_provide` or `morrow_vm_provide_error`.

`Vm::call` takes an optional `slice_fuel` that bounds each resume. The result and the stats are the same for every slice size.

## Stepped runs

Use the raw stepped API to run a program in small fuel slices, for example to share a thread with a UI loop, or to answer host calls yourself:

```cpp
(void)vm.start(*instance, "f");
for (;;) {
    auto step = vm.resume(1000);
    if (!step) {
        break; // step.error().trap holds the trap
    }
    if (auto *done = std::get_if<morrow::StepDone>(&*step)) {
        std::printf("done after %llu fuel\n", static_cast<unsigned long long>(done->stats.fuel_used));
        break;
    }
    if (auto *call = std::get_if<morrow::StepHostCall>(&*step)) {
        // call->name and call->args are owned copies.
        std::printf("host call %s\n", call->name.c_str());
        (void)vm.provide(morrow::Value::integer(41));
    }
    // StepYielded: do other work, then resume again
}
```

`Vm::cancel()` abandons the active run. `Vm::provide` consumes the reply even when it fails. When `provide` or `provide_error` returns `MORROW_ERR_TRAP`, the run has ended and the next `resume` reports the trap.

## Schema and reachability

`Program::schema_json()` returns the program's capability manifest: every export with the externs it may call, every extern, every user type, and the SHA-256 of the bytecode. `Program::export_reaches_json("f")` returns the sorted externs that one export can reach, such as `["host.lookup"]`.
