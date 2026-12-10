# Embedding Morrow via C ABI v1

Every native non-Rust host binding builds on `c/include/morrow.h` (ABI version 1) and links `libmorrow_ffi.{a,so,dylib,dll}`.

## Supported C ABI v1 host bindings

- **Systems:** `c/` (C99), `cpp/` (C++20 header-only, `-fno-exceptions -fno-rtti`), `zig/` (Zig 0.16), `odin/` (tracking-allocator leak-tested), `d/` (LDC2 RAII), `nim/` (ORC/ARC destructors), `ada/` (Ada 2012 `Limited_Controlled`)
- **Apps and services:** `go/` (cgo, `go test -race`), `csharp/` (`net8.0;netstandard2.1`, NativeAOT, Unity/Godot), `java/` (Java 22+ / Kotlin zero-JNI FFM, virtual threads), `swift/` (SwiftPM, `async throws`), `crystal/`
- **Scripting and scientific:** `python/` (zero-dep `ctypes` + `asyncio`), `ruby/` (zero-gem `Fiddle`), `julia/` (zero-pkg `ccall`)

Build the FFI library with `cargo build --release -p morrow-ffi` (or grab prebuilt `libmorrow_ffi` from GitHub Releases). Dynamic loaders (`python`, `csharp`, `java`, `ruby`, `julia`) check `MORROW_LIB` first.

## Lifecycle and ownership

1. `morrow_abi_version()` confirms `1`.
2. `morrow_sources_new` -> `morrow_sources_add` -> `morrow_compile` (or `morrow_program_load` for precompiled `.mrb`).
3. `morrow_program_schema_json` / `morrow_program_reaches_json` audits exports before running.
4. `morrow_linker_new` -> `morrow_linker_defer` (preferred) or `morrow_linker_bind` -> `morrow_linker_instantiate`.
5. `morrow_vm_new` -> `morrow_vm_start` -> loop `morrow_vm_resume(vm, slice_fuel, ...)`:
   - `MORROW_STEP_DONE`: read result and stats (`fuel_used`, `mem_peak`).
   - `MORROW_STEP_YIELDED`: check timeout/cancellation (`morrow_vm_cancel`).
   - `MORROW_STEP_HOST_CALL`: inspect extern name + args, answer with `morrow_vm_provide` or `morrow_vm_provide_error`.
   - Trap: read structured trap code, message, and rendered stack trace.
6. Free every handle and owned `morrow_value` in reverse order (`*_free`).

## Typed bindgen, sealed checkpoints, and contract verification

- **Typed multi-language bindgen:** run `morrow bindgen --lang go|python|swift|csharp|zig --interface host.mr --out <file>` (use `--check` in CI) to generate typed structs, enums, host interfaces, and load-time signature plus `pure`/`uses` capability verification via `morrow_program_verify_contract_json`.
- **Execution checkpoints (`MRCK` v1) and sealed envelopes (`MRSE` v1):** call `morrow_vm_snapshot(vm, &out_buf)` and `morrow_vm_restore(vm, instance, bytes, len, max_limits, &step_kind)` when `morrow_vm_resume` returns `MORROW_STEP_YIELDED` or `MORROW_STEP_HOST_CALL` (`MORROW_ERR_CHECKPOINT = 12` on integrity or ceiling violation). For untrusted storage, wrap and verify `MRCK` bytes in HMAC-SHA256 `MRSE` v1 envelopes using `morrow_checkpoint_seal`, `morrow_checkpoint_inspect_sealed` (to read `key_id` for rotation), and `morrow_checkpoint_open`.
- **Static capability diffs:** call `morrow_program_reach_diff_json(old_prog, new_prog, &out_json)` to compare reachable externs between two plugin versions.

## C ABI v1 flight recorder

All 15 C ABI v1 bindings expose deterministic replay:

1. Call `morrow_vm_set_recording(vm, true)` before starting a run.
2. After the call completes or traps, call `morrow_vm_take_transcript_json(vm, &out_json)`.
3. Replay offline on any machine with `morrow_replay_json(program, json, len)` (check `morrow_last_error()` on mismatch).
