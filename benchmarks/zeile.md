# Zeile plugin regression workload

## Repeated exports in 1.3.0

A warm Rust session reduced the cost of returning the start view and saving event traces on this machine. For a tiny call with failure-only recording, reusing a plain VM was slightly faster. Keep the simpler path if a host already reuses a VM and rarely needs traces.

The [host](session.rs) uses [Zeile 3624604](https://github.com/niklas-heer/zeile/tree/3624604d14aad63b0e7602430a49ee13451393df). It compiles the original `zeile_start` and `buffers` sources with the `editor` interface. The view requests two lists of six typed choices. The update handles a focus event with one host reply. The small export adds one to 41. The harness asserts the results, number of calls, logical counters and full transcript JSON against a recorder running the same image.

| Export and capture | 1.2 fresh µs | 1.3 fresh µs | 1.3 reused VM µs | 1.3 warm session µs | Allocations, 1.2 fresh → session | Allocated bytes, 1.2 fresh → session |
|---|---:|---:|---:|---:|---:|---:|
| View, on failure | 129.829 | 90.611 | 89.657 | 44.383 | 1,215 → 630 | 124,548 → 54,464 |
| View, always | 238.531 | 196.821 | 198.197 | 71.814 | 1,791 → 924 | 198,244 → 104,835 |
| Update, on failure | 1.958 | 1.431 | 1.326 | 1.165 | 40 → 28 | 2,818 → 1,637 |
| Update, always | 94.949 | 73.091 | 71.500 | 2.130 | 602 → 35 | 54,242 → 2,716 |
| Small, on failure | 0.298 | 0.228 | 0.201 | 0.215 | 6 → 3 | 397 → 109 |
| Small, always | 2.859 | 2.199 | 2.228 | 0.660 | 11 → 5 | 1,389 → 525 |

Fresh calls build a VM and recorder each time. The reused VM still creates a recorder. All runs succeed. Failure-only recording discards the log on success. Always includes JSON serialization. A warm session already has a plan and, for full recording, an image hash. The first recorded transcript pays for that hash. Each run uses 20,000-fuel slices, 2 million total fuel, 32 MiB logical memory and 128 call frames. View used 5,145 fuel and 13,107 peak VM bytes, update 67 and 391, small 8 and 80 on both versions.

| Separate operation for the view | 1.2 µs | 1.3 µs | 1.3 allocations |
|---|---:|---:|---:|
| Compile | 11,185.264 | 11,561.822 | 40,699 |
| Prepare plan | 2.257 | 2.026 | 2 |
| Hash image | 97.339 | 106.885 | 575 |
| Create recorder | 0.096 | 0.093 | 5 |
| Create VM, start and cancel | 0.220 | 0.220 | 8 |
| Clone one reply of six choices | 0.679 | 0.785 | 31 |
| Reused VM, no recorder or plan | 88.504 | 92.422 | 558 |

These timings are independent. The allocator counter adds overhead. Allocation counts exclude reallocations, which the harness reports separately. Native bytes allocated measure traffic, not retained capacity. The host uses fixed replies and excludes real editor work, rendering, disk access and plugin discovery.

Run [session.sh](session.sh) from the Morrow checkout with the Zeile checkout available. Each command builds a clean release host with Zeile's Cargo features. The baseline uses Morrow commit `f3e7040`. Use `published` to check the pinned crate instead of the local source.

```sh
export ZEILE_REPO=/path/to/zeile
benchmarks/session.sh baseline
benchmarks/session.sh current
benchmarks/session.sh published
```

Measured on Linux x86-64, AMD Ryzen 7 PRO 7840U, Rust 1.100.1, with `stats_alloc` 0.1.10. The binaries ran on CPU 6 in alternating order for three rounds. Each number is the median of the three run medians. Each run warms up five times and measures seven batches of 150 views, 1,500 events or 10,000 small calls. Timings vary with machine load. See the [host migration guide](../docs/migrating-to-1.3.md#reuse-a-rust-session) for cancellation, permission checks and replay.

## Earlier text and navigation workload

The [integration test](../crates/morrow/tests/zeile.rs) reads plugins from [Zeile 3daaa54](https://github.com/niklas-heer/zeile/tree/3daaa549929c5ddd961d2b1787979a8965c7f1f9). It reads Git objects directly, so the checkout can stay on any branch. The Morrow clone also needs the [1.1.0 commit](https://github.com/morrow-lang/morrow/tree/2abb9ac6e6bde613af7f6d5cc261ec9b415397ff) for the old text module. Run from the Morrow root with the features in Zeile's Cargo manifest.

```sh
ZEILE_REPO=/path/to/zeile cargo test --locked -p morrow-lang \
  --no-default-features --features compiler,std-core,std-json,analysis,debug,snapshot,symbolic \
  --test zeile -- --ignored --nocapture --test-threads=1
```

Each call has 2,000,000 fuel, 32 MiB of VM memory and a depth limit of 64. Wrappers expose the original private helpers in memory. The test checks each result and expects only the old, unbounded label call to trap. Peak bytes and fuel include importing arguments and host replies. The test uses fixed host replies and excludes native host work, rendering, compilation and wall time.

### Measurements

Both text modules run under the same compiler and VM. The baseline uses the 1.1.0 source under the name `legacy`. The current compiler may lower its loops differently from a released compiler.

| Call | Fuel | Peak bytes |
|---|---:|---:|
| Outline, 1 MiB ASCII, old direct truncate | Out of memory | |
| Same label, old truncate after Zeile's byte cut | 33,202 | 1,058,216 |
| Same label, new direct truncate | 32,910 | 1,049,296 |
| Nested parentheses around 16 KiB ASCII, whole byte list | 381,810 | 279,012 |
| Same match, 512-byte windows | 15,358 | 25,604 |
| Same size with four-byte emoji, windows | 15,411 | 25,553 |
| Early match before 32 KiB of text, whole byte list | 9,865 | 557,557 |
| Same early match, windows | 1,380 | 41,989 |
| Previous scalar at end of 32 KiB of emoji, byte list | 9,857 | 557,280 |
| Same position, `text.prev_char_boundary` | 1,128 | 33,248 |
| First item of a slice of 32,768 integers, stored slice | 24,606 | 1,048,768 |
| Same item, direct loop over slice | 16,417 | 524,480 |
| 128 symbols via `editor.symbols_json` | 4,188 | 23,505 |
| Same symbols via a typed extern | 829 | 17,264 |
| Toggle 32,767 bytes of mixed-case text including ß | 1,369,482 | 698,238 |
| Task Board scan, 1,200 lines offered | 424,820 | 39,874 |

Task Board reads its first 1,000 lines, counts 500 open and 500 completed tasks, retains 200 rows and reports truncation. Zeile's editing plugin uses its existing `toggle_case()` path. Both workloads fit the per-call budget. Keep testing actual selection sizes and host responses when setting editor limits.

## Adopting the changes

Pin Morrow to the [v1.3.0 tag](https://github.com/morrow-lang/morrow/releases/tag/v1.3.0) in the host and rebuild plugins. Clear old bytecode caches or namespace them by revision while testing unreleased builds. The cache fingerprint includes the package version, which can stay the same between Git revisions. The changes use existing VM instructions and builtins. Recompiling a plugin can change its resource use.

1. Import `std.text as stdtext` in modules that already use `text` as a variable. Agent Studio, Org Mode, Outline, Terminal Panel, Vault Graph and Task Board can replace their local `byte_prefix` helpers with `stdtext.byte_prefix(s, max)`. For Outline's 60-scalar label, call `stdtext.truncate(s, 60, "…")` directly. Trimming a whole line before truncating can still scan it in full.
2. Use `stdtext.find_between(s, needle, lo, hi)` for a match entirely inside one byte window. For nested delimiters, follow the test's `window` function. It rounds each end down to a scalar boundary, skips chunks with neither delimiter, carries the nesting depth across chunks and adds the chunk start to a hit. For multi-byte needles crossing a window, preserve overlap. Bound the total scan as well as each window.
3. Replace `char_start` and `char_end` with `prev_char_boundary` and `next_char_boundary` on strings. For cursor movement over combining marks and emoji, use `std.unicode` and pass the original string to `prev_grapheme` or `next_grapheme`. A cut can discard context needed to interpret joined emoji or paired flags. Repeated backward movement through long flag runs can rescan earlier text.
4. Try `unicode.word_at`, `next_word_start`, `prev_word_start` and `next_word_end` with the original string, byte offset and existing `big` flag. On `é中—Δ` (decomposed accent), Zeile's byte classifier reaches byte 11 in 1,132 fuel. Unicode movement stops at the dash at byte 6 in 3,592 fuel. It groups graphemes by editor category. It does not infer dictionary word breaks in Chinese or Thai. Test this intentional change in cursor behavior before enabling it.
5. Write `for i, row in rows.slice(lo, hi)` to visit only the selected range. The first index is zero. The loop retains a snapshot, so a write to the original list may copy it. Use `morrow profile --lines --top 10 plugin.mr` with the appropriate export and arguments, or supply a recorded host trace with `--replay`. Text output shows the source beside each hot line. Use `--json` and `--diff` to compare runs in CI.

## Host bindings, components and packages

The current Rust binding generator accepts Zeile's editor interface. To try the typed path, add `pub extern fn symbols_typed() -> List<SymbolInfo>` in a copy of that interface and run the following command.

```sh
morrow bindgen --lang rust --interface editor=editor.mr --mode blocking --out editor_bindings.rs
```

The generated host method returns typed records. Keep the module name `editor` so records retain the name `editor.SymbolInfo`. Check bindings with `--check` and verify the host contract before execution. Keep `symbols_json` for existing plugins. The new extern has its own reachability entry and needs an explicit permission decision. The benchmark models a successful reply. If failures should be guest-visible, declare a `Result<List<SymbolInfo>, String>` return and measure that path too.

Record defaults, shorthand and updates already cover common component construction.

```morrow
record Row {
    label: String,
    selected: Bool = false,
}

fn select(label: String) -> Row {
    let row = Row(label)
    Row(..row, selected: true)
}
```

For source bundles, preload the entry point and trusted interfaces in `SourceSet`. Call `morrow::resolve_imports` with `ImportLimits` and a host callback that looks up approved names in an archive or map. The limits apply to fetched modules. Cap preloaded sources separately and enforce the callback's byte limit while reading. Denied imports fail compilation. The resolver parses reachable sources before the normal compiler pass. For CLI projects, `morrow.toml` already supports module roots and explicit libraries.

Fingerprint the resolved sources for caching. Bind approval to the complete package and its capabilities independently. Compile and encode one `.mrb` for distribution, then validate the image, interface and allowed externs on load. The [resolver tests](../crates/morrow/tests/imports.rs) exercise this round trip and reject missing bindings. Loading a module never authorizes file access.

## Unicode checks

The [generator](../crates/morrow-std/tools/unicode.rs) pins Unicode 18.0 and uses the tables from unicode-segmentation 1.14.0. Its header gives offline regeneration commands. Normal tests cover representative sequences and byte offsets. To check all 853 official Unicode 18.0 grapheme vectors in both directions and compare the two editor grouping modes against Rust, run the optional corpus test.

```sh
GRAPHEME_BREAK_TEST=/path/to/GraphemeBreakTest.txt cargo test --locked -p morrow-lang \
  --no-default-features --features compiler,std-core \
  --test text_navigation unicode_grapheme_vectors -- --ignored --nocapture
```
