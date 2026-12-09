+++
schema_version = 1
id = "01M9D0NDTB2GER9J1BZED5WPHB"
title = "Multi-language bindgen over shared contract verification"
date = "2026-12-09"
status = "accepted"
tags = ["bindgen", "ffi", "bindings"]
+++

## Decision

Extend morrow bindgen to emit typed wrappers for Go, TypeScript, Python, Swift, C#, and Zig over each language's existing host library, delegating load-time structural verification to a shared canonical verifier (morrow_program_verify_contract_json).

## Why

A single program hash cannot validate plugins that import a subset of an interface, and duplicating structural verification across seven generated languages risks security drift. Keeping emitters thin over existing wrappers avoids duplicating FFI plumbing.

## Consequences

- All seven targets share one canonical contract projection and load-time structural verifier.
- Nested Option<Option<T>> and guest Result::Err stay distinct from host exceptions and VM traps.
- Generated targets can be compile-checked against a shared kitchen-sink interface in CI.
