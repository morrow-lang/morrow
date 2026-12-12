+++
schema_version = 1
id = "01M9KJ2H7WMG2Q5BQTTDM32S7E"
title = "Refined types, host policies, always-on contracts, and assume"
date = "2026-12-11"
status = "accepted"
tags = ["language", "compiler", "contracts", "refinements", "security", "v0.12"]
+++

## Decision

Add contextual `where` predicates on type aliases (with optional `else` diagnostic text and `Type.of` smart constructors), `requires`/`ensures` function contracts, host policies expressed as refined extern parameters, and test-only `assume(cond)`, with a sound diagnostics-only static prover and always-on runtime enforcement.

## Why

One pure predicate mechanism covers bounded values, explicit host policies, and function contracts with minimal syntax. Keeping the prover diagnostics-only preserves canonical bytecode lowering and exact fuel parity, while documenting clearly that compiled checks live in guest bytecode so hosts loading untrusted `.mrb` must re-enforce privileged policies at host dispatch.

## Consequences

- Zero new VM opcodes and zero new `TrapKind` variants; v0.9 programs compile to identical MRBC v2/v3 bytes.
- Static analysis emits teacher-grade diagnostics (`E0410`, `E0412`, `E0420`, `E0421`, `E0430`) with omitted-default provenance and fix-its.
- Runtime checks always execute in compiled guest bytecode across all return paths and extern call boundaries, never silently elided; hosts accepting untrusted precompiled `.mrb` still enforce privileged policies at dispatch.
- `assume(cond)` lowers to a test-only discard signal without introducing new trap kinds.
