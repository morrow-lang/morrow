# Configuration measurements

See [Performance since Morrow 1.4.0](performance.md) for paired compiler, VM, configuration and CLI measurements.

Run from the checkout on Linux. The scripts use a temporary Cargo project and pin `stats_alloc` 0.1.10 there. The SDK has no new dependency. The baseline uses a local Git archive and the same benchmark sources. Pass `strict` after a revision that already supports strict inputs to include those workloads. The checkout includes them by default.

```sh
benchmarks/config/run.sh ea7e3c5
benchmarks/config/run.sh
cargo build --release
python3 benchmarks/config/startup.py target/release/morrow
uv run --no-project --with jsonschema python benchmarks/config/check_schema.py
```

The last command checks the machine schema with an independent Draft 2020-12 validator. It compares 21 complete machine inputs and 11 production patch inputs with strict CLI evaluation. It skips cross-field predicates that only the guest can evaluate.

For paired startup and size, extract `git archive ea7e3c5` into an empty directory. Run `cargo build --release` there and give both binary paths to `startup.py`. Use `wc -c` on both binaries and shared libraries. The script alternates order and measures launch through exit over 51 trials after four warmups.

## Release check for 1.4.0

This comparison isolates the changes since `93e8e76`, which already had patches and strict layers. For the original 1.3.0 baseline, see the next section. Reproduce the release check on Linux with a free CPU in place of CPU 2.

```sh
CONFIG_BENCH_OUT=target/v14base benchmarks/config/run.sh 93e8e76 strict
CONFIG_BENCH_OUT=target/v14now benchmarks/config/run.sh
for round in 1 2 3 4 5; do
    for build in base now; do
        taskset -c 2 "target/v14$build/config-host" >"target/$build.$round"
    done
done
```

On the same Ryzen 7 PRO 7840U, the median of five runs per build gave these results. Each run takes the median of seven batches. Other builds ran on the machine, so small differences are inconclusive.

| Workload | `93e8e76` | 1.4.0 candidate |
| --- | ---: | ---: |
| Compile a small service | 42.39 µs | 44.95 µs |
| Compile with configuration metadata | 45.27 µs | 47.71 µs |
| Unrelated prepared addition | 108 ns | 110 ns |
| Prepared evaluation of 1,024 workers | 151.64 µs | 152.62 µs |
| Compose 64 layers | 19.02 µs | 19.11 µs |
| Compose 64 layers and track one input | 26.55 µs | 27.02 µs |
| Compare plans with 1,024 workers | 1.880 ms | 1.891 ms |
| Peak RSS of the whole benchmark | 24,256 KiB | 24,220 KiB |

Both compilers produced the same 1,723-byte image (SHA-256 `4ffc8749de4af5fdcf051066ad4149c135e8ecfc2862d92c6765302b32629e41`). Both prepared runs used 32,063 fuel, 65,920 logical peak bytes, 1,029 allocations and 73,808 allocated bytes for 1,024 workers. The browser build grew from 792,079 to 862,789 bytes compressed with gzip as it gained strict configuration support. The VM-only build does not link that code.

## Original strict configuration run at `5e5ec23`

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

## Optional costs at `5e5ec23`

- In the same process, compiling with the augmented sources retained took 106 µs. With metadata it took 111 µs and 557 allocations (538,987 bytes). The source-retaining control used 540 allocations (536,268 bytes). Keep the compiled object. The augmented sources include the enabled standard library.
- One, eight and 64 writes to the same port took 0.56, 2.43 and 18.3 µs. Observing that path took 0.84, 3.50 and 24.0 µs. Eight layers at record depths four and 16 took 4.55 and 14.5 µs. Rejecting a typo took 0.66 µs and excess nesting 0.59 µs.
- Strict decoding of 1,024 workers took 329 µs and 7,190 allocations (572,803 bytes). Moving single writes inline reduced the development measurement from 9,243 allocations. For the same prepared arguments, capacity zero cost 146 µs, a hit 10.1 µs and a miss 242 µs. Misses vary the fuel limit to force a new key. Hits still compare typed arguments and copy results.
- We changed only the last of 1,024 workers at fixed limits. Calls took 146 µs uncached and 255 µs per miss against a full 64-entry cache. The test raises the weight limit to 64 MiB. It retained 25,748,416 weighted bytes. Avoid caching large one-off requests. The full host process peaked at 23,712 KiB including this test. The baseline process skips the new workloads and peaked at 6,048 KiB.
- Compiling 100 independent tiny programs took 1.49 ms. Resolving five recipes took 131 µs with capacity zero, 75.1 µs warm and 115 µs when each iteration changed the shared dependency. Three plans ran and two were reused. The graph walk, input construction, hashing and validation still run.
- For 1,024 ports, unchecked integers took 8.25 µs, 520 fuel and 16,464 logical bytes. A range precondition took 51.9 µs, 25,115 fuel and 16,560 bytes. A record with a refined field per element took 137 µs, 31,771 fuel and 49,360 bytes. The images were 561, 1,060 and 1,026 bytes respectively. The unchecked case is a cost reference only.

## Native patch and refinement run at `81edc67`

The follow-up compares the same service before and after the language extensions. Use the same host checkout for both commands. For startup, build the CLI with `cargo build --release --locked -p morrow-lang-cli` in each tree and pass the two executables to `startup.py`. The reference run used CPUs 2 through 5 for host measurements and CPU 2 for the paired CLI launches.

```sh
taskset -c 2,3,4,5 benchmarks/config/run.sh 5e5ec23
taskset -c 2,3,4,5 benchmarks/config/run.sh
taskset -c 2 python3 benchmarks/config/startup.py target/before-native target/release/morrow
```

| Existing workload | Before | After |
| --- | ---: | ---: |
| Compile service | 38.60 µs | 39.21 µs |
| Fingerprint and load | 5.59 µs | 5.60 µs |
| Prepared addition | 106 ns | 109 ns |
| Prepared empty service | 464 ns | 461 ns |
| Prepared service with 1,024 workers | 145.48 µs | 145.99 µs |
| Decode 16,384 map entries | 5.06 ms | 4.92 ms |
| CLI `--version` | 602 µs | 617 µs |
| CLI evaluate existing typed patch | 1.157 ms | 1.216 ms |
| Release CLI bytes | 6,341,904 | 6,579,000 |
| Standalone shared library bytes, default features | 2,928,816 | 3,100,528 |

The service compiled to the same 1,723 bytes and hash shown above. The large call used 32,063 fuel, 65,920 peak logical bytes and 1,029 allocations totaling 73,808 bytes in both builds. Small timing differences varied between runs. The CLI grew by 237,096 bytes. The new standalone library with `--features config` measured 3,393,088 bytes and the image-only build with `--no-default-features` measured 1,178,280. The wide decoder process peaked at 9,732 and 10,156 KiB respectively. The full host run including the deliberately large result cache peaked at 24,304 KiB.

### Checked data and edits

| Prepared call | Time | Fuel | Logical peak | Allocations | Image |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1,024 unchecked integers | 7.51 µs | 520 | 16,464 B | 2 | 561 B |
| Explicit range precondition | 51.47 µs | 25,115 | 16,560 B | 2 | 1,060 B |
| Record wrapping each port | 137.20 µs | 31,771 | 49,360 B | 1,027 | 1,026 B |
| Native `List<Port>` | 53.04 µs | 25,115 | 16,560 B | 2 | 1,004 B |
| 64 handwritten patch calls | 16.55 µs | 2,131 | 400 B | 257 | 1,527 B |
| 64 declared patch calls | 16.40 µs | 2,131 | 400 B | 257 | 1,471 B |

The port comparison includes transfer into the VM. Native elements avoid wrapping each value in a record. They cost the same fuel as the explicit predicate. Both patch forms allocated 6,176 bytes in total. Neither the VM nor the image format needs a patch instruction.

Strict mode checks representable bounds on every layer and checks the final arguments again at the guest boundary. Composing 1,024 raw integers took 63.36 µs. Composing ports took 66.35 µs with the same 1,033 allocations. Composing and evaluating ports took 118.72 µs. A 1,024-entry port map took 254 µs to compose. A plain string map took 277 µs and a string map with a guest-only nonempty predicate took 280 µs. An array of tagged ports took 232 µs. Both string maps used 5,288 allocations. The decoder formats an indexed diagnostic path only on range failure.

Composing 64 writes to one port took 18.42 µs without history and 24.85 µs with history. For 1,024 workers, composing alone took 329.60 µs. Observing the last worker took 329.72 µs and nine additional allocations. Comparing complete plans with and without a profile took 1.75 ms and allocated 3.15 MB cumulatively for both evaluations and the diff.

The 1,024-worker prepared session took 146 µs uncached, 10.45 µs on a hit and 253 µs on a miss. Compiling 100 independent programs took 1.67 ms. The five-recipe graph took 135 µs uncached, 80 µs warm and 119 µs after a shared dependency changed. Three plans ran and two came from the cache.

See the [cold command comparison](comparison/README.md) for equivalent fleet plans and validation probes in Morrow, Nix, Pkl and Starlark-Go.
