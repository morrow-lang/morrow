+++
schema_version = 1
id = "01M989P2PV1FZ2A2Y7VE8VGA6K"
title = "Rich Record Field Defaults, Single-File Interface Expect Contracts, and Capability Display/Short Names"
date = "2026-12-07"
status = "accepted"
tags = ["language", "config", "bindgen", "ergonomics", "syntax"]
+++

## Decision

Extend record field defaults from scalar literals to pure side-effect-free constructor expressions (None, Some, Ok, Err, enum variants, list and map literals, nested record constructors with recursive defaults, and const references) lowered at record construction sites with zero bytecode or VM changes. Add contextual top-level interface contract declarations (`expect pub fn name(params) -> Ret` and `expect pub const NAME[?]: ConstType`) validated by the compiler with zero bytecode emitted, consumed by `morrow bindgen --interface <iface.mr>` to generate full guest export invokers, typed pub const accessors, and structural verifiers from a single interface file. Add Display, short_name(), and from_short_name() to generated Capability enums.

## Why

Real-world zdeck config.mr integration showed that scalar-only field defaults forced users to repeat empty lists, empty maps, None, and nested default sub-records on every config value. Single-file expect contracts remove the need to pass an example plugin implementation to `morrow bindgen --exports`, and short_name/Display remove the remaining manual capability string wrapper in hosts.

## Consequences

- Config files can write concise partial overrides such as `Config(theme: "tokyo-night")` with nested sub-records and collections filled automatically.
- Bytecode format MRBC v2/v3 and VM opcodes remain unchanged and 100% backwards-compatible.
- Host interface `.mr` files become the single source of truth for types, host externs, guest exports, and optional/required pub const metadata.
