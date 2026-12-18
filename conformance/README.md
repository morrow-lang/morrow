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
6. Single-module cases without host calls also match the independent AST oracle. The oracle
   evaluates `requires` / `ensures` clauses from the AST on its own, so it cross-checks contract
   lowering. It skips cases with type aliases (including refined types), imports, or `impl` blocks.

Other ports should run the same stepped and deferred replays if they expose a stepped API.

## Layout

The [optional configuration fixture](config/README.md) tests source-based hosts separately from the VM corpus.

The 183 cases include 63 in `check/`, 94 in `run/`, 13 in `limits/` and 13 in `host/`. The Rust
runner fails if any directory has fewer cases than that.

- `check/`: syntax, resolution, type, exhaustiveness, mutability, `?`, capability contract, generic, byte-literal, refinement, host policy, and function contract diagnostics.
- `run/`: arithmetic, floats, strings, Unicode casing, lists, maps, records, enums, `match`, loops, `?`,
  `while let`, type aliases, dotted and selective imports, lazy combinators, named combinator refs,
  `impl` methods, field puns, irrefutable `let` destructuring, ASCII byte literals, format specs and `{:?}`,
  generic functions, recursive trees, inferred collection constants, rich record field defaults, refined types with `Type.of`,
  and `requires` / `ensures` contracts.
- `limits/`: exact fuel and peak-memory goldens and their one-short boundaries.
- `host/`: host callbacks, host fuel charging, host errors, host type mismatches, capability contracts (`pure`/`uses`),
  host policies, and extern contracts. `host/policy/testhost.mr` is a variant of the `testhost` interface
  with refined parameters and contract clauses; the same stubs bind to it by qualified name.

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

### v0.9 coverage

| Feature | Cases |
| --- | --- |
| Static `impl` blocks (`self` methods, associated functions, generic methods) | `run/impl_methods.mr` |
| Record field puns and irrefutable `let` destructuring | `run/field_puns_and_let_destructure.mr`, `check/let_refutable_without_else.mr` |
| ASCII byte literals (`b'x'`) and byte range patterns (`b'0'..=b'9'`) | `run/byte_literals.mr`, `check/bad_byte_literal.mr` |
| Selective non-extern imports (`import mod { A, B }`) | `run/selective_imports.mr`, `check/selective_import_extern.mr` |
| Named function references in combinators | `run/named_combinator_refs.mr` |
| Bounded `f"..."` format specs and `{x:?}` debug formatting | `run/format_specs_and_debug.mr` |
| Monomorphized generic functions (`fn f<T>(...)`) | `run/generic_functions.mr`, `check/generic_export_and_polyrec.mr` |
| Compile-time capability contracts (`pure fn`, `uses [...]`) | `host/capability_contracts.mr`, `check/cap_violation.mr`, `check/cap_spelling.mr`, `check/cap_unknown_extern.mr` |

### v1.0 coverage (refined types and contracts)

| Feature | Cases |
| --- | --- |
| Refined types proven from literals, constants, `let` annotations, field defaults, and narrowing; `Type.of` returning `Some` and `None`; refined values used as their base type | `run/refined_types.mr` |
| Refined export parameter checked in the callee prologue | `run/refined_export_param_trap.mr` |
| `requires` and `ensures` on tail values, explicit `return`, and `?` early return | `run/contracts_requires_ensures.mr`, `run/contract_requires_trap.mr`, `run/contract_ensures_tail_trap.mr`, `run/contract_ensures_return_trap.mr`, `run/contract_ensures_try_trap.mr` |
| Contracts on `impl` methods | `run/contracts_impl_methods.mr`, `run/contract_impl_method_trap.mr` |
| Host policy through `Positive.of`, extern `requires` before the host call, extern `ensures` after it (exact fuel goldens pin the order) | `host/host_policy_ok.mr`, `host/host_contract_requires_before_call.mr`, `host/host_contract_ensures_after_call.mr` |
| `assume` in a property test and a mock with a trailing call ordinal (parsing and formatting only; production builds omit tests) | `host/test_assume_and_mock_ordinal_omitted.mr` |
| `E0410` definite violation and unproven value | `check/refined_type_violation.mr`, `check/refined_type_unproven.mr` |
| `E0412` host policy broken by an omitted field default | `check/host_policy_omitted_default.mr` |
| `E0420`, `E0421`, `E0430` | `check/requires_always_violated.mr`, `check/ensures_always_violated.mr`, `check/assume_outside_test.mr` |
| Impure refinement predicate (`E0342`) and contextual keywords as ordinary names | `check/refinement_predicate_impure.mr`, `check/contracts_contextual_keywords.mr` |

Runtime behavior of `assume` and mock call ordinals needs a test runner, so the Rust suites
`crates/morrow/tests/mock_ordinal.rs` and `crates/morrow-compiler/tests/v012_contracts.rs` cover it.

## Deterministic simulation testing

Deterministic simulation testing (DST) generates programs and inputs from a numbered seed,
runs them through the VM, and checks the results against an independent reference. The
same seed always produces the same run, so every failure replays from its seed alone.

### Workloads

1. Generated programs against the independent oracle, plus exact fuel and memory
   boundary fault injection.
2. Mutated bytecode images that must never panic, hang, or leak.
3. Stepped slicing and cancellation. Each generated program and a seeded v0.2 program
   must give the same result, `fuel_used`, and `mem_peak` with 1-fuel slices, a random
   2 to 37 fuel slice, and a blocking call. A run cancelled after 1 to 5 slices, sometimes
   while a host reply is pending, must leave an empty arena and a reusable VM.
4. Checkpoint freeze and thaw. Runs are frozen into `MRCK` bytes at random suspension
   points, restored into a new VM, and must finish exactly like the uninterrupted call.
   Re-snapshotting a restored run must reproduce the same bytes. Workload 4 also replays
   every corpus run case once this way.
5. Refinements and contracts. Small generated programs use refined types, `requires`,
   `ensures`, `Type.of`, record updates and mutations, each run on several inputs. The
   oracle checks every refined value where it is introduced. If the compiler accepted a
   program, no internal refinement may fail, and the VM and the oracle must agree.
6. Checkpoint and envelope mutation. Genuine `MRCK` checkpoints are mutated structurally
   and byte by byte. A rejected restore must leave the VM unchanged. An accepted one must
   stay within its limits and run identically with and without `FastPlan`. Every
   mutation of a sealed `MRSE` envelope must be rejected before the payload is decoded.

All workloads are registered in `crates/morrow-conformance/src/workload.rs`. The tests
and the soak runner both read that list, so a new workload needs one registration line.
Each workload checks coverage thresholds once it has run at least 200 seeds, so a run
that silently exercised nothing fails instead of passing.

### Tiers

Each tier runs more seeds than the one before it. The long tier is the full simulation,
and it runs before every release.

| Tier | Command | When it runs | Seeds | Build |
| --- | --- | --- | --- | --- |
| Fast loop | `mise run check` (`dst_tests`) | every check and every CI run | workload 1: 10,000, 2: 10,000, 3: 2,500, 4: 5,000, 5: 2,500, 6: 1,000 | debug, interpreter crates at `opt-level = 1` |
| Soak | `mise run soak` | on demand, under a minute on 16 cores | 20,000 base seeds, weighted | release |
| Nightly | `.github/workflows/sim-soak.yml` | every night in CI | 100,000 base seeds from a date-derived start | release |
| Long | `mise run soak-long` | before every release, about two hours on 16 cores | 5,200,000 base seeds, weighted; rewrites `soak_report.json` | release |

The release is gated on the long tier. Run `mise run soak-long` on the release commit
and commit the new `soak_report.json` before tagging. The release workflow stops when the
report's `version` differs from the tag or when it shows a failure or coverage miss.
`mise run check` fails until the figures quoted in the root README, the homepage,
`docs/sandbox-audit.md` and the weights table below match the new report. The steps are in
[`docs/releasing.md`](../docs/releasing.md#run-the-long-simulation-before-tagging).
`mise run soak-20y` remains as a deprecated alias of `soak-long`.

`MORROW_DST_SEEDS` and `MORROW_DST_SEED_START` override the fast-loop range for every
workload. The soak tiers use the `morrow-soak` binary, which runs every registered
workload across all cores and prints a JSON report:

```sh
cargo run --release -p morrow-conformance --bin morrow-soak -- --seeds 20000
cargo run --release -p morrow-conformance --bin morrow-soak -- --help
```

### Weights

Each workload in a soak runs the base seed count times its weight, rounded up. Cheap
workloads get more seeds, and workloads that replay fixed program templates get fewer.

| Workload | Weight | Wall time in the 5,200,000-seed run |
| --- | ---: | ---: |
| 1 (oracle + `FastPlan` + faults) | 100% | 27 min |
| 2 (bytecode mutation fuzzer) | 200% | 15 min |
| 3 (slicing + cancel + lockstep) | 25% | 36 min |
| 4 (checkpoint freeze + thaw) | 50% | 11 min |
| 5 (refinements and contracts) | 200% | 22 min |
| 6 (checkpoint and envelope mutation) | 10% | 11 min |

The times come from the committed `soak_report.json` run on 16 threads (122 minutes in all).

Change them for one run with `--weights 3=100,4=100`, and pick workloads with
`--only 1,3`. Workload 4 runs the corpus once per campaign, not once per thread.

The report counts VM runs. Workloads 1, 2, 3, 5 and 6 count each run. Workload 4 does
not count runs yet, so the report estimates them from its program and corpus counters and
marks them `"vm_runs_method": "estimated"`. A soak fails if a workload ran fewer seeds
than requested or missed its coverage thresholds.

### Replaying a failure

The failure report prints a replay command for each of the first ten failing seeds:

```sh
cargo run --release -p morrow-conformance --bin morrow-soak -- --only 3 --weights 3=100 --start <seed> --seeds 1
```

The debug tests replay a seed of every workload too:
`MORROW_DST_SEED_START=<seed> MORROW_DST_SEEDS=1 cargo nextest run -p morrow-conformance --test dst_tests`.
