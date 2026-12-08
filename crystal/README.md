# Morrow for Crystal

The `Morrow` library embeds the Morrow language in Crystal. It declares `lib LibMorrow` against the C99 ABI (`c/include/morrow.h`) and loads `libmorrow_ffi` at runtime using only the Crystal standard library. It requires zero shards.

## Run the tests

Build the Rust library first, then run the spec suite from the repository root:

```sh
cargo build -p morrow-ffi
mise x crystal@1.22.3 -- crystal spec crystal/spec/smoke_spec.cr
```

You can also point to a specific shared library with `MORROW_LIB`:

```sh
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" mise x crystal@1.22.3 -- crystal spec crystal/spec/smoke_spec.cr
```

On macOS the shared library is `libmorrow_ffi.dylib`.

## Finding the library

The loader searches for `libmorrow_ffi` in this order:

1. The path in the `MORROW_LIB` environment variable.
2. `target/debug/libmorrow_ffi.{so,dylib}` relative to the repository root or current working directory.
3. A library file next to `crystal/src/morrow/`.
4. The default library name on the system loader path.

Loading fails if the library reports an ABI version other than 1.

## Example

```crystal
require "./crystal/src/morrow"

sources = Morrow::SourceSet.new({
  "host" => "pub extern fn lookup(key: String) -> Int\n",
  "main" => "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n",
})
program = sources.compile("main")
sources.close

linker = Morrow::Linker.new
linker.bind("host.lookup") do |args|
  key = args[0].as_s
  raise Morrow::HostCallError.new("lookup needs a key") if key.empty?
  Morrow::Value.int(41_i64)
end

instance = linker.instantiate(program)
result = instance.call("f", limits: Morrow::Limits.new(fuel: 10_000_u64))
puts "#{result.value.as_i64} (fuel: #{result.stats.fuel_used})"
```

`instance.call` runs on a fresh `Morrow::Vm`. Create one `Morrow::Vm.new` and call `vm.call(instance, ...)` to reuse it across runs.

Every handle frees its C resource in `finalize`. Call `close` to release handles immediately.

## Values

`Morrow::Value` wraps every Morrow value type without ambiguity:

| Morrow | Crystal |
| --- | --- |
| `Unit` | `Morrow::Value.unit` (`raw == nil`) |
| `Bool` | `Morrow::Value.bool(true)` |
| `Int` | `Morrow::Value.int(42_i64)` |
| `Float` | `Morrow::Value.float(2.5)` (non-finite values raise `Morrow::Error`) |
| `String` | `Morrow::Value.string("hi")` |
| `List<T>` | `Morrow::Value.list([...])` |
| `Map<Int, V>` | `Morrow::Value.int_map({1_i64 => ...})` |
| `Map<String, V>` | `Morrow::Value.str_map({"k" => ...})` |
| record | `Morrow::Value.record(type_name, fields)` |
| enum variant | `Morrow::Value.variant(type_name, variant_name, fields)` |

`Morrow::Value.unit` always means `Unit`. Build `Option` values with `Morrow::Value.some(v)` and `Morrow::Value.none`, and `Result` values with `Morrow::Value.ok(v)` and `Morrow::Value.err(e)`.

## Stepped runs and host calls

`Linker#bind` declares each extern with `morrow_linker_defer` and dispatches calls in Crystal. No C callback pointer ever calls back into Crystal.

You can also drive stepped runs directly with `start`, `resume`, `pending_call`, `provide`, `provide_error`, and `cancel`:

```crystal
vm = Morrow::Vm.new
vm.start(instance, "f")
loop do
  step = vm.resume(1_000_u64)
  case step
  when Morrow::StepDone
    puts step.value.as_i64
    break
  when Morrow::StepHostCall
    vm.provide(Morrow::Value.int(41_i64))
  end
end
vm.close
```

## Schema, reachability, and flight recorder

- `program.schema` and `program.schema_json` return the capability manifest.
- `program.export_reaches("f")` and `program.export_reaches_json("f")` return the sorted externs reachable from export `f`.
- `vm.set_recording(true)` records the next completed run. Call `vm.take_transcript_json` to retrieve the JSON transcript, then call `program.replay(transcript)` or `program.replay_json(transcript)` to verify deterministic replay offline.
