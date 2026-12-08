+++
schema_version = 1
id = "01M9AM59Z0QZHDH06ZJYJ65FAC"
title = "Pre-decoded FastPlan superinstructions in VM"
date = "2026-12-08"
status = "accepted"
tags = ["vm", "performance", "determinism"]
+++

## Decision

Compile a 1-to-1 pc-indexed FastPlan of pre-decoded instructions and fused superinstructions on Instance instantiation without changing the MRBC bytecode wire format.

## Why

Inline lookahead inside the raw bytecode loop grew the hot interpreter and added branch mispredictions, while pre-decoding once on instantiation eliminates per-op bit unpacking and layout lookups while preserving exact instruction-level fuel, memory, trap, and slice equivalence against raw Vm execution.

## Consequences

- Cold plugin calls drop from 27.51 us to 17.77 us (1.20x faster than Lua 5.5), warm 50-branch p95 drops to 12.15 us (lower than Lua 5.5), sieve runs 3.2x faster, and fib runs 2.1x faster.
- Zero MRBC bytecode format change; differential DST tests verify FastPlan matches raw Vm::call and single-step slices across 2,000 seeds.
- Stripped VM-only binary delta increases by ~34 KiB (221 KiB to 255 KiB), still 13% smaller than liblua.so.5.5 and 6.2x smaller than Rhai.
