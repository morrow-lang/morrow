<p align="center">
  <img src="docs/assets/header.png" alt="Morrow: Prove, Pause, Replay" width="100%">
</p>

<p align="center">
  <strong>A tiny, statically typed, sandboxed language you can embed in 17 host languages or run as safe standalone scripts.</strong>
</p>

<p align="center">
  <a href="https://morrow-lang.org">Website</a> ·
  <a href="https://youtu.be/9JIc2WyvFcQ">1-Minute Film</a> ·
  <a href="https://morrow-lang.org/sandbox.html">Sandbox Challenge</a> ·
  <a href="https://morrow-lang.org/scenarios.html">Scenarios</a> ·
  <a href="https://morrow-lang.org/playground.html">Playground</a> ·
  <a href="https://morrow-lang.org/docs.html">Docs</a> ·
  <a href="https://morrow-lang.org/config.html">Config Guide</a> ·
  <a href="https://morrow-lang.org/changelog.html">Changelog</a> ·
  <a href="#install">Install</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#how-morrow-is-tested">Testing</a> ·
  <a href="#embedding">Embedding</a>
</p>

Morrow lets you run user plugins, customer business rules, or typed configs safely inside your own app. It compiles scripts to compact 32-bit bytecode and runs them on a zero-dependency virtual machine.

Scripts cannot touch files, environment variables, clocks, randomness, or the network unless you explicitly allow it. Every run enforces hard instruction and memory caps, can pause or cancel mid-flight, and replays bit-for-bit offline from a JSON trace.

<p align="center">
  <a href="https://youtu.be/9JIc2WyvFcQ">
    <img src="docs/assets/morrow-v0.7-launch-poster.jpg" alt="Watch the Morrow v0.7.0 1-minute launch film on YouTube" width="760">
  </a>
  <br>
  <sub>Watch the 1-minute launch film on <a href="https://youtu.be/9JIc2WyvFcQ">YouTube</a> or at <a href="https://morrow-lang.org/#film">morrow-lang.org</a>.</sub>
</p>

## Install

Install the single-binary `morrow` CLI (which includes the compiler, standard library, formatter, test runner, and language server), C/C++ headers, FFI libraries, and `std/*.mr`:

```sh
# Homebrew (macOS and Linux, ARM64 and x86_64)
brew install niklas-heer/tap/morrow

# Arch Linux and Omarchy (add the signed [nheer] repository once)
curl -fsSL https://raw.githubusercontent.com/niklas-heer/arch-repo/main/scripts/install-repo.sh | bash
omarchy pkg add morrow         # Omarchy
sudo pacman -Syu nheer/morrow  # Arch Linux

# Nix (try without installing, or add to your profile)
nix run github:morrow-lang/morrow -- run -e '1 + 2'
nix profile install github:morrow-lang/morrow
```

You can also download prebuilt archives for Linux, macOS, and Windows on [GitHub Releases](https://github.com/morrow-lang/morrow/releases), or build from source with `cargo build --release -p morrow-cli`.

## Three built-in guarantees

Morrow builds safety and debuggability directly into the compiler, bytecode format, and virtual machine:

1. **Check types and permissions before running.** The compiler catches misspelled fields, bad types, and missing `match` branches before a script loads. Every compiled `.mrb` file also embeds a static call graph (`morrow reach`), so your app sees every host function a script can call before running a single instruction.
2. **Pause and cancel anytime.** You can step through a script a few instructions at a time (`start` / `resume` / `cancel`). If a user types another key or a request times out, your app cancels the script immediately. When a script calls back into your app, the VM pauses cleanly so Go goroutines, Python `asyncio`, Swift actors, C# async code, and Java virtual threads can answer without C callback pointers.
3. **Replay production bugs offline.** Scripts have no wall clock or OS randomness. Floats cannot produce `NaN` or infinity, and maps keep their keys sorted. Record any live run to a JSON trace (`morrow run --record`) and replay it on a developer machine (`morrow replay`) to reproduce the exact value, error, instruction count, and peak memory. Then step through the same run forwards and backwards with `morrow replay --debug`, or from your editor through the `morrow dap` debug adapter.

## Quickstart

Try the CLI on the bundled examples:

```sh
# 1. Run a script, a quick one-liner, or the interactive REPL
morrow run examples/hello.mr
morrow run -e '1 + 2'
morrow repl

# 2. Run embedded plugin tests with mocked host functions (no host app needed)
morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => test result: ok. 6 passed; 0 failed

# 3. See which host functions an export can call before running it
morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => complete: zdeck.env, zdeck.git_branches, zdeck.git_remotes
# In CI, fail when a change lets an export reach a new host function
morrow reach --json --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr > reach.json
morrow reach --diff --fail-on added --lib zdeck=examples/zdeck.mr reach.json examples/zdeck_completer.mr

# 4. Inspect the bytecode SHA-256, exports, externs, and types
morrow schema --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr

# 5. Record a run, replay it offline, and step through it forwards and backwards
morrow run --record run.json examples/hello.mr
morrow replay examples/hello.mr run.json
morrow replay --debug examples/hello.mr run.json   # step, back, break, reverse-continue

# 6. Profile exact fuel and memory per function and line, write a flame graph, and gate CI on cost
morrow profile examples/hello.mr --lines --html flame.html
morrow profile --replay run.json examples/hello.mr          # profile a recorded production run offline
morrow profile examples/hello.mr --json > base.json
morrow profile --diff base.json head.json --max-fuel-regression-pct 5

# 7. Pause a long run into a checkpoint and finish it in another process
morrow run --pause-after 200 --save-checkpoint run.mrck examples/hello.mr
morrow resume run.mrck examples/hello.mr

# 8. Explain an error code, apply safe fixes, generate typed bindings (7 langs), or install AI skills
morrow explain E0210
morrow fix --dry-run my_plugin.mr
morrow bindgen --lang rust --interface examples/zdeck.mr --mode stepped --out src/zdeck_bindings.rs
morrow skills install
```

You can also run standalone executable scripts starting with `#!/usr/bin/env morrow`. Standalone scripts import `sys` for files, env, stdin, subprocesses, and clock, but every permission stays off until you pass flags like `--allow-read=./data`. Run `morrow run --plan ./tool.mr` first to see which permissions a script actually reaches.

## What Morrow looks like

Here is a plugin excerpt from [`examples/zdeck_completer.mr`](examples/zdeck_completer.mr). It uses pipelines (`|>`), inline lambdas, `let ... else`, non-backtracking globs, record spread updates, and built-in `test` blocks with `mock`:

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

Tests strip out of production bytecode by default and run in-process without an external test framework. A test with typed parameters, such as `test "sorts"(xs: List<Int>) { ... }`, is a property test: `morrow test --fuzz` runs it on deterministic generated inputs and shrinks any failure to a minimal, replayable counterexample.

### Errors as values and structured fixes

Expected failures use `Result<T, E>` and `Option<T>`. Propagate them with `?`, handle them with `match` or `let Ok(v) = ... else`, and chain them with `.context` or `List.try_map`.

Sandbox and math failures (such as running out of instructions, exceeding memory, integer overflow, or dividing by zero) stop execution as a deterministic `Trap` with a stack trace and a fix hint. They never crash the host process.

Both humans and AI agents get the same diagnostic output:
- Multi-span error rendering with cause labels and hints.
- Structured fixes in `morrow check --json` and `morrow lsp` quick fixes.
- `morrow fix` applies safe fixes automatically (for example adding `mut` on `E0210`).
- `morrow explain E0210` prints a broken and fixed example for any error code.

### Typed configs to JSON, YAML, TOML, and KDL

Save a pure export (one with zero reachable host calls) as `deploy.mr`:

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

Render it to any supported format, export JSON Schema, or check for drift in CI:

```sh
morrow config eval deploy.mr --pretty
morrow config eval deploy.mr --format yaml --stamp -o deploy.yaml
morrow config eval deploy.mr --format toml -o deploy.toml
morrow config eval deploy.mr --format toml --check deploy.toml
morrow config eval deploy.mr --format kdl
morrow config schema deploy.mr --of output
morrow config diff old.mr new.mr --exit-code
```

The SHA-256 stamp comes from canonical JSON, so it stays the same whether you render YAML, TOML, KDL, or JSON.

## Benchmarks

Benchmarks ran on an AMD Ryzen 7 PRO 7840U under Linux (`taskset -c 2`, `performance` governor). They compare Morrow 0.6.0, Lua 5.5.1, LuaJIT 2.1, Rhai 1.27.0, and native Rust. An independent Python script verified every engine's output. [Raw results](benchmarks/results.json) · [Workloads and reproduction steps](benchmarks/README.md)

### Binary size

| Artifact | Exact size |
| --- | ---: |
| Morrow VM only, stripped host binary delta | 261,608 B (255 KiB) |
| Morrow with compiler and stdlib, stripped host binary delta | 990,016 B (967 KiB) |
| Rhai with default features, stripped host binary delta | 1,622,576 B (1,585 KiB) |
| Lua 5.5.1, stripped shared library | 301,000 B (294 KiB) |
| LuaJIT 2.1, stripped shared library | 620,792 B (606 KiB) |
| Third-party dependencies across all 13 Morrow Rust crates | 0 |

### Latency (median, µs, lower is better)

| Workload | Morrow 0.6.0 | Morrow stepped | Lua 5.5.1 | LuaJIT 2.1 | Rhai 1.27.0 | Native Rust |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold_vm_new` | 0.02 | n/a | 6.943 | 26.37 | 70.263 | n/a |
| `cold_plugin_call` | 17.774 | n/a | 21.38 | 37.682 | 186.083 | 0.311 |
| `warm_completer_50` | 11.982 | 12.514 | 8.546 | 4.769 | 87.045 | 0.311 |
| `warm_json_digest` | 1.864 | n/a | 49.914 | 5.511 | 4.84 | 0.842 |
| `warm_sieve_2000` | 104.128 | n/a | 38.333 | 6.041 | 1479.054 | 1.793 |
| `warm_fib_22` | 1269.506 | n/a | 787.673 | 102.594 | 21373.285 | 35.808 |

- **Cold plugin calls:** Morrow beats Lua 5.5 (1.20x faster), LuaJIT (2.12x faster), and Rhai (10.5x faster).
- **Predictable tail latency:** On `warm_completer_50`, Morrow's p95 (`12.153 µs`) beats Lua 5.5's p95 (`12.685 µs`) because reference counting has no garbage-collector pauses.
- **Stepped slicing:** Yielding every 200 instructions and answering a deferred host call adds just `0.53 µs`.
- **In production:** In [zdeck](https://github.com/niklas-heer/zdeck), warm stepped completions take **6.7 µs median** and **7.2 µs p95**.

## How Morrow is tested

Embedding a young language takes real proof that it will not crash your app or miscompute edge cases. Alongside 122 hand-written conformance tests and native test suites for every host binding, Morrow runs a deterministic simulation harness (`morrow-soak`).

Instead of checking only a few fixed examples, the simulator uses a seeded generator to create hundreds of thousands of random programs, corrupt compiled bytecode, inject exact resource limits, and pause execution after every single instruction. Because every step runs from one seed, any bug reproduces locally with one command (`MORROW_DST_SEED_START=<seed> MORROW_DST_SEEDS=1`).

### Three simulation workloads (20.6 simulated years, 0 failures)

Measured across **520,000 contiguous seeds** (`0..520,000`, 248.6 s on 16 threads, [`conformance/soak_report.json`](conformance/soak_report.json)):

1. **Differential oracle and boundary fault injection:** Generates a valid program, verifies formatter round-trips and bytecode encoding, and compares both the raw VM and the pre-decoded fast path against an independent AST interpreter. It then re-runs each program at `fuel - 1` and `memory - 1` to prove limits fire at the exact instruction or byte. (**519,993** oracle matches, **1,153,004** fault injections, **0 failures.**)
2. **Hostile bytecode fuzzing:** Mutates valid `.mrb` images with bit flips, truncations, header tweaks, random words, and structural edits. The decoder must reject broken images, and any decoded image must run without panicking, hanging, or leaking memory. (**520,000** corrupted images, **410,192** rejected, **118,445** executed safely, **0 failures.**)
3. **Single-instruction slicing and mid-run cancellation:** Replays every program one instruction at a time (`slice_fuel = 1`) and at random slice sizes while answering deferred host calls. It then cancels runs mid-flight and while paused on a host reply, and reuses the VM to confirm zero leaked bytes and identical follow-up results. (**681,313,647** single-step slices, **1,733,641** host calls, **900,760** cancellations, **0 failures.**)

| Summary metric | Measured result | Failures |
| --- | ---: | ---: |
| Distinct sandboxed VM runs | **7,511,449** (**20.57 years** at 1,000 runs/day) | **0** |
| Reference AST oracle + fast-path checks | **519,993** exact matches | **0** |
| Instruction & memory fault injections | **1,153,004** boundary faults | **0** |
| Corrupted `.mrb` bytecode images fuzzed | **520,000** images (**118,445** executed safely) | **0** |
| Single-instruction (`slice_fuel = 1`) slices | **681,313,647** slices | **0** |
| Deferred host calls & mid-run cancellations | **1,733,641** host calls, **900,760** cancellations | **0** |

### What you can conclude (and how nightly CI guards it)

- **Host safety:** Untrusted scripts and corrupted `.mrb` binaries cannot crash your process or leak VM arena memory.
- **Exact budgets and cancellation:** Instruction caps, memory caps, deferred host calls, and mid-run cancellations behave identically whether a script runs blocking or one instruction at a time.
- **Continuous nightly soak with auto-filed issues:** Every night, [`.github/workflows/sim-soak.yml`](.github/workflows/sim-soak.yml) runs **25,000 fresh rotating seeds** (~1 simulated year per night). If a failure ever appears, CI automatically opens a GitHub issue labeled `dst-soak` with the commit SHA, seed, reproduction command, and generated source.
- **Separate integration checks:** Simulation covers the compiler and VM core. All 17 host ecosystems, 122 shared conformance cases (each verified five ways), and the Tree-sitter grammar run their own test suites.

Reproduce the full 20.6-year run locally with `mise run soak-20y`, or run a 4-second 2,000-seed check with `mise run soak`.

## How Morrow compares

| | Morrow 0.8 | Lua / Luau | Starlark | Rhai | Wasmtime |
| --- | --- | --- | --- | --- | --- |
| Static types & exhaustive match | Yes | Optional (Luau) | No | No | Guest compiler |
| Deterministic by default | Yes | No | Yes | No | With care |
| Exact instruction & memory caps | Yes | Partial | Partial | Ops limit | Fuel + linear mem |
| Pause, resume, and cancel mid-run | Yes | Coroutines | No | No | Epoch / async |
| Static permission check (`reach`) | Yes | No | No | No | Imports only |
| Built-in `test`, `mock`, replay, LSP | Yes | No | No | No | No |
| Stripped VM binary size | **255 KiB** | 294 KiB (Lua 5.5) | ~1-3 MiB | 1,585 KiB | ~5-15 MiB |
| Supported host languages | 17 ecosystems | C API | Go / Rust | Rust only | Many |

Pick LuaJIT when scripts run heavy numeric loops. Pick WebAssembly when plugins must be written in Rust, C, or Go. Pick Morrow for fast cold starts, a tiny binary, static permission checks, zero GC pauses, and exact offline replay. See [six live browser scenarios](https://morrow-lang.org/scenarios.html).

## Embedding

Morrow ships a native `#![no_std]` Rust core plus zero-dependency bindings for sixteen other languages. Every binding supports stepped execution and deferred host calls, and all fifteen native C ABI bindings expose the C ABI v1 flight recorder.

### Rust

Generate typed bindings from one interface file with `morrow bindgen --interface examples/zdeck.mr --out src/bindings.rs`, or call the API directly. Pass `--lang go|ts|python|swift|csharp|zig` to generate the same typed records, host interface, and exports for another host wrapper. Every generated file embeds the contract hash and verifies it at load time, and `morrow bindgen --check` fails when a checked-in file drifts from its interface:

```rust
use morrow::{
    CompileOptions, Limits, Linker, RenderOptions, SourceSet, Step, Vm, compile_with_sources,
};

let mut sources = SourceSet::new();
sources.add("zdeck", include_str!("examples/zdeck.mr")).unwrap();
sources.add("main", include_str!("examples/zdeck_completer.mr")).unwrap();
let (program, _full_sources) = match compile_with_sources(&sources, "main", &CompileOptions::default()) {
    Ok(ok) => ok,
    Err(err) => {
        eprintln!("{}", err.render(RenderOptions::colored()));
        return;
    }
};

// Defer host calls so your event loop answers without C callbacks
let mut linker: Linker<()> = Linker::new();
linker.defer("zdeck.git_branches").unwrap();
linker.defer("zdeck.git_remotes").unwrap();
linker.defer("zdeck.env").unwrap();
let inst = linker.instantiate(&program).unwrap();

let mut vm = Vm::new();
inst.start(&mut vm, "complete", &[ctx], Limits::default()).unwrap();
loop {
    match inst.resume(&mut vm, &mut (), 200).unwrap() {
        Step::Done(out) => break,
        Step::Yielded => { /* cancel here if a keystroke or timeout fired */ }
        Step::HostCall(call) => {
            let reply = answer_on_host(inst.extern_name(call.extern_idx), &call.args);
            inst.provide(&mut vm, reply, 0).unwrap();
        }
    }
}
```

### Sixteen other host languages

- **C99:** [`c/include/morrow.h`](c/include/morrow.h) + `libmorrow_ffi.{a,so,dylib}`. Tested with `-Wall -Wextra -Wpedantic -Werror`.
- **C++20:** Header-only RAII wrapper [`cpp/include/morrow.hpp`](cpp/include/morrow.hpp) ([`cpp/README.md`](cpp/README.md)). Builds with `-fno-exceptions -fno-rtti`.
- **Zig 0.16:** [`zig/morrow.zig`](zig/morrow.zig) ([`zig/README.md`](zig/README.md)), verified with `zig build test`.
- **Go:** [`go/`](go/README.md), verified with `go test -race`. Deferred calls run in plain Go loops.
- **Python 3:** Zero-dependency `ctypes` package in [`python/`](python/README.md) with sync and `asyncio` support.
- **Swift:** SwiftPM package in [`swift/`](swift/README.md) with `async throws` host calls and strict concurrency.
- **C# (.NET / Godot / Unity):** Zero-NuGet binding in [`csharp/`](csharp/README.md) targeting `net8.0;netstandard2.1` (verified under NativeAOT).
- **Java 22+ & Kotlin:** Zero-JNI Foreign Function & Memory binding in [`java/`](java/README.md) (`org.morrowlang`) with virtual-thread safety and `CompletableFuture`.
- **JavaScript & TypeScript:** Zero-dependency ESM package in [`js/`](js/README.md) (`@morrow-lang/morrow`) over zero-import WebAssembly for Node, Bun, Deno, and browsers.
- **Odin:** [`odin/`](odin/README.md) with tagged `Value` unions, deferred host calls, and zero leaks verified under Odin's tracking allocator.
- **Crystal:** [`crystal/`](crystal/README.md) with native classes, block host bindings, and flight-recorder replay.
- **Ruby:** Zero-gem `Fiddle` binding in [`ruby/`](ruby/README.md) with deferred callbacks and replay.
- **Julia:** Zero-package `ccall` binding in [`julia/`](julia/README.md) with finalizer-managed handles and replay.
- **D:** Zero-Dub RAII binding in [`d/`](d/README.md), verified cleanly with `ldc2 -w`.
- **Nim:** Zero-Nimble ORC/ARC binding in [`nim/`](nim/README.md) with `=destroy` destructors and replay.
- **Ada 2012:** Zero-dependency GPR binding in [`ada/`](ada/README.md) using `Limited_Controlled` RAII handles.

## Standard library

Morrow bundles 26 pure standard library modules under [`crates/morrow-std/std/`](crates/morrow-std/std/). They have zero host I/O, compile only when imported, and unused functions strip out of bytecode.

- **Data formats:** `std.data`, `std.json`, `std.yaml`, `std.toml`, `std.kdl`, `std.ini`, `std.csv`
- **Config, networking & time:** `std.duration`, `std.size`, `std.net`, `std.url`, `std.semver`, `std.time`, `std.cron`, `std.regex` (linear-time, cannot backtrack)
- **Core, crypto & scripting:** `std.math`, `std.text`, `std.path`, `std.encoding` (hex and Base64), `std.rand` (seeded PRNG), `std.crypto` (SHA-256, HMAC-SHA256, constant-time compare, UUIDv5), `std.bits`, `std.args`, `std.template`, `std.glob`, `std.diff`

Rust hosts can enable everything with `stdlib` + `regex`, or pick granular Cargo features (`std-core`, `std-json`, `std-yaml`, `std-toml`, `std-kdl`, `std-units`, `std-net`, `std-url`, `std-semver`, `std-ini`, `std-time`, `std-cron`, `std-csv`, `std-rand`, `std-crypto`, `std-bits`, `std-args`, `std-template`, `std-glob`, `std-diff`). See the [Cargo feature table](https://morrow-lang.org/docs.html#rust-features).

## Editor and LSP support

The `morrow` binary includes a zero-dependency Language Server (`morrow lsp`) with live sandboxed test runs, hover capability lists (`pure` or `may call:`), quick-fix code actions, go-to-definition, rename, completions, and formatting. Code lenses show each test's observed fuel and peak memory, and each `pub fn`'s capability contract (`pure`, `uses: ...`, or `may call: ...`). Hover compares a declared `pure` or `uses [...]` ceiling with the host functions the function can actually reach.

Editor setups live in [`editors/`](editors/README.md):
- **VS Code:** [`editors/vscode/`](editors/vscode/README.md) (`.vsix` on each GitHub Release)
- **Zed:** [`editors/zed/`](editors/zed/README.md)
- **Tree-sitter:** [`editors/tree-sitter-morrow/`](editors/tree-sitter-morrow/README.md) (35 corpus tests)
- **Neovim & Helix:** ready-to-paste configs in [`editors/README.md`](editors/README.md)

## Highlights in v0.8.0

- **Freeze-to-bytes execution checkpoints (`MRCK` v1):** Pause any run mid-flight into portable, verified bytes (`morrow run --pause-after N --save-checkpoint`, `Vm::snapshot`, `morrow_vm_snapshot`, WASM `vm_snapshot`) and resume it in another process, architecture, or Web Worker (`morrow resume`, `Vm::restore`).
- **Time-travel debugger and DAP:** Step forwards and backwards through any recorded transcript with `morrow replay --debug` (including shrunk fuzz cases via `--tests`), or attach any IDE over the Debug Adapter Protocol with `morrow dap` (`stepBack` and `reverseContinue`).
- **Built-in shrinking fuzzing:** Add typed parameters to any `test` block (`test "sorts"(xs: List<Int>) { ... }`) and run `morrow test --fuzz` for pure, deterministic SplitMix64 property testing that shrinks failures to minimal, replayable transcripts.
- **Static permission diffs (`morrow reach --diff`):** Compare `.mr`, `.mrb`, or saved JSON lockfiles in CI with `--fail-on=added` to catch accidental capability creep before a plugin ships.
- **Multi-language typed `morrow bindgen`:** Generate typed records, enums, host interfaces, and load-time structural contract verification for **Rust, Go, TypeScript, Python, Swift, C#, and Zig** (plus `--lang contract` JSON), backed by one shared verifier across Rust, C ABI v1, and WASM.
- **Interactive sandbox challenge & CSP-hardened site:** Test six live attacks against the zero-import WASM VM at [morrow-lang.org/sandbox](https://morrow-lang.org/sandbox.html), scrub time-travel traces and hand off Worker A checkpoints to Worker B in the [Playground](https://morrow-lang.org/playground.html), and run `mise run test-site` locally. See the full [Changelog](https://morrow-lang.org/changelog.html).

## Honest scope

Morrow stays small and predictable by leaving a few things out on purpose:

- **No ambient I/O or global mutable state.** Every external action enters through a typed `extern fn`.
- **No escaping closures or first-class function values.** Inline lambdas (`|x| expr`) work in combinators and `mock` bindings and compile to flat loops with zero heap allocation.
- **No recursive or user-defined generic types.** Built-in generics (`List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`) plus nominal records and enums avoid reference cycles, so Morrow needs no tracing garbage collector.
- **No JIT compiler.** A compact bytecode interpreter prioritizes cold startup, binary size, and exact instruction counting over long-running numeric loops.

## Repository layout

- [`spec/`](spec/README.md): language grammar, type system, bytecode format, VM contract, and C99 ABI spec.
- [`decisions/`](decisions/): 31 engineering decision records tracked with [vrdx](https://github.com/niklas-heer/vrdx).
- [`crates/`](crates/): 13 zero-dependency Rust crates (core, bytecode, syntax, compiler, VM, std, project, facade, LSP, FFI, CLI, conformance, and WASM).
- [`c/`](c/include/morrow.h), [`cpp/`](cpp/README.md), [`zig/`](zig/README.md), [`go/`](go/README.md), [`python/`](python/README.md), [`swift/`](swift/README.md), [`csharp/`](csharp/README.md), [`java/`](java/README.md), [`js/`](js/README.md), [`odin/`](odin/README.md), [`crystal/`](crystal/README.md), [`ruby/`](ruby/README.md), [`julia/`](julia/README.md), [`d/`](d/README.md), [`nim/`](nim/README.md), [`ada/`](ada/README.md): host language bindings.
- [`conformance/`](conformance/): 122 shared conformance cases, DST harness, and the 20.6-year soak report.
- [`site/`](site/): static website, browser playground, real-world scenarios, and docs at [morrow-lang.org](https://morrow-lang.org).
- [`nix/`](nix/package.nix) & [`flake.nix`](flake.nix): Nix package definition and CI check.

## Development

Run the full check suite:

```sh
mise run check           # vrdx, fmt, check, no_std, strict clippy, nextest, doctests
mise run test-ffi        # C99, C++20, Zig, Go -race, Python, C#, Java 22+ FFM, Node WASM
mise run test-ffi-extra  # Ruby, Julia, Crystal, Odin, D (ldc2 -w), and Nim bindings
mise run test-editors    # Tree-sitter corpus + parse check across all .mr files
mise run test-site       # Node WASM lab tests + Headless Chrome CSP/responsive/XSS checks
mise run soak          # fast 2,000-seed deterministic simulation soak (~4 s)
mise run soak-20y      # full 520,000-seed (20.6 simulated years) multi-threaded soak (~4 min)
```

## License

MIT. See [LICENSE](LICENSE).
