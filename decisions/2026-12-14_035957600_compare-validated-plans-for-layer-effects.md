+++
schema_version = 1
id = "01M9SBA350G9K02YR7KCE6MHXN"
title = "Compare validated plans for layer effects"
date = "2026-12-14"
status = "accepted"
tags = ["config", "provenance"]
related_to = ["01M9S7ADPKRP68MGFEDZN4ET5D"]
+++

## Decision

Observe selected entries at replacement time and compare two complete runs to report what changes when a layer is omitted.

## Why

A source span can locate a constructor but cannot establish a dependency between arbitrary inputs and outputs.

## Consequences

- Existing field histories retain version 1. Entry histories use version 2.
- An effect report costs two independent execution budgets. Failed alternatives produce no diff.
- For a selected output, test bounded single-input edits and layer removals. A matching constructor is a candidate source. Reports can contain sensitive values.
