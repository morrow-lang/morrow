+++
schema_version = 1
id = "01M9FK4C6WB01VZX5H0A4G937R"
title = "Compile-time capability contracts with pure and uses"
date = "2026-12-10"
status = "accepted"
tags = ["language", "capabilities", "security", "compiler", "contracts"]
+++

## Decision

Add contextual pure fn and uses [...] capability ceilings on fn and expect pub fn declarations, verified statically against the call graph and enforced on loaded bytecode via the shared contract verifier.

## Why

Morrow already computes per-function host reachability after compilation. Making capability ceilings first-class catches accidental host calls at compile time with deterministic shortest call-chain diagnostics and binds ceilings into precompiled interface contracts.

## Consequences

- Violating host calls fail at compile time with multi-span shortest call-chain diagnostics (ties broken alphabetically).
- pure fn means an empty ceiling; uses [] is rejected with a fix-it pointing to pure fn.
- Contract verification hashes and checks expect capability ceilings when loading precompiled MRBC bytecode.
- Capability ceilings govern reachable extern calls only and do not imply termination or trap freedom.
