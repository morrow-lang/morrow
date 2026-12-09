+++
schema_version = 1
id = "01M9D0NDT6XNFVWC6SW1J8QA0H"
title = "Static capability diffs for reachability"
date = "2026-12-09"
status = "accepted"
tags = ["security", "cli", "ffi", "bytecode"]
+++

## Decision

Expose per-export static capability diffs via morrow::reach_diff, morrow reach --diff OLD NEW (accepting .mr, .mrb, or saved reach --json lockfiles), morrow_program_reach_diff_json in C ABI v1, and WASM reach_diff.

## Why

Comparing (export_name, qualified_extern_name) edges and canonical structural signatures catches newly reachable host capabilities before a plugin loads, and supporting JSON lockfiles avoids rebuilding old revisions in CI.

## Consequences

- CI gates can fail cleanly on capability widening with --fail-on added or --fail-on any (exit code 1).
- Diffs report static upper bounds on reachable externs rather than runtime argument policies.
