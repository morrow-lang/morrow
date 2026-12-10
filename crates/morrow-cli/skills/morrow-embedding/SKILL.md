---
name: morrow-embedding
description: Embed Morrow safely into Rust, C/C++, Zig, Go, Python, Swift, C#, Java/Kotlin, Odin, Crystal, Ruby, Julia, D, Nim, Ada, or JS/TS (WASM) hosts with capability contracts, sealed checkpoints, regression replay, and profiling.
morrow-skill: "1"
---

# Embedding Morrow in a Host Application

Morrow runs untrusted or user-authored plugins inside a deterministic, bounded VM. Follow this checklist for any host integration:

1. **Declare or generate a typed interface file (`host.mr`)** with `pub record`, `pub enum`, `pub extern fn`, and `expect pub [pure] fn ... [uses [...]]` contracts. For MCP tools or JSON Schema documents, generate the interface offline with `morrow interface from-mcp tools.json --expect run --out host.mr` or `morrow interface from-json-schema schema.json --out types.mr` (use `--check` in CI to catch schema drift).
2. **Audit capabilities and enforce contracts at load time:** annotate plugin expectations with `pure fn` or `uses [...]`, inspect `export_reaches` / `morrow reach --json`, diff plugin upgrades with `morrow reach --diff old.mr new.mr --fail-on=added`, and generate typed wrappers with `morrow bindgen --lang rust|go|ts|python|swift|csharp|zig --interface host.mr --out <file>` so signature or capability drift fails at load time.
3. **Prefer deferred host calls over C callback pointers:** register externs with `defer` and drive the VM in a host-owned stepped loop (`start` / `resume` / `provide` / `cancel`). This works cleanly with async runtimes (`tokio`, Go goroutines, Python `asyncio`, Swift actors, C# `async`/`Task`, Java virtual threads, JS `Promise`) and lets you cancel mid-run on timeout or UI events.
4. **Enforce explicit `Limits` and seal persisted checkpoints:** set `fuel` (instructions), `memory_bytes` (logical arena cap), and `call_depth` per call. Freeze a paused VM to portable `MRCK` v1 bytes (`snapshot` / `restore`), and wrap checkpoints stored outside trusted memory in an `MRSE` v1 HMAC-SHA256 envelope (`snapshot_sealed` / `restore_sealed`, or CLI `--seal-key-env` / `--seal-key` with `--seal-key-id` and `--seal-workflow`).
5. **Enable flight recording, regression replay, and profiling:** capture JSON transcripts in production and replay them offline with `replay_json` / `morrow replay` (strict exact match), `morrow test --replay` / `morrow replay --diff` (regression-replay modified plugins with fuel and memory regression gates), `morrow profile` (deterministic cost attribution), and `morrow replay --debug` / `morrow dap` (time-travel debugging with `stepBack` and `reverseContinue`).

## Host interface pattern

```morrow
pub record Request {
    path: String,
    retries: Int = 0,
}

pub record Decision {
    allow: Bool,
    reason: String,
}

pub extern fn lookup_flag(name: String) -> Bool

expect pub fn decide(req: Request) -> Decision uses [lookup_flag]
```

## Choose your host reference

Read the matching reference file for concrete setup and code patterns:

- **Rust native (`#![no_std]` core + `morrow bindgen`):** `references/rust.md`
- **C ABI v1 (C99, C++20, Zig, Go, Python, Swift, C#, Java 22+/Kotlin, Odin, Crystal, Ruby, Julia, D, Nim, Ada):** `references/c-abi.md`
- **JavaScript & TypeScript (zero-import WASM for Node, Bun, Deno, browsers):** `references/wasm.md`

You can also view any reference directly from the CLI:

```sh
morrow skills show morrow-embedding/rust
morrow skills show morrow-embedding/c-abi
morrow skills show morrow-embedding/wasm
```
