# Morrow benchmarks

This suite compares Morrow 0.2.0 with Lua 5.5.1, LuaJIT 2.1, and plain Rust on six small workloads that an embedding host cares about: creating a sandbox, running a plugin cold, running it warm, and two pure compute loops. It also compares binary footprint.

Every engine runs the same algorithm on the same input and must produce the same output. A run fails if any engine disagrees with an independent Python oracle.

## Summary

- **Sandbox creation:** Morrow's `Vm::new()` costs about 20 ns, at the clock's resolution. A minimal Lua 5.5 sandbox costs about 7 µs and LuaJIT about 25 µs.
- **Plugins:** Lua 5.5 runs the completion plugin about 1.7× faster cold and 4× faster warm. LuaJIT is faster again when warm. Morrow's stepped API, which yields to the host every 200 fuel units, adds about 14% to the warm call.
- **Pure compute:** Morrow's interpreter is much slower on tight loops and calls. Lua 5.5 is about 25× faster on the sieve and 6× faster on recursive `fib`. LuaJIT is faster still.
- **JSON and SHA-256:** Morrow is about 25× faster than Lua 5.5 and 2.7× faster than LuaJIT, because JSON and SHA-256 are native built-ins while standard Lua must do both in pure Lua.
- **Footprint:** the Morrow VM without its compiler adds 210 KiB to a stripped Rust binary, less than the 294 KiB `liblua.so.5.5`. With the compiler and standard library it adds 634 KiB, about the size of `libluajit-5.1.so`.

The exact numbers from the last run are under [Results](#results).

## How to run

```sh
benchmarks/run.sh
```

The script builds everything, runs each engine pinned to one CPU core, verifies all outputs, writes [`results.json`](results.json), and rewrites the results table below. It needs `cargo`, a C compiler, `python3`, and the Lua 5.5 and LuaJIT development headers and shared libraries. The defaults match Arch Linux paths (`/usr/include`, `/usr/include/luajit-2.1`, `/usr/lib`); override them with the `LUA_*` and `LUAJIT_*` variables documented at the top of `run.sh`. Set `BENCH_CPU=none` to skip CPU pinning.

## Results

<!-- results:start -->
| Workload (p50 / p95 µs) | Morrow 0.2 | Morrow stepped | Lua 5.5.1 | LuaJIT 2.1 | Native Rust | Morrow ÷ Lua 5.5 (p50) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold_vm_new` | 0.03 / 0.03 | – | 7.18 / 7.36 | 25.19 / 28.50 | n/a | 0.004× |
| `cold_plugin_call` | 41.51 / 49.44 | – | 23.86 / 25.12 | 35.83 / 39.15 | 0.33 / 0.34 | 1.74× |
| `warm_completer_50` | 35.78 / 37.95 | 41.03 / 42.37 | 8.79 / 12.95 | 4.78 / 9.48 | 0.33 / 0.47 | 4.07× |
| `warm_json_digest` | 2.02 / 2.09 | – | 50.69 / 55.49 | 5.48 / 11.53 | 0.90 / 0.94 | 0.040× |
| `warm_sieve_2000` | 950.42 / 977.96 | – | 38.33 / 39.49 | 5.84 / 8.26 | 1.85 / 1.86 | 24.79× |
| `warm_fib_22` | 4738.59 / 4976.28 | – | 753.20 / 776.66 | 87.69 / 110.96 | 30.44 / 34.12 | 6.29× |

| Footprint | Bytes |
| --- | ---: |
| Morrow VM only (`default-features = false`), binary delta | 210 KiB (215,304 B) |
| Morrow full (compiler + std), binary delta | 634 KiB (649,032 B) |
| `liblua.so.5.5` (stripped shared library) | 294 KiB (301,000 B) |
| `libluajit-5.1.so` (stripped shared library) | 606 KiB (620,792 B) |

Measured 2026-12-07T02:58:58+00:00 on AMD Ryzen 7 PRO 7840U w/ Radeon 780M Graphics, Omarchy, kernel 7.3.6-11-omarchy, governor `performance`, pinned with `taskset -c 2`; rustc 1.100.1 (20ddd0171 2026-11-25); cc (GCC) 16.2.1 20260810.
<!-- results:end -->

Each cell is the median (p50) and 95th percentile (p95) of individually timed iterations, in microseconds. Lower is better. "n/a" means the operation has no equivalent for that engine.

## Workloads

| Workload | What runs in the timed region | Iterations |
| --- | --- | ---: |
| `cold_vm_new` | Create and drop one sandbox. Morrow: `Vm::new()`. Lua and LuaJIT: `luaL_newstate()`, open `base`, `string`, `table`, `math`, remove `dofile`, `loadfile`, and `load`, then `lua_close()`. | 2,000 |
| `cold_plugin_call` | One completion request in a brand-new sandbox. Morrow: `load_program(mrbc)`, `linker.instantiate`, `Vm::new()`, `call("complete")`. Lua: new sandbox, register `git_branches`, `luaL_loadbuffer` of the precompiled chunk, run it, call `complete`, copy the result out, `lua_close()`. Rust: one function call. | 500 |
| `warm_completer_50` | The same completion request on a sandbox that is already loaded. | 2,000 |
| `warm_json_digest` | Parse a JSON build config, double `jobs`, add `"static"` to `features` when `musl` is true, serialize canonical JSON, and return its SHA-256 hex digest. | 500 |
| `warm_sieve_2000` | Sieve of Eratosthenes up to 2,000. Returns 303. | 2,000 |
| `warm_fib_22` | Naive recursive `fib(22)`: 57,313 calls, maximum call depth 22. Returns 17,711. | 500 |

The completion plugin ([`completer.mr`](scripts/completer.mr), [`completer.lua`](scripts/completer.lua), `native::complete` in [`src/native.rs`](src/native.rs)) gets 50 branch names from the host through `git_branches()`. It keeps branches that match the typed prefix `f` (Morrow glob `f**`, Lua `^f`, Rust `starts_with`) plus the pinned default branch `main`. It gives `main` weight 1000 and every other branch `100 - length`, sorts by weight (highest first, ties by name), and returns the top 12 names. The branch list is [`scripts/branches.txt`](scripts/branches.txt).

`morrow_stepped` is the same Morrow completion run through the stepped API: `git_branches` is a deferred host call that the host answers with `Instance::provide`, and the VM yields back to the host every 200 fuel units.

## Method

- **Separate processes.** Each engine is its own binary (`bench_morrow`, `bench_rust`, `bench_lua55`, `bench_luajit`), so the two Lua ABIs never share a symbol namespace. [`c/bench_lua.c`](c/bench_lua.c) is compiled twice: against `/usr/include` with `-llua` and against `/usr/include/luajit-2.1` with `-lluajit-5.1 -DBENCH_LUAJIT`.
- **Same timing protocol.** Every measurement runs 100 untimed warmup iterations, then times each iteration on its own with `clock_gettime(CLOCK_MONOTONIC)` (C) or `std::time::Instant` (Rust). p50 and p95 use the nearest-rank method. `results.json` also has min and mean.
- **Output checks outside the clock.** Each iteration's result is turned into a string after the clock stops. It must equal the first iteration's string, and `run.sh` checks every engine against an oracle written in Python.
- **Results leave the VM.** Lua results are copied out of the state inside the timed region, as a host would before using them. Morrow returns a `HostValue`, and Rust returns owned `String`s.
- **Precompiled scripts.** Compilation is never timed. Morrow scripts are compiled and encoded to MRBC bytecode at startup. Lua scripts are loaded once and saved with `lua_dump` at startup, and the timed code loads the binary chunk.
- **Host input.** Morrow and Lua receive the 50 branch names from a host function on every call, which copies the strings into the VM. Native Rust borrows a `&[&str]`, so it pays no copy.
- **Morrow limits.** Morrow always meters fuel, memory, and call depth. The benchmark uses 100,000,000 fuel, 64 MiB of memory, and depth 64 so no workload hits a limit. The default 100,000 fuel would stop the sieve, which uses about 118,000. Lua and LuaJIT run without an instruction-count hook, so they pay no metering cost.
- **LuaJIT JIT.** LuaJIT only turns its JIT compiler on when `luaopen_jit` runs, so the LuaJIT sandbox opens `jit` (and `bit`, needed for SHA-256) and then removes the `jit` global. Without `luaopen_jit`, LuaJIT runs `fib(22)` about 5× slower on this machine. This adds to LuaJIT's `cold_vm_new` time.
- **Build settings.** Morrow and native Rust share one release profile: `opt-level = 3`, fat LTO, one codegen unit. The Lua harness is built with `-O2`. Lua and LuaJIT themselves are the distribution's prebuilt shared libraries.
- **Footprint.** Three tiny standalone crates in [`footprint/`](footprint/) are built with the root workspace's `size` profile (`opt-level = "z"`, fat LTO, `panic = "abort"`, stripped). `baseline` reads a file and prints a line. `vm` adds Morrow without the compiler (`default-features = false`) and runs precompiled `fib.mrb`. `full` adds the default features and compiles `fib.mr` from source. The table shows each Morrow binary minus the baseline. Lua and LuaJIT sizes are the stripped distribution shared libraries, which include the parser and every standard library.

## Caveats

- **JSON and SHA-256 are not like for like.** Standard Lua has no JSON or SHA-256 without native C modules. The Lua side uses a pure-Lua JSON parser ([`json_digest.lua`](scripts/json_digest.lua)) and pure-Lua SHA-256 ([`sha256_lua55.lua`](scripts/sha256_lua55.lua) with 5.5 integer operators, [`sha256_luajit.lua`](scripts/sha256_luajit.lua) with the `bit` library). Morrow uses its built-in typed `parse_json()`, `digest()` (SHA-256 of `to_json()`), and native Rust. The native Rust side uses a hand-written parser and Morrow's `morrow_core::sha256::sha256_hex`. This row shows what each engine offers a script author out of the box, not raw interpreter speed.
- **Clock resolution.** One timer read costs about 20 ns here. Times below roughly 0.05 µs, such as Morrow's `cold_vm_new`, mostly measure the clock.
- **One machine.** The numbers come from one laptop CPU with frequency scaling on. Pinning to one core reduces noise, but p95 values still move between runs. Compare ratios, not absolute times.
- **Different sandboxes.** A Morrow VM is sandboxed by construction and enforces fuel, memory, and depth limits. The Lua sandbox here only limits which libraries are reachable. It does not limit instructions or memory.

## Files

| Path | Purpose |
| --- | --- |
| `run.sh` | Builds, runs, verifies, writes `results.json`, and updates this README. |
| `src/lib.rs` | Shared Rust timing, statistics, and JSON report code. |
| `src/native.rs` | Native Rust workloads. |
| `src/bin/bench_morrow.rs`, `src/bin/bench_rust.rs` | Morrow and native Rust engine binaries. |
| `c/bench_lua.c` | Lua 5.5 and LuaJIT engine binary. |
| `scripts/*.mr`, `scripts/*.lua` | Workload scripts. |
| `scripts/branches.txt`, `scripts/config.json` | Shared inputs. |
| `footprint/` | Binary size probes. |
| `results.json` | Results of the last run, including machine details. |

This crate is not part of the root Cargo workspace, so the Morrow crates keep zero external dependencies. It uses no crates.io dependencies itself.