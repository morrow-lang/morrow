+++
schema_version = 1
id = "01M9FK4C72SKR8ZF5RK82708A8"
title = "Guarded VM fast paths over unchanged Value semantics"
date = "2026-12-10"
status = "accepted"
tags = ["vm", "performance", "determinism", "dst"]
+++

## Decision

Keep the 16-byte Value layout, MRBC bytecode format, and MRCK checkpoint format unchanged, and accelerate hot workloads via inlined reference-count fast paths, guarded loop superinstructions, and guarded scalar leaf-call execution.

## Why

NaN-boxing 64-bit integers and automatic compiler combinator fusion risk breaking logical memory accounting, trap ordering, and checkpoint graphs. Guarded VM fast paths preserve bit-for-bit slicing and trap equivalence while targeting measured bottlenecks.

## Consequences

- Every fused path guards fuel, bounds, uniqueness, and overflow before mutating state and falls back at the original PC.
- Inlined rc retain/decrement paths keep heap reclamation cold and cut string-heavy overhead.
- DST verification expands to check trap call chains, host-call sequences, and checkpoint parity at slice_fuel = 1.
- VM-only stripped binary size stays below liblua (301 KiB).
