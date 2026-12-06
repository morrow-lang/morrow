+++
schema_version = 1
id = "01M96TJDZT3PHSAAKZTSDX7AA6"
title = "Use stack VM with 32-bit bytecode"
date = "2026-12-06"
status = "proposed"
tags = ["vm", "bytecode", "architecture"]
+++

## Decision

Morrow v0.1 compiles to a versioned little-endian `MRBC` bytecode image with fixed 32-bit instructions (8-bit opcode + 24-bit operand) executed on a stack virtual machine with indexed per-frame locals.

## Why

Fixed-width instruction indices prevent mid-instruction jumps, simplify load-time stack-height validation, minimize code size toward the < 300 KiB stripped budget, and keep temporary value lifetimes explicit for deterministic reference counting across future C, Zig, and Go ports.

## Consequences

- Simple, portable interpreter and single-pass codegen with no optimizer drift in v0.1.
- Slightly higher dispatch count than a register VM on tight inner loops.
