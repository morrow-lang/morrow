# Performance since Morrow 1.4.0

The 1,024-service fleet command took 30.4% less time. Inside a host process, compiling the fleet took 73.6% less time and composing 64 layers took 57.0% less. The gains depend on where an application spends its time. A host that reuses a compiled program pays the compilation cost only once.

These measurements compare v1.4.0 (`f882fbd`) with `52508d4` on 14 December 2026. Each percentage is the median of paired changes. The times are separate medians for each build.

## Cold CLI, three configuration layers

| Services | 1.4.0 ms | After ms | Time saved | Middle 50% of pairs |
| ---: | ---: | ---: | ---: | ---: |
| 0 | 9.085 | 5.433 | 40.8% | 34.2% to 44.6% |
| 16 | 9.674 | 6.145 | 38.5% | 32.8% to 42.9% |
| 128 | 10.614 | 6.906 | 38.5% | 29.2% to 42.6% |
| 512 | 17.186 | 11.356 | 34.1% | 27.2% to 39.9% |
| 1,024 | 24.420 | 17.555 | 30.4% | 21.6% to 36.2% |

## Inside a host process

| Workload | 1.4.0 µs | After µs | Time saved |
| --- | ---: | ---: | ---: |
| Compile the small configuration to an image | 41.667 | 20.016 | 53.4% |
| Compile the fleet with metadata | 1,932.274 | 503.701 | 73.6% |
| Compile 100 independent programs | 1,658.560 | 384.857 | 76.8% |
| Compose 64 layers | 18.586 | 8.164 | 57.0% |
| Compose 64 layers with field history | 25.284 | 14.166 | 44.8% |
| Decode 1,024 workers in strict mode | 331.962 | 143.031 | 56.6% |
| Write 1,024 workers as JSON | 195.309 | 56.972 | 72.2% |
| Compose and evaluate 1,024 ports | 120.330 | 53.613 | 55.7% |
| Validate 1,024 ports in a prepared VM | 54.372 | 29.522 | 45.4% |
| Run the five-package graph with a warm cache | 75.976 | 50.467 | 34.6% |
| Replan after a shared dependency change | 117.333 | 94.425 | 24.4% |
| Decode a map with 16,384 keys | 10,679.073 | 4,135.116 | 61.2% |
| Reject a duplicate after 4,096 keys | 963.032 | 243.923 | 74.4% |
| Warm editor completion | 23.164 | 13.386 | 39.7% |
| Warm JSON digest | 3.867 | 2.455 | 12.2% |
| Warm sieve to 2,000 | 100.641 | 17.744 | 82.2% |
| Warm Fibonacci at 22 | 1,181.642 | 1,201.339 | 0.4% |

[All measurements](performance.csv) include the paired quartiles, allocations, reallocations and allocated bytes. Negative reductions mean the candidate took longer.

## Tradeoffs and variation

Strict decoding of 1,024 workers went from 7,190 to 2,058 allocations and from 572,787 to 430,551 allocated bytes. JSON output went from 6,157 allocations and 1,046 reallocations to one allocation and 12 reallocations. The arena sometimes reserves more bytes for flat inputs. Composing 1,024 plain integers used 127,240 bytes instead of 110,034, even as the allocation count fell from 1,033 to six.

Peak native RSS went from 25,128 to 25,116 KiB in the configuration host. It fell from 10,232 to 9,428 KiB in the decoder suite. Rejecting 10,000 nested object openings took one allocation of 46 bytes. The parser holds unfinished keys on the bounded call stack until their values parse.

A repeated cache hit on the smallest configuration took 22 ns against 48 ns in 1.4.0. VM creation and Fibonacci showed no clear improvement. The declared patch loop took 3.0% longer by paired median. The middle half of pairs ranged from 10.5% slower to 1.4% faster. It still used 2,131 fuel and peaked at 400 logical bytes.

Other processes ran on the laptop. In two earlier runs with the same engine binaries, editor completion saved 18.5% and 17.6%, well below the 39.7% in the table. The sieve saved 81.4% and 81.5% in those runs. Treat exact timings and small differences cautiously. I timed 51 launches after four warmups. Median `--version` time went from 1.96 to 1.87 ms. The small typed patch CLI went from 3.61 to 3.47 ms.

## Size and compatibility

| Linux x86-64 binary | v1.4.0 bytes | After bytes | Change |
| --- | ---: | ---: | ---: |
| VM host, size profile | 584,760 | 595,624 | +1.86% |
| Compiler and VM host, size profile | 2,023,624 | 2,039,080 | +0.76% |
| CLI, release profile | 6,785,840 | 6,818,080 | +0.48% |

An early version put a second copy of the bundled library in the CLI. Routing borrowed reads through one function in the standard library crate removed about 480 KB of duplicate text. Check the read-only data section with `size -A` when changing how those modules are exposed.

The CLI comparison covered the single-file conformance corpus and the two-module package example. It found 104 identical images, 71 identical compiler rejections and 82 matching successful profiles. Formatter output, the machine input and output schemas, the plan, input history, layer comparison and derived output explanation also matched.

Both builds emitted the same 1,723-byte worker image and 19,281-byte fleet image. The 1,024-worker call used 32,063 fuel and peaked at 65,920 logical bytes in each build. Validating 1,024 refined ports used 25,115 fuel and peaked at 16,560 logical bytes in each. The speedups do not change what a host can execute within a given budget.

## What the tests cover

The compiler borrows the bundled modules when a caller only needs an image or a type check. APIs that return source files still own their text. The emitter indexes newlines and UTF-8 continuation bytes once per source. This matters when a large module has many spans near the end of the file.

The host decodes typed inputs from a flat JSON arena. It borrows plain strings, resolves record fields against the declared shape and formats error paths only on failure. The compact JSON writer skips the intermediate tree. A repeated session hit returns the cached outcome without removing and reinserting the most recent entry. The cache still compares typed arguments and all execution limits. Bulk map construction sorts once and keeps the last value for each key. Descending keys show the cost of the old repeated insertions. That row is a stress test.

The VM prepares eight-byte dispatch entries. It can compare locals, short-circuit conditions and run batches of list writes or scans. A batch stops before an instruction that could exceed a limit, overflow, write through an alias or leave a partial iteration at a yield. Ordinary dispatch handles that instruction. Tests compare results, traps, fuel, logical memory and checkpoint bytes with ordinary dispatch.

## Method

I used Linux x86-64 on an AMD Ryzen 7 PRO 7840U with the performance governor and Rust 1.100.1. Both builds used the same compiler, Cargo profiles, input generator and benchmark sources. I pinned timed runs to CPU 2 and alternated which build ran first. Small differences can reflect scheduling and CPU frequency. The middle half of paired reductions gives a sense of the spread. It is not a confidence interval.

The engine suite reports the median of individual calls. Each host benchmark takes the median of seven batches. The paired runner discards one warmup process per build and compares nine pairs. For each pair it computes `1 - after / before`. It reports the median and quartiles of those reductions alongside each build's median time. Dividing the two columns can give a slightly different percentage.

The timed hosts use the system allocator. Separate instrumented builds count allocations, reallocations and allocated bytes for one warmed call. Running `run.sh` alone prints the instrumented measurements. Use `paired.py` for timings. Linux peak RSS covers the whole benchmark process. VM logical memory is deterministic and independent of either native measure.

The fleet test uses 5,000,000 fuel and 32 MiB logical memory in both builds. It starts a new CLI process for each invocation with warm filesystem caches. It includes compilation, three JSON layers, validation, metered execution, formatting and stdout capture. It compares every result byte for byte. It checks the first result at each size against an independent Python implementation. It discards four warmup pairs and keeps 31 pairs.

## Reproduce

Run from the root of a clean checkout with the v1.4.0 tag available. Choose an available CPU in place of 2. Use a fresh directory for each comparison.

```sh
set -eu
mkdir -p target
work=$(mktemp -d "$PWD/target/performance.XXXXXX")
mkdir "$work/base"
git archive v1.4.0 | tar -xf - -C "$work/base"
for side in before after; do
    rev=current
    src=$PWD
    if [ "$side" = before ]; then
        rev=v1.4.0
        src=$work/base
    fi
    CONFIG_BENCH_OUT="$work/$side" benchmarks/config/run.sh "$rev" strict
    (
        cd "$src"
        cargo build --locked --release -p morrow-lang-cli
        cargo build --locked --release --manifest-path benchmarks/Cargo.toml --bin bench_morrow
        cp target/release/morrow benchmarks/target/release/bench_morrow "$work/$side/"
        wc -c target/release/morrow
        for kind in vm full; do
            CARGO_TARGET_DIR="$work/$side/$kind" cargo build --locked --profile size \
                --manifest-path "benchmarks/footprint/$kind/Cargo.toml"
            wc -c "$work/$side/$kind/size/footprint-$kind"
        done
    )
done
python3 benchmarks/config/parity.py "$work/before/morrow" "$work/after/morrow"
taskset -c 2 python3 benchmarks/config/startup.py "$work/before/morrow" "$work/after/morrow"
taskset -c 2 python3 benchmarks/config/paired.py "$work/before" "$work/after" "$work/logs" --rounds 9
taskset -c 2 python3 -B benchmarks/config/fleet.py "$work/before/morrow" "$work/after/morrow"
```

The runner writes raw samples and `results.csv` under `$work/logs`. It rejects mismatches in workload names, engine outputs, reported image hashes, run statistics or other recorded evidence.
