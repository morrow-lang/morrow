<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/morrow-logo-dark.svg">
    <img src="docs/assets/morrow-logo.svg" alt="Morrow logo" width="128" height="128">
  </picture>
</p>

<h1 align="center">Morrow</h1>

<p align="center"><strong>A tiny, statically typed, deterministic, sandboxed embeddable language.</strong></p>

## Goal

Morrow is designed to embed inside host applications written in Rust, C, Zig, and Go. It gives tools, plugins, configuration files, and package definitions a safe scripting layer with fast static checking and predictable execution.

- **Statically typed.** Catch type errors, missing branches, and bad host calls before running a script.
- **Sandboxed by default.** Scripts have zero ambient file, network, clock, or process access. Every capability comes explicitly from the host.
- **Bounded execution.** Fuel (instruction) limits and memory caps keep untrusted or agent-generated scripts from hanging or exhausting RAM.
- **Deterministic.** Same script, same inputs, same output. Suitable for reproducible builds, configuration, and deterministic simulation testing.
- **Small footprint.** Built as a lean bytecode compiler and virtual machine with minimal dependencies and a C99 ABI.
- **Agent-friendly tooling.** Fast JSON diagnostics (`check --json`), a formatter, and a compact language specification that fits in a small reference document.

## Repository layout

This monorepo holds the language spec, the shared conformance suite, and every runtime target. Keeping them together keeps all host languages in lockstep:

- `spec/`: language grammar, type system, bytecode format, and VM semantics (planned).
- `conformance/`: shared `.mr` test corpus, expected diagnostics, and differential simulation cases (planned).
- `crates/`: pure-Rust reference compiler, bytecode VM, C99 FFI layer, and CLI (planned).
- `c/`, `zig/`, `go/`: host bindings and native ports verified against `conformance/` (planned).
- `decisions/`: architectural and tooling decisions tracked with [vrdx](https://github.com/niklas-heer/vrdx).

## Status

Early bootstrap. The language specification and reference Rust VM are being designed now.

The earlier standalone native/actor compiler prototype has been archived at [morrow-lang/morrow-native](https://github.com/morrow-lang/morrow-native).

## License

MIT. See [LICENSE](LICENSE).
