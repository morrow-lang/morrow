+++
schema_version = 1
id = "01M96TJE01P29BMYTM5KKVMQVA"
title = "Define deterministic fuel and logical memory"
date = "2026-12-06"
status = "proposed"
tags = ["determinism", "security", "limits"]
+++

## Decision

Morrow v0.1 defines fuel costs over bytecode instructions and builtins, and memory limits over a fixed logical-byte table independent of host allocator overhead or pointer width, always charging before performing work.

## Why

Host allocators and pointer layouts vary across Rust, C, Zig, and Go; specifying logical sizes and bytecode fuel tables in `spec/` ensures identical scripts trap at the exact same instruction on every target.

## Consequences

- Exact cross-target trap parity at `fuel - 1` and `memory - 1` boundaries, verifiable by deterministic simulation testing.
- Lowering changes or optimizations alter observable counters, so v0.1 fixes canonical lowering with no optimizer.
