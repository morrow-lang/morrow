# Morrow v1.6 Specification

Morrow is a tiny, statically typed, deterministic, sandboxed embeddable language designed for Rust, C, C++, Zig, Go, Python, Swift, C#, Java, TypeScript/WASM, and 7 additional native host ecosystems.

This directory is the single source of truth shared by the Rust reference implementation, the C99 ABI (`c/include/morrow.h`), all 17 host ecosystems, and future native VM ports verified against `conformance/`. It describes Morrow v1.6. [compatibility.md](compatibility.md) states which parts stay stable across v1.x.

## Specification Documents

1. [language.md](language.md): Lexical structure, grammar, expressions, statements, modules, capability contracts, refined types (`where`), function contracts (`requires` / `ensures`), host policies, `assume` and mock call ordinals in tests, static `impl` methods, generic functions, host declarations, and formatting rules.
2. [types.md](types.md): Static type system, [Unicode case conversion](types.md#string-case-conversion), [text offsets and editor navigation](types.md#text-offsets-and-editor-navigation), bidirectional local inference, mutability, pure value semantics, exhaustiveness, refinement erasure and subtyping, contract diagnostics (`E0410`, `E0412`, `E0420`, `E0421`, `E0430`), and deferred features.
3. [bytecode.md](bytecode.md): `MRBC` v2/v3 binary image format (lowest-version encoding), fixed 32-bit instruction ISA, opcode table, builtin table (`0..=66`), canonical lowering, load-time verification, the v1.0 format freeze, and the `DebugSidecar` provenance tables.
4. [vm-and-limits.md](vm-and-limits.md): Deterministic `Int`/`Float`/`Map`/`String` semantics, reference-counted copy-on-write arena, exact fuel schedule, logical memory byte table, trap model, `Vm::call_site()`, `MRCK` v1 checkpoints, `MRSE` v1 sealed checkpoint envelopes, schedule stability, and external observation (debugger, Replay, profiler, coverage).
5. [ffi-and-conformance.md](ffi-and-conformance.md): Rust embedding API, C99 `morrow.h` ABI & ownership rules, the C ABI v1 additive guarantee, shared conformance `.mr` test format and corpus coverage, canonical JSON output, and deterministic simulation testing (DST) invariants.
6. [compatibility.md](compatibility.md): The v1.0 stability contract: what stays compatible across v1.x for each independently versioned surface, and what a host must still enforce itself.
7. [configuration.md](configuration.md) covers the optional strict CLI and Rust inputs, schema rules, observed input history and result reuse.

## Design Invariants

- **Sans-I/O core:** The compiler and VM have zero ambient filesystem, network, environment, wall-clock, or OS RNG access. Every external capability enters explicitly through host-declared `extern fn` bindings.
- **Deterministic execution:** Identical verified bytecode, arguments, limits, and host callback transcript always produce bit-for-bit identical output values, traps, fuel counts, and peak logical memory bytes across platforms and ports.
- **Bounded resources:** Compilation, bytecode validation, and execution enforce explicit size, nesting, call-depth, fuel, and logical memory limits. Charges always precede allocation or variable work.
- **Zero panics on untrusted input:** Malformed source text, malformed bytecode, resource exhaustion, and bad host values always return structured diagnostics, `DecodeError`, or `Trap` values.
