# Strict configuration from C, Python, Go and Zig

Hosts written in C, Python, Go and Zig can compose typed configuration layers the same way `morrow config eval --strict` and the Rust `ConfigProgram` API do. The library compiles a configuration once. For each request it folds ordered JSON layers into the typed arguments of a pure export, then runs that export under the limits you choose.

This support lives in the C library (`libmorrow_ffi`) behind the optional `config` Cargo feature. It adds `morrow_config_*` functions to C ABI version 1. Existing hosts and default builds are unchanged.

## Build the library

```sh
cargo build -p morrow-ffi --features config
```

The static library is `target/debug/libmorrow_ffi.a`, and the shared library is `target/debug/libmorrow_ffi.so` (`.dylib` on macOS, `.dll` on Windows). Use `morrow_config_supported()` to check the build. The query returns 1 with the feature and 0 without it. Older libraries lack the query. A default build leaves out the other configuration symbols.

## How composition works

A configuration program is ordinary Morrow source with a `pure` export:

```morrow
type Port = Int where 0 < self && self < 65536
pub record Web {
    port: Port = 8080,
    host: String = "localhost",
}
pub pure fn main(web: Web) -> Web { web }
```

Each layer has a label, such as a file name, and one JSON object of named export arguments, for example `{"web": {"port": 443}}`. Layers apply in order:

- Records merge field by field. A field that no layer sets takes its default from the source.
- Lists, maps, options and enum values replace as a whole.
- A later layer wins by default. With the deny-conflicts flag, two different explicit values for one field are an error.
- Unknown fields, wrong types and integers outside a declared range fail before the export runs. A required argument that no layer supplies fails too: send `{"web": {}}` to ask for every default.
- The export then runs on a fresh VM under the fuel, memory and call-depth limits you pass. Its own `where` predicates and contracts run there.

## Errors

Every failure sets `morrow_last_error()`. Composition and evaluation failures also return a JSON report:

```json
{"kind":"conflict","message":"...","path":"web.port","layer":"local.json","previous_layer":"base.json"}
```

| Status | Meaning |
| --- | --- |
| `MORROW_ERR_CONFIG` (13) | Input was rejected, the export returned `Err`, it calls host functions, or the result cannot be written in the chosen format. |
| `MORROW_ERR_TRAP` | The export trapped, for example by running out of fuel. A trap handle is returned. |
| `MORROW_ERR_NOT_FOUND` | No export has that name. |
| `MORROW_ERR_COMPILE` | The source did not compile. Diagnostics are returned. |

Report kinds for rejected input: `invalid_document`, `invalid_value`, `unknown_field`, `missing_value`, `conflict`, `out_of_range`, `limit`, `unobserved` and `export`. Kinds for evaluation: `domain` (the export returned `Err`, and the message is the guest's text), `trap`, `impure_export`, `arity`, `decode`, `format` and `link`. `path`, `layer` and `previous_layer` are `null` when they do not apply.

The reports can contain configuration values. Treat them like the input itself.

## C

The declarations are in [`c/include/morrow.h`](../c/include/morrow.h) under "Strict configuration".

```c
morrow_config *config = NULL;
morrow_diagnostics *diags = NULL;
if (morrow_config_compile(sources, S("app"), &config, &diags) != MORROW_OK) { /* diags */ }

morrow_config_layer layers[2] = {
    {S("base.json"), S("{\"web\":{\"port\":443}}")},
    {S("local.json"), S("{\"web\":{\"host\":\"example.org\"}}")},
};
morrow_buffer *text = NULL, *error = NULL;
morrow_stats stats;
morrow_status st = morrow_config_evaluate(config, S("main"), layers, 2,
    MORROW_CONFIG_DENY_CONFLICTS, NULL /* default limits */, MORROW_CONFIG_YAML,
    &text, NULL /* morrow_value** */, &stats, NULL /* morrow_trap** */, &error);
```

`S` turns a C string into a `morrow_str`, as in [`c/tests/config.c`](../c/tests/config.c). Every out-parameter of `morrow_config_evaluate` may be `NULL`. The result text can be JSON (newline-terminated), pretty JSON, YAML, TOML or KDL.

The other functions:

- `morrow_config_layer_effect_json` compares the plans with and without one layer. Python exposes `config.layer_effect`, Go exposes `config.LayerEffectJSON` and Zig exposes `config.layerEffectJson`. Each plan runs with the same limits. Inspect the [report](configuration-provenance.md) for either plan's failure.
- `morrow_config_explain_json` lists every write to one input field across the layers, such as `web.port`. The report has `"format":"morrow-config-explanation"` and one event per default, absent option or layer write.
- `morrow_config_input_schema_json` returns a JSON Schema (draft 2020-12) for one complete input document, with source defaults and integer ranges.
- `morrow_config_program` returns the compiled image as an ordinary `morrow_program`, for encoding, the capability manifest or linking. It stays valid after `morrow_config_free`.

## Python

```python
import morrow

config = morrow.ConfigProgram.compile({"app": source}, "app")
result = config.evaluate(
    "main",
    [("base.json", {"web": {"port": 443}}), ("local.json", '{"web": {"host": "example.org"}}')],
    deny_conflicts=True,
    limits=morrow.Limits(fuel=10_000),
    format="json",  # or "json-pretty", "yaml", "toml", "kdl"
)
result.value   # morrow.Record, like Instance.call results
result.json()  # {"port": 443, "host": "example.org"}
result.stats.fuel_used
```

Layers are a list of `(label, document)` pairs or a dict in order. A document is JSON text or a JSON-compatible mapping. Errors raise `morrow.ConfigError` with `kind`, `path`, `layer` and `previous_layer`, or `morrow.TrapError` for a trap. `config.explain(export, layers, "web.port")` and `config.input_schema(export)` return parsed JSON.

`morrow.config_supported()` is `False` when the loaded library was built without the feature. The rest of the package still works.

## Go

The Go API is in [`go/config.go`](../go/config.go) behind the `morrow_config` build tag, so default builds never reference the optional symbols.

```go
config, diags, err := sources.CompileConfig("app")
result, err := config.Evaluate("main", []morrow.ConfigLayer{
    {Name: "base.json", JSON: `{"web":{"port":443}}`},
}, morrow.ConfigOptions{DenyConflicts: true, Limits: &morrow.DefaultLimits, Format: morrow.ConfigYAML})
defer result.Value.Close()
```

A rejection is a `*morrow.ConfigError` that matches `errors.Is(err, morrow.ErrConfig)`. A trap is a `*morrow.Trap`. `ExplainJSON`, `InputSchemaJSON` and `Program` mirror the C functions.

```sh
cargo build -p morrow-ffi --features config
cd go && go test -tags morrow_config ./...
```

## Zig

`morrow.Config` in [`zig/morrow.zig`](../zig/morrow.zig) wraps the same functions. Zig compiles only the functions you call, so default builds link as before.

```zig
const layers = [_]morrow.ConfigLayer{morrow.configLayer("base.json", "{\"web\":{\"port\":443}}")};
const outcome = try config.evaluate("main", &layers, .{ .deny_conflicts = true, .format = .toml });
defer outcome.deinit();
switch (outcome) {
    .ok => |ok| std.debug.print("{s}", .{ok.text.bytes()}),
    .rejected => |report| std.debug.print("{s}\n", .{report.bytes()}),
    .trap => |trap| std.debug.print("{s}\n", .{trap.message()}),
}
```

```sh
cargo build -p morrow-ffi --features config
cd zig && zig build test -Dconfig=true
```

## Verify the bindings

Run `mise run test-ffi-config` from the repository root to test the C API and all three wrappers.

## Limits

- Each call composes and evaluates from scratch. The Rust `ConfigSession` result cache is not exposed through the C ABI.
- The ABI does not read files. Hosts load layer files and convert YAML, TOML or KDL layers to JSON themselves, as `morrow config` does.
- Layers are limited to 64 per call and 4 MiB in total, the same limits as the Rust API.
