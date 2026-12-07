<p align="center">
  <img src="docs/assets/header.png" alt="Morrow: Prove, Pause, Replay" width="100%">
</p>

<p align="center">
  <strong>A tiny, statically typed, deterministic, sandboxed language you can embed in Rust, C, C++, Zig, Go, Python, and Swift.</strong>
</p>

<p align="center">
  <a href="https://morrow-lang.org">Website</a> ·
  <a href="https://morrow-lang.org/docs.html">Docs</a> ·
  <a href="https://morrow-lang.org/config.html">Config Guide</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#standard-library">Stdlib</a> ·
  <a href="#measured-numbers">Benchmarks</a> ·
  <a href="#embedding">Embedding</a>
</p>

Most apps that embed plugins, programmable config, or agent-written rules hit an awkward trade-off. Dynamic languages like Lua or Rhai wait until runtime to catch missing fields or bad host calls. WebAssembly offers strong sandboxing, yet pulls in a multi-megabyte runtime and adds ABI friction for strings, records, and enums. Starlark is deterministic, though still untyped and tied to Python semantics.

Morrow takes another path. It compiles a small, statically typed language to 32-bit bytecode and runs it on a zero-dependency `#![no_std]` virtual machine. Embedding the VM adds **221 KiB** to a stripped Rust binary. It initializes in **20 nanoseconds**, runs a real typed JSON + SHA-256 recipe in **1.86 microseconds** (26.6x faster than Lua 5.5 and 3.0x faster than LuaJIT), and cold-starts a plugin call in **25.4 microseconds** (1.5x faster than LuaJIT).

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
morrow bindgen --lang rust --interface examples/zdeck.mr --exports examples/zdeck_completer.mr --out src/zdeck_bindings.rs
```

Projects can also place a `morrow.toml` manifest at the repo root to declare `[modules]` roots, `[libs]` host interfaces, and default `[limits]` across both the CLI and LSP. Root `pub const` values (`Unit`, `Bool`, `Int`, `Float`, `String`, and `List<String>`) are persisted in `MRBC v3` bytecode so hosts can read routing tables via `Program::pub_consts` or `morrow schema --json` without running any script code.

## Standard library

Morrow bundles eight pure, deterministic standard library modules under [`crates/morrow-std/std/`](crates/morrow-std/std/). They are compiled only on demand, dead-function pruning strips unused helpers from bytecode, and VM-only hosts carry zero `std` bytes.

- **`std.math`**: `PI`, `E`, `TAU`, `sign`, `clamp_int`, `clamp_float`, `pow`, `gcd`, `lcm`, `isqrt`, `div_floor`, `mod_floor`, and overflow-safe `checked_add`/`sub`/`mul`/`div`.
- **`std.text`**: `split_once`, `rsplit_once`, `repeat`, `pad_left`, `pad_right`, `is_ascii`, `is_ascii_digit`, `is_ascii_alpha`, `is_ascii_alnum`, `indent`, `dedent`, `truncate`, `levenshtein`.
- **`std.path`**: lexical `/`-separated `join`, `normalize`, `basename`, `dirname`, `stem`, `extension`, `with_extension`, `components`, `is_absolute`.
- **`std.encoding`**: lowercase hex (`hex_encode`, `hex_decode`, `hex_encode_str`, `hex_decode_str`) and RFC 4648 base64 (`base64_encode`, `base64_decode`, `base64_encode_str`, `base64_decode_str`) with offset-bearing `DecodeError`s.
- **`std.semver`**: SemVer 2.0 `parse`, `to_string`, `compare`, Cargo-style `satisfies` (`^`, `~`, `>=`, comma ranges), and `bump_major`/`minor`/`patch`.
- **`std.regex`**: linear-time Thompson NFA regular expressions (`validate`, `is_match`, `find`, `find_from`, `find_all`) with upfront fuel metering and zero catastrophic backtracking.
- **`std.ini`**: pure INI and `.git/config` parser (`parse`, `parse_git`, `get_last`, `get_last_sub`, `get_all`, `sections`, `keys`).
- **`std.toml`**: pure TOML 1.0 subset parser (`parse`, `get_*`, `children`) plus `to_json(text)` bridging directly into typed `parse_json()`.

Import any module with dotted paths and optional aliases: `import std.path` or `import std.math as m`.

## LSP and editor support

The `morrow` binary ships a built-in, zero-dependency Language Server (`morrow lsp`) backed by partial semantic analysis:

- **Live sandboxed tests:** embedded `test` blocks run in-process on edit and save, showing CodeLens summaries (`✓ passed · 412 fuel`) and inline assertion diagnostics.
- **Static capability hover and CodeLens:** hover any function or view export lenses to see `pure` or exact transitive `may call:` host externs.
- **Full IDE features:** quick-fix code actions from `Diagnostic::fixes`, go-to-definition, find references, rename, dot/module/enum/`import std.` completions, document symbols, inlay hints, and canonical formatting.

Editor integrations live in [`editors/`](editors/README.md):

- **VS Code:** [`editors/vscode/`](editors/vscode/README.md) (TextMate grammar + `morrow lsp` client).
- **Zed:** [`editors/zed/`](editors/zed/README.md) (Tree-sitter grammar + `morrow lsp` extension).
- **Tree-sitter:** [`editors/tree-sitter-morrow/`](editors/tree-sitter-morrow/README.md) (29 corpus tests, zero parse errors across all `crates/morrow-std/std/`, `examples/`, and `conformance/` files).
- **Neovim and Helix:** ready-to-paste snippets in [`editors/README.md`](editors/README.md).

## Measured numbers

Measurements below come from [`benchmarks/run.sh`](benchmarks/run.sh) on Linux `x86_64`, comparing Morrow `v0.3.0`, Lua `5.5.1`, LuaJIT `2.1`, and native Rust on identical workloads verified against an independent Python oracle.

### Footprint

| Artifact | Size | Notes |
| --- | ---: | --- |
| Rust host delta: VM only (`default-features = false`) | **221 KiB** | Bytecode decoder/validator, stepped VM, JSON, SHA-256, glob (smaller than `liblua.so.5.5` at 294 KiB and `libluajit` at 606 KiB) |
| Granular Cargo features | `compiler`, `stdlib`, `fmt`, `analysis`, `regex` | Pay only for what your host embeds |
| Third-party dependencies across all 12 Rust crates | **0** | Pure `core` + `alloc` in core crates |

### Latency (head-to-head median, `benchmarks/run.sh`)

| Workload | Morrow v0.3 | Lua 5.5.1 | LuaJIT 2.1 | Native Rust |
| --- | ---: | ---: | ---: | ---: |
| `cold_vm_new` (fresh sandbox state) | **0.02 us** | 7.15 us (357x slower) | 26.50 us (1,325x slower) | 0.01 us |
| `cold_plugin_call` (load + link + run) | **25.38 us** | 23.80 us | 37.78 us (1.5x slower) | 0.67 us |
| `warm_json_digest` (JSON + SHA-256) | **1.86 us** | 49.42 us (26.6x slower) | 5.57 us (3.0x slower) | 0.72 us |
| `warm_completer_50` (blocking / stepped 200-fuel) | **20.43 us** / **20.99 us** | 8.62 us | 4.90 us | 1.65 us |
| `warm_sieve_2000` (2,000-prime loop) | **296.0 us** (3.2x faster than v0.2) | 38.08 us | 1.38 us | 1.24 us |
| `warm_fib_22` (recursive calls) | **2,355 us** (2.0x faster than v0.2) | 749.8 us | 48.29 us | 37.98 us |

### Verification

- **113+ shared conformance cases** in [`conformance/`](conformance/), each verified five ways: direct VM, `.mrb` roundtrip, formatter idempotency, 7-fuel sliced parity, and deferred host replay.
- **Deterministic simulation testing (DST):** `mise run soak` completes 2,000 seeds in **~4 seconds** with zero failures across differential AST-oracle runs, fuel/memory fault injections, bytecode mutations, stepped single-instruction slices, and mid-run cancellations.
- **Cross-language FFI suite:** C99 (`-Wall -Wextra -Wpedantic -Werror`), C++20 (`g++` & `clang++`, `-fno-exceptions -fno-rtti`), Zig 0.16 (`zig build test`), Go 1.27 (`go test -race`), Python 3 (`ctypes` + `asyncio`), and Swift (`swift test`).

## How Morrow compares

| | Morrow | Lua / Luau | Starlark | Rhai | Rune | Wasm (Wasmtime) |
| --- | --- | --- | --- | --- | --- | --- |
| Static typechecking + exhaustiveness | Yes | Optional (Luau) | No | No | Partial | In guest compiler |
| Deterministic by default | Yes | No | Yes | No | No | With care |
| Exact fuel + logical memory caps | Yes | Partial | Partial | Ops limit | Partial | Fuel + linear mem |
| Resumable slices + mid-run cancel | Yes | Coroutines | No | No | Async | Epoch / async |
| Static capability audit (`reach`) | Yes | No | No | No | No | Import list only |
| Built-in `test`, `mock`, replay, LSP, bindgen | Yes | No | No | No | No | No |
| Incremental stripped binary size | **221 KiB** (VM) | 294 KiB (Lua) | ~1-3 MiB | ~400-800 KiB | ~1-2 MiB | ~5-15 MiB |
| Multi-language bindings | Rust, C, C++, Zig, Go, Python, Swift | C API | Go / Rust | Rust only | Rust only | Many |

Choose Lua for a mature ecosystem or JIT throughput in tight numeric loops. Choose Wasm when plugins must be written in Rust, C, or Go. Choose Morrow for a tiny, statically checked sandbox where startup speed, static capability checks, resumable slices, and exact replay matter.

## Embedding

### Rust (blocking, stepped, or generated bindings)

Use `morrow bindgen --lang rust --interface zdeck.mr --exports completer.mr --out src/bindings.rs` to generate typed structs, enums, `Externs`, linkers, and load-time contract verifiers, or embed directly with the `morrow` crate (choosing features like `default-features = false, features = ["compiler", "stdlib", "regex"]`):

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

### C99, C++20, Zig, Go, Python, and Swift

- **C99:** Include [`c/include/morrow.h`](c/include/morrow.h) and link `libmorrow_ffi.a` or `libmorrow_ffi.so`. See [`c/tests/smoke.c`](c/tests/smoke.c).
- **C++20:** Header-only RAII wrapper [`cpp/include/morrow.hpp`](cpp/include/morrow.hpp) ([`cpp/README.md`](cpp/README.md)), tested under `g++` and `clang++` with `-fno-exceptions -fno-rtti`.
- **Zig:** Idiomatic wrapper in [`zig/morrow.zig`](zig/morrow.zig) ([`zig/README.md`](zig/README.md)), tested with `zig build test` (Zig 0.16).
- **Go:** Idiomatic cgo package in [`go/`](go/README.md), verified under `go test -race`. Deferred host calls run in plain Go loops with zero C callback trampolines.
- **Python:** Zero-dependency `ctypes` package in [`python/`](python/README.md) with synchronous and `asyncio` deferred host call support.
- **Swift:** SwiftPM package in [`swift/`](swift/README.md) with `async throws` host calls and strict concurrency support.

## Honest v0.3 scope

Morrow stays small and predictable by leaving several features out on purpose:

- **No ambient I/O or global mutable state.** Every side effect enters through a typed `extern fn` declared in a host interface module.
- **No escaping closures or first-class function values.** Inline lambdas (`|x| expr`) work in built-in combinators and `mock` bindings. The compiler lowers them directly to flat loops with zero heap allocation.
- **No recursive or user-defined generic types yet.** Built-in generics (`List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`) and nominal records and enums cover configs and plugins. Skipping cycles avoids needing a tracing GC.
- **No JIT compiler.** Morrow uses a compact 32-bit stack interpreter. It prioritizes fast cold start, tiny binaries, and exact fuel accounting over long-running numeric kernels.

## Repository layout

- [`spec/`](spec/README.md): language grammar, type system, `MRBC` v2/v3 bytecode format, VM/limits contract, and C99 ABI spec.
- [`decisions/`](decisions/): 16 architectural decision records tracked with [vrdx](https://github.com/niklas-heer/vrdx).
- [`crates/morrow-std/std/`](crates/morrow-std/std/): pure deterministic standard library (`std.math`, `std.text`, `std.path`, `std.encoding`, `std.semver`, `std.regex`, `std.ini`, `std.toml`).
- [`site/`](site/): static website, documentation portal, and config guide published at [morrow-lang.org](https://morrow-lang.org).
- [`crates/`](crates/): 12-crate zero-dependency Rust workspace (core, bytecode, syntax, compiler, VM, std, project, embedding facade, LSP, C99 FFI, CLI, conformance).
- [`c/`](c/include/morrow.h), [`cpp/`](cpp/README.md), [`zig/`](zig/README.md), [`go/`](go/README.md), [`python/`](python/README.md), [`swift/`](swift/README.md): host language bindings.
- [`editors/`](editors/README.md): Tree-sitter grammar, VS Code extension, Zed extension, Neovim and Helix configs.
- [`conformance/`](conformance/): shared 113-case conformance suite and DST harness.
- [`examples/`](examples/README.md): runnable tour, `zdeck` shell completer plugin, and `lithra` build recipe.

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
