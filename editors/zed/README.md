# Morrow for Zed

A [Zed](https://zed.dev) extension for Morrow `.mr` files. It adds Tree-sitter syntax highlighting, the symbol outline, bracket matching, and auto-indentation, and it starts the Morrow language server (`morrow lsp`).

## Install as a dev extension

1. Install the `morrow` executable from [crates.io](https://crates.io/crates/morrow-lang-cli) (or from a checkout with `cargo install --path crates/morrow-cli`) and make sure it is on your `PATH`:

   ```sh
   cargo install morrow-lang-cli
   morrow --help
   ```

2. Install Rust through [rustup](https://rustup.rs). Zed compiles the extension to WebAssembly and needs a rustup-managed toolchain for that.
3. In Zed, open the command palette and run **zed: install dev extension**.
4. Select the `editors/zed` folder of this repository.

Zed builds the extension, downloads the grammar named in `extension.toml`, and opens `.mr` files as Morrow. After you change the extension, run **zed: rebuild dev extension** or reinstall it. Build errors appear in **zed: open log**.

## Use a local grammar

`extension.toml` fetches the grammar from `editors/tree-sitter-morrow` at the commit given by `rev`. To test grammar changes before they are pushed, point the grammar at your local checkout and a local commit:

```toml
[grammars.morrow]
repository = "file:///absolute/path/to/morrow"
rev = "<output of git rev-parse HEAD>"
path = "editors/tree-sitter-morrow"
```

Commit the grammar change first, because Zed checks out `rev` from the repository. Then rebuild the dev extension.

## Settings

The extension looks for `morrow` on the `PATH` of the open project and starts it with the argument `lsp`. You can change both, and pass options to the server, in Zed's `settings.json`:

```json
{
  "lsp": {
    "morrow": {
      "binary": {
        "path": "/home/me/.cargo/bin/morrow",
        "arguments": ["lsp"]
      },
      "initialization_options": {
        "inlayHints": { "enable": true },
        "tests": { "runOnSave": true }
      }
    }
  }
}
```

`binary.env` adds environment variables on top of the project's shell environment. The `settings` key, if present, is sent to the server as workspace configuration.

## Files

| Path | Purpose |
| --- | --- |
| `extension.toml` | Extension manifest: language server and grammar source. |
| `src/lib.rs` | Finds the `morrow` binary and builds the server command. |
| `languages/morrow/config.toml` | File suffix, comments, brackets, and indentation width. |
| `languages/morrow/*.scm` | Tree-sitter queries. |

`highlights.scm`, `outline.scm`, and `brackets.scm` are copies of the files in `editors/tree-sitter-morrow/queries/`. Copy them again after you change the originals. `indents.scm` is Zed-specific, because Zed uses different indentation captures than Neovim.

## Check the Rust code

```sh
cd editors/zed
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

The crate declares its own empty `[workspace]`, so it stays out of the Morrow Cargo workspace at the repository root.
