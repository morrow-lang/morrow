+++
schema_version = 1
id = "01M9D0NDSV1VHDWA9JM9B8KDQ6"
title = "Replay-backed time-travel debugger and DAP"
date = "2026-12-09"
status = "accepted"
tags = ["debugger", "replay", "dap", "wasm"]
+++

## Decision

Build one shared replay-backed DebugSession above the VM keyed by fuel_used, with zero-side-effect &self inspection, optional compiler local-name sidecars, morrow replay --debug, a separate morrow dap stdio adapter, and WASM scrubber RPC ops.

## Why

Using fuel_used and deterministic transcript replay delivers exact reverse-stepping without bloating production MRBC images or mutating copy-on-write refcounts during inspection. Separating morrow dap from morrow-lsp keeps LSP and DAP protocol lifecycles clean.

## Consequences

- Production MRBC hashes stay unchanged because local-name scope tables live in an optional sidecar.
- Reverse-step works offline across CLI, editors, and browser WASM without OS-specific debuggers.
- Live non-deterministic runs cannot step backward directly and must be recorded to a transcript first.
