# Morrow for Julia

The `Morrow` module embeds the Morrow language in Julia. It uses only `ccall` and `Libdl` from the Julia standard library and loads `libmorrow_ffi`, the Morrow C library. It needs zero external packages.

## Run the tests

Build the Rust library first, then run the smoke tests from the repository root:

```sh
cargo build -p morrow-ffi
mise x julia@1.13.4 -- julia julia/test/runtests.jl
```

You can also point to a specific shared library with `MORROW_LIB`:

```sh
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" mise x julia@1.13.4 -- julia julia/test/runtests.jl
```

On macOS the shared library is `libmorrow_ffi.dylib`. On Windows it is `morrow_ffi.dll`.

## Finding the library

The module searches for `libmorrow_ffi` in this order:

1. The path in the `MORROW_LIB` environment variable.
2. `target/debug/libmorrow_ffi.{so,dylib}` relative to the repository root or current working directory.
3. A library file next to `julia/src/Morrow.jl`.
4. The default library name on the system loader path.

Loading fails if the library reports an ABI version other than 1.

## Example

```julia
include("julia/src/Morrow.jl")
using .Morrow

sources = SourceSet(Dict(
    "host" => "pub extern fn lookup(key: String) -> Int\n",
    "main" => "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n",
))
program = compile(sources, "main")
close(sources)

linker = Linker()
bind!(linker, "host.lookup", key -> isempty(key) ? throw(HostCallError("lookup needs a key")) : 41)

instance = instantiate(linker, program)
result = call_export(instance, "f"; limits = Limits(fuel = 10_000))
println("$(result.value) (fuel: $(result.stats.fuel_used))")
```

`call_export(instance, ...)` runs on a fresh `Vm`. Create one `Vm()` and call `call_export(vm, instance, ...)` to reuse it across runs.

Every handle registers a garbage-collection finalizer. Call `close(handle)` to release C resources immediately.

## Values

| Morrow | Julia |
| --- | --- |
| `Unit` | `nothing` |
| `Bool` | `Bool` (`true` / `false`) |
| `Int` | `Int64` (larger integers throw `OverflowError`) |
| `Float` | `Float64` (NaN and infinities throw `DomainError`) |
| `String` | `String` (UTF-8) |
| `List<T>` | `Vector{Any}` (any `AbstractVector` or `Tuple` accepted on input) |
| `Map<K, V>` | `Dict` with all `Int64` or all `String` keys |
| record | `Record(type_name, fields)` |
| enum variant | `Variant(type_name, variant_name, fields)` |

`Bool` is checked before `Integer`, so `true` never becomes `1`. `nothing` always means `Unit`. Use `option_some(x)` and `option_none()` for `Option<T>`, and `result_ok(x)` and `result_err(e)` for `Result<T, E>`.

## Stepped runs and host calls

`bind!` declares each extern with `morrow_linker_defer` and dispatches calls in Julia. No C callback pointer ever calls back into Julia.

You can also drive stepped runs directly with `start!`, `resume!`, `pending_call`, `provide!`, `provide_error!`, and `cancel!`:

```julia
vm = Vm()
start!(vm, instance, "f")
while true
    step = resume!(vm, 1_000)
    if step isa StepDone
        println(step.value)
        break
    elseif step isa StepHostCall
        provide!(vm, 41) # or provide_error!(vm, "...")
    end
end
close(vm)
```

## Schema, reachability, and flight recorder

- `schema_json(program)` returns the canonical JSON capability manifest.
- `export_reaches_json(program, "f")` returns the sorted JSON array of externs reachable from export `f`.
- `set_recording!(vm, true)` records the next completed run. Call `take_transcript_json!(vm)` to retrieve the JSON transcript, then call `replay_json(program, transcript)` to verify deterministic replay offline.
