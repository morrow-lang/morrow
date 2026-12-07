+++
schema_version = 1
id = "01M96Z41P1A11K18RRASQXSYAF"
title = "Expose stepped VM runs and replayable transcripts"
date = "2026-12-07"
status = "proposed"
tags = ["vm", "determinism", "ffi"]
+++

## Decision

Expose a resumable state-machine API (`start`, `resume(slice_fuel)`, `provide`, `cancel`) alongside blocking `call`, paired with JSON flight-recorder transcripts and exact offline replay.

## Why

Hosts like zdeck need time-sliced execution and off-thread async host calls without blocking UI frames, while deterministic transcripts let any plugin failure replay bit-for-bit offline with identical fuel and memory.

## Consequences

- Slicing at any fuel interval produces identical results, traps, fuel, and peak memory with zero bytecode changes.
- Go, Zig, and C hosts can drive deferred host calls without foreign function-pointer callbacks.
