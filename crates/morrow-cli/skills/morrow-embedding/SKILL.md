---
name: morrow-embedding
description: Embed Morrow safely into Rust, C/C++, Zig, Go, Python, Swift, C#, Java/Kotlin, Odin, Crystal, Ruby, Julia, D, Nim, Ada, or JS/TS (WASM) hosts with capability checks, stepped execution, and flight-recorder replay.
morrow-skill: "1"
---

# Embedding Morrow in a Host Application

Morrow runs untrusted or user-authored plugins inside a deterministic, bounded VM. Follow this checklist for any host integration:

1. **Declare a typed interface file (`host.mr`)** with `pub record`, `pub enum`, and `pub extern fn`. Scripts import it and are typechecked against it before loading.
2. **Audit capabilities and generate typed bindings:** inspect `export_reaches` / `morrow reach --json`, diff plugin upgrades with `morrow reach --diff old.mr new.mr --fail-on=added`, and generate typed wrappers with `morrow bindgen --lang rust|go|ts|python|swift|csharp|zig --interface host.mr --out <file>` so signature drift fails at load time.
3. **Prefer deferred host calls over C callback pointers:** register externs with `defer` and drive the VM in a host-owned stepped loop (`start` / `resume` / `provide` / `cancel`). This works cleanly with async runtimes (`tokio`, Go goroutines, Python `asyncio`, Swift actors, C# `async`/`Task`, Java virtual threads, JS `Promise`) and lets you cancel mid-run on timeout or UI events.
4. **Always enforce explicit `Limits`:** set `fuel` (instructions), `memory_bytes` (logical arena cap), and `call_depth` per call. You can also freeze a paused VM to portable `MRCK` v1 bytes (`snapshot` / `restore`) and resume it in another process or worker.
5. **Enable flight recording and time-travel debugging:** capture JSON transcripts in production and replay them offline with `replay_json`, `morrow replay`, `morrow replay --debug`, or `morrow dap` (with `stepBack` and `reverseContinue`) to reproduce exact results, traps, fuel, and peak memory.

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
