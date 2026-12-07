+++
schema_version = 1
id = "01M98SRD2K5CQPNMM15CBQ4YPE"
title = "Capability-Gated Standalone CLI Scripting (Shebang, CLI-Only sys Host, --plan, and -e)"
date = "2026-12-07"
status = "accepted"
tags = ["cli", "scripting", "security", "capabilities", "syntax"]
+++

## Decision

Support standalone executable Morrow scripts via byte-0 shebang trivia (`#!/usr/bin/env morrow`), `morrow <file>` shorthand, `morrow run -e <expr>`, `morrow run --plan [--json]` static preflight, and a CLI-only `sys` host module (interface embedded in `morrow-project`, host implemented only in `morrow-cli`) guarded by explicit Deno-style `--allow-stdin`, `--allow-read[=path]`, `--allow-write[=path]`, `--allow-env[=VAR]`, `--allow-exec[=cmd]`, `--allow-clock`, and `--allow-all` flags. Reject ungranted reachable `sys.*` capability classes statically via `export_reaches` before executing any instruction, enforce path confinement at runtime, and keep `--record` (0600 transcripts) and offline `morrow replay` working identically. Keep the core compiler, VM, and `morrow-std` 100% pure and sans-I/O.

## Why

Standalone scripting makes Morrow competitive with Lua and Python for automation while delivering two guarantees neither has: static pre-execution capability auditing (`--plan` and upfront permission rejection) and bit-for-bit offline replay of recorded I/O failures.

## Consequences

- Core compiler, VM, and stdlib remain strictly pure and deterministic with zero ambient I/O.
- Scripts with no `--allow-*` flags remain pure functions of their arguments and stdout/stderr.
- Tree-sitter, formatter, and VS Code syntax preserve byte-0 shebangs without altering diagnostic spans.
