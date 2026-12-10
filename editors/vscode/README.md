# Morrow for Visual Studio Code

Language support for [Morrow](https://github.com/morrow-lang/morrow) `.mr` files. The extension adds syntax highlighting and connects VS Code to the Morrow language server, which ships inside the `morrow` command-line tool as `morrow lsp`.

## Features

- Syntax highlighting for Morrow v0.9: capability contracts (`pure fn`, `uses [...]`), static `impl` blocks, generic functions, selective imports and aliases, records with defaults and field puns, enums, type aliases, `match` with guards, range patterns, and or-patterns, ASCII byte literals (`b'x'`), lambdas, pipelines `|>`, f-strings with format specs and `{:?}`, raw strings `r#"..."#`, and `test` / `mock` blocks.
- Bracket matching, auto-closing pairs, comment toggling, and `///` doc-comment continuation on Enter.
- Everything the language server provides: diagnostics, hover, go to definition, inlay hints, and test results.
- **Morrow: Run Tests in Current File** runs `morrow test <file>` in a terminal.
- **Morrow: Restart Language Server** restarts `morrow lsp`, for example after you rebuild `morrow`.

## Requirements

The `morrow` executable must be installed. The extension looks for it on your `PATH` by default. To build it from this repository:

```sh
cargo install --path crates/morrow-cli
morrow --help
```

If `morrow` lives somewhere else, set `morrow.server.path` (see below).

## Install from source

You need Node.js 20 or newer.

```sh
cd editors/vscode
npm ci
npm run package          # compiles TypeScript and writes morrow-0.9.0.vsix
code --install-extension morrow-0.9.0.vsix
```

For development, open `editors/vscode` in VS Code, run `npm ci`, and press F5. This opens an Extension Development Host window with the extension loaded. `npm run watch` recompiles on every change.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `morrow.server.path` | `"morrow"` | Path to the `morrow` executable. A bare name is looked up on `PATH`. `~` expands to your home folder, and relative paths resolve against the first workspace folder. |
| `morrow.server.args` | `["lsp"]` | Arguments that start the language server over stdio. |
| `morrow.inlayHints.enable` | `true` | Show inlay hints from the server. When `false`, the extension also drops any hints the server sends. |
| `morrow.tests.runOnSave` | `true` | Ask the server to run a file's `test` blocks after each save and report failures as diagnostics. |

Changing `morrow.server.path` or `morrow.server.args` restarts the server. The extension sends the other two settings to the server at startup (`initializationOptions`) and again whenever they change.

Example `settings.json`:

```json
{
  "morrow.server.path": "~/.cargo/bin/morrow",
  "morrow.inlayHints.enable": false
}
```

## Troubleshooting

- **"could not start the language server"**: VS Code could not run `morrow.server.path`. Check that `morrow lsp` works in a terminal, then set the full path.
- **Server logs**: open the Output panel and select **Morrow**.
