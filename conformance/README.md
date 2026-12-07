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
3. Stepped execution changes nothing. The runner replays the program through
   `Vm::start` and `Vm::resume` in 7-fuel slices and requires the same `Outcome` or
   `Trap` as the blocking call, including the trap message, frames, `fuel_used`, and
   `mem_peak`.
4. Deferred host replies change nothing. Host cases are also replayed with every host
   call returning `HostReply::Pending` and answered through `Vm::provide`, both in
   7-fuel slices and unsliced, with the same requirement.
5. The VM arena is empty and no run is active after every run.
6. Single-module cases without host calls also match the independent AST oracle.

Other ports should run the same stepped and deferred replays if they expose a stepped API.

## Layout

The corpus has 119 cases: 36 `check/`, 62 `run/`, 13 `limits/`, and 8 `host/`.

- `check/`: syntax, resolution, type, exhaustiveness, mutability, and `?` diagnostics.
- `run/`: arithmetic, floats, strings, lists, maps, records, enums, `match`, loops, `?`,
  `while let`, type aliases, dotted imports, lazy combinators, `List<String>` constants,
  and rich record field defaults.
- `limits/`: exact fuel and peak-memory goldens and their one-short boundaries.
- `host/`: host callbacks, host fuel charging, host errors, and host type mismatches.

### v0.2 coverage

| Feature | Cases |
| --- | --- |
| `\|>` pipelines, inline lambdas, `map`/`filter`/`fold`/`any`/`all`/`find`/`flat_map`/`sort_by_key`/`group_by` | `run/pipelines_and_lambdas.mr`, `limits/lambda_out_of_fuel.mr`, `host/host_calls_in_lambdas.mr`, `host/host_error_in_lambda.mr` |
| `Option.map`/`and_then`/`ok_or`, `Result.map`/`map_err`/`and_then` | `run/option_result_combinators.mr` |
| `let ... else`, `if let`, `else if let` | `run/let_else_and_if_let.mr` |
| Match guards, or-patterns, record patterns | `run/match_guards_or_records.mr` |
| Field defaults and `Name(..base, f: v)` updates | `run/record_defaults_and_update.mr` |
| `a..=b` (including at `i64::MAX`), `for i, x in list`, raw strings | `run/ranges_indexed_raw_strings.mr` |
| Typed JSON `to_json` / `parse_json` | `run/json_typed_roundtrip.mr`, `run/json_decode_errors.mr`, `limits/json_decode_out_of_memory.mr` |
| `String.sha256()` and `value.digest()` | `run/digest_and_sha256.mr` |
| `matches_glob`, `strip_prefix`, `strip_suffix`, `find`, `lines` | `run/glob_and_string_std.mr` |
| `List.sort`, `first`, `last` | `run/list_sort_first_last.mr` |
| `assert`, `assert_eq`, `test` blocks | `run/assert_ok.mr`, `run/assert_fail.mr`, `run/assert_eq_fail.mr`, `run/test_blocks_omitted.mr` |
| v0.2 diagnostics `E0207`, `E0225`, `E0240`, `E0245`, `E0310`, `E0312`, `E0320` | `check/pipe_bad_rhs.mr`, `check/let_else_must_diverge.mr`, `check/guarded_match_not_exhaustive.mr`, `check/or_pattern_binding_rejected.mr`, `check/lambda_outside_hof.mr`, `check/lambda_capture_mutation.mr`, `check/json_unencodable_type.mr` |

## Deterministic simulation testing

`cargo nextest run -p morrow-conformance --test dst_tests` runs three seeded workloads
(250 seeds by default; set `MORROW_DST_SEEDS` and `MORROW_DST_SEED_START` to change it):

1. Generated programs against the independent oracle, plus exact fuel and memory
   boundary fault injection.
2. Mutated bytecode images that must never panic, hang, or leak.
3. Stepped slicing and cancellation. Each generated program and a seeded v0.2 program
   must give the same result, `fuel_used`, and `mem_peak` with 1-fuel slices, a random
   2 to 37 fuel slice, and a blocking call. A run cancelled after 1 to 5 slices, sometimes
   while a host reply is pending, must leave an empty arena and a reusable VM.
