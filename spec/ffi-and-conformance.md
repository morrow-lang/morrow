# Morrow v1.5 Host API, C99 ABI & Conformance

## 1. Rust Embedding API (`crates/morrow`)

The Rust facade exposes a compile-once, link-once, run-many lifecycle:

1. **Compile or load:**
   - For a multi-module plugin, optionally call `morrow::resolve_imports(sources, root_module, limits, load)`. The host provides missing sources and controls file access. `ImportLimits` caps fetched module count, individual size and total bytes. Preloaded sources keep their names and do not consume those budgets.
   - `morrow::compile(&sources, root_module, &CompileLimits::default()) -> Result<Arc<Program>, CompileError>` (feature `compiler`, default on).
   - `morrow::compile_single(name, text) -> Result<Arc<Program>, CompileError>`.
   - `morrow::load_program(bytes) -> Result<Arc<Program>, DecodeError>` and `morrow::encode(&program) -> Vec<u8>`.
   - `Program` is immutable, `Send + Sync`, and reusable across threads.
2. **Link:**
   - `let mut linker = Linker::<State>::new();`
   - `linker.bind("zdeck.git_branches", |ctx, state, args| -> Result<HostValue, HostError> { ... });`
   - `let instance = linker.instantiate(&program)?;` (verifies all declared `extern fn` entries are bound).
3. **Run:**
   - `let mut vm = Vm::new();` (reuse the VM across calls).
   - `let out = instance.call(&mut vm, &mut state, "complete", &args, limits)?;`
   - Returns `Outcome { value: HostValue, stats: RunStats }` on success. A failed call returns `CallError::Trap(Trap)` or `CallError::ExportNotFound(String)`.
   - `IntoValue` and `FromValue` traits provide ergonomic conversion for Rust primitives, `String`, `Vec<T>`, `Option<T>`, `Result<T, E>`, and `BTreeMap<K, V>`.

### Repeated Rust host calls

`Session::new(program)` binds one immutable program to a reusable VM and execution plan. The host supplies limits and a `Host` implementation for each run. Use `call` for synchronous execution or `invoke` for exclusive stepped execution. Choose `TranscriptCapture::Never` (default), `OnFailure` or `Always` before starting. Resume with a fuel slice and supply deferred replies with `provide`. Completed transcripts own their data. Cancelling or dropping an unfinished invocation discards it. A new run starts with fresh metering, values and host-call state. Hosts own their permission checks and external state. Recheck both on every call. See the [example](../crates/morrow/examples/session.rs).

## 2. C99 ABI (`c/include/morrow.h`)

The hand-written header `c/include/morrow.h` is the authoritative C99 ABI for C, Zig, and Go hosts.

- **Version:** `MORROW_ABI_VERSION = 1` (queried via `morrow_abi_version()`).
- **Handles:** All handles are opaque pointers with matching `_free` functions (`NULL` is a no-op):
  - `morrow_sources`, `morrow_program`, `morrow_diagnostics`, `morrow_linker`, `morrow_instance`, `morrow_vm`, `morrow_value`, `morrow_trap`.
- **Strings:** `morrow_str { const char *ptr; size_t len; }` (UTF-8, not NUL-terminated). Borrowed views remain valid until the owning handle is freed or mutated.
- **Ownership:**
  - `morrow_value_*` constructors return owned handles.
  - Passing a `morrow_value*` into `morrow_value_list_push`, `morrow_value_map_insert`, `morrow_value_record_new`, `morrow_value_variant_new`, or `*out_result` transfers ownership.
  - Arguments passed to `morrow_vm_call` and received inside `morrow_host_fn` callbacks are borrowed (do not free).
- **Callbacks and deferred host calls (v0.2):**
  - `morrow_linker_bind(linker, name, fn, userdata, drop_userdata)` calls `drop_userdata(userdata)` when the linker/instance drops it.
  - `morrow_linker_defer(linker, name)` marks an `extern fn` as deferred so stepped execution suspends cleanly instead of invoking a C callback.
  - Stepped runs: `morrow_vm_start`, `morrow_vm_resume(..., slice_fuel, &step_kind, ...)`, `morrow_vm_pending_call`, `morrow_vm_provide`, `morrow_vm_provide_error`, and `morrow_vm_cancel` let C++, Go, Zig, Python, and Swift hosts run plugins cooperatively with zero re-entrant C trampolines.
  - Checkpoints: `morrow_vm_snapshot(vm, &buffer)` freezes a suspended run into `MRCK` bytes (see `spec/vm-and-limits.md` §7), and `morrow_vm_restore(vm, instance, bytes, len, max_limits, &step_kind)` thaws one into an idle VM, reporting `MORROW_STEP_YIELDED` or `MORROW_STEP_HOST_CALL` (then `morrow_vm_pending_call` works as usual). Invalid checkpoints return `MORROW_ERR_CHECKPOINT` (12). Host state and flight recordings do not travel.
  - Sealed checkpoints (`MRSE` v1): `morrow_checkpoint_seal`, `morrow_checkpoint_inspect_sealed`, and `morrow_checkpoint_open` wrap, inspect (`key_id` / `workflow_id`), and authenticate `MRCK` bytes with HMAC-SHA256 before restore (see `spec/vm-and-limits.md` §8).
  - Static inspection: `morrow_program_schema_json` and `morrow_program_export_reaches_json` expose exports, externs, types, and static capability reachability before execution.
  - Capability diffs: `morrow_program_reach_diff_json(old, new, &out_json)` compares two programs' `(export, extern)` edges by qualified name and their reachable extern signatures in canonical structural form. It returns `MORROW_OK` whether or not they differ; the JSON's `widened` and `changed` flags carry the verdict.
  - Contract verification: `morrow_program_verify_contract_json(program, contract_json, contract_len, &out_errors_json)` checks a program against a canonical contract (from `morrow bindgen --lang contract`) and returns `MORROW_OK` with `{"ok":true,"errors":[]}` or `{"ok":false,"errors":[...]}`. It is the one structural verifier every host binding shares.
  - Inside callbacks, `morrow_call_charge_fuel(call, amount)` charges additional fuel, and `morrow_call_set_error(call, msg)` sets the `HostError` message on non-zero return.
  - Calling `morrow_vm_call` re-entrantly on the active VM returns `MORROW_ERR_REENTRANT`.
- **Panic safety:** All FFI entry points guard against NULL pointers, validate UTF-8 and finite floats, and catch Rust unwinds returning `MORROW_ERR_INTERNAL`.

### Optional configuration functions

Building `morrow-ffi` with `--features config` adds optional `morrow_config_*` symbols. The always available `morrow_config_supported()` query reports whether the library includes them. The `morrow_config_layer_effect_json` function compares two validated plans under equal limits. Compile a source set once, then evaluate ordered JSON layers, explain an input or request either the complete input schema or the successful output schema. The program accessor returns a separately owned handle. Free the configuration handle with `morrow_config_free`. Rejected configurations return `MORROW_ERR_CONFIG` (13) with an optional JSON report. VM traps retain their own status. Hosts using the extension must link a build that includes it. See [C, Python, Go and Zig](../docs/configuration-bindings.md) and [input rules](configuration.md).

Use `morrow_config_session_new` to reuse a compiled configuration or `morrow_config_session_from_program` to invoke a pure export on typed arguments. A session owns its program reference, permits one call at a time and retains successful outcomes within entry and byte limits. The host can inspect statistics, clear retained values and free the session independently of the program. A cache hit reports the original fuel and logical memory. The release binaries include the extension.

### C ABI v1 compatibility guarantee

`MORROW_ABI_VERSION` stays `1` for all of v1.x. Within ABI v1, changes are additive only:

- **Symbols:** Every exported `morrow_*` function keeps its name, parameter list, return type, and calling convention. New functions may be added. No function is removed or renamed.
- **Struct layouts:** Public structs in `morrow.h` (`morrow_str`, `morrow_bytes`, `morrow_limits`, and `morrow_stats`) keep their field order, field types, size, and alignment. New data goes into new structs or new functions, never into existing structs.
- **Status codes:** `morrow_status` values `0` through `13` and `255` keep their numbers and meanings. New codes may be added with new numbers. Hosts should treat an unknown non-zero code as an error.
- **Enum values:** `TrapKind` codes `1` through `12` and step kinds keep their numbers. v1.0 adds no trap kinds; refinement and contract failures use `AssertionFailed` (`12`).
- **Ownership:** Which side owns, borrows, or frees each handle, buffer, and string stays as documented in `morrow.h` and in this section.
- **JSON outputs:** C functions that return JSON follow the versioned report rules in [compatibility.md](compatibility.md).

A host built against any v1.x `morrow.h` links and runs against any later v1.x library. A host that calls a function added in v1.y needs a library of version v1.y or later. An ABI-breaking change would require `MORROW_ABI_VERSION = 2`.

## 3. Shared Conformance Suite (`conformance/`)

Every conformance case is a `.mr` file (or directory with `main.mr` + library `.mr` modules) annotated with `//!` header directives:

```morrow
//! call: main()
//! limits: fuel=1000 memory=65536 depth=32
//! expect: trap IntegerOverflow
//! fuel: 4
//! mem_peak: 64
pub fn main() -> Int {
    9223372036854775807 + 1
}
```

Supported directives:
- `//! lib: <name>=<relative_path>`: additional module loaded into `SourceSet`.
- `//! call: <fn_name>(<arg1>, ...)`: entry point and typed arguments (omit for check-only tests).
- `//! limits: fuel=<N> memory=<N> depth=<N>`: execution limits (defaults: `fuel=100000 memory=1048576 depth=64`).
- `//! expect: value <canonical>` | `trap <TrapKind>` | `diagnostics <CODE>[,<CODE>...]` | `ok`
- `//! fuel: <N>` or `*`: exact fuel assertion (optional).
- `//! mem_peak: <N>` or `*`: exact peak logical bytes assertion (optional).
- `//! host: testhost`: bind standard deterministic conformance host stubs (`echo_int`, `echo_str`, `fail_with`, `charge_fuel`, `bad_type`).

Layout:
- `conformance/check/`: syntax, resolution, type, exhaustiveness, mutability, `?`, capability contract, generic, byte-literal, refinement, host policy, and function contract diagnostics.
- `conformance/run/`: expressions, records, enums, `match`, loops, `?`, strings, lists, maps, floats, traps, refined types with `Type.of`, and `requires` / `ensures` contracts on every return path.
- `conformance/limits/`: exact `fuel`, `mem_peak`, and `call_depth` boundary cases.
- `conformance/host/`: `extern fn` host callbacks, host fuel charging, host errors, host type mismatches, capability ceilings, host policies, and extern contracts checked before and after the host call.

### Corpus coverage

The corpus contains 63 `check/`, 98 `run/`, 13 `limits/` and 13 `host/` cases. The Rust runner rejects a corpus with fewer cases in any directory, so fixtures cannot disappear silently. `conformance/README.md` maps every language feature to its cases.

| Area | Cases |
| --- | --- |
| Unicode case conversion, ASCII compatibility and method diagnostics | `run/unicode_case.mr`, `check/unicode_case.mr` |
| Recursive records and inferred collections | `run/recursive_tree.mr`, `run/collection_inference.mr`, `check/recursive_record.mr`, `check/cyclic_default.mr`, `check/ambiguous_const.mr` |
| Refined types, `Type.of` (`Some` and `None`), refined fields and defaults | `run/refined_types.mr`, `run/refined_export_param_trap.mr` |
| `requires` / `ensures` on tail values, `return`, and `?` | `run/contracts_requires_ensures.mr`, `run/contract_requires_trap.mr`, `run/contract_ensures_tail_trap.mr`, `run/contract_ensures_return_trap.mr`, `run/contract_ensures_try_trap.mr` |
| Contracts on `impl` methods | `run/contracts_impl_methods.mr`, `run/contract_impl_method_trap.mr` |
| Host policies and extern contracts (with exact fuel goldens that pin check-before-call ordering) | `host/host_policy_ok.mr`, `host/host_contract_requires_before_call.mr`, `host/host_contract_ensures_after_call.mr` |
| `assume` and mock call ordinals (syntax and formatting only) | `host/test_assume_and_mock_ordinal_omitted.mr` |
| `E0410`, `E0412`, `E0420`, `E0421`, `E0430`, impure predicates (`E0342`), contextual keywords | `check/refined_type_violation.mr`, `check/refined_type_unproven.mr`, `check/host_policy_omitted_default.mr`, `check/requires_always_violated.mr`, `check/ensures_always_violated.mr`, `check/assume_outside_test.mr`, `check/refinement_predicate_impure.mr`, `check/contracts_contextual_keywords.mr` |

The corpus compiles production builds, which omit `test` blocks. Runtime behavior of `assume` and mock call ordinals is therefore covered by the Rust test-runner suites (`crates/morrow/tests/mock_ordinal.rs` and `crates/morrow-compiler/tests/v012_contracts.rs`), not by the shared corpus. Ports that implement a test runner should add equivalent checks.

## 4. Deterministic Simulation Testing (DST)

`crates/morrow-conformance` runs seeded simulation workloads using a deterministic xorshift64 PRNG:

1. **Type-directed AST generation + formatter idempotency:** Generates random well-typed Morrow programs, formats them (`fmt(src) == fmt(fmt(src))`), compiles, and executes them.
2. **Differential AST reference oracle:** An independent naive tree-walking evaluator (no bytecode, no RC, deep clones) evaluates the same AST and asserts identical output values and trap kinds (`IntegerOverflow`, `DivisionByZero`, `FloatNotFinite`, `IndexOutOfBounds`, `KeyNotFound`, and `AssertionFailed` from `requires` / `ensures` clauses). The oracle checks contracts from the AST alone, so it cross-checks the compiler's contract lowering. It skips cases with type aliases (including refined types), imports, or `impl` blocks.
3. **Exact boundary fault injection:** For every successful run with `(F, M)`:
   - Re-running with `fuel = F` succeeds with identical output.
   - Re-running with `fuel = F - 1` (when `F > 0`) traps with `OutOfFuel`.
   - Re-running with `memory = M` succeeds with identical output.
   - Re-running with `memory = M - 1` (when `M > 0`) traps with `OutOfMemory`.
4. **Arena leak check:** Every run (success or trap) asserts `live_objects == 0` and `live_bytes == 0`.
5. **Bytecode fuzzing:** Deterministic bit-flips and truncations of valid `.mrb` images must return `DecodeError`, `Outcome`, or `Trap`: never panic, never hang, and never exceed memory limits.
6. **Rust vs C99 ABI parity:** Generated and corpus programs executed through both the Rust facade and the `morrow.h` C ABI must yield identical canonical output, traps, `fuel_used`, and `mem_peak`.
