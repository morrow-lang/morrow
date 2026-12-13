+++
schema_version = 1
id = "01M9RH1XAE2SS48MYMJEWY65ZQ"
title = "Compile Unicode casing to existing bytecode"
date = "2026-12-13"
status = "proposed"
tags = ["language", "bytecode", "compatibility"]
+++

## Decision

Compile `String.to_uppercase()` and `String.to_lowercase()` to private Morrow functions with Unicode 18.0 tables in the program image.

## Why

Editors need whole-string casing, including expansions and Greek final sigma. The v1.x compatibility contract freezes the VM builtin table. Embedding the mappings lets existing VMs run new images independently of the host locale or Unicode version.

## Consequences

- Each reachable direction adds one private function and its constants. Programs that use only ASCII methods carry neither.
- Calls use an extra frame. Non-ASCII input uses temporary lists and more fuel than ASCII conversion.
- Changing Unicode versions requires regenerating the tables and recompiling scripts. Existing images keep their mappings.
