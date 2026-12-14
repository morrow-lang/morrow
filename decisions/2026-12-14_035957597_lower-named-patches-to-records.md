+++
schema_version = 1
id = "01M9SBA34X8FY6KH9DVEW6BS7Z"
title = "Lower named patches to records"
date = "2026-12-14"
status = "accepted"
tags = ["config", "language"]
depends_on = ["01M9SBA34TFZ5VD6F45Q9PM5GB"]
related_to = ["01M9S7ADPKRP68MGFEDZN4ET5D"]
+++

## Decision

Expand an explicit patch declaration into a named record of optional fields and one pure apply method.

## Why

An update expression needs a base immediately. An unapplied edit can travel through lists and functions. Generating edits for every record would add unused types.

## Consequences

- The type table exposes only the names the author chose. Patches use existing bytecode and proof rules.
- Sparse JSON layers remain separate. Strict JSON uses field presence for the generated outer option. The source metadata distinguishes patches from handwritten records. The legacy JSON codec cannot make that distinction.
- The compiler bounds repeated declarations and nested defaults.
