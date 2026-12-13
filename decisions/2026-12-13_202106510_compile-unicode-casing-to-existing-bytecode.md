+++
schema_version = 1
id = "01M9RH1XAE2SS48MYMJEWY65ZQ"
title = "Compile Unicode casing to existing bytecode"
date = "2026-12-13"
status = "proposed"
tags = ["language", "bytecode", "compatibility"]
+++

## Decision

Compile `String.to_uppercase()`, `String.to_lowercase()` and `String.toggle_case()` to private Morrow functions with Unicode 18.0 tables in the program image.

## Why

Editors need whole-string casing for Greek final sigma and a separate per-scalar toggle for mixed selections. The v1.x compatibility contract freezes the VM builtin table. Embedding the mappings lets existing VMs run new images independently of the host locale or Unicode version.

## Consequences

- Each reachable method adds one private function and its constants. Programs that use only ASCII methods carry neither.
- Calls use an extra frame. Toggling and non-ASCII conversions allocate temporary lists.
- Changing Unicode versions requires regenerating the tables and recompiling scripts. Existing images keep their mappings.
