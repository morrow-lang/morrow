+++
schema_version = 1
id = "01M9732Y4JEK2FPEG6GXTAZNTZ"
title = "Source-Only Embedded Standard Library and Dotted Imports"
date = "2026-12-07"
status = "accepted"
tags = ["stdlib", "language", "size", "determinism"]
+++

## Decision

Ship std as pure Morrow source modules under std/*.mr (zero extern fn, verified with in-file tests), embedded via include_str! in a zero-dependency #![no_std] morrow-std crate. Extend imports to import a.b [as alias] (binding the final segment or alias while keeping canonical dotted paths for externs), reserve std / std.* module names, add three string/byte VM builtins (String.bytes, String.chars, List<Int>.to_utf8), and prune unreachable functions during bytecode emission.

## Why

Users expect batteries-included utilities (math, text, lexical paths, hex/base64 encoding, semver) without sacrificing Morrow's +205 KiB VM-only binary footprint or sans-I/O determinism.

## Consequences

- VM-only hosts add zero bytes for std.
- Programs only pay bytecode size and fuel for std functions they actually call, and importing std never adds host capabilities.
