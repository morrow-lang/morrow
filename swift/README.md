# Morrow for Swift

The `Morrow` Swift package embeds the Morrow language through its C ABI (`c/include/morrow.h`). It needs Swift 5.10 or newer and runs on macOS and Linux.

## Build and run the tests

Build the Rust library first, then run the tests from this directory:

```sh
cargo build -p morrow-ffi
cd swift
swift test
```

The package links `libmorrow_ffi` from the repository's `target/debug` directory and records that directory as the runtime search path (rpath). To use another build, set `MORROW_LIB_DIR`:

```sh
cargo build --release -p morrow-ffi
MORROW_LIB_DIR="$PWD/../target/release" swift test
```

The library path is passed with `unsafeFlags`, which SwiftPM allows only in a root package. To depend on `Morrow` from another package, vendor this directory or link the library yourself.

`Sources/CMorrow/include/morrow.h` only includes `c/include/morrow.h`, so the Swift module always matches the canonical header.

## Example

```swift
import Morrow

let sources = try SourceSet()
try sources.add("host", "pub extern fn lookup(key: String) -> Int\n")
try sources.add("main", "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n")
let program = try sources.compile(root: "main") // throws MorrowError.compile

let linker = try Linker()
try linker.bind("host.lookup") { args in
    guard case .string = args[0] else { throw MorrowError.host("lookup needs a key") }
    return .int(41)
}
let instance = try linker.instantiate(program)

let vm = try Vm()
do {
    let outcome = try vm.call(instance, "f", limits: Limits(fuel: 10_000))
    print(outcome.value, outcome.stats.fuelUsed) // int(42) ...
} catch let MorrowError.trap(info) {
    print(info.kind, info.json)
}
```

Every handle (`SourceSet`, `Program`, `Linker`, `Instance`, `Vm`) is a `final class` that frees its C handle in `deinit`. Handles are not thread-safe; use one `Vm` per thread or task.

## Values

`Value` is a plain Swift enum: `.unit`, `.bool`, `.int(Int64)`, `.float(Double)`, `.string`, `.list`, `.map([(MapKey, Value)])`, `.record(typeName:fields:)`, and `.variant(typeName:variantName:fields:)`. It is `Equatable` and `Sendable`. Map entries come back sorted by key.

`Value.some(x)`, `Value.none`, `Value.ok(x)`, and `Value.err(e)` build `Option` and `Result` values. `Value.none` is an `Option` variant and never equals `.unit`.

## Host functions and errors

- Throw `MorrowError.host(message)` from a host function to fail the call. The run then traps with `.hostError`, and `call` throws `MorrowError.trap`.
- Any other error cancels the run and propagates unchanged.
- A reply of the wrong type traps with `.hostTypeMismatch`.

Other failures throw `MorrowError.status(status, operation)` or `MorrowError.compile(diagnosticsJson:)`.

## Async host functions

Bind `@Sendable` async closures with `bindAsync` and run with `callAsync`. It awaits each host function, calls `Task.yield()` after every yielded slice, and cancels the run when the task is cancelled.

```swift
try linker.bindAsync("host.lookup") { args in
    try await Task.sleep(nanoseconds: 1_000_000)
    return .int(41)
}
let outcome = try await vm.callAsync(instance, "f", sliceFuel: 1_000)
```

The synchronous `call` throws `.status(.invalidArgument, ...)` when it reaches an async host function. Both `call` and `callAsync` also take a `hosts:` dictionary that answers externs for that one call, before the linker's bindings.

## How host calls work

`Linker.bind` keeps the Swift closure and declares the extern with `morrow_linker_defer`. `Vm.call` runs the export with the stepped ABI (`start`, then `resume` in a loop). When the program calls a deferred extern, the binding copies the name and arguments into Swift values, runs the closure, and answers with `provide` or `provideError`. No C callback ever calls into Swift.

## Stepped runs

The raw stepped API lets you answer host calls yourself:

```swift
try vm.start(instance, "f")
loop: while true {
    switch try vm.resume(sliceFuel: 1_000) { // throws MorrowError.trap
    case let .done(value, stats):
        print(value, stats)
        break loop
    case let .hostCall(call):
        try vm.provide(.int(41)) // or try vm.provideError("...")
        _ = call
    case .yielded:
        continue // do other work, then resume again
    }
}
```

`vm.cancel()` abandons the active run. `provide` returns `false` when the reply ended the run; the next `resume` throws the trap.

## Schema and reachability

`program.schemaJson()` returns the capability manifest as JSON: every export with the externs it may call, every extern, every user type, and the SHA-256 of the bytecode. `program.exportReachesJson("f")` returns the sorted externs one export can reach, such as `["host.lookup"]`.
