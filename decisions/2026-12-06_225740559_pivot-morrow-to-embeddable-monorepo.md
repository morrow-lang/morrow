+++
schema_version = 1
id = "01M96S7J6FXKV7B9FKX8Q19MMJ"
title = "Pivot Morrow to embeddable monorepo"
date = "2026-12-06"
status = "accepted"
tags = ["architecture", "repository"]
+++

## Decision

Pivot Morrow from a standalone native/actor compiler (archived as morrow-lang/morrow-native) to a tiny, statically typed, deterministic, sandboxed embeddable language developed in a single monorepo at morrow-lang/morrow.

## Why

In the agent era, standalone general-purpose languages struggle against Rust, Go, and TypeScript ecosystems, while host applications (such as zdeck and lithra) benefit from a small, strictly typed, fuel-bounded embeddable VM. Keeping the spec, shared conformance suite, Rust reference VM, C99 ABI, and future Zig/Go/C targets in one repository prevents version drift and enables cross-target differential testing on every commit.

## Consequences

- All host targets (Rust, C, Zig, Go) verify against the same spec and conformance corpus in lockstep.
- The language stays intentionally small (no Cranelift backend, actor scheduler, or web framework).
- Multi-language CI and Go/Zig subdirectory packaging rules must be maintained cleanly inside one repo.
