+++
schema_version = 1
id = "01M98SRD2SG50M6C1S6Q0T12A2"
title = "Additive C ABI v1 Flight Recorder and Offline Replay Endpoints"
date = "2026-12-07"
status = "accepted"
tags = ["ffi", "c-abi", "replay", "determinism"]
+++

## Decision

Extend C99 ABI v1 additively in `c/include/morrow.h` and `crates/morrow-ffi` with `morrow_vm_set_recording`, `morrow_vm_take_transcript_json`, and `morrow_replay_json`, keeping `MORROW_ABI_VERSION` at 1 and preserving full binary compatibility with existing hosts.

## Why

Exposing flight recording and replay verification through the C ABI lets C, C++, Zig, Go, Python, Swift, C#, and JVM hosts capture production plugin failures as JSON transcripts and replay them bit-for-bit offline using `morrow replay`.

## Consequences

- Existing C99 ABI v1 callers remain 100% source- and binary-compatible.
- Every non-Rust host gains deterministic flight-recorder debugging.
