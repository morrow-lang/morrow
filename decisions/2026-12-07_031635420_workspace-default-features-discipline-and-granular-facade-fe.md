+++
schema_version = 1
id = "01M9781MYWQ74VAFPQN0KSKKTP"
title = "Workspace Default-Features Discipline and Granular Facade Features"
date = "2026-12-07"
status = "accepted"
tags = ["cargo", "nix", "packaging", "size"]
+++

## Decision

Declare default-features = false on workspace-inherited internal crates (morrow-syntax, morrow-compiler, morrow-vm, morrow, morrow-ffi) in the root Cargo.toml and specify explicit feature lists on every consumer. Split morrow facade features into compiler, stdlib (avoiding Rust's std name), fmt, analysis, and regex, with empty defaults on morrow-syntax and morrow-compiler.

## Why

Cargo 1.98 and nixpkgs vendoring reject member manifests that pass default-features = false when inheriting a workspace dependency that enabled default features. Additionally, embedding hosts like zdeck want to compile plugins without paying binary size for the formatter or LSP analysis.

## Consequences

- Cargo 1.97/1.98 and Nix vendor and build cleanly with zero feature-inheritance errors.
- Hosts can embed VM-only, minimal compiler, or compiler+stdlib+regex without pulling in formatter or LSP analysis.
