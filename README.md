<p align="center">
  <img src="docs/assets/header.png" alt="Morrow: Prove, Pause, Replay" width="100%">
</p>

<p align="center">
  <strong>A tiny, statically typed, deterministic, sandboxed language you can embed in Rust, C, Zig, and Go.</strong>
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#what-morrow-can-do">Capabilities</a> ·
  <a href="#measured-numbers">Benchmarks</a> ·
  <a href="#how-morrow-compares">Comparison</a> ·
  <a href="#embedding">Embedding</a> ·
  <a href="spec/README.md">Specification</a>
</p>

Most apps that embed plugins, programmable config, or agent-written rules hit an awkward trade-off. Dynamic languages like Lua or Rhai wait until runtime to catch missing fields or bad host calls. WebAssembly offers strong sandboxing, yet pulls in a multi-megabyte runtime. Passing strings, records, and enums across its ABI also adds friction. Starlark is deterministic, though still untyped and tied to Python semantics.

Morrow takes another path. It compiles a small, statically typed language to 32-bit bytecode and runs it on a zero-dependency `#![no_std]` virtual machine. Embedding the VM adds **205 KiB** to a stripped Rust binary. It initializes in **20 nanoseconds** and runs a real plugin call in **9 microseconds**.

## Prove, Pause, Replay

Morrow builds three host guarantees directly into the compiler, bytecode format, and VM:

1. **Prove before running.** Every script is typechecked and exhaustiveness-checked ahead of time. Bytecode embeds a machine-readable schema and static call-graph reachability (`morrow reach`). Hosts know which `extern fn` calls an export can invoke before running a single instruction.
2. **Pause and cancel anywhere.** Any run executes in bounded instruction slices (`start` / `resume` / `cancel`). Deferred host calls suspend the VM cleanly. An event loop, UI thread, or Go goroutine answers on its own schedule without re-entrant C callbacks.
3. **Replay bit for bit.** Scripts have zero ambient I/O, no wall-clock time, and no OS randomness. Floats are finite and normalized, and maps stay sorted. Record any production run into JSON (`morrow run --record`) and replay it offline (`morrow replay`). Replay verifies the exact value, trap, fuel, and peak memory.

## A quick taste of Morrow

Here is a real plugin excerpt from [`examples/zdeck_completer.mr`](examples/zdeck_completer.mr). It shows pipelines (`|>`), inline lambdas, `let ... else`, non-backtracking globs, record spread updates, and built-in `test` blocks with `mock`:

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

Build the standalone CLI (zero third-party Rust crates):

```sh
cargo build --release -p morrow-cli
```

Run a script, execute its embedded tests, audit its static host capabilities, and replay a recorded run:

```sh
# 1. Run a script
./target/release/morrow run examples/hello.mr
# => "Hello, 4 worlds with 112 moons! (gas giant=95, ice giant=16, rocky=1)"

# 2. Run embedded plugin tests with host mocks (no host binary needed)
./target/release/morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => test result: ok. 6 passed; 0 failed

# 3. Inspect which host externs an export can reach before running it
./target/release/morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
# => complete: zdeck.env, zdeck.git_branches, zdeck.git_remotes

# 4. Print the bytecode SHA-256, exports, externs, and nominal types (add --json for tools)
./target/release/morrow schema --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr

# 5. Record a run and verify bit-for-bit offline replay
./target/release/morrow run --record run.json examples/hello.mr
./target/release/morrow replay examples/hello.mr run.json
# => replay ok: `main` reproduced ... with 0 host call(s), fuel_used=504 mem_peak=1194
```

Other CLI subcommands cover daily editing and tooling. Use `morrow check --json` for machine-readable diagnostics, `morrow fmt` for canonical formatting, `morrow compile` for `.mrb` bytecode, and `morrow disasm` for disassembly.

## What Morrow can do

- **Typed JSON and content hashes built in.** Decode JSON into checked records, enums, lists, and maps with `text.parse_json()`. Serialize canonically with `val.to_json()`, and compute deterministic SHA-256 fingerprints with `val.digest()`.
- **Zero-allocation combinators.** Built-in list, `Option`, and `Result` combinators (`.map`, `.filter`, `.fold`, `.flat_map`, `.sort_by_key`, `.group_by`, and more) lower to flat bytecode loops. No heap closure is allocated.
- **Strict resource budgets.** Every instruction burns deterministic fuel. Allocations track exact logical memory bytes against a hard cap. A reference-counted copy-on-write arena avoids stop-the-world GC pauses.
- **Pure `#![no_std]` core.** The five core crates (`morrow-core`, `morrow-bytecode`, `morrow-syntax`, `morrow-compiler`, `morrow-vm`) depend only on `core` and `alloc`. Zero third-party crates are pulled in.
- **Stable C99 ABI plus Zig and Go bindings.** Embed via [`c/include/morrow.h`](c/include/morrow.h), [`zig/morrow.zig`](zig/morrow.zig), or [`go/`](go/README.md). Deferred host calls let Go and Zig answer host requests in native loops without C callback trampolines.

## Measured numbers

Measurements below were taken on Linux `x86_64` with `rustc 1.100.1`. Binary sizes use `--profile size` (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`). Latencies use `--release` over 2,000 warmed iterations.

### Footprint

| Artifact | Size | Notes |
| --- | ---: | --- |
| Rust host delta: VM only (`default-features = false`) | **+205 KiB** | Bytecode decoder/validator, stepped VM, JSON, SHA-256, glob |
| Rust host delta: VM + full compiler + formatter | **+479 KiB** | Includes lexer, parser, typechecker, emitter, formatter |
| `libmorrow_ffi.so` (VM only, incl. Rust `std`) | **635 KiB** | Stripped C99 shared library |
| Standalone `morrow` CLI binary (incl. Rust `std`) | **917 KiB** | Full toolchain in one binary |
| Third-party dependencies across all 9 crates | **0** | Pure Rust `core` + `alloc` in core crates |

### Latency (release build)

| Operation | p50 | p95 | Workload |
| --- | ---: | ---: | --- |
| `Vm::new()` | **0.02 us** | 0.02 us | Empty VM instance |
| Decode + validate `.mrb` bytecode | **16.2 us** | 19.8 us | `zdeck_completer.mrb` (10.1 KiB) |
| Cold load + link + call | **28.5 us** | 35.8 us | `zdeck` `complete("git switch")` |
| Warm call (blocking) | **9.1 us** | 9.3 us | `zdeck` `complete` (588 fuel, 1,506 B peak) |
| Warm stepped call (`slice = 200`, deferred host) | **9.2 us** | 9.5 us | Same call, +0.11 us overhead |
| Warm call with typed JSON + SHA-256 `digest()` | **11.6 us** | 11.9 us | `lithra_package.mr` (562 fuel, 1,891 B peak) |
| Run 6 embedded `test` blocks with `mock`s | **37.1 us** | 44.7 us | `zdeck_completer.mr` |
| Compile 2 modules from source + validate | **522.8 us** | 595.9 us | `zdeck.mr` + `zdeck_completer.mr` |

### Verification

- **108 shared conformance cases** in [`conformance/`](conformance/). Each case runs five ways: direct VM, `.mrb` roundtrip, formatter idempotency, 7-fuel sliced parity, and deferred host replay.
- **Deterministic simulation testing (DST):** `mise run soak` completes 2,000 seeds in **5.3 seconds** with zero failures. It covers 8,696 differential AST-oracle runs, 4,696 fuel/memory fault injections, and 2,000 bytecode mutations. It also checks 4,000 stepped programs across 2.73M single-instruction slices and 3,510 mid-run cancellations.
- **Cross-language FFI suite:** strict C99 (`-Wall -Wextra -Wpedantic -Werror`, ASan/LSan) passes alongside Zig 0.16 (`zig build test`) and Go 1.27 (`go test -race`, `go vet`).

## How Morrow compares

| | Morrow | Lua / Luau | Starlark | Rhai | Rune | Wasm (Wasmtime) |
| --- | --- | --- | --- | --- | --- | --- |
| Static typechecking + exhaustiveness | Yes | Optional (Luau) | No | No | Partial | In guest compiler |
| Deterministic by default | Yes | No | Yes | No | No | With care |
| Exact fuel + logical memory caps | Yes | Partial | Partial | Ops limit | Partial | Fuel + linear mem |
| Resumable slices + mid-run cancel | Yes | Coroutines | No | No | Async | Epoch / async |
| Static capability audit (`reach`) | Yes | No | No | No | No | Import list only |
| Built-in `test` + `mock` + replay | Yes | No | No | No | No | No |
| Incremental stripped binary size | **~205 KiB** (VM) | ~250 KiB (Lua) | ~1-3 MiB | ~400-800 KiB | ~1-2 MiB | ~5-15 MiB |
| Multi-language C99 / Zig / Go | Yes | Yes (C API) | Go / Rust | Rust only | Rust only | Yes |

Choose Lua for a mature ecosystem or JIT throughput in tight numeric loops. Choose Wasm when plugins must be written in Rust, C, or Go. Choose Morrow for a tiny, statically checked sandbox where startup speed, static capability checks, resumable slices, and exact replay matter.

## Embedding

### Rust (blocking or stepped)

```rust
use morrow::{CompileLimits, HostValue, IntoValue, Limits, Linker, SourceSet, Step, Vm, compile};

let mut sources = SourceSet::new();
sources.add("zdeck", include_str!("examples/zdeck.mr")).unwrap();
sources.add("main", include_str!("examples/zdeck_completer.mr")).unwrap();
let program = compile(&sources, "main", &CompileLimits::default()).unwrap();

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

### C99, Zig, and Go

- **C99:** Include [`c/include/morrow.h`](c/include/morrow.h) and link `libmorrow_ffi.a` or `libmorrow_ffi.so`. See [`c/tests/smoke.c`](c/tests/smoke.c) for blocking calls, stepped runs, schema inspection, and traps.
- **Zig:** Idiomatic wrapper in [`zig/morrow.zig`](zig/morrow.zig) and [`zig/README.md`](zig/README.md), tested with `zig build test` (Zig 0.16).
- **Go:** Idiomatic cgo package in [`go/`](go/README.md), verified under `go test -race`. Deferred host calls run in plain Go loops with zero C callback trampolines.

## Honest v0.2 scope

Morrow stays small and predictable by leaving several features out on purpose:

- **No ambient I/O or global mutable state.** Every side effect enters through a typed `extern fn` declared in a host interface module.
- **No escaping closures or first-class function values.** Inline lambdas (`|x| expr`) work in built-in combinators and `mock` bindings. The compiler lowers them directly to flat loops with zero heap allocation.
- **No recursive or user-defined generic types yet.** Built-in generics (`List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`) and nominal records and enums cover configs and plugins. Skipping cycles avoids needing a tracing GC.
- **No JIT compiler.** Morrow uses a compact 32-bit stack interpreter. It prioritizes fast cold start, tiny binaries, and exact fuel accounting over long-running numeric kernels.

## Repository layout

- [`spec/`](spec/README.md): language grammar, type system, `MRBC` v2 bytecode format, VM/limits contract, and C99 ABI spec.
- [`decisions/`](decisions/): 10 architectural decision records tracked with [vrdx](https://github.com/niklas-heer/vrdx).
- **Repository crates:** [`crates/`](crates/) holds the nine-crate pure-Rust workspace (core, bytecode, syntax, compiler, VM, embedding facade, C99 FFI, CLI, and conformance).
- [`c/`](c/include/morrow.h), [`zig/`](zig/README.md), [`go/`](go/README.md): C99 ABI header, Zig wrapper, and Go cgo package.
- [`conformance/`](conformance/): shared 108-case conformance suite and DST harness.
- [`examples/`](examples/README.md): runnable tour, `zdeck` shell completer plugin, and `lithra` build recipe.

## Development

Run the full verification suite (decisions, formatting, strict Clippy, `no_std` check, nextest, doctests, C99/Zig/Go FFI tests):

```sh
mise run check
mise run test-ffi
mise run soak
```

The earlier standalone native/actor compiler prototype is archived at [morrow-lang/morrow-native](https://github.com/morrow-lang/morrow-native).

## License

MIT. See [LICENSE](LICENSE).
