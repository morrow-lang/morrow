# Morrow v1.0 Sandbox Threat Model and Audit Preparation

**Status: no independent security audit has taken place.** This document prepares Morrow v1.0 for one. It describes what Morrow tries to protect, where an attacker can reach it, which properties the project checks today, and how an external auditor can reproduce those checks against a frozen release candidate. Nothing here is a third-party finding or sign-off.

Two words are used carefully throughout:

- **Verified** means a test, lint, or build check in this repository enforces the property and runs in the listed command. It does not mean an independent party reviewed it.
- **Open** means the project has no evidence beyond design and code review by its own authors. These items are the starting points for the audit.

## Summary

Morrow runs untrusted scripts inside a host application. The sandbox promise is:

1. A script can reach the outside world only through `extern fn` callbacks that the host binds explicitly.
2. A script cannot crash, hang, or exhaust the host. Every run is bounded by fuel (an instruction budget), logical memory, and call depth.
3. A script runs deterministically. The same image, arguments, limits, and host replies always give the same result, fuel count, and peak memory.
4. Malformed input (source, bytecode, checkpoints, JSON, host values) produces a structured error, never a panic, crash, or out-of-bounds access.

The core compiler and VM are `#![no_std]` Rust crates with no third-party dependencies and no `unsafe` code. The C ABI crate (`morrow-ffi`) is the one place with a large `unsafe` surface.

## Scope

**In scope for the audit:**

| Component | Path | Role |
| --- | --- | --- |
| Core types, limits, costs, SHA-256 | `crates/morrow-core` | Shared limits, fuel formulas, diagnostics, hand-written SHA-256 |
| Lexer, parser, formatter | `crates/morrow-syntax` | Parses untrusted `.mr` source |
| Compiler and prover | `crates/morrow-compiler` | Typechecks, proves refinements, emits bytecode |
| Bytecode codec and verifier | `crates/morrow-bytecode` | Decodes and validates untrusted `.mrb` images |
| Virtual machine | `crates/morrow-vm` | Executes verified bytecode, imports host values, decodes JSON, writes and restores `MRCK` checkpoints |
| Facade | `crates/morrow` | Linker, transcripts and replay, `MRSE` sealing (HMAC-SHA256), debugger, profiler, analysis tools |
| C ABI | `crates/morrow-ffi`, `c/include/morrow.h` | Opaque-handle C99 interface used by every non-Rust host |
| WASM bridge | `crates/morrow-wasm`, `site/` | Browser playground, Morrow Replay, JSON RPC |

**Out of scope:**

- bugs inside host callbacks and the host's own key management;
- the operating system, the Rust toolchain, and the Rust standard library;
- timing and cache side channels between a host and a script;
- the language bindings above the C ABI (Go, Python, Zig, and others), except where they pass data into it.

**Trust assumptions:** The host process, its callbacks, and the Rust standard library are trusted. Script source, bytecode images, checkpoints, sealed envelopes, transcripts, JSON text, host-supplied values that come from users, and every browser input are untrusted.

## Threat model and attack surface

Each surface below lists what an attacker controls, what could go wrong, what Morrow does about it, the evidence, and the open questions for the audit.

### 1. Hostile `.mr` source

**Attacker controls:** the full text of one or more modules given to `compile`, `morrow check`, the LSP, or the browser playground.

**Risks:** parser or compiler denial of service (deep nesting, huge inputs, exponential generic expansion, a prover that runs forever), panics, and unbounded memory.

**Mitigations:**

| Bound | Value | Where |
| --- | --- | --- |
| Source size | 1 MiB per module | `MAX_SOURCE_BYTES`, `crates/morrow-core/src/limits.rs` |
| Syntax nesting depth | 64 | `MAX_SYNTAX_DEPTH`, same file |
| Type nesting depth | 32 (`E0111`) | `MAX_TYPE_DEPTH`, same file |
| Diagnostics per compile | 64 | `CompileLimits::max_diagnostics`, same file |
| Generic specializations | 256, depth 32 (`E0351`) | `MAX_MONO_SPECIALIZATIONS`, `MAX_MONO_DEPTH`, `crates/morrow-compiler/src/check.rs` |
| Alias chain length | 64 | `MAX_ALIAS_CHAIN`, `crates/morrow-compiler/src/resolve.rs` |
| Prover steps | 200,000 per function body, 4,000 per predicate. Evaluation stops as soon as a budget runs out, including inside `&&`, `||`, and `!`, so deeply nested boolean predicates finish in time linear in their size and leave the fact unproven | `FN_STEP_BUDGET`, `PRED_STEP_BUDGET`, `crates/morrow-compiler/src/prove.rs`; regression tests in `crates/morrow-compiler/tests/v012_contracts.rs` |
| Format specs | width and precision at most 256 (`E0016`) | `crates/morrow-syntax/src/ast.rs` |

Compilation has no access to the filesystem, network, clock, or environment. Modules arrive in memory through `SourceSet`.

**Evidence (verified):** DST workload 1 generates well-typed programs per seed, formats, compiles, and runs them (`crates/morrow-conformance/src/dst.rs`). Compiler and syntax test suites cover each diagnostic (`crates/morrow-compiler/tests`, `crates/morrow-syntax/tests`). The conformance corpus checks 63 diagnostic cases (`conformance/check`).

**Open:**

- There is no coverage-guided fuzzing of the lexer, parser, or typechecker with malformed or adversarial source. DST generates only well-typed programs.
- There is no end-to-end compile-time budget. The limits above bound each dimension, but nobody has measured worst-case compile time or memory for a 1 MiB adversarial module.
- Several compiler passes recurse natively. They rely on the depth limits above to stay within the native stack. Auditors should test small-stack threads.

### 2. Hostile `.mrb` bytecode

**Attacker controls:** the bytes passed to `Program::from_bytes`, `morrow_program_load`, or a cached image.

**Risks:** out-of-bounds reads or writes, stack underflow or overflow, jumps into the middle of nowhere, type confusion, infinite loops that escape fuel, memory growth that escapes the memory limit, and bypassing checks that the source language promised.

**Mitigations:** `decode` (`crates/morrow-bytecode/src/codec.rs`) and `validate` (`crates/morrow-bytecode/src/validate.rs`) run before any image becomes a `Program`. They check:

- magic, exact versions, `total_len` equal to the input length, 4 MiB image cap, 4,096 locals plus stack slots per frame, type depth at most 32, at most 256 enum variants, and a finite base case for every cyclic type;
- valid UTF-8 in every string, finite and normalized float constants, and every table index;
- every jump target inside its function, every function ending in `Ret` or `Trap`, builtin table compatibility, and a consistent abstract stack height at every instruction and join (no underflow, never above `max_stack`).

At runtime every instruction charges fuel before it works, every allocation charges logical memory before it happens, and the call depth is capped at 256.

**Bypassing source-level checks:** Refined types, host policies, and `requires` / `ensures` contracts compile to ordinary instructions inside the image ([spec/types.md](../spec/types.md) Section 8). The verifier does not know about them. A hand-crafted or modified `.mrb` can remove a host-policy check and still pass verification. The `morrow-contract` digest does not help either: refinements erase to base types, so a `Percent` parameter appears as `Int`, and contract clauses are not recorded. **A host that loads bytecode it did not compile itself must re-validate every privileged input inside its own `extern fn` callback.** Capability reachability (`morrow reach`, `morrow_program_export_reaches_json`) is computed from the image itself and is not affected by this.

**Evidence (verified):** DST workload 2 mutates valid images (bit flips, truncations, header edits, random instruction words, structural edits) and requires no panic, no hang, no limit escape, and an empty arena afterwards. The committed 5,200,000-base-seed soak (`conformance/soak_report.json`) built 41,600,000 mutated images, decoded 15,149,091 of them and ran 14,295,774 exports without a failure. `crates/morrow-bytecode/tests/reject.rs` and `mutation.rs` cover specific rejections.

**Open:**

- The committed soak report was regenerated on v1.5.0 with `mise run soak-long` (5,200,000 base seeds, weighted per workload): `0` failures and `0` coverage misses across 349,539,447 VM runs of all six workloads, in 7,640 s on 16 threads. Workload 5 now covers refinements and contracts: an independent oracle checks every refined value at the site where it is introduced and compares each run with the VM. Dedicated DST coverage for v0.11 Replay forks remains open.
- Mutation fuzzing is random, not coverage-guided.

### 3. Hostile host values and typed JSON

**Attacker controls:** values a host forwards from users into an export call or a host reply (`HostValue` in Rust, `morrow_value` in C), and JSON text passed to `String.parse_json()`.

**Risks:** type confusion, non-finite floats breaking determinism, non-canonical maps breaking ordering, deep nesting exhausting the native stack, and huge inputs exhausting memory.

**Mitigations:**

- Host value import (`crates/morrow-vm/src/host.rs`) checks every value against the declared type and rejects nesting deeper than 32. Map keys must have the declared kind and be strictly ascending with no duplicates. Floats are canonicalized (`-0.0` becomes `+0.0`), and NaN and infinity are rejected. Every object is charged to logical memory. A mismatch traps with `HostTypeMismatch`.
- JSON decoding (`crates/morrow-vm/src/json_codec.rs`) is strict RFC 8259 with nesting capped at 32. It rejects trailing characters, duplicate keys, lone surrogates, and out-of-range numbers. Fuel is charged up front from the input length, then per object and per key comparison. Output memory is charged before allocation.
- The C ABI validates UTF-8 and rejects non-finite floats (`MORROW_ERR_UTF8`, `MORROW_ERR_NON_FINITE`).

**Evidence (verified):** `crates/morrow-vm/tests/host.rs`, `conformance/host/host_type_mismatch.mr`, `conformance/run/json_decode_errors.mr`, `conformance/limits/json_decode_out_of_memory.mr`, and the C smoke tests run by `mise run test-ffi`.

**Open:** JSON decoding and host value import recurse natively up to depth 32. Auditors should confirm the stack use per level.

### 4. Hostile transcripts, `MRCK` checkpoints, and `MRSE` envelopes

**Attacker controls:** transcript JSON given to `morrow replay`, checkpoint bytes given to `Vm::restore` or `morrow_vm_restore`, and sealed envelopes given to `open_sealed_checkpoint` or `morrow_checkpoint_open`.

**Risks:** forged VM state (fake call frames, dangling heap references, cycles), limit escalation, resource exhaustion during restore, and replaying an old but authentic checkpoint.

**Mitigations:**

- **Transcripts** (`crates/morrow/src/transcript.rs`): strict version `1` parser that rejects unknown keys. Replay checks the program digest and every host call in order and fails on the first difference. A replay never calls a live host.
- **`MRCK` v1 restore** (`crates/morrow-vm/src/snapshot.rs`) treats the bytes as hostile and validates everything before it touches the VM ([spec/vm-and-limits.md](../spec/vm-and-limits.md) Section 7). On any error the VM is unchanged. Restore checks:
  - the exact length and the program digest;
  - limits at or below the host's ceilings (rejected, never clamped);
  - frames that form a real call chain, at call sites the verifier reached, with exact stack heights;
  - an acyclic heap with no dangling or unreachable objects and nesting of at most 64;
  - canonical floats and maps, and logical memory charged before each allocation.
- **`MRSE` v1** (`crates/morrow/src/sealed.rs`) wraps an unchanged `MRCK` payload in an HMAC-SHA256 envelope. Opening checks the exact length, rejects empty keys and non-zero flags, compares the tag in constant time over the whole envelope, and checks the expected `workflow_id` **before** the payload reaches the `MRCK` decoder. Header fields can be inspected for key lookup, but inspection does not authenticate.
- **Host responsibilities:** `MRCK` alone cannot tell a forged but well-formed state from a genuine one. Hosts that store or move checkpoints across a trust boundary must seal them. Key generation, secret storage, key rotation (through `key_id`), replay protection (single-use nonces or sequence numbers per `workflow_id`), and deduplication of external side effects are the host's job. `created_at_ms` is whatever the host wrote; Morrow never reads a clock.

**Evidence (verified):** DST workload 4 freezes and thaws runs at random suspension points and requires bit-identical results and canonical re-encoding (`crates/morrow-conformance/src/checkpoint.rs`). `crates/morrow/tests/checkpoint.rs` covers header tampering and invalid floats. `crates/morrow/tests/sealed_checkpoint.rs` covers tampered payloads. HMAC is tested against RFC 4231 vectors and SHA-256 against FIPS 180-4 vectors.

**Open:**

- SHA-256 (`crates/morrow-core/src/sha256.rs`) and HMAC-SHA256 are written in-house, with no third-party crypto. They are tested against published vectors only. The constant-time tag comparison (`ct_eq_32`) uses `core::hint::black_box`; nobody has measured its timing on real targets.
- Workload 6 mutates genuine `MRCK` checkpoints structurally (frames, heap edges, limits, floats, maps, lengths, digests) and every `MRSE` envelope field. A rejected restore must leave the VM unchanged; an accepted one must stay within its limits and run identically with and without `FastPlan`. It does not check that a restored state is reachable, which the format does not promise: with a patched digest, a checkpoint from one program can restore over another.

### 5. Hostile analysis, Replay, and browser inputs

**Attacker controls:** JSON RPC requests to the WASM module (`morrow_call`), share links opened in the playground, and recordings opened in Morrow Replay.

**Risks:** exhausting browser memory or CPU, script injection into the site, and the WASM module reaching browser or OS capabilities.

**Mitigations:**

- **No imports:** The WASM module imports nothing from its environment, so a script cannot reach the DOM, network, clock, or randomness. `crates/morrow-wasm/tests/verify_wasm.mjs` asserts zero imports and exactly five exports (`memory`, `morrow_abi`, `morrow_alloc`, `morrow_call`, `morrow_free`).
- **RPC input:** Requests must be valid UTF-8 JSON with no duplicate keys and nesting of at most 128 (`crates/morrow-wasm/src/json.rs`).
- **Session caps** (`crates/morrow-wasm/src/debug.rs`): at most 4 debug sessions, 64 timelines, 4,096 timeline points, 250,000 steps per session, 256 breakpoints, 500 calls per page, 120-character labels, and 2 MiB per response. Retained checkpoint bytes across all sessions combined have a 32 MiB soft cap. `debug_open` enforces it strictly: it measures the new session and refuses it if the total would exceed the cap. `debug_fork` and `debug_provide` cannot know a timeline's size before they run it, so they check the cap first using the largest existing timeline in that session as the estimate. A single fork that grows larger than that estimate can overshoot the cap once. After that, every further open, fork, and provide is refused until sessions are closed. Search-based analysis is capped at 100,000 cases (`crates/morrow-wasm/src/v09.rs`).
- **Share links** (`site/labs/share.js`): length caps on the hash (120,000 characters), demo source (32 KiB), and input text, at most 16 input keys, and type checks on every field before use.
- **Content Security Policy** (`site/_headers`): `default-src 'self'`, scripts only from the site itself plus `'wasm-unsafe-eval'`, `object-src 'none'`, `frame-ancestors 'none'`, and `base-uri 'self'`.

**Evidence (verified):** `crates/morrow-wasm/tests/verify_wasm.mjs` runs against the built module. It checks the import and export lists, rejects malformed UTF-8, duplicate keys, and deep nesting, and exercises the compile, run, replay, profile, checkpoint, and interface operations. It also runs one Morrow Replay round trip: `debug_open` on a recording, `debug_calls`, `debug_fork` at a reply, `debug_provide`, `debug_compare`, and `debug_test`, then runs the exported test. The Rust unit tests in `crates/morrow-wasm/src/tests.rs` cover the remaining debug operations (`debug_seek`, `debug_step`, `debug_timeline`, `debug_switch`, `debug_transcript`, `debug_close`) and the session caps, including the aggregate checkpoint cap. `mise run test-site` runs the lab logic against the bundled WASM and loads every page in headless Chrome.

**Open:** The CSP allows `style-src 'unsafe-inline'`. Nobody outside the project has reviewed the site's DOM handling of script output.

## Security properties and enforcement

An "invariant" below is a property that must hold for every input. Each row names where it is enforced and what checks it.

| Property | Enforced in | Checked by |
| --- | --- | --- |
| No `unsafe` code in the compiler, VM, or facade | `unsafe_code = "forbid"` in the workspace `Cargo.toml`, inherited by every crate except `morrow-ffi` and `morrow-wasm` | `cargo clippy` in `mise run check` |
| `unsafe` only where the C ABI or WASM exports need it | `morrow-ffi`: `deny(unsafe_code)` with local `allow` on roughly 200 `unsafe` blocks and functions. `morrow-wasm`: `deny(unsafe_code)`, used only for `#[unsafe(no_mangle)]` export attributes | Clippy `undocumented_unsafe_blocks` requires a `SAFETY:` comment on each block in `morrow-ffi`. Soundness is reviewed by the authors only (open). |
| No ambient OS access in the core | `#![no_std]` in `morrow-core`, `morrow-syntax`, `morrow-compiler`, `morrow-bytecode`, and `morrow-vm`; no third-party dependencies | `cargo check -p morrow-lang -p morrow-ffi --no-default-features` in `mise run check` |
| No panics, unchecked arithmetic, or unchecked indexing in production code | Clippy `deny` on `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `arithmetic_side_effects`, `as_conversions`, `string_slice`, `unreachable`, `todo`; `overflow-checks = true` in release builds | `mise run check` |
| Unwinds never cross the C ABI | `catch_unwind` around every entry point, returning `MORROW_ERR_INTERNAL` (`crates/morrow-ffi/src/util.rs`) | `crates/morrow-ffi/tests/ffi.rs`, `mise run test-ffi` |
| Only verified bytecode runs | `decode` and `validate` in `crates/morrow-bytecode` | `crates/morrow-bytecode/tests`, DST workload 2 |
| Charge before work and before allocation | `crates/morrow-vm/src/vm.rs`, `crates/morrow-vm/src/heap.rs`, `crates/morrow-core/src/costs.rs` | `conformance/limits` (exact fuel and one-short boundaries), DST workload 1 fault injection at `F` and `F - 1`, `M` and `M - 1` |
| No leaks after any run or trap | Iterative release in `crates/morrow-vm/src/heap.rs` | Every corpus case and DST run asserts zero live objects and bytes |
| Deterministic results | Finite floats, sorted maps, fixed fuel schedule | DST workloads 1 to 4, corpus stepped and deferred replays, Rust vs C ABI parity |
| External observation changes nothing | Tools use `Vm::resume(.., 1)` and `Vm::inspect` from outside the interpreter loop | DST workload 3 (1-fuel slices), `crates/morrow/tests/debug_session.rs`, `replay_session.rs`, `profile.rs` |
| Host calls only through bound externs | `Linker::instantiate` returns `LinkError::UnboundExtern` unless every declared `extern fn` is bound (`crates/morrow/src/linker.rs`) | Exercised by every corpus `host/` case; no dedicated negative test yet (open) |
| Restore and open validate before use | `crates/morrow-vm/src/snapshot.rs`, `crates/morrow/src/sealed.rs` | DST workload 4, `checkpoint.rs`, `sealed_checkpoint.rs` |
| Refinements and contracts are never silently dropped from compiled source | `crates/morrow-compiler/src/check.rs`, `emit.rs`, `prove.rs` | `crates/morrow-compiler/tests/v012_contracts.rs`, 21 conformance cases added for v1.0 |

## Questions for the auditor

1. Can any `.mrb` image that passes `validate` read or write outside its frame, stack, or arena, or run without paying fuel?
2. Can any `MRCK` input that passes restore validation produce a VM state that the same program could not reach by itself?
3. Are the hand-written SHA-256, HMAC-SHA256, and constant-time comparison correct and free of timing leaks on the supported targets?
4. Are the roughly 200 `unsafe` blocks and functions in `crates/morrow-ffi` sound, including every pointer, length, and ownership transfer documented in `morrow.h`?
5. Is there any operation whose native work grows faster than the fuel it charges (for example deep equality, sorting, regex matching, JSON decoding, or debug formatting)?
6. Can adversarial source make the compiler or prover use unbounded time or memory within the documented limits?
7. Does the static prover ever claim a refinement holds when it does not? This matters for internal refined values, which have no runtime check. Workload 5 tests this on generated programs and found two gaps, both fixed in 1.5.0: `let _: R = v` skipped the obligation, and record fields read a local in declaration order after another field had reassigned it. Review of the 1.5.0 prover changes found and fixed more: refined bindings inside contract clauses and `where` predicates were never proven, a `match` guard that changed the matched field let a later arm assume the old value, and some declaration orders silently dropped the innermost predicate of a chain of more than 64 aliases. Workload 5 now generates each of these shapes, and `crates/morrow-compiler/tests/prove_order.rs` checks that verdicts do not depend on declaration order.
8. Can any WASM RPC sequence exceed the session caps or retain memory after `debug_close`?

## Reproducing the checks

Run these from the repository root on the frozen release candidate. The tools are pinned in `mise.toml`.

```sh
# Formatting, build, clippy (all lints as errors), every test, doc tests, decision records.
mise run check

# C99, C++20, Zig, Go, Python, C#, Java, and JS/WASM bindings against the C ABI.
mise run test-ffi

# Conformance corpus only.
cargo nextest run -p morrow-conformance --test corpus_tests --no-capture

# 20,000-base-seed deterministic simulation soak over every workload (release build).
mise run soak

# Long 5,200,000-base-seed soak; rewrites conformance/soak_report.json. About two hours on 16 cores.
mise run soak-long

# WASM: zero imports, five exports, every RPC operation.
cargo build --target wasm32-unknown-unknown --profile size -p morrow-wasm
node crates/morrow-wasm/tests/verify_wasm.mjs

# Site pages and labs in headless Chrome (needs Node 22+ and Chrome).
mise run test-site
```

A failing DST seed is reproducible on its own: `cargo run --release -p morrow-conformance --bin morrow-soak -- --only <workload> --weights <workload>=100 --start <seed> --seeds 1`. The soak failure report prints this command for every failing seed.

## Before the audit starts

- Tag a release candidate and freeze `spec/`, `conformance/`, and the C ABI for the audit's duration.
- The 5,200,000-base-seed soak report (`conformance/soak_report.json`) was regenerated on v1.5.0 (`0` failures); re-run `mise run soak-long` on any frozen audit candidate tag after further compiler or VM changes.
- Publish the tag, the commands above, and their output to the auditor.
- After the audit, link the auditor's report from this document. Until then, Morrow must not claim a completed third-party audit.
