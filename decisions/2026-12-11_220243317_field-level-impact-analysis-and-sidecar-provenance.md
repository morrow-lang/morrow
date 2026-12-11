+++
schema_version = 1
id = "01M9KJ2H7N7E89V4M6C0BQ89S3"
title = "Field-level impact analysis and sidecar provenance"
date = "2026-12-11"
status = "accepted"
tags = ["impact", "replay", "sidecar", "testing", "v0.10"]
+++

## Decision

Implement behavioral impact analysis (`morrow impact`) over `HostValue` structural diffs, tolerant same-extern replay alignment, debug sidecar provenance tables (`constructions`, `defaults`, `branches`), and generated `.mr` regression tests with an optional trailing mock call ordinal.

## Why

Existing regression replay stops on the first mismatch with flat argument lists and omits defaulted-field attribution. Keeping provenance in `DebugSidecar` preserves identical MRBC bytecode and VM hot-loop performance while enabling grouped PR impact reports and runnable regression tests.

## Consequences

- Unannotated MRBC v2/v3 bytecode bytes and fuel costs stay unchanged.
- Impact reports pinpoint omitted defaults, constructor spans, and host call sites without guessing from identifiers.
- Missing static baselines report permission status as `unknown` rather than guessing from observed calls.
- Repeated extern calls with differing replies are replayable in generated tests via an optional trailing `Int` mock ordinal.
