# Changelog

All notable changes to Morrow 1.x are documented here, including migration notes for host applications. For earlier 0.x releases, see the [web changelog](site/changelog.html).

## [1.6.0] - 2026-12-26

### Added
- `morrow explore` can check a state machine. Describe it with pure `init`, `step` and rule functions, and `morrow explore --rule <export> file.mr` visits every state it can reach. It prints the shortest sequence of actions that breaks the rule or traps, and `--save-test` keeps that sequence as a test. Rust hosts can call `morrow::search_states`. See [`examples/release_flow.mr`](examples/release_flow.mr).
- An experimental [Go package without cgo](go/embedded/README.md). Install it with `go get github.com/morrow-lang/morrow/go/embedded`. It needs no C compiler or separate library and runs on Linux and macOS, on amd64 and arm64. Replay, stepping and strict configuration are only in the cgo package.
- `morrow test --filter <text>` runs only the tests whose name contains the text. It fails when no name matches.
- `morrow test --require-tests` fails when a script has no tests.

### Changed
- `morrow test` now warns on stderr when a script has no tests. The exit code is still 0.
- Function calls, returns and freeing memory take less work in the VM. A recursive test (`fib(22)`) runs about 25% faster and the completion plugin benchmark about 15% faster. Loading bytecode is faster too. Results, fuel and logical memory use are unchanged.
- The WebAssembly runtime decodes each program once, as the native library does, so scripts run faster. `program.call` in `@morrow-lang/morrow` now pauses for timers and UI events every 8 ms instead of every 32 slices, starts and runs short calls in one step, and uses a default `sliceFuel` of 100,000 instead of 1,000. A compute-heavy test (`fib(25)`) fell from 176 ms to 13 ms in Node 26. Fuel and memory use are unchanged.
- The [language spec](spec/language.md#evaluation-order) states the left-to-right evaluation order that the compiler already follows, and three conformance cases check it.

### Migration notes
- Drop-in replacement for 1.5.1. Existing programs, bytecode images, fuel charges, and logical memory accounting stay unchanged.
- `morrow test` prints a new warning on stderr for scripts without tests. Scripts that compare its stderr may need an update.

## [1.5.1] - 2026-12-20

### Added
- `morrow::VERSION` constant in the `morrow-lang` crate so Rust hosts can report the compiled runtime version without hard-coding it.
- [Host manifests guide](docs/host-manifests.md) showing how to ship `morrow.toml` files so `morrow check`, `morrow test`, and the language server resolve host interfaces without `--lib` flags.
- Kani bounded model-checking proofs for the static prover (`mise run kani` and `mise run kani-full`) in CI.
- `session.snapshot()`, `program.restore()`, and `program.replay()` in `@morrow-lang/morrow` (`js/`).

### Changed
- Marked the Ruby, Julia, Crystal, Odin, D, Nim, and Ada bindings as experimental in [spec/compatibility.md](spec/compatibility.md) and the [README](README.md). They still sit on the stable C ABI v1, but their wrapper APIs are outside the 1.x stability promise.
- Updated `morrow init` and the JS, Python, and Go guides to install from npm (`@morrow-lang/morrow`), PyPI (`morrow`), and prebuilt release archives.
- Lowered Linux release CLI and Python wheel builds in `release.yml` from `manylinux_2_39` to `manylinux_2_28` (glibc 2.28), verified with `readelf`, and enabled `morrow-ffi/config` in `nix/package.nix`.

### Migration notes
- Drop-in replacement for 1.5.0. Existing programs, bytecode images, fuel charges, and logical memory accounting stay unchanged.

## [1.5.0] - 2026-12-18

### Soundness fixes
- The compiler now checks refined `let` bindings (named or `_`) inside `requires` and `ensures` clauses and `where` predicates, plus refined arguments to calls made there. Invalid values now fail with `E0410`.
- `let _: Refined = ...` in a function body is now checked and fails with `E0410` when unprovable, matching named bindings.
- Record field expressions now evaluate in source order when one field assigns a local that another field reads.
- A `match` guard that mutates the matched field no longer lets later arms assume the old value.
- Chains of more than 64 refined type aliases now fail with `E0111` regardless of declaration order.

### Runtime checks and compiler
- Host values are now validated inside out: refined record fields and enum payloads first, then refined collection elements, then the value's own `where` predicate.
- Fixed a compiler stack overflow when a `where` predicate reaches its own type through a function result.
- Checking many `Type.of` calls, branches, or record fields now runs in close to linear time.
- Compilation results no longer depend on type declaration order.
- Expanded deterministic simulation by about 10x across six workloads (349,539,447 VM runs on the release commit, 0 failures).

### Migration notes
- **Programs rejected by soundness fixes:** Unsound scripts that relied on the gaps above no longer compile. Under [spec/compatibility.md](spec/compatibility.md), rejecting invalid programs the spec already forbade is a bug fix.
- **Recompiled bytecode and fuel:** Recompiling a script that accepts nested refined values from the host can change its bytecode and trap earlier on invalid host input. Existing `.mrb` images run unchanged. Hosts that replay stored source with tight fuel budgets should recheck their budgets after upgrading.
- **Binary size:** Release binaries embedding the compiler may grow slightly (around 2-3% on `strict-config` hosts).

## [1.4.1] - 2026-12-14

### Performance
- Compiling the 1,024-service fleet configuration with metadata takes 74% less time; planning the full fleet dropped from 24.4 ms to 17.6 ms.
- Composing 64 configuration layers takes 57% less time; strict decoding takes 57% less time; writing JSON takes 72% less time.
- Batched eligible VM list operations (prime sieve 82% faster).

### Migration notes
- Drop-in replacement for 1.4.0. Existing programs, bytecode images, fuel charges, and logical memory accounting stay unchanged.

## [1.4.0] - 2026-12-14

### Added
- Named typed patches for records ([docs/patches.md](docs/patches.md)).
- Refinements inside collections, `Option`, `Result`, and enum payloads, proved before type erasure.
- Strict configuration layers, provenance, layer-effect diffs (`morrow config explain --without-layer`), and reusable configuration sessions across Rust (`strict-config` feature), C, Python, Go, and Zig ([docs/configuration.md](docs/configuration.md), [docs/configuration-bindings.md](docs/configuration-bindings.md)).

### Migration notes
- See [docs/migrating-to-1.4.md](docs/migrating-to-1.4.md). Existing `--arg` calls, guest JSON, and bytecode decoding keep their behavior.

## [1.3.0] - 2026-12-14

### Added
- Recursive records and enums with a required finite base case (up to 32 levels in host conversion and typed JSON).
- Homogeneous literal collection inference from sibling context and constant list/map literals.
- Reusable `morrow::Session` for Rust hosts, with per-call limits and optional failure-only transcript recording.

### Migration notes
- See [docs/migrating-to-1.3.md](docs/migrating-to-1.3.md). Upgrade all bytecode readers before distributing images that contain recursive type declarations.

## [1.2.0] - 2026-12-13

### Added
- Unicode 18 grapheme boundaries and editor word motions in `std.unicode`, plus bounded string helpers (`text.truncate`, `text.byte_prefix`, `text.find_between`).
- `for item in items.slice(lo, hi)` iteration without allocating a second list.
- `morrow profile --lines` for source-annotated profiles.
- `morrow::resolve_imports` with module-count and byte caps for Rust hosts.

### Migration notes
- Recompile scripts to use the new `std.unicode` and `text` helpers; existing 1.x VMs can run the resulting bytecode. Recheck fuel and memory budgets after recompiling.

## [1.1.0] - 2026-12-13

### Added
- Unicode 18.0 `to_uppercase()`, `to_lowercase()`, and `toggle_case()` string methods, compiled down to existing 1.x bytecode.
- Published `morrow-lang` and `morrow-lang-cli` on crates.io.

### Migration notes
- Existing 1.x VMs run bytecode compiled with the new casing methods. Recompute UTF-8 byte offsets after casing changes because string byte length can change.

## [1.0.0] - 2026-12-12

### Added
- Initial stable 1.x release with [spec/compatibility.md](spec/compatibility.md) freezing MRBC v2/v3 bytecode, fuel schedule v1, logical memory accounting v1, checkpoints (`MRCK` v1, `MRSE` v1), transcripts v1, and C ABI v1.
- Frozen shared conformance corpus in [conformance/](conformance/README.md).
- Sandbox threat model and audit preparation in [docs/sandbox-audit.md](docs/sandbox-audit.md).
