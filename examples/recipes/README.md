# Package recipes

This example describes five packages as typed Morrow data and turns each into a build plan without any host calls. A small Rust host orders the dependency graph, checks every plan, and caches plans so a change replans only the packages it affects. The hashes and sandbox paths are illustrative. The example never downloads, executes or builds a package. Printed commands are for inspection only.

The graph shares `zlib` between `openssl` and `curl`. `ripgrep` depends only on `pcre2`.

```text
zlib <- openssl <- curl -> zlib
pcre2 <- ripgrep
```

## Files

| File | Contents |
| --- | --- |
| `recipe.mr` | Shared types (`Package`, `Feature`, `Request`, `Plan`), shared defaults, and the pure planner. |
| `packages.mr` | The five package definitions, the exports `packages`, `defaults`, `deps`, and `plan`, and `test` blocks. |
| [`../../crates/morrow/examples/recipes.rs`](../../crates/morrow/examples/recipes.rs) | The Rust host. |
| [`../../crates/morrow/tests/recipes.rs`](../../crates/morrow/tests/recipes.rs) | Tests for the host and the recipes. |

## How a recipe works

- **Package.** Name, version, source, build system, dependencies, flags, environment, features, and supported systems. Record field defaults hold the conventions every package shares, such as the `out` and `dev` outputs.
- **Defaults.** `recipe.Defaults` holds build-wide settings (`jobs`, a reproducible base environment). The host reads them from the `defaults` export instead of copying them.
- **Feature.** One switch for a dependency, the flags used when it is on or off, and its environment. Turning off `curl`'s `ssl` feature drops `openssl`, replaces `--with-openssl=...` with `--without-ssl`, and removes `SSL_CERT_FILE`.
- **Pin.** A host override of one package's version and source hash, such as a security update to `zlib`.
- **Arguments.** Steps hold structured arguments. A path is `Value::Path(OutputRef(package, output), subpath)`, so the host knows which package output each argument needs.
- **Request.** The host names a package, a target, the feature switches, an optional pin, and the locked plans of that package's dependencies. The recipe refuses an unsupported target, an unknown feature, or inputs that differ from its dependencies.

## How the host works

1. Ask every recipe for its dependencies and order the graph. Unknown packages and cycles are errors.
2. Plan each package with its dependencies' locked plans (version, outputs, digest) as inputs.
3. Check that the inputs match the lock exactly and that every `OutputRef` names the package itself or a locked input, and an output that package has.
4. Name the plan by the SHA-256 of its canonical typed JSON. A dependency's digest is part of every dependent's plan, so a change moves along the graph.
5. Compare plans with `morrow::diff_values`, which reports changes by path, such as `inputs["zlib"].version`.

Each `ConfigSession` owns one immutable program. It matches the export, exact typed arguments and all three limits. It refuses exports with reachable host calls. The cache keeps successful results in most-recent order and evicts old entries to meet both count and weight limits. A tighter limit forces a new run. Set capacity to zero to disable caching.

Pinning `zlib` changes `zlib`'s request, so its plan and digest change. `openssl` and `curl` then get new inputs and are replanned. `pcre2` and `ripgrep` send the same requests as before and come from the cache.

Compiling edited recipes starts a new session with an empty cache. Splitting packages into separate programs would keep edits to one recipe local, at the cost of one compile per package.

## Usage

Run the Morrow tests from the checkout.

```sh
cargo build -p morrow-lang-cli
target/debug/morrow test --lib recipe=examples/recipes/recipe.mr examples/recipes/packages.mr
```

Print one plan as YAML. Strict mode fills in the shared defaults.

```sh
target/debug/morrow config eval --strict --format yaml --fn plan \
  --lib recipe=examples/recipes/recipe.mr \
  --arg 'request={"package":"ripgrep","target":{"arch":"Aarch64","os":"MacOs"},"inputs":{"pcre2":{"version":"10.44","outputs":["out","dev"],"digest":"d1"}}}' \
  examples/recipes/packages.mr
```

Run the host and its tests.

```sh
cargo run -p morrow-lang --features strict-config --example recipes
cargo test -p morrow-lang --features strict-config --test recipes
```

The host prints each resolution with `evaluated` or `reused` per package. After `zlib` is pinned, the output includes the following rows.

```text
after pinning zlib 1.3.2:
  pcre2    10.44   ...           reused    deps []
  zlib     1.3.2   ...           evaluated deps []
  openssl  3.3.2   ...           evaluated deps [zlib]
  ripgrep  14.1.1  ...           reused    deps [pcre2]
  curl     8.10.1  ...           evaluated deps [openssl, zlib]
```
