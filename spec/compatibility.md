# Morrow v1.0 Compatibility Contract

A host, tool, or port built against Morrow v1.0 keeps working with every later v1.x release. This document lists each surface that Morrow versions on its own, what stays compatible across v1.x, and what does not. Breaking a guarantee below requires Morrow v2.0 or a new version number on that surface.

Terms used here:

- **v1.x** means every release from v1.0 up to, but not including, v2.0.
- **Image** means one encoded `MRBC` program (a `.mrb` file or the bytes from `Program::to_bytes`).
- **Additive** means new items may appear, but existing items keep their names, types, numbers, and meaning.

## Summary

| Surface | Version in v1.0 | Guaranteed across v1.x | Not guaranteed |
| --- | --- | --- | --- |
| Language syntax and semantics | Morrow v1.0 | Programs that compile under v1.0 keep compiling with the same meaning. New keywords are contextual only. | The exact set of programs the static prover can prove. Wording of diagnostics. |
| `MRBC` bytecode | Format `2` and `3`, builtin tables `2` and `3` | Every v1.0 image decodes and runs with the same value or trap, `fuel_used`, and `mem_peak`. | Identical bytes when the same source is recompiled by a different release. |
| Fuel and logical memory schedule | Fuel schedule `1`, memory accounting `1` | Same fuel and same logical bytes, in the same order, for the same image, arguments, limits, and host replies. | Wall-clock speed and native memory use. |
| Execution checkpoints | `MRCK` `1` | A checkpoint restores on any v1.x VM with the same image and continues bit for bit. | Restoring over a different image. Host state. |
| Sealed checkpoints | `MRSE` `1` | Envelope layout, HMAC-SHA256 tag, and verify-before-restore order. | Key storage, rotation, and replay protection (host duties). |
| Transcripts | Transcript JSON `1` | A transcript replays strictly on any v1.x release against the same image. | Replay against a recompiled or changed program. |
| C ABI | `MORROW_ABI_VERSION` `1` | Symbols, signatures, struct layouts, status codes, and ownership rules are additive only. | Behavior of symbols added after the host was built. |
| Host bindings | Supported tier vs. experimental tier | Supported bindings keep backward-compatible wrapper APIs across v1.x (see [Host bindings](#host-bindings)). | Experimental wrapper APIs (Go without cgo, Ruby, Julia, Crystal, Odin, D, Nim, Ada). |
| Versioned JSON reports | See [Versioned JSON reports](#versioned-json-reports) | Additive changes within a version. Morrow's readers accept v1.0 output of the same version. | Byte-identical output across releases. Unversioned reports. |
| Diagnostic codes | `E0xxx`, `W0xxx` | A code keeps its meaning and is never reused. | Message, label, note, hint, and fix text. |
| Host policy trust boundary | Language v1.0 | Every refinement and contract is proven or checked at runtime, or the program is rejected. | Enforcement against hand-crafted or modified bytecode. |

## Language syntax and semantics

- A program that compiles under v1.0 compiles under every later v1.x release and has the same observable behavior: the same values, traps, `fuel_used`, and `mem_peak` when run from the same image (see [MRBC bytecode](#mrbc-bytecode) for recompilation).
- New syntax is added only through contextual keywords, like `where`, `requires`, and `ensures` in v0.12. A contextual keyword is a keyword only in one grammar position and stays a valid identifier everywhere else, so existing names never break. The reserved words in [language.md](language.md) Section 1 stay reserved.
- **Deprecation policy:** A deprecated form keeps compiling for all of v1.x. The compiler reports a warning (a `W` code) that names the replacement, with a machine-applicable fix where one exists. Removal happens only in v2.0.
- **Bug fixes and soundness tightening:** If the compiler accepts a program that this specification rejects (including unsound refined types, unchecked contract or wildcard bindings, or alias chains past the depth limit), a v1.x release may start rejecting it. Every such fix is listed in [CHANGELOG.md](../CHANGELOG.md) and the release notes.
- **Static prover:** The prover behind `E0410`, `E0412`, `E0420`, and `E0421` may get stronger in v1.x. A stronger prover can remove `E0410` "cannot prove" errors. It can also report a definite violation that an earlier release missed. Such code fails its runtime check every time it runs, so the new error moves a guaranteed trap to compile time. Release notes list these changes.

## MRBC bytecode

- `MRBC` format versions `2` and `3` and builtin table versions `2` and `3` are frozen. v1.x adds no opcodes, builtins, sections, header flags, or trap kinds (see [bytecode.md](bytecode.md) Section 6).
- **Decoding:** Every v1.x decoder accepts every image the v1.0 decoder accepts. Every v1.x VM runs it with the same value or trap, `fuel_used`, and `mem_peak`.
- **Recursive declarations since 1.3.** A type ID can refer back to a record or enum with a finite base case. Earlier verifiers reject such images. Upgrade all readers before distributing them. Existing images use the same representation and keep their behavior.
- **Encoding:** `encode` keeps writing the lowest version that can represent the program, so `encode(decode(bytes)) == bytes`.
- **Identical-image reproducibility:** The same image, arguments, limits, and host replies give bit-for-bit identical results on every v1.x VM, platform, and port. This is the guarantee to rely on.
- **Cross-release recompilation:** Compiling the same source with two different releases may produce different images, and so different `fuel_used` and `mem_peak`. Canonical lowering is fixed within a release, not across releases. Hosts that set exact fuel or memory budgets, store fuel goldens, or keep checkpoints and transcripts should ship and pin the image, not the source.
- A future format would use a new `format_version`. v1.x decoders reject unknown versions with `DecodeError`.

## Fuel and logical memory schedule

- Fuel schedule version `1` and logical memory accounting version `1` ([vm-and-limits.md](vm-and-limits.md) Sections 3, 4, and 9) are frozen.
- Optimizations must keep the numbers. Guarded fast paths in the VM charge exactly what the plain interpreter charges, and the simulation tests compare both.
- The `fuel_schedule_version` header field names the schedule. A VM rejects images and checkpoints that name a schedule it does not implement.
- Not covered: wall-clock time, native allocator use, and binary size. These may change in any release.

## Checkpoints and sealed envelopes

**`MRCK` v1** ([vm-and-limits.md](vm-and-limits.md) Section 7):

- The layout, value tags, heap object tags, and restore validation rules stay as specified.
- A checkpoint written by any v1.x VM restores on any v1.x VM built with the `snapshot` feature, over the same image (the header carries the image's SHA-256), and continues with the same value or trap, `fuel_used`, and `mem_peak`.
- Not covered: restoring over a different image (always rejected), host state (hosts save and restore it themselves), and authenticity. `MRCK` validates structure, not origin.

**`MRSE` v1** ([vm-and-limits.md](vm-and-limits.md) Section 8):

- The envelope layout, HMAC-SHA256 over the whole prefix, constant-time tag comparison, and the order "authenticate, then check `workflow_id`, then restore `MRCK`" stay fixed.
- Not covered: key generation, secret storage, key rotation, replay protection, and side-effect deduplication. These are host duties. `created_at_ms` is whatever the host wrote; Morrow never reads a clock.

## Transcripts

- Transcript JSON version `1` (`"version": 1`) stays readable by every v1.x release. Its members are frozen exactly: the reader rejects unknown keys, so v1.x writers add no members. Any change needs transcript version `2`.
- **Strict replay:** `replay_transcript` (CLI `morrow replay`) succeeds only when all of these hold. Any difference is an error, never a silent pass.
  - The program's SHA-256 matches the recorded digest.
  - Every host call matches the recording in order: same extern name and arguments, none extra or missing.
  - The final value or trap, `fuel_used`, and `mem_peak` are identical.
- Not covered: replaying a transcript against a recompiled or changed program. Use `morrow impact` for that; it reports differences instead of failing on the first one.

## C ABI v1

[ffi-and-conformance.md](ffi-and-conformance.md) Section 2 holds the full rules. In short, within `MORROW_ABI_VERSION = 1`:

- **Symbol signatures:** Existing `morrow_*` functions keep their names, parameters, return types, and calling convention. New functions may be added.
- **Struct layouts:** `morrow_str`, `morrow_bytes`, `morrow_limits`, and `morrow_stats` keep their fields, size, and alignment.
- **Status codes:** `MORROW_OK` (`0`) through `MORROW_ERR_CONFIG` (`13`) and `MORROW_ERR_INTERNAL` (`255`) keep their numbers. New codes get new numbers. Hosts treat unknown non-zero codes as errors.
- **Ownership:** Owned, borrowed, and transferred handles, buffers, and strings keep the rules in `morrow.h`.

## Versioned JSON reports

Each versioned report names its version in a JSON member. Within one version:

- Existing members keep their name, JSON type, and meaning. New members may be added, except in transcripts (see [Transcripts](#transcripts)). Tools outside Morrow should ignore members they do not know.
- Every v1.x reader in Morrow accepts reports that v1.0 writes with the same version.
- One release always writes byte-identical output for the same input, so reports can be diffed in CI. A later release may add members, so compare reports made by the same release.

| Report | Produced by | Version member |
| --- | --- | --- |
| [Configuration explanation](configuration.md#explanations-and-limits) v1 | `morrow config explain --json`, `ConfigExplanation::to_json` | `"format": "morrow-config-explanation"`, `"version": 1` |
| [Collection entry explanation](configuration.md#explanations-and-limits) v2 | `config explain --json` on an entry | `"format": "morrow-config-explanation"`, `"version": 2` |
| [Output explanation](configuration.md#explanations-and-limits) v1 | `config explain --output-path POINTER --json`, `OutputExplanation::to_json` | `"format": "morrow-config-output-explanation"`, `"version": 1` |
| [Layer effect](configuration.md#explanations-and-limits) v1 | `config explain --without-layer NAME --json`, `LayerEffect::to_json` | `"format": "morrow-config-layer-effect"`, `"version": 1` |
| `morrow-profile` v1 | `morrow profile --json`, `morrow::profile` | `"format": "morrow-profile"`, `"version": 1` |
| `morrow-impact` v1 | `morrow impact --json`, `morrow::impact` | `"format": "morrow-impact"`, `"schema_version": 1` |
| `morrow-reach` v1 | `morrow reach --json`, `morrow_program_export_reaches_json` | `"schema_version": 1` |
| `morrow-contract` v1 | `morrow bindgen --lang contract`, `morrow_program_verify_contract_json` input | `"schema_version": 1`, plus `contract_sha256` over the canonical contract |
| Transcript v1 | `morrow run --record`, `Transcript::to_json` | `"version": 1` (see [Transcripts](#transcripts)) |
| Diagnostics | `diagnostics_to_json`, `--json` on `check` and `test` | No version member. Top-level `ok` and `diagnostics` and per-diagnostic `code`, `severity`, `message`, and spans are stable; other members are additive. |

**Experimental, not covered:** `morrow compare --json` (`morrow-compare`) and `morrow explore --json` (`morrow-explore`) have no version member in v1.0. Their shape may change in any v1.x minor release. They join this contract once they carry a `format` and `version` member.

## Diagnostic codes

- A code (`E0410`, `W0001`, ...) keeps the class of problem it reports for all of v1.x and is never reused for something else. `morrow explain <code>` documents each one.
- New codes may be added. An existing warning does not become an error within v1.x.
- Not covered: message text, labels, notes, hints, fix titles, and the exact edits of machine-applicable fixes. Tools should match on `code`, not on prose.

## Host policy trust boundary

Refined types, host policies, and function contracts are a guest-side safety net. They are not a sandbox boundary.

Guaranteed:

- The compiler never silently drops a refinement or contract. Each one is proven statically, compiled into an always-on runtime check, or rejected with an explicit error:
  - a non-`Bool` predicate (`E0200`);
  - a predicate or clause that can reach an `extern fn` (`E0342`);
  - a value it cannot prove where a refined type is required (`E0410`);
  - `assume` outside a test (`E0430`).
- In an image compiled from source by the reference compiler, refined `extern fn` parameters and `requires` clauses are checked before every host call, refined results and `ensures` clauses right after it, and refined export parameters on entry ([types.md](types.md) Section 8).

Not guaranteed:

- **Hostile bytecode:** The checks are ordinary instructions inside the guest image. The VM and the bytecode verifier do not know about refinements or contracts. A hand-crafted or modified `.mrb` can leave the checks out and still load. A host that runs bytecode it did not compile itself must re-validate every privileged input inside its own `extern fn` callback.
- **Interface contracts:** Refinements erase to their base types in the program schema, `morrow bindgen` output, and the contract digest (`morrow-contract` v1 records `(Int) -> Int` for a `Percent` parameter). `requires` and `ensures` clauses are not part of the contract either. Contract verification therefore cannot detect a guest that dropped or weakened a predicate.
- **Internal refinements:** Refined arguments to internal functions, refined return values, annotated `let` bindings, record fields, collection elements and enum payloads rely on the static proof and have no runtime check. Their correctness depends on the prover being sound. Host boundaries and exports are always checked at runtime.

## Host bindings

All host bindings sit on top of the frozen Rust core, WASM runtime, or C ABI v1, so compiled bytecode and C ABI behavior stay compatible across v1.x everywhere. Wrapper API stability is split into two tiers:

- **Supported in v1.x:** Rust (`morrow-lang`), C (`c/include/morrow.h`), C++20, Zig, Go, Python, JavaScript/TypeScript (WASM), Swift, C#, and Java/Kotlin. Existing wrapper APIs stay backward-compatible across v1.x.
- **Experimental (outside the v1.x wrapper promise):** Ruby, Julia, Crystal, Odin, D, Nim, and Ada. Their underlying C ABI v1 calls stay compatible, but their wrapper APIs may change in a v1.x minor release or lag new features. The Go package without cgo (`go/embedded`) embeds the Rust core directly and has its own v0 version.

## Surfaces outside this contract

Anything not listed above may change in a v1.x minor release. This includes human-readable CLI output, LSP and DAP message details, the `morrow-wasm` JSON RPC (versioned separately through `morrow_abi()`), the `DebugSidecar` Rust structure, the Rust APIs of the internal crates (`morrow-core`, `morrow-syntax`, `morrow-compiler`, `morrow-bytecode`, `morrow-vm`), experimental host binding wrappers (Go without cgo, Ruby, Julia, Crystal, Odin, D, Nim, Ada), and the scaffolding that `morrow init` generates.
