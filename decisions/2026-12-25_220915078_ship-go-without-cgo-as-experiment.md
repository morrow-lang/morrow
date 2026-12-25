+++
schema_version = 1
id = "01MAQM0HT6505AS1FNSZY4G5RQ"
title = "Ship Go without cgo as experiment"
date = "2026-12-25"
status = "accepted"
tags = ["go", "bindings", "release"]
+++

## Decision

Ship `go/embedded`, a separate Go module that runs Morrow's compiled Rust code without cgo, starting with Morrow 1.6.0. It stays experimental with v0 versions, and the cgo package stays the supported one.

## Why

Go developers expect `go get` to be enough, but the cgo package needs a C compiler and a downloaded library. Embedding one machine code file per CPU ran as fast as cgo in our tests. Go source generated from WebAssembly was about five times slower and three times larger. A hand-written port would repeat over 50,000 lines of Rust.

## Consequences

- Go programs on Linux and macOS (amd64 and arm64) build with `CGO_ENABLED=0`. Windows still needs cgo.
- The release workflow builds the images and commits them only to the module's tag, so they stay out of `main`. Morrow v1.6.0 becomes module version v0.6.0.
- Replay, stepping and strict configuration are missing until the image covers more of the C interface.
- The arm64 build relies on a compiler flag that a later Rust version may reject. Signed Mac apps need the entitlement `com.apple.security.cs.allow-jit`. We tested that with local signatures, not with a notarized app.
