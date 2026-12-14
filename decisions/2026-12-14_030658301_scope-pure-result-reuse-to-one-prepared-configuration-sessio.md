+++
schema_version = 1
id = "01M9S892BXY9TY93DHPJ9QKB1J"
title = "Scope pure result reuse to one prepared configuration session"
date = "2026-12-14"
status = "accepted"
tags = ["config", "performance", "embedding"]
+++

## Decision

Offer a small, optional least-recently-used cache in the Rust configuration host and expose the same sessions through C ABI v1. Match the export, exact typed arguments and all three limits inside a session tied to one immutable program.

## Why

Replanning the same five recipes took about 125 microseconds in a prepared session and 69 microseconds with warm results in a development run. A digest of JSON arguments loses information such as the difference between None and Some(None). Reusing results across limits could hide a trap.

## Consequences

- Reject exports that reach a host function. Keep successful results and their original statistics. Record and replay always use real runs.
- A miss copies the arguments and outcome. Limit both entry count and retained bytes. Use zero capacity for one-shot workloads and keep aggregate budgets in the host. A local hash filters candidates, and typed equality decides every hit.
- A new program gets a fresh session. The host tracks dependency edges and supplies changed inputs.
