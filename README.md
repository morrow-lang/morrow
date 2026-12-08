<p align="center">
  <img src="docs/assets/header.png" alt="Morrow: Prove, Pause, Replay" width="100%">
</p>

<p align="center">
  <strong>A tiny, statically typed, deterministic, sandboxed language for standalone scripts, configs, and embedding in Rust, C, C++, Zig, Go, Python, Swift, C#, Java/Kotlin, and JavaScript/TypeScript.</strong>
</p>

<p align="center">
  <a href="https://morrow-lang.org">Website</a> ·
  <a href="https://morrow-lang.org/scenarios.html">Scenarios</a> ·
  <a href="https://morrow-lang.org/playground.html">Playground</a> ·
  <a href="https://morrow-lang.org/docs.html">Docs</a> ·
  <a href="https://morrow-lang.org/config.html">Config Guide</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#standard-library">Stdlib</a> ·
  <a href="#measured-numbers">Benchmarks</a> ·
  <a href="#embedding">Embedding</a>
</p>

Morrow compiles typed scripts to 32-bit bytecode and runs them in a zero-dependency virtual machine. Embed it for plugins or programmable configuration where the host needs to control which functions scripts can call and how much work they can do.

## New in v0.6.0

- **Capability-gated standalone scripts.** Run executable `#!/usr/bin/env morrow` scripts, `morrow ./tool.mr arg`, and one-liners (`morrow run -e '1 + 2'`). A CLI-only `sys` host provides files, env, stdin, exec, and clock behind Deno-style `--allow-*` flags checked statically via `export_reaches` before execution (`morrow run --plan`), with `0600` `--record` transcripts that replay bit-for-bit offline. The core compiler, VM, and stdlib stay 100% pure.
- **C# (.NET / Godot / Unity) binding (`csharp/`).** Zero-NuGet P/Invoke binding multi-targeting `net8.0;netstandard2.1` (verified on managed targets and Linux NativeAOT) with `SafeHandle`, `readonly struct MorrowValue`, `CallAsync` (Unity main-thread safe), frame-loop stepping, and flight recording.
- **JVM (Java 22+ / Kotlin) binding (`java/`).** Zero-JNI, zero-Maven Foreign Function & Memory API (`org.morrowlang`) with sealed `MorrowValue` records, `AutoCloseable` + `Cleaner`, virtual-thread safety, and `CompletableFuture`.
- **JavaScript / TypeScript WASM package (`js/`).** Zero-dependency ESM + `.d.ts` wrapper (`@morrow-lang/morrow`) over zero-import `morrow.wasm` with exact `bigint` 64-bit integer fidelity across Node, Bun, Deno, and browsers.
- **Universal C ABI v1 flight recorder.** Additive `morrow_vm_set_recording`, `morrow_vm_take_transcript_json`, and `morrow_replay_json` endpoints bring offline transcript replay across Rust, C99, C++20, Zig, Go, Python, Swift, C#, and Java 22+ FFM.
- **FastPlan VM superinstructions & language ergonomics.** Pre-decoded 1-to-1 `FastPlan` execution makes Morrow 1.20x faster than Lua 5.5 on cold plugin calls, lower p95 than Lua 5.5 on warm 50-branch ranking, and 2-3x faster on compute loops, with zero `.mrb` wire changes. Hex/binary/octal integer literals (`0xFF`, `0b1010`, `0o755`) and integer range patterns in `match` (`200..300`, `500..=599`) work across the compiler, formatter, oracle, Tree-sitter, and VS Code grammar.

## Also in v0.5.0

- **Record defaults.** Omit fields with defaults such as `None`, `[]`, `[:]`, or a nested record constructor like `Plugins()`.
- **Single-file plugin contracts.** Declare guest exports with `expect pub fn` and metadata with `expect pub const` alongside the host externs. Bindgen generates typed calls and metadata readers from that file.
- **Capability names.** Read the unqualified extern name with `Capability::short_name()` and print the qualified name with `Display`.

## Config and host tooling

- **Config materialization.** Evaluate a pure export (one with no reachable host calls) into JSON, YAML, TOML, or KDL. Generate JSON Schema and compare two revisions by value. Stamp generated files with a canonical SHA-256 digest and check them for drift in CI.
- **16 pure standard library modules.** Parse and write data formats, work with durations and byte sizes, and validate IP addresses, networks, and URLs. Cargo features let Rust hosts select the modules they embed.
- **Rust host APIs.** Bindgen embeds `INTERFACE_SOURCE` and generates a typed `Capability` enum. Select generated APIs with `--mode` and add Serde derives with `--serde`. Use `eval_pure<T>` for typed config values and `CacheEnvelope` to validate cached bytecode against current sources.
- **Browser runtime.** The compiler, standard library, and VM run in a WebAssembly worker with zero imports. [Browser ABI](crates/morrow-wasm/) · [Playground](https://morrow-lang.org/playground.html) · [Config Studio](https://morrow-lang.org/config.html#config-studio)

## Prove, Pause, Replay

Morrow builds three host guarantees directly into the compiler, bytecode format, and VM:

1. **Prove before running.** Every script is typechecked and exhaustiveness-checked ahead of time. Bytecode embeds a machine-readable schema and static call-graph reachability (`morrow reach`). Hosts know which `extern fn` calls an export can invoke before running a single instruction.
2. **Pause and cancel anywhere.** Any run executes in bounded instruction slices (`start` / `resume` / `cancel`). Deferred host calls suspend the VM cleanly. An event loop, UI thread, Go goroutine, Python `asyncio` task, or Swift `async` actor answers on its own schedule without re-entrant C callbacks.
3. **Replay bit for bit.** Scripts have zero ambient I/O, no wall-clock time, and no OS randomness. Floats are finite and normalized, and maps stay sorted. Record any production run into JSON (`morrow run --record`) and replay it offline (`morrow replay`). Replay verifies the exact value, trap, fuel, and peak memory.

## Errors as values and diagnostics

Recoverable errors in Morrow are plain values: `Result<T, E>` (`Ok`/`Err`) and `Option<T>` (`Some`/`None`). Propagate them with `?`, narrow them with `let Ok(v) = ... else`, `if let`, or exhaustive `match`, and transform them lazily with `.unwrap_or_else`, `.ok_or_else`, `.or_else`, `.context`, and `List.try_map`. Unrecoverable sandbox or contract failures (`OutOfFuel`, `OutOfMemory`, `IntegerOverflow`, `DivisionByZero`, `FloatNotFinite`, `IndexOutOfBounds`, `AssertionFailed`) are deterministic `Trap`s with stack traces and remediation hints, never exceptions or VM panics.

Compiler diagnostics and traps are built for both humans and AI agents:

- **Multi-span rustc-style rendering** with secondary cause labels, notes, and color on TTYs.
- **Fuzzy suggestions and structured fixes** (`MachineApplicable`, `MaybeIncorrect`, `HasPlaceholders`) emitted in both `morrow check --json` and `morrow lsp` quick fixes.
- **`morrow fix`** applies safe machine-applicable fixes automatically (such as adding `mut` on E0210).
- **`morrow explain E0210`** prints minimal broken and fixed examples for every compiler error code.

## A quick taste of Morrow

Here is a plugin excerpt from [`examples/zdeck_completer.mr`](examples/zdeck_completer.mr). It shows pipelines (`|>`), inline lambdas, `let ... else`, non-backtracking globs, record spread updates, and built-in `test` blocks with `mock`:

```morrow
import zdeck

fn branch_row(branch: String, default_branch: String) -> zdeck.Candidate {
    let base = zdeck.Candidate(value: branch, description: None, kind: zdeck.Kind::Branch)
    if branch == default_branch {
        zdeck.Candidate(..base, description: Some("default branch"), weight: 1000)
    } else {
        zdeck.Candidate(..base, weight: 100 - branch.byte_len())
    }
}

fn branch_rows(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("main")
    let pattern = ctx.current + "**"
    zdeck.git_branches(ctx.cwd)
        .filter(|branch| branch.matches_glob(pattern))
        .map(|branch| branch_row(branch, default_branch))
        .sort_by_key(|c| -c.weight)
        .slice(0, 12)
}

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else {
        return []
    }
    let Some(sub) = ctx.words.get(1) else {
        return ctx |> subcommand_rows
    }
    match sub {
        "checkout" | "switch" => branch_rows(ctx),
        _ => [],
    }
}

test "branches rank the default branch first" {
    mock zdeck.git_branches = |cwd| ["feature/login", "trunk", "fix-typo", "spike"]
    mock zdeck.env = |name| if name == "GIT_DEFAULT_BRANCH" { Some("trunk") } else { None }
    let rows = complete(zdeck.Context(words: ["git", "switch"], current: "", cwd: "/repo"))
    assert_eq(rows.map(|r| r.value), ["trunk", "spike", "fix-typo", "feature/login"])
}
```

Tests are stripped from production bytecode by default and run in-process with zero external test framework.

## Quickstart

Download a prebuilt archive from [GitHub Releases](https://github.com/morrow-lang/morrow/releases) (Linux, macOS, Windows) or build the zero-dependency CLI from source:

```sh
cargo build --release -p morrow-cli
```

Run a script, execute its embedded tests, audit its static host capabilities, and replay a recorded run:

```sh
# 1. Run a script
morrow run examples/hello.mr
# => "Hello, 4 worlds with 112 moons! (gas giant=95, ice giant=16, rocky=1)"

# 2. Run embedded plugin tests with host mocks (no host binary needed)
morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => test result: ok. 6 passed; 0 failed

# 3. Inspect which host externs an export can reach before running it
morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => complete: zdeck.env, zdeck.git_branches, zdeck.git_remotes

# 4. Print the bytecode SHA-256, exports, externs, and nominal types (add --json for tools)
morrow schema --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr

# 5. Record a run and verify bit-for-bit offline replay
morrow run --record run.json examples/hello.mr
morrow replay examples/hello.mr run.json
# => replay ok: `main` reproduced ... with 0 host call(s), fuel_used=504 mem_peak=1194

# 6. Explain an error code, apply safe fixes, or generate typed Rust host bindings
morrow explain E0210
morrow fix --dry-run my_plugin.mr
morrow bindgen --interface examples/zdeck.mr --mode stepped --out src/zdeck_bindings.rs
```

Projects can also place a `morrow.toml` manifest at the repo root to declare `[modules]` roots, `[libs]` host interfaces, and default `[limits]` across both the CLI and LSP. Root `pub const` values (`Unit`, `Bool`, `Int`, `Float`, `String`, and `List<String>`) are persisted in `MRBC v3` bytecode so hosts can read routing tables via `Program::pub_consts` or `morrow schema --json` without running any script code.

### Generate a deployment config

Save a pure export as `deploy.mr`.

```morrow
record Plugins {
    allow_env: List<String> = [],
}

record Deploy {
    service: String,
    replicas: Int = 2,
    image: Option<String> = None,
    labels: Map<String, String> = [:],
    plugins: Plugins = Plugins(),
}

pub fn main() -> Deploy {
    Deploy(service: "api", replicas: 4)
}
```

The field types determine the types of empty lists and maps. `Plugins()` fills its own omitted fields from their defaults.

```sh
morrow config eval deploy.mr --pretty
morrow config eval deploy.mr --format yaml --stamp -o deploy.yaml
morrow config eval deploy.mr --format toml -o deploy.toml
morrow config eval deploy.mr --format toml --check deploy.toml
morrow config eval deploy.mr --format kdl
morrow config schema deploy.mr --of output

# Save two revisions of the config as old.mr and new.mr first.
morrow config diff old.mr new.mr --exit-code
```

The digest is computed from canonical JSON and stays the same across output formats. `--check` compares the generated file byte for byte. `--exit-code` makes the diff command return 1 when the values change. Use `--of input` to generate a schema for an export's named parameters.

## Standard library

Morrow bundles 16 pure, deterministic standard library modules under [`crates/morrow-std/std/`](crates/morrow-std/std/). They are compiled only on demand, dead-function pruning strips unused helpers from bytecode, and VM-only hosts carry zero `std` bytes.

- **`std.math`**: `PI`, `E`, `TAU`, `sign`, `clamp_int`, `clamp_float`, `pow`, `gcd`, `lcm`, `isqrt`, `div_floor`, `mod_floor`, and overflow-safe `checked_add`/`sub`/`mul`/`div`.
- **`std.text`**: `split_once`, `rsplit_once`, `repeat`, `pad_left`, `pad_right`, `is_ascii`, `is_ascii_digit`, `is_ascii_alpha`, `is_ascii_alnum`, `indent`, `dedent`, `truncate`, `levenshtein`.
- **`std.path`**: lexical `/`-separated `join`, `normalize`, `basename`, `dirname`, `stem`, `extension`, `with_extension`, `components`, `is_absolute`.
- **`std.encoding`**: lowercase hex (`hex_encode`, `hex_decode`, `hex_encode_str`, `hex_decode_str`) and RFC 4648 base64 (`base64_encode`, `base64_decode`, `base64_encode_str`, `base64_decode_str`) with offset-bearing `DecodeError`s.
- **`std.semver`**: SemVer 2.0 `parse`, `to_string`, `compare`, Cargo-style `satisfies` (`^`, `~`, `>=`, comma ranges), and `bump_major`/`minor`/`patch`.
- **`std.regex`**: linear-time Thompson NFA regular expressions (`validate`, `is_match`, `find`, `find_from`, `find_all`) with upfront fuel metering and zero catastrophic backtracking.
- **`std.ini`**: pure INI and `.git/config` parser (`parse`, `parse_git`, `get_last`, `get_last_sub`, `get_all`, `sections`, `keys`).
- **`std.toml`**: TOML 1.0 subset parser and writer, dotted-path lookups, and JSON conversion.
- **`std.data`**: shared document events, JSON Pointer indexing, and a JSON reader and writer.
- **`std.json`**: validation, compact and pretty output, JSON Pointer lookup, and JSON Merge Patch.
- **`std.yaml`**: YAML 1.2 subset parsing and writing, including document streams and JSON conversion.
- **`std.kdl`**: KDL v2 nodes, parsing and emission, and JSON conversion.
- **`std.duration`**: duration strings and checked conversion to integer milliseconds.
- **`std.size`**: IEC and SI byte-size parsing and formatting.
- **`std.net`**: IPv4, IPv6, CIDR, and network membership checks.
- **`std.url`**: URLs, relative references, query parameters, and percent encoding.

Import with a dotted path such as `import std.path` or an alias such as `import std.math as m`.

Rust hosts can enable the full library with `stdlib` and `regex`, or select `std-core`, `std-semver`, `std-ini`, `std-json`, `std-toml`, `std-yaml`, `std-kdl`, `std-units`, `std-net`, and `std-url` individually. The JSON, TOML, and YAML features include `std.data`. See the [Cargo feature table](https://morrow-lang.org/docs.html#rust-features).

## LSP and editor support

The `morrow` binary ships a built-in, zero-dependency Language Server (`morrow lsp`) backed by partial semantic analysis:

- **Live sandboxed tests:** embedded `test` blocks run in-process on edit and save, showing CodeLens summaries (`✓ passed · 412 fuel`) and inline assertion diagnostics.
- **Static capability hover and CodeLens:** hover any function or view export lenses to see `pure` or exact transitive `may call:` host externs.
- **Full IDE features:** quick-fix code actions from `Diagnostic::fixes`, go-to-definition, find references, rename, dot/module/enum/`import std.` completions, document symbols, inlay hints, and canonical formatting.

Editor integrations live in [`editors/`](editors/README.md):

- **VS Code:** [`editors/vscode/`](editors/vscode/README.md) (TextMate grammar + `morrow lsp` client).
- **Zed:** [`editors/zed/`](editors/zed/README.md) (Tree-sitter grammar + `morrow lsp` extension).
- **Tree-sitter:** [`editors/tree-sitter-morrow/`](editors/tree-sitter-morrow/README.md) (34 corpus tests, zero parse errors across all `crates/morrow-std/std/`, `examples/`, and `conformance/` files).
- **Neovim and Helix:** ready-to-paste snippets in [`editors/README.md`](editors/README.md).

## Measured numbers

The benchmarks ran on an AMD Ryzen 7 PRO 7840U under Linux (`taskset -c 2`, `performance` governor). They compare Morrow 0.6.0, Lua 5.5.1, LuaJIT 2.1, Rhai 1.27.0, and native Rust. An independent Python program verified each engine's output. [Raw results](benchmarks/results.json) · [Workloads and reproduction steps](benchmarks/README.md)

### Footprint

| Artifact | Exact size |
| --- | ---: |
| Morrow VM only, stripped host binary delta | 261,608 B (255 KiB) |
| Morrow with compiler and stdlib, stripped host binary delta | 990,016 B (967 KiB) |
| Rhai with default features, stripped host binary delta | 1,622,576 B (1,585 KiB) |
| Lua 5.5.1, stripped shared library | 301,000 B (294 KiB) |
| LuaJIT 2.1, stripped shared library | 620,792 B (606 KiB) |
| Third-party dependencies across the 13-crate Morrow workspace | 0 |

### Latency

| Workload (p50, µs) | Morrow 0.6.0 | Morrow stepped | Lua 5.5.1 | LuaJIT 2.1 | Rhai 1.27.0 | Native Rust |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold_vm_new` | 0.02 | n/a | 6.943 | 26.37 | 70.263 | n/a |
| `cold_plugin_call` | 17.774 | n/a | 21.38 | 37.682 | 186.083 | 0.311 |
| `warm_completer_50` | 11.982 | 12.514 | 8.546 | 4.769 | 87.045 | 0.311 |
| `warm_json_digest` | 1.864 | n/a | 49.914 | 5.511 | 4.84 | 0.842 |
| `warm_sieve_2000` | 104.128 | n/a | 38.333 | 6.041 | 1479.054 | 1.793 |
| `warm_fib_22` | 1269.506 | n/a | 787.673 | 102.594 | 21373.285 | 35.808 |

The stepped benchmark yields after 200 fuel units and answers a deferred host call. On `warm_completer_50`, Morrow's p95 (`12.153 µs`) beats Lua 5.5's p95 (`12.685 µs`) because reference counting + copy-on-write has zero tracing GC pauses. The `cold_vm_new` result for Morrow is close to the timer's own resolution.

In a separate measurement, the zdeck shell completer ran warm stepped Morrow completion with mocked host data. It took **6.7 µs p50** and **7.2 µs p95**. [zdeck measurement record](https://github.com/niklas-heer/zdeck/blob/f90148728af0c8aee1abc08012ea52d2bd64ef55/decisions/2026-12-07_015313589_embed-morrow-for-sandboxed-completer-plugins.md)

### Verification

- **121 shared conformance cases** in [`conformance/`](conformance/), each verified five ways: direct VM, `.mrb` roundtrip, formatter idempotency, 7-fuel sliced parity, and deferred host replay.
- **Deterministic simulation testing (DST):** `mise run soak` completes 2,000 seeds in **~4 seconds** with zero failures across differential AST-oracle runs, fuel/memory fault injections, bytecode mutations, stepped single-instruction slices, and mid-run cancellations.
- **Cross-language binding suite:** C99 (`-Wall -Wextra -Wpedantic -Werror`), C++20 (`g++` & `clang++`, `-fno-exceptions -fno-rtti`), Zig 0.16 (`zig build test`), Go 1.27 (`go test -race`), Python 3 (`ctypes` + `asyncio`), Swift (`swift test`), C# (`net8.0;netstandard2.1` + NativeAOT), Java 22+ FFM (`javac --release 22 -Xlint:all -Werror`), and JS/TS WASM (`node --test`, Bun, Deno).

## How Morrow compares

| | Morrow | Lua / Luau | Starlark | Rhai | Rune | Wasm (Wasmtime) |
| --- | --- | --- | --- | --- | --- | --- |
| Static typechecking + exhaustiveness | Yes | Optional (Luau) | No | No | Partial | In guest compiler |
| Deterministic by default | Yes | No | Yes | No | No | With care |
| Exact fuel + logical memory caps | Yes | Partial | Partial | Ops limit | Partial | Fuel + linear mem |
| Resumable slices + mid-run cancel | Yes | Coroutines | No | No | Async | Epoch / async |
| Static capability audit (`reach`) | Yes | No | No | No | No | Import list only |
| Built-in `test`, `mock`, replay, LSP, bindgen | Yes | No | No | No | No | No |
| Measured stripped footprint | **261,608 B** (VM delta), **990,016 B** (full delta) | 301,000 B (Lua 5.5.1), 620,792 B (LuaJIT 2.1) | n/a | 1,622,576 B (default features, host binary delta) | n/a | n/a |
| Multi-language bindings | Rust, C, C++, Zig, Go, Python, Swift, C#, Java/Kotlin, JS/TS | C API | Go / Rust | Rust only | Rust only | Many |

Choose Lua for a mature ecosystem or JIT throughput in tight numeric loops. Choose Wasm when plugins must be written in Rust, C, or Go. Choose Morrow for a tiny, statically checked sandbox where startup speed, static capability checks, resumable slices, and exact replay matter.

## Embedding

### Rust (blocking, stepped, or generated bindings)

Generate typed Rust bindings with `morrow bindgen --interface examples/zdeck.mr --out src/bindings.rs`. The interface declares the types and externs that plugins import, plus the exports and metadata that plugins supply.

```morrow
expect pub fn complete(ctx: Context) -> List<Candidate>
expect pub const COMMANDS?: List<String>
```

The generated `verify(&program)` checks the guest contract before execution. The `?` lets a plugin omit `COMMANDS`. When the constant is present, `verify` checks its type and `commands(&program)` reads it as `Option<Vec<String>>`. A required declaration such as `expect pub const VERSION: Int` generates `version(&program)` returning `Result<i64, ContractError>`.

The output embeds the interface as `INTERFACE_SOURCE` and exposes `reachable_capabilities` to audit a plugin's host calls. `Capability::GitBranches.short_name()` returns `git_branches`. `Capability::from_short_name("git_branches")` looks up that variant, and `Display` prints `zdeck.git_branches`.

Use `--exports <path>` to add exports from a separate guest file. Shared declarations must agree. Use `--mode blocking` or `--mode stepped` for one calling style, and add `--serde` when the host needs Serde derives.

For pure configs, `morrow::eval_pure<T>` evaluates an export from compiled bytecode and converts its value into a Rust `FromValue` type. With the compiler enabled, `eval_config_source<T>` also compiles the source. Store bytecode with `CacheEnvelope::encode` and `source_fingerprint` to check cache entries before loading. See the [Rust config and cache APIs](https://morrow-lang.org/docs.html#rust-config).

A host can also use the Rust API directly.

```rust
use morrow::{
    CompileOptions, IntoValue, Limits, Linker, RenderOptions, SourceSet, Step, Vm,
    compile_with_sources,
};

let mut sources = SourceSet::new();
sources.add("zdeck", include_str!("examples/zdeck.mr")).unwrap();
sources.add("main", include_str!("examples/zdeck_completer.mr")).unwrap();
let (program, full_sources) = match compile_with_sources(&sources, "main", &CompileOptions::default()) {
    Ok(ok) => ok,
    Err(err) => {
        eprintln!("{}", err.render(RenderOptions::colored()));
        return;
    }
};

// Inspect static pub const routing metadata without running the plugin:
let commands = program.pub_const_strings("COMMANDS");

// Option A: synchronous callback bindings
let mut linker: Linker<()> = Linker::new();
linker.bind("zdeck.git_branches", |_ctx, _state, _args| {
    Ok(vec!["main", "feature/login"].into_value().unwrap())
}).unwrap();
linker.bind("zdeck.git_remotes", |_, _, _| Ok(vec!["origin"].into_value().unwrap())).unwrap();
linker.bind("zdeck.env", |_, _, _| Ok(Option::<String>::None.into_value().unwrap())).unwrap();

let instance = linker.instantiate(&program).unwrap();
let mut vm = Vm::new();
let out = instance.call(&mut vm, &mut (), "complete", &[ctx], Limits::default()).unwrap();

// Option B: resumable slices with deferred host calls (no re-entrant callbacks)
let mut deferred: Linker<()> = Linker::new();
deferred.defer("zdeck.git_branches").unwrap();
deferred.defer("zdeck.git_remotes").unwrap();
deferred.defer("zdeck.env").unwrap();
let step_inst = deferred.instantiate(&program).unwrap();

step_inst.start(&mut vm, "complete", &[ctx], Limits::default()).unwrap();
loop {
    match step_inst.resume(&mut vm, &mut (), 200).unwrap() {
        Step::Done(out) => break,
        Step::Yielded { .. } => { /* check UI cancellation or yield to event loop */ }
        Step::HostCall(call) => {
            let reply = answer_on_host(step_inst.extern_name(call.extern_idx), &call.args);
            step_inst.provide(&mut vm, reply, 0).unwrap();
        }
    }
}
```

### C99, C++20, Zig, Go, Python, Swift, C#, Java/Kotlin, and JS/TS

- **C99:** Include [`c/include/morrow.h`](c/include/morrow.h) and link `libmorrow_ffi.a` or `libmorrow_ffi.so` (ABI v1, including flight recording and replay). See [`c/tests/smoke.c`](c/tests/smoke.c).
- **C++20:** Header-only RAII wrapper [`cpp/include/morrow.hpp`](cpp/include/morrow.hpp) ([`cpp/README.md`](cpp/README.md)), tested under `g++` and `clang++` with `-fno-exceptions -fno-rtti`.
- **Zig:** Idiomatic wrapper in [`zig/morrow.zig`](zig/morrow.zig) ([`zig/README.md`](zig/README.md)), tested with `zig build test` (Zig 0.16).
- **Go:** Idiomatic cgo package in [`go/`](go/README.md), verified under `go test -race`. Deferred host calls run in plain Go loops with zero C callback trampolines.
- **Python:** Zero-dependency `ctypes` package in [`python/`](python/README.md) with synchronous and `asyncio` deferred host call support.
- **Swift:** SwiftPM package in [`swift/`](swift/README.md) with `async throws` host calls and strict concurrency support.
- **C# (.NET / Godot / Unity):** Zero-NuGet binding in [`csharp/`](csharp/README.md) multi-targeting `net8.0;netstandard2.1` (verified under NativeAOT) with `SafeHandle`, `CallAsync`, frame-loop stepping, and flight recording.
- **Java / Kotlin (JVM 22+ FFM):** Zero-JNI, zero-Maven Foreign Function & Memory API binding in [`java/`](java/README.md) (`org.morrowlang`) with sealed `MorrowValue` records, virtual-thread safety, and `CompletableFuture`.
- **JavaScript / TypeScript (WASM):** Zero-dependency ESM + `.d.ts` package in [`js/`](js/README.md) (`@morrow-lang/morrow`) over zero-import `morrow.wasm` with exact `bigint` 64-bit integer fidelity across Node, Bun, Deno, and browsers.

## Honest v0.6 scope

Morrow stays small and predictable by leaving several features out on purpose:

- **No ambient I/O or global mutable state in the core VM.** Every side effect enters through a typed `extern fn` (and standalone `morrow run` scripts gate `sys.*` behind explicit `--allow-*` flags checked before execution).
- **No escaping closures or first-class function values.** Inline lambdas (`|x| expr`) work in built-in combinators and `mock` bindings. The compiler lowers them directly to flat loops with zero heap allocation.
- **No recursive or user-defined generic types yet.** Built-in generics (`List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`) and nominal records and enums cover configs and plugins. Skipping cycles avoids needing a tracing GC.
- **No JIT compiler.** Morrow uses a compact 32-bit stack interpreter. It prioritizes fast cold start, tiny binaries, and exact fuel accounting over long-running numeric kernels.

## Repository layout

- [`spec/`](spec/README.md): language grammar, type system, `MRBC` v2/v3 bytecode format, VM/limits contract, and C99 ABI spec.
- [`decisions/`](decisions/): 24 architectural decision records tracked with [vrdx](https://github.com/niklas-heer/vrdx).
- [`crates/morrow-std/std/`](crates/morrow-std/std/): source for all 16 pure standard library modules.
- [`site/`](site/): static website, browser playground, documentation, and config guide published at [morrow-lang.org](https://morrow-lang.org).
- [`crates/`](crates/): 13-crate zero-dependency Rust workspace (core, bytecode, syntax, compiler, VM, std, project, embedding facade, LSP, C99 FFI, CLI, conformance, and [`morrow-wasm`](crates/morrow-wasm/)).
- [`c/`](c/include/morrow.h), [`cpp/`](cpp/README.md), [`zig/`](zig/README.md), [`go/`](go/README.md), [`python/`](python/README.md), [`swift/`](swift/README.md), [`csharp/`](csharp/README.md), [`java/`](java/README.md), [`js/`](js/README.md): host language bindings.
- [`editors/`](editors/README.md): Tree-sitter grammar, VS Code extension, Zed extension, Neovim and Helix configs.
- [`conformance/`](conformance/): shared 121-case conformance suite and DST harness.
- [`examples/`](examples/README.md): runnable tour, standalone `sys` script, `zdeck` shell completer plugin, and `lithra` build recipe.

## Development

Run the full verification suite (decisions, formatting, strict Clippy, `no_std` check, nextest, doctests, C99/C++20/Zig/Go/Python FFI tests, Tree-sitter, and DST soak):

```sh
mise run check
mise run test-ffi
mise run test-editors
mise run soak
```

The earlier standalone native/actor compiler prototype is archived at [morrow-lang/morrow-native](https://github.com/morrow-lang/morrow-native).

## License

MIT. See [LICENSE](LICENSE).
