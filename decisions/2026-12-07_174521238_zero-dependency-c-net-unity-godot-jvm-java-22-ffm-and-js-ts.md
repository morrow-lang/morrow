+++
schema_version = 1
id = "01M98SRD2P8AV64CFMK1JYD8DP"
title = "Zero-Dependency C# (.NET/Unity/Godot), JVM (Java 22+ FFM), and JS/TS (WASM) Host Bindings"
date = "2026-12-07"
status = "accepted"
tags = ["ffi", "csharp", "java", "jvm", "javascript", "wasm", "bindings"]
+++

## Decision

Add three zero-dependency host bindings built exclusively on deferred host calls and stepped execution (avoiding native callback trampolines): (1) `csharp/` multi-targeting `net8.0;netstandard2.1` via blittable `[DllImport]` over `libmorrow_ffi` with `SafeHandle`, `IDisposable`, `readonly struct MorrowValue`, `CallAsync` (Unity main-thread safe), and raw frame-loop stepping; (2) `java/` (`org.morrowlang`, `--release 22`) via `java.lang.foreign` FFM downcalls with `AutoCloseable` + `Cleaner`, sealed `MorrowValue` records, virtual-thread-safe blocking calls, and `CompletableFuture`; and (3) `js/` zero-dependency ESM + `.d.ts` wrapper over zero-import `morrow.wasm` with tagged exact `bigint` 64-bit integer fidelity across Node, Bun, Deno, and browsers.

## Why

C# opens Unity, Godot, and .NET ecosystems; JVM FFM opens Java/Kotlin game servers and enterprise rules engines with zero JNI C compilation; and JS/TS turns our zero-import WASM build into a first-class package across Node, Bun, Deno, and browsers. Using deferred host calls eliminates cross-runtime callback crashes and GC pinning across all three.

## Consequences

- Morrow supports 10 host ecosystems from one C99 ABI v1 and one zero-import WASM ABI v1.
- All three bindings run automated smoke suites with zero third-party package manager dependencies.
