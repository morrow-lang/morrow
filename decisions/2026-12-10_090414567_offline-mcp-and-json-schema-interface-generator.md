+++
schema_version = 1
id = "01M9FK4C77JPYSC4YNS8YVVJRY"
title = "Offline MCP and JSON Schema interface generator"
date = "2026-12-10"
status = "accepted"
tags = ["cli", "mcp", "json-schema", "ai-agents", "interfaces"]
+++

## Decision

Add morrow interface from-mcp and from-json-schema to generate typed .mr host interfaces offline from captured MCP tools/list or JSON Schema documents over a bounded non-recursive subset.

## Why

AI agent code-mode hosts already describe tools with MCP and JSON Schema. Offline deterministic generation keeps the core sans-I/O and zero-dependency while giving hosts a one-command path to typed, capability-checked Morrow sandboxes.

## Consequences

- Generated interfaces compile directly as standard Morrow interface modules with pub records, enums, and extern functions.
- Unsupported constructs such as recursive schemas, open heterogeneous objects, or unrepresentable unions fail with clear diagnostics instead of silent lossy output.
- No network transport or third-party schema parser dependencies are added.
