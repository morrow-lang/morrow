+++
schema_version = 1
id = "01M9SBA353WZEPCJD221K7ZFXR"
title = "Offer strict configuration through optional C symbols"
date = "2026-12-14"
status = "accepted"
tags = ["config", "embedding", "compatibility"]
related_to = ["01M9S7ADPKRP68MGFEDZN4ET5D"]
+++

## Decision

Add the config build feature for source-based configuration handles, JSON layers and structured rejection reports in C ABI v1.

## Why

Reuse the Rust composition implementation across bindings while allowing image-only hosts to omit it.

## Consequences

- The release libraries include the extension. Source builds can omit it. Sessions share the Rust cache rules and keep their own program reference.
- Status 13 identifies a configuration rejection. Existing status numbers and functions keep their meaning.
- Hosts supply sources and layers and retain control over file access.
