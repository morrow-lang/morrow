# Morrow v0.1 Specification

Morrow is a tiny, statically typed, deterministic, sandboxed embeddable language designed for Rust, C, Zig, and Go host applications.

This directory is the single source of truth shared by the Rust reference implementation, the C99 ABI (`c/include/morrow.h`), host bindings (`c/`, `zig/`, `go/`), and future native VM ports verified against `conformance/`.

## Specification Documents

1. [language.md](language.md) — Lexical structure, grammar, expressions, statements, modules, host declarations, and formatting rules.
2. [types.md](types.md) — Static type system, bidirectional local inference, mutability, pure value semantics, exhaustiveness, and v0.1 boundaries.
3. [bytecode.md](bytecode.md) — `MRBC` v1 binary image format, fixed 32-bit instruction ISA, opcode table, builtin table, canonical lowering, and load-time verification.
4. [vm-and-limits.md](vm-and-limits.md) — Deterministic `Int`/`Float`/`Map`/`String` semantics, reference-counted copy-on-write arena, exact fuel schedule, logical memory byte table, and trap model.
5. [ffi-and-conformance.md](ffi-and-conformance.md) — Rust embedding API, C99 `morrow.h` ABI & ownership rules, shared conformance `.mr` test format, canonical JSON output, and deterministic simulation testing (DST) invariants.

## Design Invariants

- **Sans-I/O core:** The compiler and VM have zero ambient filesystem, network, environment, wall-clock, or OS RNG access. Every external capability enters explicitly through host-declared `extern fn` bindings.
- **Deterministic execution:** Identical verified bytecode, arguments, limits, and host callback transcript always produce bit-for-bit identical output values, traps, fuel counts, and peak logical memory bytes across platforms and ports.
- **Bounded resources:** Compilation, bytecode validation, and execution enforce explicit size, nesting, call-depth, fuel, and logical memory limits. Charges always precede allocation or variable work.
- **Zero panics on untrusted input:** Malformed source text, malformed bytecode, resource exhaustion, and bad host values always return structured diagnostics, `DecodeError`, or `Trap` values.
