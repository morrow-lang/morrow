# Morrow for Ruby

The `morrow` library embeds the Morrow language in Ruby. It uses only `fiddle` and `json` from the Ruby standard library and loads `libmorrow_ffi`, the Morrow C library. It requires Ruby 3.0 or newer and zero gems.

## Run the tests

Build the Rust library first, then run the smoke tests from the repository root:

```sh
cargo build -p morrow-ffi
/usr/bin/ruby ruby/test/smoke_test.rb
```

You can also point to a specific shared library with `MORROW_LIB`:

```sh
MORROW_LIB="$PWD/target/debug/libmorrow_ffi.so" /usr/bin/ruby ruby/test/smoke_test.rb
```

On macOS the shared library is `libmorrow_ffi.dylib`. On Windows it is `morrow_ffi.dll`.

## Finding the library

The loader searches for `libmorrow_ffi` in this order:

1. The path in the `MORROW_LIB` environment variable.
2. `target/debug/libmorrow_ffi.{so,dylib}` relative to the repository root or current working directory.
3. A library file next to `ruby/lib/morrow/`.
4. The default library name on the system loader path.

Loading fails with `LoadError` if the library reports an ABI version other than 1.

## Example

```ruby
$LOAD_PATH.unshift("ruby/lib")
require "morrow"

program = Morrow::SourceSet.open(
  "host" => "pub extern fn lookup(key: String) -> Int\n",
  "main" => "import host\npub fn f() -> Int {\n    host.lookup(\"a\") + 1\n}\n"
) { |sources| sources.compile("main") }

linker = Morrow::Linker.new
linker.bind("host.lookup") do |key|
  raise Morrow::HostCallError.new("lookup needs a key") if key.empty?

  41
end

instance = linker.instantiate(program)
result = instance.call("f", limits: Morrow::Limits.new(fuel: 10_000))
puts "#{result.value} (fuel: #{result.stats.fuel_used})"
```

`instance.call` runs on a fresh `Morrow::Vm`. Create one `Morrow::Vm.new` and call `vm.call(instance, ...)` to reuse it across runs.

Every handle frees its C resource on garbage collection. Call `close` or use the `.open { |h| ... }` block form to release handles immediately.

## Values

| Morrow | Ruby |
| --- | --- |
| `Unit` | `nil` |
| `Bool` | `true` / `false` |
| `Int` | `Integer` (signed 64-bit; larger values raise `RangeError`) |
| `Float` | `Float` (NaN and infinities raise `ArgumentError`) |
| `String` | `String` (UTF-8) |
| `List<T>` | `Array` |
| `Map<K, V>` | `Hash` with all `Integer` or all `String` keys |
| record | `Morrow::Record.new(type_name, fields)` |
| enum variant | `Morrow::Variant.new(type_name, variant_name, fields)` |

`nil` always means `Unit`. Build `Option` values with `Morrow::Option.some(x)` and `Morrow::Option.none`, and `Result` values with `Morrow::Result.ok(x)` and `Morrow::Result.err(e)`. `Unit` and `Option::None` never collide.

## Stepped runs and host calls

`Linker#bind` declares the extern with `morrow_linker_defer` and dispatches calls in Ruby. No C callback pointer ever calls back into Ruby.

You can also drive stepped runs directly:

```ruby
Morrow::Vm.open do |vm|
  vm.start(instance, "f")
  loop do
    step = vm.resume(1_000)
    if step.is_a?(Morrow::StepDone)
      puts step.value
      break
    elsif step.is_a?(Morrow::StepHostCall)
      vm.provide(41) # or vm.provide_error("...")
    end
  end
end
```

## Schema, reachability, and flight recorder

- `program.schema` and `program.schema_json` return the capability manifest.
- `program.export_reaches("f")` and `program.export_reaches_json("f")` return the sorted externs reachable from export `f`.
- `vm.set_recording(true)` records the next completed run. Call `vm.take_transcript_json` to retrieve the JSON transcript, then call `program.replay(transcript)` or `program.replay_json(transcript)` to verify deterministic replay offline.
