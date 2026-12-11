+++
schema_version = 1
id = "01M9KJ2H80BA5X97RBJZAT6628"
title = "Step-observed coverage, comparison, and three-verdict exploration"
date = "2026-12-11"
status = "accepted"
tags = ["testing", "fuzzing", "coverage", "symbolic", "verification", "v0.12"]
+++

## Decision

Implement `morrow compare` for differential shrinking and `morrow explore` for step-observed branch coverage, bounded exhaustive enumeration, and bytecode-level interval symbolic exploration using a strict verification vocabulary (`counterexample`, `searched`, `exhaustive_within_domain`, `proven`, `inconclusive`).

## Why

Observing branches outside the VM hot loop keeps production execution untouched while exposing unreached code paths and counterexamples. An explicit status vocabulary prevents heuristic search from ever being mislabeled as an exhaustive proof.

## Consequences

- Production VM execution incurs zero coverage overhead.
- Every reported counterexample or branch witness is confirmed by executing the real VM.
- Heuristic shrinking reports `minimized` inputs; `smallest` is reserved for exhaustively searched finite domains.
- Symbolic exploration is feature-gated out of the browser WASM build to protect WASM footprint.
