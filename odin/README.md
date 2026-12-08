# Morrow for Odin

The `morrow` package embeds the Morrow language in Odin. It binds directly to the C99 ABI (`c/include/morrow.h`) using Odin's `core:dynlib` and C calling convention (`proc "c"`), with optional static `foreign import` support. It requires zero external dependencies.

## Run the tests

Build the Rust library first, then run the smoke tests from the repository root:

```sh
cargo build -p morrow-ffi
mise x odin@dev-2026-12 -- odin test odin -out:/tmp/morrow_odin_test
rm -f /tmp/morrow_odin_test
```

You can also point to a specific shared library with `MORROW_LIB`:

```sh
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" mise x odin@dev-2026-12 -- odin test odin -out:/tmp/morrow_odin_test
rm -f /tmp/morrow_odin_test
```

On macOS the shared library is `libmorrow_ffi.dylib`. On Windows it is `morrow_ffi.dll`.

## Finding the library

The loader searches for `libmorrow_ffi` in this order:

1. The path in the `MORROW_LIB` environment variable.
2. `target/debug/libmorrow_ffi.{so,dylib}` relative to the repository root or current working directory.
3. The default library name on the system loader path.

Loading fails if the library reports an ABI version other than 1.

## Example

```odin
package main

import "core:fmt"
import "core:mem"
import morrow "./odin"

lookup :: proc(userdata: rawptr, args: []morrow.Value, allocator: mem.Allocator) -> (morrow.Value, string, bool) {
    key := args[0].(string)
    if len(key) == 0 {
        return morrow.Unit{}, "lookup needs a key", true
    }
    return i64(41), "", false
}

main :: proc() {
    sources := morrow.sources_new()
    defer morrow.sources_destroy(&sources)
    morrow.sources_add(sources, "host", "pub extern fn lookup(key: String) -> Int\n")
    morrow.sources_add(sources, "main", "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n")

    compiled := morrow.sources_compile(sources, "main")
    if compiled.status != .Ok {
        defer delete(compiled.diagnostics_json)
        fmt.eprintln(compiled.diagnostics_json)
        return
    }
    program := compiled.program
    defer morrow.program_destroy(&program)

    linker := morrow.linker_new()
    defer morrow.linker_destroy(&linker)
    morrow.linker_bind(&linker, "host.lookup", lookup)

    inst, _ := morrow.linker_instantiate(&linker, program)
    defer morrow.instance_destroy(&inst)

    limits := morrow.Limits{fuel = 10_000, memory_bytes = 1024 * 1024, call_depth = 64}
    out := morrow.instance_call(inst, "f", nil, &limits)
    defer morrow.call_outcome_destroy(out)
    fmt.println(out.value.(i64), out.stats.fuel_used)
}
```

`instance_call` runs on a fresh `Vm`. Create one `vm := morrow.vm_new()` and call `morrow.vm_call(vm, inst, ...)` to reuse it across runs.

Release handles with their matching `*_destroy` procedures (`sources_destroy`, `program_destroy`, `linker_destroy`, `instance_destroy`, `vm_destroy`, `call_outcome_destroy`, `value_destroy`).

## Values

`morrow.Value` is a tagged union covering every Morrow value type without ambiguity:

| Morrow | Odin |
| --- | --- |
| `Unit` | `morrow.Unit{}` |
| `Bool` | `bool` |
| `Int` | `i64` |
| `Float` | `f64` (non-finite values return `Status.Non_Finite`) |
| `String` | `string` (UTF-8) |
| `List<T>` | `[]morrow.Value` |
| `Map<Int, V>` | `morrow.Int_Map` |
| `Map<String, V>` | `morrow.Str_Map` |
| record | `morrow.Record` |
| enum variant | `morrow.Variant` |

`morrow.Unit{}` always means `Unit`. Build `Option` values with `morrow.option_some(v)` and `morrow.option_none()`, and `Result` values with `morrow.result_ok(v)` and `morrow.result_err(e)`.

## Stepped runs and host calls

`linker_bind` declares each extern with `morrow_linker_defer` and dispatches calls in Odin inside `vm_call`. No C callback pointer ever calls back into Odin.

You can also drive stepped runs directly with `vm_start`, `vm_resume`, `vm_pending_call`, `vm_provide`, `vm_provide_error`, and `vm_cancel`.

## Schema, reachability, and flight recorder

- `program_schema_json(program)` returns the canonical JSON capability manifest.
- `program_export_reaches_json(program, "f")` returns the sorted JSON array of externs reachable from export `f`.
- `vm_set_recording(vm, true)` records the next completed run. Call `vm_take_transcript_json(vm)` to retrieve the JSON transcript, then call `program_replay_json(program, transcript)` to verify deterministic replay offline.
