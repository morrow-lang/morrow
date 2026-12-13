# Morrow for Visual Studio Code

Language support and time-travel debugging for [Morrow](https://github.com/morrow-lang/morrow) `.mr` files. The extension connects VS Code to two servers that ship inside the `morrow` command-line tool: the language server (`morrow lsp`) and the Morrow Replay debug adapter (`morrow dap`).

## Features

- Syntax highlighting for Morrow 1.0: capability contracts (`pure fn`, `uses [...]`), refined types (`where`, `else`), `requires` / `ensures` contracts, `assume`, static `impl` blocks, generic functions, selective imports and aliases, records with defaults and field puns, enums, type aliases, `match` with guards, range patterns, and or-patterns, ASCII byte literals (`b'x'`), lambdas, pipelines `|>`, f-strings with format specs and `{:?}`, raw strings `r#"..."#`, and `test` / `mock` blocks.
- Bracket matching, auto-closing pairs, comment toggling, and `///` doc-comment continuation on Enter.
- Everything the language server provides: diagnostics, hover, go to definition, inlay hints, quick fixes (for example the `E0412` fix that adds a missing policy field), and test results.
- A **time-travel debugger** for recorded runs: step forwards and backwards, set breakpoints, and run in reverse.
- The **Morrow Replay** timeline panel: fork a recorded run at any host call, compare two timelines, and turn either one into a regression test.
- **Morrow: Run Tests in Current File** runs `morrow test <file>` in a terminal.
- **Morrow: Restart Language Server** restarts `morrow lsp`, for example after you rebuild `morrow`.

## Requirements

The `morrow` executable must be installed. The extension looks for it on your `PATH` by default. Install it from [crates.io](https://crates.io/crates/morrow-lang-cli) (or from a local checkout with `cargo install --path crates/morrow-cli`):

```sh
cargo install morrow-lang-cli
morrow --help
```

If `morrow` lives somewhere else, set `morrow.server.path` (see below). The debugger uses the same executable.

## Install from source

You need Node.js 20 or newer.

```sh
cd editors/vscode
npm ci
npm run package          # compiles TypeScript and writes morrow-<version>.vsix
code --install-extension morrow-*.vsix
```

Each GitHub Release also attaches a prebuilt `.vsix`.

For development, open `editors/vscode` in VS Code, run `npm ci`, and press F5. This opens an Extension Development Host window with the extension loaded. `npm run watch` recompiles on every change.

## Debugging recorded runs

The debugger replays a recorded run offline. It never calls a live host, so you can step through a production run on your own machine.

### 1. Record a transcript

Use a transcript your host saved with the flight recorder. Hosts created by `morrow init` write `traces/latest.json` on every call. Standalone scripts can record one with the CLI:

```sh
morrow run --record transcript.json tool.mr
```

### 2. Add a launch configuration

Open the `.mr` file and press F5. The extension fills in a configuration for the current file and asks you to pick a transcript. To keep a configuration, add it to `.vscode/launch.json`:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "morrow",
      "request": "launch",
      "name": "Morrow Replay: refund",
      "program": "${workspaceFolder}/refund.mr",
      "transcript": "${workspaceFolder}/traces/refund.json",
      "libs": { "tools": "${workspaceFolder}/interfaces/tools.mr" },
      "stopOnEntry": true
    }
  ]
}
```

| Attribute | Required | Description |
| --- | --- | --- |
| `program` | yes | The Morrow program (`.mr` source or `.mrb` bytecode) the transcript was recorded from. |
| `transcript` | yes | The recorded run (v1 transcript JSON) to replay, step through, and fork. |
| `libs` | no | Extra modules by import name, like `--lib <name>=<path>` on the command line. |
| `source` | no | Source of a `.mrb` program, for line excerpts and breakpoints. |
| `tests` | no | Compile the program with its `test` blocks, to replay a test transcript. Default `false`. |
| `stopOnEntry` | no | Stop at the first instruction instead of running to the first breakpoint. Default `true`. |

The replay is strict: if the program no longer matches the transcript, the session reports where they diverge instead of guessing.

### 3. Step through time

The debug toolbar works in both directions. **Step Back** goes back one line, and **Reverse Continue** runs backwards to the previous breakpoint. Variables, the call stack, and breakpoints work as usual at every point in the run.

## Morrow Replay timeline panel

Run **Morrow: Open Morrow Replay Timeline** from the command palette, or click the history icon in the debug toolbar during a `morrow` session. The panel shows:

- **Timelines:** the recorded run and every fork you create. Each finished timeline also appears as a thread in the Call Stack view.
- **Scrub:** a slider over the selected timeline, with Reverse, Back, Next, and Continue buttons. Tick marks show where host calls happen.
- **Host calls:** every host call with its arguments and reply. Click **Fork…** on a call to answer it with a different reply value or a host error. Calls the recording cannot answer show a **Provide reply…** button.
- **Compare:** pick two timelines to see the common prefix, the first divergent host call, field-level argument changes, and both outcomes with fuel and peak memory.
- **Regression test:** **Create Regression Test** generates a `test` block with mocks that reproduces the selected timeline. Append it to the program or open it in a new editor.

The panel talks to `morrow dap` through custom requests (`morrow/timelines`, `morrow/calls`, `morrow/seek`, `morrow/fork`, `morrow/provide`, `morrow/compare`, and `morrow/saveTest`). The same actions are available on the command line as `morrow replay --fork`, `--compare`, `--out`, and `--save-test`.

## Settings

| Setting | Default | Description |
| --- | --- | --- |
| `morrow.server.path` | `"morrow"` | Path to the `morrow` executable, used for both the language server and the debugger. A bare name is looked up on `PATH`. `~` expands to your home folder, and relative paths resolve against the first workspace folder. |
| `morrow.server.args` | `["lsp"]` | Arguments that start the language server over stdio. The debugger always runs `morrow dap`. |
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
- **The debugger does not start**: check that `morrow dap --help` works in a terminal. Forks and the Replay panel need `morrow` v0.11 or newer.
- **The Replay panel says there is no session**: start a `morrow` debug session first, then reopen the panel or click **Refresh**.
- **Server logs**: open the Output panel and select **Morrow**.
