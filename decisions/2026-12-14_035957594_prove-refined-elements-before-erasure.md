+++
schema_version = 1
id = "01M9SBA34TFZ5VD6F45Q9PM5GB"
title = "Prove refined elements before erasure"
date = "2026-12-14"
status = "accepted"
tags = ["compiler", "refinements"]
related_to = ["01M9S7ADPKRP68MGFEDZN4ET5D"]
+++

## Decision

Resolve element and payload predicates alongside erased types, prove internal writes and generate metered checks at trust boundaries.

## Why

A boundary check alone misses a later push or indexed assignment. Rechecking on each internal call would scan the same list repeatedly.

## Consequences

- Flat port arrays and enum payloads keep their existing host representation.
- Map keys and concrete annotations in generic signatures carry proofs. Recursive boundaries use shared, metered validators so the compiler never expands a cycle.
- The compiler tracks possible elements conservatively. Dynamic inputs may need explicit checks with a smart constructor.
