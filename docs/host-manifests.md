# Host manifests (`morrow.toml`)

Embedded Morrow scripts usually import a host interface module, such as `import myapp`. Inside your application, the host supplies that interface in memory when compiling scripts. Outside your application, running `morrow check script.mr`, `morrow test script.mr`, or opening the file in an editor fails with `E0100` ("imported module not found") unless the tool knows where to find the interface.

Shipping a `morrow.toml` manifest next to your scripts solves this for the stock CLI and the language server without requiring `--lib` flags on every command.

## Single plugin folder

Export your host interface as a `.mr` file (or keep it checked into the repository) and point `[libs]` at it. Set `[limits]` to match the limits your host enforces at runtime so `morrow test` and `morrow run` catch budget overruns locally.

```toml
# plugins/morrow.toml
[libs]
myapp = "../interfaces/myapp.mr"

[limits]
fuel = 200000
memory = 2097152
depth = 64
```

With that file in place, authors can run standard commands directly inside `plugins/`:

```sh
morrow check plugins/example.mr
morrow test plugins/example.mr
morrow fmt --check plugins/example.mr
```

The Morrow language server walks up from each open `.mr` file to the nearest `morrow.toml`, so editor completions, hover types, and diagnostics use the same interface automatically.

## Multiple plugin kinds in one repository

When a host exposes different interfaces or limits to different script kinds (for example, completers, status widgets, and diagnostic parsers), place a separate `morrow.toml` in each kind's folder. Each manifest can bind the same import name to a different interface file and declare that kind's runtime limits:

```text
plugins/
  morrow.toml               # default plugin interface + limits
  widgets/
    morrow.toml             # binds `myapp = "../../interfaces/widgets.mr"` with tighter limits
    git_branch.mr
  diagnostics/
    morrow.toml             # binds `myapp = "../../interfaces/diagnostics.mr"` with larger limits
    cargo_check.mr
```

Because discovery stops at the nearest ancestor `morrow.toml`, files in `widgets/` use `widgets/morrow.toml` while files directly in `plugins/` use `plugins/morrow.toml`.

## Keep manifests in sync with the host

Treat `[limits]` and the `.mr` interface file as tested artifacts, not documentation:

1. Generate or embed the same interface `.mr` source in both your host binary and the path referenced by `morrow.toml`.
2. Add a host test that reads every checked-in `morrow.toml` and asserts its `[limits]` values match the runtime constants in your host code.
3. Run `morrow check` and `morrow test` over your example and fixture scripts in CI so interface or compiler upgrades break the build if a script drifts.

## When a single script needs no manifest

For one-off checks outside a project directory, pass the interface explicitly on the command line:

```sh
morrow check --lib myapp=interfaces/myapp.mr script.mr
morrow test --lib myapp=interfaces/myapp.mr script.mr
```
