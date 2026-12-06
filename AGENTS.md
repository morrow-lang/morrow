# Working in Morrow

Morrow is a tiny, statically typed, deterministic, sandboxed embeddable language designed for Rust, C, Zig, and Go host applications.

## Architecture boundaries

- Keep the core compiler (lexer, parser, typechecker, bytecode emitter) and virtual machine pure and deterministic (sans-I/O). Never access the filesystem, network, environment, wall-clock time, or OS randomness inside the core VM.
- Expose all external capabilities explicitly through host-registered functions, guarded by fuel (instruction) and memory limits.
- Treat `spec/` and `conformance/` as the single source of truth shared across the Rust reference implementation and all other host language bindings or ports.
- Keep production Rust code free of `unwrap`, `expect`, `panic`, and unchecked indexing once the Rust workspace is added.

## Verification

Run baseline checks before committing:

```sh
mise run check
```

<!-- vrdx:start -->
## Decisions

Consequential engineering decisions live in `decisions/` as vrdx records. Before a choice with lasting consequences, run `vrdx context "<question>" --json`. After the user agrees, record it with `vrdx new --from-json - --json` as described by `vrdx guide --json`. The full workflow is in `.agents/skills/vrdx/SKILL.md`.
<!-- vrdx:end -->
