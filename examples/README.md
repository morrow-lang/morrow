# Morrow examples

These scripts show Morrow v0.1 on its own and inside two example hosts. Each one passes `morrow check` and `morrow fmt --check`, and `crates/morrow-cli/tests/cli.rs` runs them on every test run.

Build the CLI first with `cargo build -p morrow-cli`; the binary is `target/debug/morrow`.

## Standalone script

`hello.mr` uses records, enums, `match`, `for` loops, f-strings, lists, and maps. It needs no host functions, so the CLI can run it directly:

```sh
morrow run examples/hello.mr
morrow run --json examples/hello.mr
```

## Host interfaces and plugins

A host application describes what it offers in an ordinary Morrow module: `pub record` and `pub enum` types plus `pub extern fn` declarations that the host implements. A plugin imports that module by name. Pass the interface module to the CLI with `--lib <name>=<path>`.

| Host | Interface | Plugin | What the host calls |
| --- | --- | --- | --- |
| zdeck, a shell completion engine | `zdeck.mr` | `zdeck_completer.mr` (completes `git` commands) | `complete(ctx)` |
| lithra, a package builder | `lithra.mr` | `lithra_package.mr` (builds ripgrep) | `package(target)` |

```sh
morrow check --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow check --lib lithra=examples/lithra.mr examples/lithra_package.mr
morrow disasm --lib lithra=examples/lithra.mr examples/lithra_package.mr
```

`morrow run` binds no host functions and calls only exports without parameters. To run the plugins, embed them from a host program; `crates/morrow/tests/end_to_end.rs` shows how with the Rust `Linker`.
