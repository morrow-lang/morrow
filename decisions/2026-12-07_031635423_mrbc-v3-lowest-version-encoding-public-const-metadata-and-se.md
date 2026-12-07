+++
schema_version = 1
id = "01M9781MYZ32DKPN9VFY7Y5FZ9"
title = "MRBC v3 Lowest-Version Encoding, Public Const Metadata, and Self-Contained CompileError"
date = "2026-12-07"
status = "accepted"
tags = ["bytecode", "schema", "api", "ergonomics"]
+++

## Decision

Add MRBC v3 with a tenth PUBLIC_CONSTS section storing sorted root-module pub const declarations (Unit, Bool, Int, Float, String, List<String>) exposed on Program::pub_consts and program_schema_json. Emit MRBC v2 automatically when a program uses neither public const metadata nor v3 builtins, preserving byte-for-byte v0.2 compatibility. Return a self-contained CompileError holding both diagnostics and the augmented SourceSet from the morrow facade.

## Why

Hosts need O(1) static plugin routing metadata (such as pub const COMMANDS: List<String>) without executing plugins, and need ergonomic error rendering without rebuilding a second SourceSet.

## Consequences

- Existing v0.2 bytecode images remain byte-for-byte valid and decodable.
- Hosts get zero-execution plugin routing and one-line diagnostic and trap rendering.
