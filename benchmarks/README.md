# Morrow benchmarks

See [Performance since Morrow 1.4.0](config/performance.md) for paired compiler, VM, configuration and CLI measurements.

See the [Zeile plugin workload](zeile.md) for a separate check of editor behavior, fuel and peak memory.

This suite compares Morrow with Lua 5.5.1, LuaJIT 2.1, Rhai, and native Rust on six workloads. It measures sandbox creation, cold and warm plugin calls, a JSON digest, and two compute workloads. It also measures binary footprint.

Every engine runs the same algorithm on the same input. A run fails if any applicable workload disagrees with the independent Python oracle.

## How to run

```sh
benchmarks/run.sh
```

The script builds everything, runs each engine pinned to one CPU core, verifies all outputs, writes [`results.json`](results.json), and rewrites the results table below. It needs `cargo`, a C compiler, Python 3.11 or later, and the Lua 5.5 and LuaJIT development headers and shared libraries. The defaults match Arch Linux paths (`/usr/include`, `/usr/include/luajit-2.1`, `/usr/lib`). Override them with the `LUA_*` and `LUAJIT_*` variables documented at the top of `run.sh`. Set `BENCH_CPU=none` to skip CPU pinning.

## Results

<!-- results:start -->
| Workload (p50 / p95 µs) | Morrow 1.4.1 | Morrow stepped | Lua 5.5.1 | LuaJIT 2.1 | Rhai 1.27.0 | Native Rust | Morrow ÷ Lua 5.5 (p50) | Morrow ÷ Rhai (p50) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold_vm_new` | 0.02 / 0.02 | – | 7.16 / 7.41 | 28.15 / 33.89 | 74.34 / 83.34 | n/a | – | – |
| `cold_plugin_call` | 17.14 / 18.10 | – | 21.99 / 25.40 | 41.68 / 47.14 | 191.56 / 209.76 | 0.34 / 0.35 | 0.78× | 0.089× |
| `warm_completer_50` | 10.15 / 10.48 | 10.39 / 10.77 | 8.81 / 13.06 | 5.37 / 11.10 | 89.40 / 116.77 | 0.34 / 0.35 | 1.15× | 0.11× |
| `warm_json_digest` | 1.82 / 1.87 | – | 51.31 / 56.20 | 6.15 / 46.70 | 5.03 / 5.16 | 0.92 / 0.98 | 0.036× | 0.36× |
| `warm_sieve_2000` | 13.65 / 13.74 | – | 39.30 / 43.51 | 6.38 / 9.23 | 1522.67 / 2223.38 | 2.03 / 2.04 | 0.35× | 0.009× |
| `warm_fib_22` | 811.09 / 824.61 | – | 771.33 / 812.83 | 93.11 / 97.98 | 21499.99 / 33802.06 | 39.30 / 43.75 | 1.05× | 0.038× |

| Footprint | Bytes |
| --- | ---: |
| Morrow VM only (`default-features = false`), binary delta | 302 KiB (309,432 B) |
| Morrow full (compiler + std), binary delta | 1712 KiB (1,752,824 B) |
| Rhai (default features), binary delta | 1585 KiB (1,622,576 B) |
| `liblua.so.5.5` (stripped shared library) | 294 KiB (301,000 B) |
| `libluajit-5.1.so` (stripped shared library) | 606 KiB (620,792 B) |

Measured 2026-12-14T11:39:36+00:00 on AMD Ryzen 7 PRO 7840U w/ Radeon 780M Graphics, Omarchy, kernel 7.3.6-17-omarchy, governor `performance`, pinned with `taskset -c 2`; rustc 1.100.1 (20ddd0171 2026-11-25); cc (GCC) 16.2.1 20260810.
<!-- results:end -->

We omit ratios for empty VM creation. Morrow approaches the clock resolution, and the Lua timings include opening libraries and closing the state. Use `cold_plugin_call` for the first request.

Each cell is the median (p50) and 95th percentile (p95) of individually timed iterations, in microseconds. Lower is better. "n/a" means the operation has no equivalent for that engine.

## Workloads

| Workload | What runs in the timed region | Iterations |
| --- | --- | ---: |
| `cold_vm_new` | Create one sandbox. Morrow uses `Vm::new()`. Rhai uses `Engine::new()` and disables disk module resolution. Lua and LuaJIT create a state, open `base`, `string`, `table`, and `math`, remove `dofile`, `loadfile`, and `load`, then close the state. The Rust harness drops the engine after timing. | 2,000 |
| `cold_plugin_call` | One completion request in a brand-new sandbox. Morrow: `load_program(mrbc)`, `linker.instantiate`, `Vm::new()`, `call("complete")`. Lua: new sandbox, register `git_branches`, `luaL_loadbuffer` of the precompiled chunk, run it, call `complete`, copy the result out, `lua_close()`. Rhai creates an engine, registers `git_branches`, and calls `complete` from the shared AST. Native Rust calls one function. | 500 |
| `warm_completer_50` | The same completion request on a sandbox that is already loaded. | 2,000 |
| `warm_json_digest` | Parse a JSON build config, double `jobs`, add `"static"` to `features` when `musl` is true, serialize canonical JSON, and return its SHA-256 hex digest. | 500 |
| `warm_sieve_2000` | Sieve of Eratosthenes up to 2,000. Returns 303. | 2,000 |
| `warm_fib_22` | Naive recursive `fib(22)`: 57,313 calls, maximum call depth 22. Returns 17,711. | 500 |

The completion plugin ([`completer.mr`](scripts/completer.mr), [`completer.lua`](scripts/completer.lua), [`completer.rhai`](scripts/completer.rhai), `native::complete` in [`src/native.rs`](src/native.rs)) gets 50 branch names from the host through `git_branches()`. It keeps branches that match the typed prefix `f` (Morrow glob `f**`, Lua `^f`, Rust `starts_with`) plus the pinned default branch `main`. It gives `main` weight 1000 and every other branch `100 - length`, sorts by weight (highest first, ties by name), and returns the top 12 names. The branch list is [`scripts/branches.txt`](scripts/branches.txt).

`morrow_stepped` is the same Morrow completion run through the stepped API: `git_branches` is a deferred host call that the host answers with `Instance::provide`, and the VM yields back to the host every 200 fuel units.

## Method

- **Separate processes.** Each engine is its own binary (`bench_morrow`, `bench_rhai`, `bench_rust`, `bench_lua55`, `bench_luajit`), so the two Lua ABIs never share a symbol namespace. [`c/bench_lua.c`](c/bench_lua.c) is compiled twice: against `/usr/include` with `-llua` and against `/usr/include/luajit-2.1` with `-lluajit-5.1 -DBENCH_LUAJIT`.
- **Same timing protocol.** Every measurement runs 100 untimed warmup iterations, then times each iteration on its own with `clock_gettime(CLOCK_MONOTONIC)` (C) or `std::time::Instant` (Rust). p50 and p95 use the nearest-rank method. `results.json` also has min and mean.
- **Output checks outside the clock.** Each iteration's result is turned into a string after the clock stops. It must equal the first iteration's string, and `run.sh` checks every engine against an oracle written in Python.
- **Results leave the VM.** Lua results are copied out of the state inside the timed region, as a host would before using them. Morrow returns a `HostValue`, Rhai returns owned host values, and native Rust returns owned `String`s.
- **Precompiled scripts.** Compilation is never timed. Morrow scripts are compiled and encoded to MRBC bytecode at startup. Lua scripts are loaded once and saved with `lua_dump` at startup, and the timed code loads the binary chunk. Rhai compiles each script once and passes its reusable AST directly to the new or existing engine.
- **Host input.** Morrow, Lua, and Rhai receive the branches from a host function on every call. Rhai clones a prebuilt array of reference-counted strings. Native Rust borrows a slice of string references.
- **Morrow limits.** Morrow always meters fuel, memory, and call depth. The benchmark uses 100,000,000 fuel, 64 MiB of memory, and depth 64 so no workload hits a limit. The default 100,000 fuel would stop the sieve, which uses about 118,000. Lua and LuaJIT run without an instruction-count hook. Rhai uses its default engine limits without configuring an operations limit.
- **LuaJIT JIT.** LuaJIT only turns its JIT compiler on when `luaopen_jit` runs, so the LuaJIT sandbox opens `jit` (and `bit`, needed for SHA-256) and then removes the `jit` global. Without `luaopen_jit`, LuaJIT runs `fib(22)` about 5× slower on this machine. This adds to LuaJIT's `cold_vm_new` time.
- **Build settings.** Morrow, Rhai, and native Rust share a release profile with `opt-level = 3`, fat LTO, and one codegen unit. Rhai uses its default features and AST interpreter. The Lua harness is built with `-O2`. Lua and LuaJIT themselves are the distribution's prebuilt shared libraries.
- **Footprint.** Three tiny standalone crates in [`footprint/`](footprint/) are built with the root workspace's `size` profile (`opt-level = "z"`, fat LTO, `panic = "abort"`, stripped). `baseline` reads a file and prints a line. `vm` adds Morrow without the compiler (`default-features = false`) and runs precompiled `fib.mrb`. `full` adds the default features and compiles `fib.mr` from source. The Rhai probe uses the same profile to compile and run `fib.rhai`. Each binary delta subtracts the same Rust host baseline. Lua and LuaJIT sizes are the stripped distribution shared libraries, which include the parser and every standard library.

## Caveats

- **JSON and SHA-256.** Morrow uses its typed JSON codec and built-in SHA-256. Rhai uses its built-in JSON parser and a Rust callback to write the fields in the oracle's order and compute SHA-256. Lua uses its own [JSON parser](scripts/json_digest.lua) and pure Lua SHA-256 ([Lua 5.5](scripts/sha256_lua55.lua), [LuaJIT](scripts/sha256_luajit.lua)). Native Rust uses a hand-written parser and the same Rust SHA-256 routine as Morrow and Rhai.
- **Clock resolution.** One timer read costs about 20 ns here. Times below roughly 0.05 µs, such as Morrow's `cold_vm_new`, mostly measure the clock.
- **One machine.** The numbers come from one laptop CPU with frequency scaling on. Pinning to one core reduces noise, but p95 values still move between runs. Ratios compare engines on this machine.
- **Different sandboxes.** A Morrow VM is sandboxed by construction and enforces fuel, memory, and depth limits. The Lua sandbox here only limits which libraries are reachable. The Rhai setup replaces the file module resolver with one that refuses module loads.

## Files

| Path | Purpose |
| --- | --- |
| `run.sh` | Builds, runs, verifies, writes `results.json`, and updates this README. |
| `src/lib.rs` | Shared Rust timing, statistics, and JSON report code. |
| `src/native.rs` | Native Rust workloads. |
| `src/bin/bench_morrow.rs`, `src/bin/bench_rhai.rs`, `src/bin/bench_rust.rs` | Morrow, Rhai, and native Rust engine binaries. |
| `c/bench_lua.c` | Lua 5.5 and LuaJIT engine binary. |
| `scripts/*.mr`, `scripts/*.lua`, `scripts/*.rhai` | Workload scripts. |
| `scripts/branches.txt`, `scripts/config.json` | Shared inputs. |
| `footprint/`, `src/bin/footprint_rhai.rs` | Binary size probes. |
| `results.json` | Results of the last run, including machine details. |

The Rhai dependency lives in this standalone benchmark project. The root Cargo workspace keeps zero third-party dependencies.