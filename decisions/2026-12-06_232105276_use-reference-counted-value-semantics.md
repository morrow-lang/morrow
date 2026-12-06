+++
schema_version = 1
id = "01M96TJDZW85NN2SCC5P7Y54ZK"
title = "Use reference-counted value semantics"
date = "2026-12-06"
status = "proposed"
tags = ["memory", "vm", "types"]
+++

## Decision

Morrow v0.1 provides pure value semantics backed by an arena heap with specified reference counts and copy-on-write mutation, with no cyclic or recursive types in v0.1.

## Why

Pure value semantics eliminate observable aliasing across ports while copy-on-write avoids O(n^2) copying when hooks or build recipes append to lists and maps in loops. Explicit reference counts make memory reclamation deterministic without tracing GC pauses or timing variance.

## Consequences

- Arena live-object count reaches zero after every run, turning leaks into immediate test failures.
- Ports must follow the specified per-opcode ownership transitions (`LOAD`/`TAKE`/`STORE`) so copy-on-write fuel and memory match exactly.
- Recursive data types are deferred past v0.1.
