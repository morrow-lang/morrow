+++
schema_version = 1
id = "01M96Z41P7W1D39Y1Q082BXK9Z"
title = "Add typed JSON, sandboxed tests, and capability manifests"
date = "2026-12-07"
status = "proposed"
tags = ["bytecode", "tooling", "determinism"]
+++

## Decision

Upgrade MRBC to format version 2 with `TYPEREFS` and `TESTS` sections to support typed `parse_json`/`to_json`/`digest`, sandboxed `test "..."` blocks with `mock`/`assert`/`assert_eq`, and static `reachable_externs` capability manifests.

## Why

Agents and hosts can inspect exact required capabilities before execution, decode/encode canonical JSON directly into Morrow types, content-address build plans via `digest()`, and run self-contained plugin tests inside the sandbox.

## Consequences

- Production compilation omits test sections cleanly.
- Adds ~15-20 KiB for the no_std RFC 8259 codec and SHA-256 while remaining well under the 300 KiB embedded target.
