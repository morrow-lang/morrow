# Morrow 1.3.0 for plugin hosts

Upgrade runtimes before distributing plugins that return trees. Morrow 1.3 reads existing 1.x images. Older readers reject recursive declarations even though the MRBC layout is unchanged. The C ABI, fuel schedule, transcript JSON and checkpoint formats stay the same.

Rebuild cached plugins with the new compiler. Include the Morrow version, enabled features and resolved sources in the cache key. Recheck fuel and peak memory after recompilation. Keep the original image with each transcript or checkpoint you still need to replay.

## Return a tree

```morrow
pub record Section {
    name: String,
    children: List<Section> = [],
}

pub fn menu() -> Section {
    let files = Section(name: "Files")
    Section(name: "Start", children: [files])
}
```

A leaf can end with an empty list or map, `None`, or a variant that needs no further nodes. Mutual recursion works when each recursive type can reach a finite value. A required `next: Section` with no base case, a circular alias or an endlessly expanding field default gives `E0110`. A boundary that would have to validate refined fields through a cycle gives `E0413`.

Count one step per nested value from depth zero. The list and the child record each take one step. The example fits 16 sections along a path, including the root and the last section's fields. Limit native input before constructing host values. Beyond depth 32, the VM rejects host input with `HostTypeMismatch` and typed JSON parsing returns an error. Exporting or encoding an oversized recursive result traps with `CallDepthExceeded`. Raising the call stack limit does not change this bound.

Larger trees can stay inside the VM under normal resource limits. Return a page or a summary. Checkpoint heap nesting still stops at 64. Use lists or maps for portable native bindings. Some inline recursive shapes, such as a Rust struct containing `Option<Self>`, need indirection. The generator diagnoses unsupported layouts. Host tools walking schemas should track visited type IDs.

## Reuse a Rust session

For the Zeile host, keep these features in Cargo.toml.

```toml
morrow = { package = "morrow-lang", version = "=1.3.0", default-features = false, features = ["compiler", "std-core", "std-json", "analysis", "debug", "snapshot", "symbolic"] }
```

Keep one `Session::new(program.clone())` per compiled plugin and worker. Use `session.call(&mut host, "view", &args, limits)?` for a blocking call. Use `session.record` to always keep a transcript. For an event loop, follow the [runnable example](https://github.com/morrow-lang/morrow/blob/v1.3.0/crates/morrow/examples/session.rs).

1. Build the capability broker and pending effects for this event. Check the current grants on every deferred call. The session owns no host policy.
2. Start with `let mut run = session.invoke(export, args, limits)?.capture(TranscriptCapture::OnFailure);`. Choose capture before starting. The default is `Never`. Use `Always` when collecting successful traces.
3. Call `run.resume(&mut host, 20_000)` in a loop. The first call starts execution. On `Step::HostCall(call)`, check the arguments and charge the reply with `run.provide(reply, host_fuel)`. Keep the existing slice budget. Cancel on exhaustion.
4. Save `run.into_transcript()` before propagating a trap. Commit pending effects only on success. A cancellation or dropped invocation discards the unfinished trace. The host must discard pending effects itself.
5. On reload, validate the new program and capabilities. Use `Session::with_vm(new_program, old.into_vm())` to reuse capacity or drop the old session to release it. Logical memory and fuel reset each run. Retained capacity can exceed the current run's logical memory budget.

One session runs one invocation at a time. It takes a `Host` directly. Existing `Linker`, `Instance`, `Vm` and `Recorder` integrations still work. Compare the [Zeile workload and measurements](https://github.com/morrow-lang/morrow/blob/v1.3.0/benchmarks/zeile.md) with your own call mix.

## Let literals supply the type

```morrow
const FAVORITES = ["zeile-dark", "zeile-light", "tokyo-night"]
const BY_GROUP = ["recent": [], "pinned": ["night_only"]]
const EMPTY: List<String> = []
```

For an editor configuration, preserve the other defaults and replace just the plugin list.

```morrow
let base = editor.EditorConfig()
let extra = editor.EditorConfig(..base, plugins: base.plugins.concat(["night_only"]))
```

A sibling or an expected type can supply missing information. When no sibling has a complete type, annotate the collection. For example, use `List<Result<Int, String>>` for `[Ok(1), Err("e")]`. An ambiguous literal now reports `E0201`. A type mismatch gives `E0200`. Use `.concat` to join lists and `.push` to add one item to a mutable list. List addition still reports `E0204`.

Root `pub const` metadata still accepts only `Unit`, `Bool`, `Int`, `Float`, `String` and `List<String>`. Keep other constants private or expose a function. Tools matching the internal `morrow-syntax` AST should handle `ConstLit::List` and `ConstLit::Map` alongside `StringList`.

## Install other bindings

The [GitHub release](https://github.com/morrow-lang/morrow/releases/tag/v1.3.0) includes native archives, a VSIX, Python wheels and the JavaScript package. Verify downloads against `SHA256SUMS` and `BINDINGS-SHA256SUMS`. The Python and TypeScript project templates use the matching GitHub downloads.
