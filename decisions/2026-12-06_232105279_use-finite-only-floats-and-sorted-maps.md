+++
schema_version = 1
id = "01M96TJDZZTHN21A6FX9X4M84C"
title = "Use finite-only floats and sorted maps"
date = "2026-12-06"
status = "proposed"
tags = ["determinism", "types", "vm"]
+++

## Decision

Morrow v0.1 traps with `FloatNotFinite` on any NaN or infinite float result, normalizes `-0.0` to `+0.0`, forbids floats as map keys, and stores `Map<K, V>` entries sorted by numeric `Int` or unsigned UTF-8 byte `String` key.

## Why

Finite normalized floats give every value one canonical bit pattern, reflexive `==`, and a total order without NaN footguns in config and plugin scripts. Sorted maps eliminate hash seeds, guarantee canonical serialization for Lithra content hashes, and port in ~60 lines per language.

## Consequences

- Deterministic float equality/ordering and canonical map iteration across x86_64, aarch64, and all four host languages.
- Deviates from silent IEEE 754 NaN/Inf propagation; map insertion is O(n) in the v0.1 flat sorted array representation.
