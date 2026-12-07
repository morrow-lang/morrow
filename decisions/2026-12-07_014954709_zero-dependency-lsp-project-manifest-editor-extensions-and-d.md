+++
schema_version = 1
id = "01M9732Y4N8S20MY6R91VMWWT0"
title = "Zero-Dependency LSP, Project Manifest, Editor Extensions, and Deferred-Call Host Bindings"
date = "2026-12-07"
status = "accepted"
tags = ["lsp", "editors", "ffi", "tooling"]
+++

## Decision

Add a zero-dependency morrow-lsp crate behind morrow lsp backed by an opt-in morrow_compiler::analyze partial semantic index, plus a shared morrow-project crate parsing morrow.toml. Ship live in-process sandboxed test execution and static may-call hover/CodeLens in the LSP. Keep editors/ (tree-sitter-morrow, vscode, zed) outside the Cargo workspace. Build C++20 (header-only RAII, -fno-exceptions compatible), Python (ctypes + asyncio), and Swift (SwiftPM async throws) bindings exclusively on top of the existing C99 stepped deferred-host-call ABI.

## Why

Modern language adoption requires fast IDE feedback (VS Code, Zed, Tree-sitter) and idiomatic bindings for popular system and host languages (C++20, Python, Swift) without introducing C-callback lifetime bugs or heavy dependency trees.

## Consequences

- The Rust workspace stays zero-dependency and all new host bindings avoid C callback trampolines.
- Every editor shares the same single-binary morrow CLI.
