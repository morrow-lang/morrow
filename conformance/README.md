# Morrow conformance corpus

Every Morrow implementation must pass these cases. The Rust runner lives in
`crates/morrow-conformance` and runs them with:

```sh
cargo nextest run -p morrow-conformance --test corpus_tests
```

## Case format

A case is a `.mr` file with a `//! expect:` directive. A `.mr` file without one is a
library module that cases load with `//! lib:`. The directives are defined in
[`spec/ffi-and-conformance.md`](../spec/ffi-and-conformance.md):

```morrow
//! call: main()
//! limits: fuel=1000 memory=65536 depth=32
//! expect: value 42
//! fuel: 9
//! mem_peak: 80
pub fn main() -> Int {
    let a = 40
    a + 2
}
```

- The case's own source is the root module `main`.
- `expect: value` compares against `HostValue::format_canonical` output.
- `expect: diagnostics` compares the set of distinct diagnostic codes.
- `expect: ok` without `call:` means the program must compile cleanly.
- `fuel:` and `mem_peak:` are exact; `*` means "not asserted".
- `host: testhost` binds the stubs declared in `host/testhost.mr`.

## What the Rust runner checks for every run case

1. `format_source` is idempotent on the case and its libraries.
2. The compiled program, its `encode` → `load_program` round trip, and the
   formatted source all produce the same value or trap, `fuel_used`, and `mem_peak`.
3. The VM arena is empty after every run.
4. Single-module cases without host calls also match the independent AST oracle.

## Layout

- `check/`: syntax, resolution, type, exhaustiveness, mutability, and `?` diagnostics.
- `run/`: arithmetic, floats, strings, lists, maps, records, enums, `match`, loops, `?`.
- `limits/`: exact fuel and peak-memory goldens and their one-short boundaries.
- `host/`: host callbacks, host fuel charging, host errors, and host type mismatches.
