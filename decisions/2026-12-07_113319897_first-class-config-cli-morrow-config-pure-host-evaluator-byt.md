+++
schema_version = 1
id = "01M984F6WSDSYTFBS2XFRBG2W6"
title = "First-Class Config CLI (morrow config), Pure Host Evaluator, Bytecode Cache Envelope, and Bindgen v2"
date = "2026-12-07"
status = "accepted"
tags = ["config", "cli", "bindgen", "ergonomics", "cache"]
+++

## Decision

Add morrow config eval|diff|schema in the CLI: eval statically rejects reachable externs, accepts --arg name=<json> inputs, unwraps outer Result<Config, String>, materializes JSON/YAML/TOML/KDL, and supports --stamp and --check <file>; diff compares evaluated outputs by JSON Pointer path and canonical SHA-256 digest; schema emits JSON Schema Draft 2020-12 from compiled Morrow types. Add morrow::eval_pure<T> and morrow::CacheEnvelope (mrbc_version + source_fingerprint) to the Rust facade. Extend morrow bindgen --lang rust to emit INTERFACE_SOURCE, a Capability enum with reachable_capabilities(&Program, export), --mode both|stepped|blocking, and --serde.

## Why

Keeping core grammar unchanged in v0.4.0 while providing typed evaluation, multi-format materialization, semantic config diffing, and JSON Schema export delivers Pkl/CUE-grade config workflows without language bloat. The bindgen and cache additions remove the last manual boilerplate identified in real-world zdeck integration.

## Consequences

- Config files remain 100% pure, deterministic, and testable with morrow test.
- Hosts eliminate string duplication between .mr interfaces, Rust capability enums, and .mrb disk caches.
