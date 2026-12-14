# Configuration measurements

Run from the checkout on Linux. The scripts use a temporary Cargo project and pin `stats_alloc` 0.1.10 there. The SDK has no new dependency. The baseline uses a local Git archive and the same benchmark sources. Only the checkout run includes strict workloads.

```sh
benchmarks/config/run.sh ea7e3c5
benchmarks/config/run.sh
cargo build --release
python3 benchmarks/config/startup.py target/release/morrow
uv run --no-project --with jsonschema python benchmarks/config/check_schema.py
```

The last command checks the machine schema with an independent Draft 2020-12 validator. It compares 17 inputs with strict CLI evaluation. It skips cross-field predicates that only the guest can evaluate.

For paired startup and size, extract `git archive ea7e3c5` into an empty directory. Run `cargo build --release` there and give both binary paths to `startup.py`. Use `wc -c` on both binaries and shared libraries. The script alternates order and measures launch through exit over 51 trials after four warmups.

## Reference run

The baseline was clean at `ea7e3c5e7218149f4527f753d6de7235940c85fb` (1.3.0), including recursive types, inference and sessions. The comparison used the integrated checkout, Rust 1.100.1, Linux x86-64 and an AMD Ryzen 7 PRO 7840U. Each time is a median of seven batches with allocator instrumentation. Allocation counts and cumulative allocated bytes come from a separate call. Timings on a shared laptop vary. Small differences do not establish a regression or a speedup.

| Workload | Baseline | Integrated |
| --- | ---: | ---: |
| Compile a small service | 38.0 µs | 37.7 µs |
| Fingerprint sources and load image | 5.60 µs | 5.55 µs |
| Unrelated prepared addition | 106 ns | 104 ns |
| Empty service, fresh pure call | 992 ns | 988 ns |
| Empty service, prepared call | 462 ns | 450 ns |
| Decode 1,024 workers | 304 µs | 292 µs |
| Prepared call with 1,024 workers | 144 µs | 146 µs |
| Decode 1,024 map entries | 1.23 ms | 0.242 ms |
| Decode 4,096 map entries | 16.4 ms | 1.07 ms |
| Decode 16,384 map entries | 244 ms | 4.98 ms |
| Reject a duplicate after 4,096 keys | 14.1 ms | 0.668 ms |
| CLI version | 886 µs | 882 µs |
| CLI legacy config evaluation | 1.61 ms | 1.65 ms |
| CLI bytes | 6,190,008 | 6,341,904 |
| FFI shared library bytes, workspace build | 2,968,456 | 3,009,464 |
| FFI shared library bytes, standalone build | 2,925,840 | 2,928,816 |

Cargo unifies features in the workspace build. Use `cargo build --release -p morrow-ffi` in a separate target directory to measure the standalone library without the CLI's compiler features.

The service image stayed at 1,723 bytes with SHA-256 `4ffc8749de4af5fdcf051066ad4149c135e8ecfc2862d92c6765302b32629e41`. Fuel and peak logical bytes stayed identical at every size. Zero workers used 63 fuel and 384 bytes. The counts rose to 2,063/4,480 at 64 workers and 32,063/65,920 at 1,024. The [patch fixture](../../conformance/run/typed_patch.mr) also compiled identically. Profiling its old image on both CLIs produced identical reports at 153 fuel and 880 logical bytes.

The reader checks small objects linearly and switches to an ordered key set above 16 entries. The typed decoder sorts unique map entries once. This removes two quadratic scans or shifts. At 16,384 entries allocations increased from 49,156 to 68,072 because the index copies keys. Allocated bytes dropped from 4,352,316 to 3,565,712. Linux peak RSS for the wide suite fell from 10,892 to 9,892 KiB. An experimental randomized open-addressed index took about 3.5 ms but required a custom table and a second parser loop. The ordered set keeps deterministic worst-case behavior.

## Optional costs

- In the same process, compiling with the augmented sources retained took 106 µs. With metadata it took 111 µs and 557 allocations (538,987 bytes). The source-retaining control used 540 allocations (536,268 bytes). Keep the compiled object. The augmented sources include the enabled standard library.
- One, eight and 64 writes to the same port took 0.56, 2.43 and 18.3 µs. Observing that path took 0.84, 3.50 and 24.0 µs. Eight layers at record depths four and 16 took 4.55 and 14.5 µs. Rejecting a typo took 0.66 µs and excess nesting 0.59 µs.
- Strict decoding of 1,024 workers took 329 µs and 7,190 allocations (572,803 bytes). Moving single writes inline reduced the development measurement from 9,243 allocations. For the same prepared arguments, capacity zero cost 146 µs, a hit 10.1 µs and a miss 242 µs. Misses vary the fuel limit to force a new key. Hits still compare typed arguments and copy results.
- We changed only the last of 1,024 workers at fixed limits. Calls took 146 µs uncached and 255 µs per miss against a full 64-entry cache. The test raises the weight limit to 64 MiB. It retained 25,748,416 weighted bytes. Avoid caching large one-off requests. The full host process peaked at 23,712 KiB including this test. The baseline process skips the new workloads and peaked at 6,048 KiB.
- Compiling 100 independent tiny programs took 1.49 ms. Resolving five recipes took 131 µs with capacity zero, 75.1 µs warm and 115 µs when each iteration changed the shared dependency. Three plans ran and two were reused. The graph walk, input construction, hashing and validation still run.
- For 1,024 ports, unchecked integers took 8.25 µs, 520 fuel and 16,464 logical bytes. A range precondition took 51.9 µs, 25,115 fuel and 16,560 bytes. A record with a refined field per element took 137 µs, 31,771 fuel and 49,360 bytes. The images were 561, 1,060 and 1,026 bytes respectively. The unchecked case is a cost reference only.

These measurements compare equivalent calls within Morrow. A cross-language comparison would require matching validation, isolation and output semantics. No external evaluator or package store participates.
