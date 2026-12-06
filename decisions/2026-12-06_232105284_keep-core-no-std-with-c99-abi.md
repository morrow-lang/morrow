+++
schema_version = 1
id = "01M96TJE044A55PDZW56V88NYP"
title = "Keep core no_std with C99 ABI"
date = "2026-12-06"
status = "proposed"
tags = ["architecture", "ffi", "footprint"]
+++

## Decision

Core crates (`morrow-core`, `morrow-bytecode`, `morrow-syntax`, `morrow-compiler`, `morrow-vm`) are `#![no_std]` plus `alloc` with zero third-party dependencies, exposed to Rust via a facade crate and to C, Zig, and Go via a hand-written opaque-handle C99 header (`c/include/morrow.h`).

## Why

Enforcing `#![no_std]` makes ambient filesystem, network, clock, and RNG imports structurally impossible in the core VM while keeping stripped release size under the 300 KiB zdeck budget. A single clean C99 ABI unlocks C, Zig, and Go immediately while conformance fixtures remain ready for future native ports.

## Consequences

- Zero external crate bloat and compile-time isolation of the sans-I/O sandbox boundary.
- Diagnostics and traps use a small hand-written JSON serializer instead of serde.
