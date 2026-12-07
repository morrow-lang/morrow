+++
schema_version = 1
id = "01M9781MZ1TREHP2BZCWJ7RC4H"
title = "Linear-Time Fuel-Metered Regex Builtins, Pure Config Parsers, and Rust Bindgen"
date = "2026-12-07"
status = "accepted"
tags = ["stdlib", "regex", "bindgen", "security"]
+++

## Decision

Add feature-gated Thompson NFA regex builtins (IDs 59 and 60, capped at 1024 pattern bytes and 32 nesting depth, precharged linear fuel O(pat * text), returning Result on bad patterns) wrapped by std.regex, plus pure Morrow std.ini and std.toml (with a to_json bridge into typed parse_json). Ship morrow bindgen --lang rust in the CLI to generate typed Rust records, enums, Externs trait, linker, and structural Program verifiers directly from .mr interface files.

## Why

Real plugins and build recipes need bounded pattern matching and INI/TOML parsing without catastrophic backtracking or custom host externs, and Rust hosts need generated typed bindings instead of manual positional HostValue glue.

## Consequences

- Regex matching is guaranteed linear-time and fuel-bounded with zero bytes added to hosts that disable the regex feature.
- Hosts eliminate manual positional HostValue encoding and catch interface drift at compile and load time.
