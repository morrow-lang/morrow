+++
schema_version = 1
id = "01M9B4ATW01MTXHTR1AVRM99CH"
title = "Bundle offline AI skills in morrow CLI"
date = "2026-12-08"
status = "accepted"
tags = ["cli", "ai-skills", "tooling", "ci"]
+++

## Decision

Embed three offline AI skills (morrow-language, morrow-embedding with rust/c-abi/wasm references, and morrow-config) inside morrow-cli via include_str!, exposed through morrow skills list|show|install with plain-file installs to .agents/skills and .claude/skills, SHA-256 drift detection (--check), and compile-checked morrow examples.

## Why

Following two-model council review (Claude Fable 5.2 and GPT-6.2 Sol), embedding plain files directly in the CLI keeps agents aligned with the exact installed Morrow version, works offline and on Windows checkouts without symlink permissions, and leaves morrow init free for project scaffolding.

## Consequences

- Every morrow code fence in bundled skills is compiled and test-executed during cargo test so skill guidance cannot silently drift.
- Untouched installed skills upgrade cleanly while user-modified directories are protected unless --force is passed.
- CI now runs pinned rust-toolchain.toml (1.100.1) and tests all 16 non-Rust host ecosystems (including Ada 2012 via gnat/gprbuild and Swift macOS) plus Tree-sitter; Dagger/Dang wrapping over mise run ci-linux is deferred until a host with Docker/Kiri engine access can verify it locally.
