# Morrow v0.9 Host API, C99 ABI & Conformance

## 1. Rust Embedding API (`crates/morrow`)

The Rust facade exposes a compile-once, link-once, run-many lifecycle:

1. **Compile or load:**
   - `morrow::compile(&sources, root_module, &CompileLimits::default()) -> Result<Program, Vec<Diagnostic>>` (feature `compiler`, default on).
   - `morrow::compile_single(name, text) -> Result<Program, Vec<Diagnostic>>`.
   - `Program::from_bytes(&[u8]) -> Result<Program, DecodeError>` and `program.to_bytes() -> Vec<u8>`.
   - `Program` is immutable, `Send + Sync`, and reusable across threads.
2. **Link:**
   - `let mut linker = Linker::<State>::new();`
   - `linker.bind("zdeck.git_branches", |ctx, state, args| -> Result<HostValue, HostError> { ... });`
   - `let instance = linker.instantiate(&program)?;` (verifies all declared `extern fn` entries are bound).
3. **Run:**
   - `let mut vm = Vm::new();` (reuses internal arena across invocations; zero allocations until first call).
   - `let out = vm.call(&instance, &mut state, "complete", &args, limits)?;`
   - Returns `Outcome { value: HostValue, stats: RunStats }` or `CallError::Trap(Trap)` / `CallError::ExportNotFound` / `CallError::TypeMismatch` / `CallError::Reentrant`.
   - `IntoValue` and `FromValue` traits provide ergonomic conversion for Rust primitives, `String`, `Vec<T>`, `Option<T>`, `Result<T, E>`, and `BTreeMap<K, V>`.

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
- `//! lib: <name>=<relative_path>` — additional module loaded into `SourceSet`.
- `//! call: <fn_name>(<arg1>, ...)` — entry point and typed arguments (omit for check-only tests).
- `//! limits: fuel=<N> memory=<N> depth=<N>` — execution limits (defaults: `fuel=100000 memory=1048576 depth=64`).
- `//! expect: value <canonical>` | `trap <TrapKind>` | `diagnostics <CODE>[,<CODE>...]` | `ok`
- `//! fuel: <N>` or `*` — exact fuel assertion (optional).
- `//! mem_peak: <N>` or `*` — exact peak logical bytes assertion (optional).
- `//! host: testhost` — bind standard deterministic conformance host stubs (`echo_int`, `echo_str`, `fail_with`, `charge_fuel`, `bad_type`).

Layout:
- `conformance/check/` — syntax, resolution, type, exhaustiveness, mutability, and `?` diagnostics.
- `conformance/run/` — expressions, records, enums, `match`, loops, `?`, strings, lists, maps, floats, and traps.
- `conformance/limits/` — exact `fuel`, `mem_peak`, and `call_depth` boundary cases.
- `conformance/host/` — `extern fn` host callbacks, host fuel charging, host errors, and host type mismatches.

## 4. Deterministic Simulation Testing (DST)

`crates/morrow-conformance` runs seeded simulation workloads using a deterministic xorshift64 PRNG:

1. **Type-directed AST generation + formatter idempotency:** Generates random well-typed Morrow programs, formats them (`fmt(src) == fmt(fmt(src))`), compiles, and executes them.
2. **Differential AST reference oracle:** An independent naive tree-walking evaluator (no bytecode, no RC, deep clones) evaluates the same AST and asserts identical output values and trap kinds (`IntegerOverflow`, `DivisionByZero`, `FloatNotFinite`, `IndexOutOfBounds`, `KeyNotFound`).
3. **Exact boundary fault injection:** For every successful run with `(F, M)`:
   - Re-running with `fuel = F` succeeds with identical output.
   - Re-running with `fuel = F - 1` (when `F > 0`) traps with `OutOfFuel`.
   - Re-running with `memory = M` succeeds with identical output.
   - Re-running with `memory = M - 1` (when `M > 0`) traps with `OutOfMemory`.
4. **Arena leak check:** Every run (success or trap) asserts `live_objects == 0` and `live_bytes == 0`.
5. **Bytecode fuzzing:** Deterministic bit-flips and truncations of valid `.mrb` images must return `DecodeError`, `Outcome`, or `Trap` — never panic, never hang, and never exceed memory limits.
6. **Rust vs C99 ABI parity:** Generated and corpus programs executed through both the Rust facade and the `morrow.h` C ABI must yield identical canonical output, traps, `fuel_used`, and `mem_peak`.
