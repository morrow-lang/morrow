+++
schema_version = 1
id = "01M9D0NDSMS1QP1X9J4F18205N"
title = "Binary execution checkpoints (MRCK v1)"
date = "2026-12-09"
status = "accepted"
tags = ["vm", "checkpoints", "ffi", "security"]
+++

## Decision

Serialize paused VM executions into a versioned little-endian MRCK v1 binary format bound to the canonical program SHA-256, fuel schedule, and builtin table, exposing morrow_vm_snapshot and morrow_vm_restore in C ABI v1 with MORROW_ERR_CHECKPOINT = 12.

## Why

A dense, topologically ordered heap graph preserves copy-on-write sharing while letting restore recompute refcounts, free lists, and derived frame layouts in one pass. Validating frame call chains, stack heights, finite canonical floats, sorted maps, and host-supplied limit ceilings prevents crafted checkpoints from causing OOM, cycles, or capability widening.

## Consequences

- Paused runs migrate bit for bit across processes, architectures, and WASM.
- Restore enforces memory safety and host limit ceilings, while authenticity across untrusted storage remains the host's responsibility (such as HMAC).
- Snapshot and inspect code is feature-gated in morrow-vm to protect the minimal VM binary size.
