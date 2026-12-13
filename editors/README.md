# Editor support for Morrow

Every editor talks to the same language server: the `morrow` command-line tool started as `morrow lsp`. The server speaks the Language Server Protocol over stdin and stdout and provides diagnostics, hover, go to definition, inlay hints, and test results. Syntax highlighting comes from a TextMate grammar in VS Code and from the Tree-sitter grammar everywhere else.

| Folder | What it is |
| --- | --- |
| [`tree-sitter-morrow/`](tree-sitter-morrow/) | Tree-sitter grammar and queries, used by Zed, Neovim, and Helix. |
| [`vscode/`](vscode/) | VS Code extension: TextMate grammar and language client. |
| [`zed/`](zed/) | Zed extension: grammar, queries, and language server launcher. |

These folders are not part of the Morrow Cargo workspace.

## 1. Install the language server

Install `morrow` from [crates.io](https://crates.io/crates/morrow-lang-cli) (or via Homebrew or a [GitHub Release](https://github.com/morrow-lang/morrow/releases/latest)) and put it on your `PATH`:

```sh
cargo install morrow-lang-cli
morrow --help
```

To build from a local checkout instead, run `cargo install --path crates/morrow-cli`.

Each editor below finds `morrow` on `PATH`. If yours does not, give it the full path, for example `~/.cargo/bin/morrow`.

## VS Code

Install [Morrow from the VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=morrow-lang.morrow).

```sh
code --install-extension morrow-lang.morrow
```

For an offline install, download [morrow-vscode-1.2.0.vsix](https://github.com/morrow-lang/morrow/releases/download/v1.2.0/morrow-vscode-1.2.0.vsix) and run this command in the download directory.

```sh
code --install-extension morrow-vscode-1.2.0.vsix
```

To build from source, use Node.js 20 or newer and run these commands from the repository root.

```sh
cd editors/vscode
npm ci
npm run package
code --install-extension morrow-1.2.0.vsix
```

Settings (all optional):

```json
{
  "morrow.server.path": "morrow",
  "morrow.server.args": ["lsp"],
  "morrow.inlayHints.enable": true,
  "morrow.tests.runOnSave": true
}
```

The command palette has **Morrow: Run Tests in Current File** and **Morrow: Restart Language Server**. See [`vscode/README.md`](vscode/README.md) for details.

## Zed

1. Install Rust with [rustup](https://rustup.rs). Zed needs it to compile extensions.
2. Run **zed: install dev extension** from the command palette and select `editors/zed`.

To use a different binary or pass server options, add this to Zed's `settings.json`:

```json
{
  "lsp": {
    "morrow": {
      "binary": { "path": "/home/me/.cargo/bin/morrow", "arguments": ["lsp"] }
    }
  }
}
```

See [`zed/README.md`](zed/README.md), including how to build against a local grammar.

## Neovim

Neovim 0.11 or newer configures language servers with `vim.lsp.config`. Put this in your `init.lua`:

```lua
vim.filetype.add({ extension = { mr = "morrow" } })

vim.lsp.config("morrow", {
  cmd = { "morrow", "lsp" },
  filetypes = { "morrow" },
  root_markers = { "morrow.toml", ".git" },
})
vim.lsp.enable("morrow")
```

For Tree-sitter highlighting, register the grammar with [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter) (`main` branch) and start it for Morrow buffers:

```lua
vim.api.nvim_create_autocmd("User", {
  pattern = "TSUpdate",
  callback = function()
    require("nvim-treesitter.parsers").morrow = {
      install_info = {
        url = "https://github.com/morrow-lang/morrow",
        location = "editors/tree-sitter-morrow",
      },
    }
  end,
})

vim.api.nvim_create_autocmd("FileType", {
  pattern = "morrow",
  callback = function() vim.treesitter.start() end,
})
```

Then run `:TSInstall morrow` and copy the queries into your config:

```sh
mkdir -p ~/.config/nvim/queries/morrow
cp editors/tree-sitter-morrow/queries/*.scm ~/.config/nvim/queries/morrow/
```

To build from a local checkout instead, set `url` to the checkout's absolute path.

## Helix

Add this to `~/.config/helix/languages.toml`:

```toml
[language-server.morrow]
command = "morrow"
args = ["lsp"]

[[language]]
name = "morrow"
scope = "source.morrow"
file-types = ["mr"]
roots = ["morrow.toml"]
comment-tokens = ["//", "///"]
indent = { tab-width = 4, unit = "    " }
language-servers = ["morrow"]

[[grammar]]
name = "morrow"
source = { git = "https://github.com/morrow-lang/morrow", rev = "<commit on main>", subpath = "editors/tree-sitter-morrow" }
```

Replace `<commit on main>` with a commit that contains `editors/tree-sitter-morrow`. Then fetch and build the grammar and copy the highlight query:

```sh
hx --grammar fetch
hx --grammar build
mkdir -p ~/.config/helix/runtime/queries/morrow
cp editors/tree-sitter-morrow/queries/highlights.scm ~/.config/helix/runtime/queries/morrow/
```

Helix gives the first matching pattern priority, while the shipped `highlights.scm` is written for Zed and Neovim, where the last match wins. In the copied file, move the catch-all `(identifier) @variable` line to the end so types, constants, and functions keep their colors. Run `hx --health morrow` to check the setup.

## Settings the server reads

Editors can pass these options to `morrow lsp` as LSP initialization options. VS Code sends them from its settings automatically.

| Option | Default | Meaning |
| --- | --- | --- |
| `inlayHints.enable` | `true` | Send inlay hints. |
| `tests.runOnSave` | `true` | Run a file's `test` blocks after each save and report failures as diagnostics. |
