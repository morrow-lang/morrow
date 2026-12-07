+++
schema_version = 1
id = "01M984F6WW260JGZH1YBRBCW0C"
title = "Zero-Dependency, Zero-Import WebAssembly Target (crates/morrow-wasm) for Interactive Browser Demos"
date = "2026-12-07"
status = "accepted"
tags = ["wasm", "website", "playground", "architecture"]
+++

## Decision

Add crates/morrow-wasm as a zero-dependency cdylib outside workspace default-members, targeting wasm32-unknown-unknown with zero WASM host imports (WebAssembly.Module.imports(m).length === 0) and a five-export JSON RPC ABI (memory, morrow_abi, morrow_alloc, morrow_free, morrow_call). Lazy-load the compiled .wasm module in a dedicated Web Worker on morrow-lang.org to power a live playground, fuel stepper, static capability audit, config materializer/diff studio, and side-by-side Lua/Rhai failure proofs backed by real measured benchmarks.

## Why

Because Morrow's compiler, stdlib, and stepped VM are already zero-dependency no_std + alloc, compiling them to a zero-import WASM module proves the sandbox guarantee directly in the visitor's browser with no backend server, no wasm-bindgen dependency, and sub-second interactive execution.

## Consequences

- The website runs the exact same compiler, stdlib, and VM shipped to Rust, C, C++, Zig, Go, Python, and Swift hosts.
- Native default workspace builds remain completely unaffected because morrow-wasm is excluded from default-members.
