+++
schema_version = 1
id = "01M9AY18JT6DK7RBNQ2FKSJA9N"
title = "Expand stdlib, REPL, builtins, and C ABI hosts"
date = "2026-12-08"
status = "accepted"
tags = ["stdlib", "vm", "cli", "ffi", "bytecode"]
+++

## Decision

Add four additive BUILTIN_TABLE_V3 methods (List.sha256, List.unique, List.chunk, Map.merge), an interactive morrow repl command, ten pure std.* modules (26 total), and seven zero-dependency C ABI v1 host bindings (Odin, Crystal, Ruby, Julia, D, Nim, Ada; 17 ecosystems total).

## Why

Keep core VM bytecode MRBC v2 backward-compatible while covering common pure scripting tasks (time, cron, CSV, seeded PRNG, HMAC/UUIDv5, bits, args, templates, ignore globs, unified diffs) without ambient I/O or third-party Rust crates, and reuse C ABI v1 across every new host language.

## Consequences

- All 26 stdlib modules compile only when imported and carry granular Cargo features, so minimal VM builds stay tiny.
- Bytecode files using BUILTIN_TABLE_V3 IDs 61-64 require a v3-capable VM while older MRBC v2 bytecode remains valid.
- Sixteen non-Rust host ecosystems share one C99 ABI and flight recorder, with six newly added suites verified live in mise run test-ffi-extra.
