+++
schema_version = 1
id = "01M9732Y4FAAP4NASGN7PAGABD"
title = "Rich Multi-Label Diagnostics, Machine-Applicable Fixes, and Shared Renderer"
date = "2026-12-07"
status = "accepted"
tags = ["diagnostics", "errors", "cli", "lsp"]
+++

## Decision

Extend Diagnostic additively with optional primary label, secondary labels, notes, and structured Fix edits (Applicability: MachineApplicable, MaybeIncorrect, HasPlaceholders) plus bounded Damerau-Levenshtein suggestions in morrow-core. Move rustc-style rendering into morrow-core/src/render.rs (#![no_std]) and enrich TrapFrame with source spans and TrapKind::help(). Preserve all existing JSON keys and add schema_version: 1.

## Why

Morrow handles recoverable errors as values (Result/Option with ?, let-else, exhaustive match) and unrecoverable sandbox/contract failures as deterministic Traps. To serve both human developers and AI agents well, compiler diagnostics and runtime traps need multi-span annotations, fuzzy name suggestions, machine-applicable edits, and one shared renderer across CLI, LSP, and FFI.

## Consequences

- Both morrow check --json and morrow lsp quick-fixes share one deterministic source of truth with zero external crates.
- Existing conformance cases and FFI callers stay backwards-compatible.
