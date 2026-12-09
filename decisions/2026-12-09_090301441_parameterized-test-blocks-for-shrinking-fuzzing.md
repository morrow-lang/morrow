+++
schema_version = 1
id = "01M9D0NDT1SKG6CD4H468PM9WB"
title = "Parameterized test blocks for shrinking fuzzing"
date = "2026-12-09"
status = "accepted"
tags = ["testing", "fuzzing", "syntax"]
+++

## Decision

Extend existing test declarations with typed parameters (test "name"(xs: List<Int>) { ... }) and run deterministic SplitMix64 tape-based generation and shrinking outside the core VM via morrow test --fuzz.

## Why

Reusing test declarations avoids a new keyword, requires zero MRBC bytecode changes because parameter types already live in FuncDesc, and preserves mocks, assertions, formatting, and LSP lenses. Shrinking the draw tape guarantees valid finite floats and sorted maps across every type.

## Consequences

- Default fuzz seeds stay fixed for reproducible CI, with --seed random opt-in.
- Failing cases emit minimized JSON inputs and a replayable Transcript compatible with morrow replay --tests --debug.
- Plain morrow test runs a small bounded sample of parameterized tests so properties do not rot.
