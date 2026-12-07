+++
schema_version = 1
id = "01M96Z41P4RSHEKMA4KMGCR28Z"
title = "Lower inline lambdas and pipelines at compile time"
date = "2026-12-07"
status = "proposed"
tags = ["language", "compiler", "vm"]
+++

## Decision

Support `|>` pipelines and inline lambdas (`|x| expr`, `|acc, x| expr`) on built-in `List`, `Option`, and `Result` combinators by lowering them to snapshot loops at compile time, keeping function values out of data types.

## Why

Provides joyful functional expressiveness for completers and build recipes with zero closure heap allocations, zero dynamic dispatch, and identical fuel to hand-written loops while preserving static `reachable_externs` analysis.

## Consequences

- Zero new runtime heap tags or C99 ABI types; acyclic reference counting stays intact.
- First-class escaping closures remain deferred past v0.2.
