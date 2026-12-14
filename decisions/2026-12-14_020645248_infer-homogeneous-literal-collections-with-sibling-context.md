+++
schema_version = 1
id = "01M9S4TT000B7PSZZ3ZB6R7VVC"
title = "Infer homogeneous literal collections with sibling context"
date = "2026-12-14"
status = "proposed"
tags = ["language", "diagnostics", "compatibility"]
+++

## Decision

Resolve list elements and map values using the expected type or a sibling with a complete type. Keep root public constant metadata limited to the existing six shapes. Suggest concat for list addition.

## Why

A literal list of theme names already contains its element type. A group of empty lists has no such information. Existing hosts understand a fixed set of public metadata tags.

## Consequences

- An ambiguous empty collection needs an annotation.
- The compiler preserves expression evaluation order.
- Hosts can continue to read existing metadata without new tags.
