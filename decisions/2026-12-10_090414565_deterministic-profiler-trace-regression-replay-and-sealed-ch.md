+++
schema_version = 1
id = "01M9FK4C75WMVPHQZ1611CSBEA"
title = "Deterministic profiler, trace regression replay, and sealed checkpoints"
date = "2026-12-10"
status = "accepted"
tags = ["profiler", "replay", "checkpoints", "security", "cli", "lsp"]
+++

## Decision

Add an observed-run deterministic profiler with CI diffing, a separate production-trace regression replay mode, and a versioned HMAC-SHA256 outer envelope (MRSE v1) around unchanged MRCK v1 checkpoints.

## Why

Existing replay enforces exact program digest and stats for bug reproduction, and MRCK leaves authentication to hosts. Separate additive APIs unlock flake-free CI cost checks, regression testing against production transcripts, and tamper-evident durable checkpoints without weakening existing guarantees.

## Consequences

- Profiling runs outside the VM hot loop and reports inclusive/exclusive fuel, allocation volume, and live-memory peaks.
- Regression replay matches recorded host calls by order, canonical name, arguments, and types while reporting output and cost diffs.
- MRSE v1 authenticates envelope metadata (key ID, workflow ID) and MRCK bytes together using Morrow's zero-dep SHA-256 before restore.
- Hosts remain responsible for key rotation, replay protection, and external side-effect deduplication.
