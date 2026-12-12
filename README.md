<p align="center">
  <img src="docs/assets/header.png" alt="Morrow: Prove, Pause, Replay" width="100%">
</p>

<h1 align="center">Morrow. See what your code will do tomorrow.</h1>

<p align="center">
  <strong>A tiny, statically typed, sandboxed language you can embed in 17 host languages or run as safe standalone scripts.</strong>
</p>

<p align="center">
  <a href="https://morrow-lang.org">Website</a> ·
  <a href="https://morrow-lang.org/#workbench">Live Demos</a> ·
  <a href="https://morrow-lang.org/playground.html#replay">Morrow Replay</a> ·
  <a href="https://morrow-lang.org/sandbox.html">Sandbox Challenge</a> ·
  <a href="https://morrow-lang.org/scenarios.html">Scenarios</a> ·
  <a href="https://morrow-lang.org/docs.html">Docs</a> ·
  <a href="https://morrow-lang.org/config.html">Config Guide</a> ·
  <a href="https://morrow-lang.org/changelog.html">Changelog</a> ·
  <a href="#install">Install</a> ·
  <a href="#the-v10-workflow">v1.0 Workflow</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="#embedding">Embedding</a>
</p>

Morrow is the language you reach for when you want to let someone else program your application: plugin authors, customers writing business rules, developers configuring infrastructure, and AI agents writing code.

You decide what their code may do, and you see what a change will do before it ships. Morrow replays real recorded runs against the new version, shows every field that would change, and turns any difference into a test.

Scripts compile to compact 32-bit bytecode and run on a zero-dependency virtual machine. They cannot touch files, environment variables, clocks, randomness, or the network unless your host exposes a typed `extern fn`. Every run enforces hard fuel (instruction) and memory caps, can pause or cancel mid-flight, and replays bit-for-bit offline from a JSON trace.

### Prove what a script can call before it runs

Declare a capability ceiling directly on any function with `pure` or `uses [...]`. Here is a support-triage script using `impl` methods, `pure fn`, and field puns (`Reply(ticket_id, ...)`):

```morrow
import tools

record Reply {
    ticket_id: String,
    body: String,
}

impl Reply {
    pure fn draft(ticket_id: String, subject: String) -> Reply {
        Reply(ticket_id, body: f"On it: {subject}")
    }
}

pub fn triage(id: String) -> Result<String, String> uses [tools.read_ticket, tools.post_reply] {
    let ticket = tools.read_ticket(id)?
    let reply = Reply.draft(ticket.id, ticket.subject)
    cleanup()?
    tools.post_reply(reply.ticket_id, reply.body)
}

fn cleanup() -> Result<Unit, String> {
    tools.delete_database("support")
}
```

If `cleanup` reaches a disallowed host tool, `morrow check` stops the build and prints the exact call chain before the script ever loads:

```text
$ morrow check --lib tools=tools.mr triage.mr
error[E0342]: function `triage` can reach disallowed host extern `tools.delete_database`
  --> triage.mr:14:53
   |
14 | pub fn triage(id: String) -> Result<String, String> uses [tools.read_ticket, tools.post_reply] {
   |                                                     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ capability ceiling declared here
17 |     cleanup()?
   |     --------- calls `cleanup` here
22 |     tools.delete_database("support")
   |     -------------------------------- calls disallowed extern `tools.delete_database` here
   = note: call chain: triage -> cleanup -> tools.delete_database
   = help: add `tools.delete_database` to `uses [...]` or remove the call

error: could not check `triage` due to 1 error
```

<p align="center">
  <a href="https://youtu.be/S-WNTMtfy60">
    <img src="docs/assets/morrow-v0.9-launch-poster.jpg" alt="Watch the Morrow v0.9 launch film on YouTube" width="760">
  </a>
  <br>
  <sub>Watch the 87-second narrated Morrow v0.9 launch film ("The Call That Never Ran") on <a href="https://youtu.be/S-WNTMtfy60">YouTube</a>, at <a href="https://morrow-lang.org/#film">morrow-lang.org</a>, or <a href="https://github.com/morrow-lang/morrow/releases/download/v0.9.0/morrow-v0.9-launch.mp4">download the MP4</a>.</sub>
</p>

## Install

Install the single-binary `morrow` CLI (compiler, standard library, formatter, profiler, test runner, bindgen, LSP, and DAP), C/C++ headers, FFI libraries, and `std/*.mr`:

```sh
# Homebrew (macOS and Linux, ARM64 and x86_64)
brew install niklas-heer/tap/morrow

# Arch Linux and Omarchy (add the signed [nheer] repository once)
curl -fsSL https://raw.githubusercontent.com/niklas-heer/arch-repo/main/scripts/install-repo.sh | bash
omarchy pkg add morrow         # Omarchy
sudo pacman -Syu nheer/morrow  # Arch Linux

# Nix (try without installing, or add to your profile)
nix run github:morrow-lang/morrow -- run -e '1 + 2'
nix profile install github:morrow-lang/morrow
```

You can also download prebuilt archives for Linux, macOS, and Windows on [GitHub Releases](https://github.com/morrow-lang/morrow/releases), or build from source with `cargo build --release -p morrow-cli`.

## The v1.0 workflow

Morrow 1.0 covers the whole life of a script that someone else wrote: scaffold a host, let the compiler explain the rules, search for inputs that break them, and check a change against real production runs before you ship it. Every step runs offline and deterministically.

### See the future before you ship: `morrow impact`

`morrow impact` replays recorded production runs against a changed script, using the recorded host replies, and groups what would change. Nothing calls a live host.

Here a pricing rule raises the Gold discount from 5% to 8%. Three of five recorded orders would change:

```text
$ morrow impact --against traces/ --baseline permissions.reach.json plugins/next.mr
  5 recorded executions replayed offline
  3 changed behavior
  0 additional permissions required

  ⚠ host.audit arg0 changed (g1)
    3 affected executions

    next.mr:70 -> host.audit

  - arg0: "O-2001: total 4105, discount 190"
  + arg0: "O-2001: total 3991, discount 304"

  ⚠ price return value discount changed (g2)
    3 affected executions (uncertain: follows an earlier changed call)

    returned by price

  - result.discount: 190
  + result.discount: 304
  ...
  Details: --inspect <group>. Keep a regression test: --save-test <group>.
```

- **Field-level groups.** Changes are grouped by kind, call site, and field path, each with example runs. `--inspect g1` prints one group's representative run.
- **Omitted-default provenance.** When a changed field came from a record default that the code never set, the report traces it to the constructor and the declaration.
- **Permission deltas.** `--baseline` takes the old program or a `morrow reach --json` snapshot and reports any host function the new version may now call. Without it, permissions are reported as unknown, never guessed.
- **One-command tests.** `--save-test g3` writes a `test` block that pins the recorded behavior, with mocks that check every host call argument. `--fail-on behavior|permissions|any|none` gates CI.

### Morrow Replay: time-travel debugging with forkable timelines

Morrow Replay loads a recorded run and lets you step forwards and backwards through it. You can also ask "what if the host had answered differently?" without calling a live host:

```sh
morrow replay --debug refund.mr run.json      # step, back, break, reverse-continue
morrow replay --fork 0 --reply @approved.json --compare refund.mr run.json
morrow replay --fork 0 --reply-error "risk service down" --out fork.json refund.mr run.json
morrow replay --fork 0 --reply @approved.json --save-test refund_test.mr refund.mr run.json
```

- `--fork <call>` changes the reply of one host call and runs the rest of the program from there. Later calls with the same extern and arguments reuse the recorded reply. A call the recording cannot answer waits for `--provide`.
- `--compare` shows both timelines side by side: the common prefix, the first divergent host call, field-level argument changes, and both outcomes with fuel and peak memory.
- `--out` saves either timeline as a v1 transcript, and `--save-test` turns it into a `.mr` regression test.

The same actions (`fork`, `provide`, `timelines`, `switch`, `compare`, `save-test`) work in the interactive debugger, the DAP server (`morrow dap`), the [VS Code extension](editors/vscode/README.md) with its **Morrow Replay** timeline panel, and the [browser playground](https://morrow-lang.org/playground.html#replay).

### The compiler as teacher

Plugin authors and AI agents learn the rules from the compiler, not from a wiki. Four features carry the host's intent into the type system:

- **Refined types.** `type Percent = Int where self >= 0 && self <= 100 else "a percent is between 0 and 100"` attaches a pure predicate to a base type. `Percent.of(x)` checks a value at runtime and returns `Option<Percent>`. Passing a value the compiler cannot prove is `E0410`.
- **Host policies.** A refined type on an `extern fn` parameter is a promise the host relies on. A call that always breaks it is `E0412`, and a value the compiler cannot prove is `E0410`. The compiled code also checks the policy at runtime right before every host call.
- **Function contracts.** `requires` and `ensures` run on entry and on every return path, always, not only in debug builds. A call that always breaks a precondition is `E0420`, and a return that always breaks a postcondition is `E0421`.
- **Machine-applicable fixes.** `morrow check --json`, `morrow fix`, and LSP quick fixes share the same structured edits.

Here an agent posts a note through a host policy that only accepts internal notes. The `visibility` field silently took its public default:

```morrow
enum Visibility {
    Public,
    Internal,
}

record Note {
    ticket_id: String,
    body: String,
    visibility: Visibility = Visibility::Public,
}

type InternalNote = Note where self.visibility == Visibility::Internal
    else "an internal note could become public"

extern fn post_note(note: InternalNote) -> Result<Unit, String>

pub fn escalate(ticket_id: String) -> Result<Unit, String> {
    post_note(Note(ticket_id, body: "Escalating to billing"))
}
```

```text
$ morrow check notes.mr
error[E0412]: an internal note could become public
  --> notes.mr:18:15
   |
18 |     post_note(Note(ticket_id, body: "Escalating to billing"))
   |               ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ visibility defaults to Public
12 | type InternalNote = Note where self.visibility == Visibility::Internal
   |                          --------------------------------------------- host policy `InternalNote` declared here
   = note: `post_note` takes `note: InternalNote`, a host policy that requires `self.visibility == Visibility::Internal`
   = note: `visibility` was omitted, so it took its declared default `Public`
   = help: add the required field visibility: Visibility::Internal,
   = fix (machine_applicable): add the required field `visibility: Visibility::Internal`

$ morrow fix notes.mr    # adds `visibility: Visibility::Internal` to the call
```

Contracts add no opcodes and no trap kinds. A failed runtime check stops the run with a deterministic `AssertionFailed` trap that points at the broken clause. The `else` message appears in compile-time diagnostics.

### Counterexamples and exploration

Morrow searches for inputs that break your code and shrinks them to the smallest example it can find:

```sh
morrow test --fuzz --seed 42 rules.mr            # property tests with assume(cond) and shrinking
morrow compare --fn quote old.mr new.mr          # first input where two versions disagree
morrow compare --save-test new.mr old.mr new.mr  # pin the old result as a regression test
morrow explore --fn quote new.mr                 # which branches each input reaches
morrow explore --exhaustive --domain '[{"int":[0,10000]}]' shipping.mr
morrow explore --symbolic shipping.mr            # bounded interval exploration over Int and Bool
```

- **Property tests.** A test with typed parameters, such as `test "never raises the price"(cents: Int) { ... }`, runs on generated inputs. `assume(cond)` discards inputs that do not meet a precondition (`E0430` outside a test).
- **`morrow compare old.mr new.mr`** runs both versions of a pure export on boundary values and seeded random inputs, then shrinks any disagreement into a small counterexample.
- **`morrow explore`** reports every `if`, `match` arm, `while`, `&&`, and `||` edge as reached (with the simplest input that takes it), proven unreachable, or uncovered. Every witness is a real VM run.
- **Honest results.** Reports use five fixed statuses: `counterexample`, `searched`, `exhaustive_within_domain`, `proven`, and `inconclusive`. A bounded search is never reported as a proof, and an uncovered edge is never reported as unreachable.

### Embed in under five minutes: `morrow init`

`morrow init` writes a working host application around a sample plugin:

```sh
morrow init --host rust --template plugin my-plugin
cd my-plugin
morrow test plugins/sample.mr
cargo run -- --watch
```

- **Hosts:** `rust`, `go`, `typescript` (`ts`), or `python` (`py`).
- **Templates:** `plugin` (a typed extension with refined types), `rules` (deterministic pricing rules with contracts), or `agent` (an AI agent script behind an explicit host policy).
- **What you get:** `morrow.toml`, a typed host interface (`interfaces/host.mr`), bindings generated by the installed CLI, a sample plugin with tests, a permission baseline (`permissions.reach.json`), and sample traces.
- **Transactional live reloading:** the host swaps in a new plugin version only after it compiles, matches the interface contract, stays inside the capability ceiling, and passes its own tests. If any step fails, the previous version keeps serving. Every call is recorded as a replayable transcript.

Existing files are never overwritten without `--force`. `--dry-run` prints the plan first.

### Try it in the browser

[morrow-lang.org](https://morrow-lang.org/#workbench) runs the real compiler and VM in a zero-import WebAssembly worker:

- **Program a tiny world:** a canvas simulation driven by a Morrow rule. Scrub back to any earlier tick, edit the rule, and watch the future fork.
- **Run an AI agent:** a support triage agent on real MCP tools, with its static permissions, a blocked `delete_database` call (`E0342`), and a dropped `visibility` field (`E0412`) with a quick fix.
- **Change a production rule:** edit a discount rule and see how many recorded orders and customers change, field by field, then turn an example order into a regression test.
- **[Morrow Replay](https://morrow-lang.org/playground.html#replay):** fork a recorded refund decision, compare both timelines, and save either one as a test.

Every demo has a **Share link** button. `#v2.` links carry the demo, its edited source, and plain inputs, never credentials or recorded transcripts.

### v1.0 stability and audit readiness

- **Compatibility promise.** [`spec/compatibility.md`](spec/compatibility.md) lists what 1.x will not break: decoding of MRBC v2 and v3 bytecode, the C ABI v1 used by all 15 native bindings, and strict replay of v1 transcripts. The shared conformance corpus in [`conformance/`](conformance/) defines the expected behavior for every implementation.
- **Sandbox audit preparation.** [`docs/sandbox-audit.md`](docs/sandbox-audit.md) is the package for an independent security review: the threat model, the sandbox properties Morrow claims, and the tests and soak runs behind each one. No third-party audit has been completed yet, and Morrow does not claim one.
- **Measured, not promised.** The [benchmarks](#benchmarks) and the [27.7-year simulation soak](#how-morrow-is-tested) below come from recorded runs with raw data in this repository.

## Three built-in guarantees

Morrow builds safety, cost control, and debuggability into the compiler, bytecode format, and virtual machine:

1. **Check types and permissions before running.** The compiler catches misspelled fields, bad types, missing `match` branches, broken host policies, and capability violations before a script loads. Every `.mrb` file also embeds a static call graph (`morrow reach`), so your host verifies every reachable host call at load time.
2. **Pause, seal, and cancel anytime.** Step through a script a few instructions at a time (`start` / `resume` / `cancel`). Cancel immediately on timeout or new input. When a script calls back into your host, the VM pauses cleanly. Go goroutines, Python `asyncio`, Swift actors, C# async code, and Java virtual threads answer without C callbacks. You can also freeze a paused VM into an HMAC-SHA256 sealed checkpoint (`MRSE` v1) and resume it in another process.
3. **Replay and profile production runs offline.** Scripts have no wall clock or OS randomness. Floats cannot produce `NaN` or infinity, and maps keep sorted keys. Record live runs to a JSON trace (`morrow run --record`) and replay them bit-for-bit (`morrow replay`). You can also check changes against saved traces (`morrow impact`, `morrow test --replay`), profile fuel per line (`morrow profile --replay`), and fork or time-travel debug a run (`morrow replay --debug`, `morrow dap`).

## Quickstart

Try the CLI on the bundled examples:

```sh
# 1. Scaffold a host project, or run a script, a one-liner, or the REPL
morrow init --host rust --template plugin my-plugin
morrow run examples/hello.mr
morrow run -e '1 + 2'
morrow repl

# 2. Run mocked plugin tests, shrinking property fuzzing, and trace regression tests
morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow test --fuzz examples/hello.mr
morrow test --replay run.json examples/hello.mr

# 3. Inspect reachable host functions and fail CI on capability creep
morrow reach --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow reach --json --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr > reach.json
morrow reach --diff --fail-on added --lib zdeck=examples/zdeck.mr reach.json examples/zdeck_completer.mr

# 4. Check a change against recorded runs, compare versions, and explore branches
morrow impact --against traces/ --baseline reach.json rule.mr
morrow compare old.mr new.mr
morrow explore new.mr

# 5. Profile exact fuel and memory per line, write an HTML flame graph, and gate CI on cost
morrow profile examples/hello.mr --lines --html flame.html
morrow profile --replay run.json examples/hello.mr
morrow profile examples/hello.mr --json > base.json
morrow profile --diff base.json head.json --max-fuel-regression-pct 5

# 6. Record a run, replay it offline, time-travel debug it, fork it, and diff traces
morrow run --record run.json examples/hello.mr
morrow replay examples/hello.mr run.json
morrow replay --debug examples/hello.mr run.json   # step, back, break, reverse-continue
morrow replay --diff examples/hello.mr run.json --max-fuel-regression-pct 5

# 7. Freeze a paused run into an HMAC-SHA256 sealed checkpoint and resume it later
morrow run --pause-after 200 --save-checkpoint run.mrse \
  --seal-key hex:0123456789abcdef0123456789abcdef --seal-workflow deploy-42 examples/hello.mr
morrow resume --seal-key hex:0123456789abcdef0123456789abcdef --seal-workflow deploy-42 \
  run.mrse examples/hello.mr

# 8. Generate typed host interfaces offline from MCP tools or JSON Schema
morrow interface from-mcp examples/mcp_tools.json --expect triage --out examples/mcp_tools.mr
morrow interface from-mcp examples/mcp_tools.json --expect triage --check examples/mcp_tools.mr

# 9. Generate typed host bindings (7 langs), explain errors, apply fixes, or install AI skills
morrow bindgen --lang rust --interface examples/zdeck.mr --mode stepped --out src/zdeck_bindings.rs
morrow explain E0412
morrow fix --dry-run my_plugin.mr
morrow skills install
```

For production scripts, pass `--seal-key-env MORROW_SEAL_KEY` instead of `--seal-key` so the signing key stays out of process arguments.

You can also run standalone executable scripts starting with `#!/usr/bin/env morrow`. Standalone scripts import `sys` for files, env, stdin, subprocesses, and clock, and every permission stays off until you pass flags like `--allow-read=./data`. Run `morrow run --plan ./tool.mr` first to see which permissions a script actually reaches.

`morrow skills install` writes offline agent skills (`morrow-language`, `morrow-embedding`, `morrow-config`) into `.agents/skills/` and `.claude/skills/`, so coding agents learn the same rules as the compiler. See the full [Changelog](https://morrow-lang.org/changelog.html) for every release.

## What Morrow looks like

Here is a plugin excerpt from [`examples/zdeck_completer.mr`](examples/zdeck_completer.mr). It uses pipelines (`|>`), inline lambdas, `let ... else`, non-backtracking globs, record spread updates, and built-in `test` blocks with `mock`:

```morrow
import zdeck

fn branch_row(branch: String, default_branch: String) -> zdeck.Candidate {
    let base = zdeck.Candidate(value: branch, description: None, kind: zdeck.Kind::Branch)
    if branch == default_branch {
        zdeck.Candidate(..base, description: Some("default branch"), weight: 1000)
    } else {
        zdeck.Candidate(..base, weight: 100 - branch.byte_len())
    }
}

fn branch_rows(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let default_branch = zdeck.env("GIT_DEFAULT_BRANCH").unwrap_or("main")
    let pattern = ctx.current + "**"
    zdeck.git_branches(ctx.cwd)
        .filter(|branch| branch.matches_glob(pattern))
        .map(|branch| branch_row(branch, default_branch))
        .sort_by_key(|c| -c.weight)
        .slice(0, 12)
}

pub fn complete(ctx: zdeck.Context) -> List<zdeck.Candidate> {
    let Some("git") = ctx.words.first() else {
        return []
    }
    let Some(sub) = ctx.words.get(1) else {
        return ctx |> subcommand_rows
    }
    match sub {
        "checkout" | "switch" => branch_rows(ctx),
        _ => [],
    }
}

test "branches rank the default branch first" {
    mock zdeck.git_branches = |cwd| ["feature/login", "trunk", "fix-typo", "spike"]
    mock zdeck.env = |name| if name == "GIT_DEFAULT_BRANCH" { Some("trunk") } else { None }
    let rows = complete(zdeck.Context(words: ["git", "switch"], current: "", cwd: "/repo"))
    assert_eq(rows.map(|r| r.value), ["trunk", "spike", "fix-typo", "feature/login"])
}
```

Tests strip out of production bytecode by default and run in-process without an external test framework. A mock may take one extra trailing `Int`, the 0-based ordinal of the call, so repeated calls to the same host function can get different replies (`mock charge = |cents, call| if call == 0 { Ok("ch_1") } else { Err("declined") }`).

### Errors as values and structured fixes

Expected failures use `Result<T, E>` and `Option<T>`. Propagate them with `?`, handle them with `match` or `let Ok(v) = ... else`, and chain them with `.context` or `List.try_map`.

Sandbox and math failures stop execution as a deterministic `Trap` with a stack trace and a fix hint. This covers out-of-fuel, out-of-memory, integer overflow, division by zero, and failed contracts. Traps never crash the host process.

Both humans and AI agents get the same diagnostic output:
- Multi-span error rendering with cause labels, call chains, and hints.
- Structured fixes in `morrow check --json` and `morrow lsp` quick fixes.
- `morrow fix` applies safe fixes automatically (for example adding `mut` on `E0210`, or a missing policy field on `E0412`).
- `morrow explain E0412` prints a broken and fixed example for any error code.

### Typed configs to JSON, YAML, TOML, and KDL

Save a pure export (one with zero reachable host calls) as `deploy.mr`:

```morrow
record Plugins {
    allow_env: List<String> = [],
}

record Deploy {
    service: String,
    replicas: Int = 2,
    image: Option<String> = None,
    labels: Map<String, String> = [:],
    plugins: Plugins = Plugins(),
}

pub pure fn main() -> Deploy {
    Deploy(service: "api", replicas: 4)
}
```

Render it to any supported format, export JSON Schema, or check for drift in CI:

```sh
morrow config eval deploy.mr --pretty
morrow config eval deploy.mr --format yaml --stamp -o deploy.yaml
morrow config eval deploy.mr --format toml -o deploy.toml
morrow config eval deploy.mr --format toml --check deploy.toml
morrow config eval deploy.mr --format kdl
morrow config schema deploy.mr --of output
morrow config diff old.mr new.mr --exit-code
```

The SHA-256 stamp comes from canonical JSON, so it stays identical across YAML, TOML, KDL, and JSON outputs. Refined types such as `type Port = Int where self >= 1 && self <= 65535` turn config rules into compile-time checks.

## Benchmarks

Benchmarks ran on an AMD Ryzen 7 PRO 7840U under Linux (`taskset -c 2`, `performance` governor). They compare Morrow 0.9.0, Lua 5.5.1, LuaJIT 2.1, Rhai 1.27.0, and native Rust. An independent Python script verified every engine's output. The numbers below were measured on Morrow 0.9.0 and have not been re-run for 1.0. [Raw results](benchmarks/results.json) · [Workloads and reproduction steps](benchmarks/README.md)

### Binary size

| Artifact | Exact size |
| --- | ---: |
| Morrow VM only (`default-features = false`), stripped host binary delta | 287,144 B (280 KiB) |
| Morrow with compiler and stdlib, stripped host binary delta | 1,296,912 B (1,267 KiB) |
| Rhai with default features, stripped host binary delta | 1,622,576 B (1,585 KiB) |
| Lua 5.5.1, stripped shared library (`liblua.so.5.5`) | 301,000 B (294 KiB) |
| LuaJIT 2.1, stripped shared library (`libluajit-5.1.so`) | 620,792 B (606 KiB) |
| Third-party dependencies across all 13 Morrow Rust crates | 0 |

### Latency (median, µs, lower is better)

| Workload | Morrow 0.9.0 | Morrow stepped | Lua 5.5.1 | LuaJIT 2.1 | Rhai 1.27.0 | Native Rust |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold_vm_new` | 0.02 | n/a | 7.154 | 26.892 | 72.338 | n/a |
| `cold_plugin_call` | 18.666 | n/a | 24.216 | 37.842 | 186.133 | 0.470 |
| `warm_completer_50` | 12.363 | 12.604 | 8.737 | 4.939 | 89.059 | 0.311 |
| `warm_json_digest` | 1.873 | n/a | 51.458 | 5.801 | 4.899 | 0.872 |
| `warm_sieve_2000` | 74.441 | n/a | 38.113 | 6.162 | 1498.324 | 1.813 |
| `warm_fib_22` | 812.843 | n/a | 788.016 | 92.676 | 20921.774 | 29.947 |

- **v0.9.0 VM speedups.** Guarded loop superinstructions, scalar leaf-call folding, and slimmer frames cut `warm_fib_22` by **36%** and `warm_sieve_2000` by **29%** versus v0.6.0. `warm_fib_22` is now within 3.2% of Lua 5.5.1.
- **Smaller than `liblua`:** The stripped VM-only delta is **280 KiB**, smaller than `liblua.so.5.5` (294 KiB).
- **Cold plugin calls and JSON digest:** Morrow beats Lua 5.5 (1.30x faster), LuaJIT (2.03x faster), and Rhai (10.0x faster) on `cold_plugin_call`. On `warm_json_digest`, Morrow beats Lua 5.5 (27.5x faster), LuaJIT (3.10x faster), and Rhai (2.62x faster).
- **Predictable tail latency:** On `warm_completer_50`, Morrow's p95 (`12.564 µs`) beats Lua 5.5's p95 (`12.885 µs`) because reference counting has no garbage-collector pauses.
- **Stepped slicing:** Yielding every 200 instructions and answering a deferred host call adds just `0.24 µs`.
- **In production:** In [zdeck](https://github.com/niklas-heer/zdeck), warm stepped completions take **6.7 µs median** and **7.2 µs p95**.

## How Morrow is tested

Embedding a young language requires proof that untrusted code will not crash your app or miscompute edge cases. Alongside 157 hand-written conformance tests and native test suites for every host binding, Morrow runs a deterministic simulation harness (`morrow-soak`).

Instead of checking only fixed examples, the simulator uses a seeded generator. It builds hundreds of thousands of random programs, corrupts bytecode, injects exact resource limits, and pauses after every instruction. Because every step runs from one seed, any failure reproduces locally with `MORROW_DST_SEED_START=<seed> MORROW_DST_SEEDS=1`.

### Three simulation workloads (27.7 simulated years, 0 failures)

Measured on Morrow v1.0.0 across **520,000 contiguous seeds** (`0..520,000`, 780.0 s on 16 threads, [`conformance/soak_report.json`](conformance/soak_report.json)):

1. **Differential oracle and boundary fault injection.** Generates a valid program and checks formatter round-trips and bytecode encoding. It compares both the raw VM and the pre-decoded fast path against an independent AST interpreter, including trap messages and call chains. Each program then re-runs at `fuel - 1` and `memory - 1` to prove limits fire at the exact instruction or byte. (**519,993** oracle matches, **1,153,004** fault injections, **0 failures.**)
2. **Hostile bytecode fuzzing.** Mutates valid `.mrb` images with bit flips, truncations, header tweaks, random words, and structural edits. The decoder must reject broken images, and any decoded image must run without panicking, hanging, or leaking memory. (**520,000** corrupted images, **409,001** rejected at decode, **110,999** decoded with **119,509** exports run safely, **0 failures.**)
3. **Single-instruction slicing, checkpoints, and mid-run cancellation.** Replays every program at `slice_fuel = 1` and at random slice sizes while answering deferred host calls. Planned and unplanned VMs run in lockstep across `MRCK` checkpoint restores. Runs then cancel mid-flight or while paused on a host reply, and the VM is reused to confirm zero leaked bytes. (**2,207,529,649** single-step slices, **8,502,774** host calls, **1,523,978** cancellations, **0 failures.**)

| Summary metric | Measured result | Failures |
| --- | ---: | ---: |
| Distinct sandboxed VM runs | **10,112,513** (**27.69 years** at 1,000 runs/day) | **0** |
| Reference AST oracle + fast-path checks | **519,993** exact matches | **0** |
| Instruction & memory fault injections | **1,153,004** boundary faults | **0** |
| Corrupted `.mrb` bytecode images fuzzed | **520,000** images (**110,999** decoded, **119,509** exports run) | **0** |
| Single-instruction (`slice_fuel = 1`) slices | **2,207,529,649** slices | **0** |
| Deferred host calls & mid-run cancellations | **8,502,774** host calls, **1,523,978** cancellations | **0** |

### What you can conclude and how nightly CI guards it

- **Host safety:** Untrusted scripts and corrupted `.mrb` binaries cannot crash your process or leak VM arena memory.
- **Exact budgets and cancellation.** Fuel caps, memory caps, deferred calls, checkpoints, and cancellations behave identically whether a script runs blocking or one step at a time.
- **Continuous nightly soak with auto-filed issues:** Every night, [`.github/workflows/sim-soak.yml`](.github/workflows/sim-soak.yml) runs **25,000 fresh rotating seeds** (~1 simulated year per night). If a failure ever appears, CI automatically opens a GitHub issue labeled `dst-soak` with the commit SHA, seed, reproduction command, and generated source.
- **Separate integration checks:** Simulation covers the compiler and VM core. All 17 host ecosystems, 157 shared conformance cases (each verified five ways), and the Tree-sitter grammar run their own test suites.

Reproduce the full 27.7-year run locally with `mise run soak-20y`, or run a fast 2,000-seed check with `mise run soak`. The sandbox claims these tests support, and what an external reviewer should verify next, are listed in [`docs/sandbox-audit.md`](docs/sandbox-audit.md).

## How Morrow compares

| | Morrow | Lua / Luau | Starlark | Rhai | Wasmtime |
| --- | --- | --- | --- | --- | --- |
| Static types & exhaustive match | Yes | Optional (Luau) | No | No | Guest compiler |
| Deterministic by default | Yes | No | Yes | No | With care |
| Exact instruction & memory caps | Yes | Partial | Partial | Ops limit | Fuel + linear mem |
| Pause, seal, resume, and cancel | Yes | Coroutines | No | No | Epoch / async |
| Static capability checks (`uses`, `reach`) | Yes | No | No | No | Imports only |
| Built-in `test`, `mock`, `profile`, replay, LSP | Yes | No | No | No | No |
| Stripped VM binary size (measured on 0.9.0) | **280 KiB** | 294 KiB (Lua 5.5) | ~1-3 MiB | 1,585 KiB | ~5-15 MiB |
| Supported host languages | 17 ecosystems | C API | Go / Rust | Rust only | Many |

Pick LuaJIT when scripts run heavy numeric loops. Pick WebAssembly when plugins must be written in Rust, C, or Go. Pick Morrow when other people write the scripts and you need fast cold starts, a tiny binary, compile-time capability checks, zero GC pauses, and exact offline replay of what their code did. See [six live browser scenarios](https://morrow-lang.org/scenarios.html).

## Embedding

Morrow ships a `#![no_std]` Rust core (`morrow-core`, `morrow-bytecode`, `morrow-syntax`, `morrow-compiler`, `morrow-vm`, `morrow-std`), the `morrow` Rust embedding facade, and zero-dependency bindings for sixteen other languages. Every binding supports stepped execution and deferred host calls. All fifteen native C ABI bindings expose the C ABI v1 flight recorder and sealed checkpoints (`MRSE` v1).

The fastest start is `morrow init --host rust|go|typescript|python`. It writes a host with typed bindings, a transactional live reloader, a permission check, tests, and recorded traces.

### Rust

Add `morrow` from a local checkout path or git tag (`https://github.com/morrow-lang/morrow`). Generate typed bindings from one interface file with `morrow bindgen --interface examples/zdeck.mr --out src/bindings.rs`, or call the API directly. Pass `--lang go|ts|python|swift|csharp|zig` to generate typed records, host interfaces, and exports for another host wrapper. Every generated file embeds the contract hash and capability ceilings for load-time checks. Run `morrow bindgen --check` in CI to catch interface drift:

```rust
use morrow::{
    CompileOptions, Limits, Linker, RenderOptions, SourceSet, Step, Vm, compile_with_sources,
};

let mut sources = SourceSet::new();
sources.add("zdeck", include_str!("examples/zdeck.mr")).unwrap();
sources.add("main", include_str!("examples/zdeck_completer.mr")).unwrap();
let (program, _full_sources) = match compile_with_sources(&sources, "main", &CompileOptions::default()) {
    Ok(ok) => ok,
    Err(err) => {
        eprintln!("{}", err.render(RenderOptions::colored()));
        return;
    }
};

// Defer host calls so your event loop answers without C callbacks
let mut linker: Linker<()> = Linker::new();
linker.defer("zdeck.git_branches").unwrap();
linker.defer("zdeck.git_remotes").unwrap();
linker.defer("zdeck.env").unwrap();
let inst = linker.instantiate(&program).unwrap();

let mut vm = Vm::new();
inst.start(&mut vm, "complete", &[ctx], Limits::default()).unwrap();
loop {
    match inst.resume(&mut vm, &mut (), 200).unwrap() {
        Step::Done(out) => break,
        Step::Yielded => { /* cancel here if a keystroke or timeout fired */ }
        Step::HostCall(call) => {
            let reply = answer_on_host(inst.extern_name(call.extern_idx), &call.args);
            inst.provide(&mut vm, reply, 0).unwrap();
        }
    }
}
```

The facade also exposes the v1.0 tooling as library calls: `morrow::analyze_impact` builds the same grouped report as `morrow impact`, and `morrow::ReplaySession` (feature `debug`) opens a transcript, forks it, compares timelines, and generates tests. Code compiled by `morrow` checks every host policy right before the host call, so your host function never receives an argument that breaks it. That check lives in the compiled bytecode, so a host that loads `.mrb` files from an untrusted compiler should still validate arguments it relies on.

### Sixteen other host languages

Each binding lives in this repository and links against `libmorrow_ffi` or the zero-import WASM bundle. Download prebuilt FFI libraries from [GitHub Releases](https://github.com/morrow-lang/morrow/releases) or build them with `cargo build --release -p morrow-ffi`:

- **C99:** [`c/include/morrow.h`](c/include/morrow.h) + `libmorrow_ffi.{a,so,dylib}`. Tested with `-Wall -Wextra -Wpedantic -Werror`.
- **C++20:** Header-only RAII wrapper [`cpp/include/morrow.hpp`](cpp/include/morrow.hpp) ([`cpp/README.md`](cpp/README.md)). Builds with `-fno-exceptions -fno-rtti`.
- **Zig 0.16:** [`zig/morrow.zig`](zig/morrow.zig) ([`zig/README.md`](zig/README.md)), verified with `zig build test`.
- **Go:** [`go/`](go/README.md), verified with `go test -race`. Deferred calls run in plain Go loops.
- **Python 3:** Zero-dependency `ctypes` package in [`python/`](python/README.md) with sync and `asyncio` support.
- **Swift:** SwiftPM package in [`swift/`](swift/README.md) with `async throws` host calls and strict concurrency.
- **C# (.NET / Godot / Unity):** Zero-NuGet binding in [`csharp/`](csharp/README.md) targeting `net8.0;netstandard2.1` (verified under NativeAOT).
- **Java 22+ & Kotlin:** Zero-JNI Foreign Function & Memory binding in [`java/`](java/README.md) (`org.morrowlang`) with virtual-thread safety and `CompletableFuture`.
- **JavaScript & TypeScript:** Zero-dependency ESM package in [`js/`](js/README.md) (`@morrow-lang/morrow`) over zero-import WebAssembly for Node, Bun, Deno, and browsers.
- **Odin:** [`odin/`](odin/README.md) with tagged `Value` unions, deferred host calls, and zero leaks verified under Odin's tracking allocator.
- **Crystal:** [`crystal/`](crystal/README.md) with native classes, block host bindings, and flight-recorder replay.
- **Ruby:** Zero-gem `Fiddle` binding in [`ruby/`](ruby/README.md) with deferred callbacks and replay.
- **Julia:** Zero-package `ccall` binding in [`julia/`](julia/README.md) with finalizer-managed handles and replay.
- **D:** Zero-Dub RAII binding in [`d/`](d/README.md), verified cleanly with `ldc2 -w`.
- **Nim:** Zero-Nimble ORC/ARC binding in [`nim/`](nim/README.md) with `=destroy` destructors and replay.
- **Ada 2012:** Zero-dependency GPR binding in [`ada/`](ada/README.md) using `Limited_Controlled` RAII handles.

## Standard library

Morrow bundles 26 pure standard library modules under [`crates/morrow-std/std/`](crates/morrow-std/std/). They have zero host I/O, compile only when imported, and unused functions strip out of bytecode.

- **Data formats:** `std.data`, `std.json`, `std.yaml`, `std.toml`, `std.kdl`, `std.ini`, `std.csv`
- **Config, networking & time:** `std.duration`, `std.size`, `std.net`, `std.url`, `std.semver`, `std.time`, `std.cron`, `std.regex` (linear-time, cannot backtrack)
- **Core, crypto & scripting:** `std.math`, `std.text`, `std.path`, `std.encoding` (hex and Base64), `std.rand` (seeded PRNG), `std.crypto` (SHA-256, HMAC-SHA256, constant-time compare, UUIDv5), `std.bits`, `std.args`, `std.template`, `std.glob`, `std.diff`

Rust hosts can enable everything with `stdlib` + `regex`, or pick granular Cargo features (`std-core`, `std-json`, `std-yaml`, `std-toml`, `std-kdl`, `std-units`, `std-net`, `std-url`, `std-semver`, `std-ini`, `std-time`, `std-cron`, `std-csv`, `std-rand`, `std-crypto`, `std-bits`, `std-args`, `std-template`, `std-glob`, `std-diff`). See the [Cargo feature table](https://morrow-lang.org/docs.html#rust-features).

## Editor, LSP, and debugger support

The `morrow` binary includes a zero-dependency Language Server (`morrow lsp`). It provides live sandboxed test runs, hover capability lists, quick-fix code actions, go-to-definition, rename, completions, and formatting. Code lenses show each test's observed fuel and peak memory, plus each `pub fn`'s capability contract (`pure`, `uses: ...`, or `may call: ...`). Hover compares a declared `pure` or `uses [...]` ceiling with the host functions the function actually reaches.

The same binary includes a time-travel debug adapter (`morrow dap`) that replays a recorded transcript with `stepBack`, `reverseContinue`, breakpoints, and Morrow Replay forks.

Editor setups live in [`editors/`](editors/README.md):
- **VS Code:** [`editors/vscode/`](editors/vscode/README.md) (`.vsix` on each GitHub Release), with the `morrow` debugger and the **Morrow: Open Morrow Replay Timeline** panel
- **Zed:** [`editors/zed/`](editors/zed/README.md)
- **Tree-sitter:** [`editors/tree-sitter-morrow/`](editors/tree-sitter-morrow/README.md) (41 corpus tests)
- **Neovim & Helix:** ready-to-paste configs in [`editors/README.md`](editors/README.md)

## Honest scope

Morrow stays small and predictable by leaving a few things out on purpose:

- **No ambient I/O or global mutable state.** Every external action enters through a typed `extern fn`.
- **No escaping closures or first-class function values.** Inline lambdas (`|x| expr`) and named function references work in combinators and `mock` bindings. They compile to flat loops with zero heap allocation.
- **No recursive types, generic types, or traits.** Compile-time monomorphized generic functions (`fn f<T>(...)`) and same-module static `impl` methods are supported. Built-in generic containers (`List<T>`, `Map<K, V>`, `Option<T>`, `Result<T, E>`) plus nominal records and enums avoid reference cycles, so Morrow needs no tracing garbage collector.
- **No full verifier.** The static prover is not complete. Inside the program, a refined value must be proven by the prover or checked explicitly with `Type.of(x)`, which returns an `Option`. Anything else is a compile error (`E0410`), and these internal refinements get no extra runtime check. Function contracts (`requires` and `ensures`), host policies, and refined types at host calls and exports run as checks in the compiled guest bytecode. These checks are a guest-side safety net, not a sandbox boundary ([compatibility promise](spec/compatibility.md#host-policy-trust-boundary)). `morrow compare` and `morrow explore` run bounded searches and say so in their results.
- **No JIT compiler.** A compact bytecode interpreter prioritizes cold startup, binary size, and exact instruction counting over long-running numeric loops.

## Repository layout

- [`spec/`](spec/README.md): language grammar, type system, bytecode format, VM contract, C99 ABI spec, and the [v1.0 compatibility promise](spec/compatibility.md).
- [`docs/`](docs/sandbox-audit.md): the [sandbox audit preparation package](docs/sandbox-audit.md).
- [`decisions/`](decisions/): engineering decision records tracked with [vrdx](https://github.com/niklas-heer/vrdx).
- [`crates/`](crates/): 13 zero-dependency Rust crates (core, bytecode, syntax, compiler, VM, std, project, facade, LSP, FFI, CLI, conformance, and WASM).
- [`c/`](c/include/morrow.h), [`cpp/`](cpp/README.md), [`zig/`](zig/README.md), [`go/`](go/README.md), [`python/`](python/README.md), [`swift/`](swift/README.md), [`csharp/`](csharp/README.md), [`java/`](java/README.md), [`js/`](js/README.md), [`odin/`](odin/README.md), [`crystal/`](crystal/README.md), [`ruby/`](ruby/README.md), [`julia/`](julia/README.md), [`d/`](d/README.md), [`nim/`](nim/README.md), [`ada/`](ada/README.md): host language bindings.
- [`conformance/`](conformance/): 157 shared conformance cases, DST harness, and the 27.7-year soak report.
- [`site/`](site/): static website, browser playground, real-world scenarios, and docs at [morrow-lang.org](https://morrow-lang.org).
- [`nix/`](nix/package.nix) & [`flake.nix`](flake.nix): Nix package definition and CI check.

## Development

Run the full check suite:

```sh
mise run check           # vrdx, fmt, check, no_std, strict clippy, nextest, doctests
mise run test-ffi        # C99, C++20, Zig, Go -race, Python, C#, Java 22+ FFM, Node WASM
mise run test-ffi-extra  # Ruby, Julia, Crystal, Odin, D (ldc2 -w), and Nim bindings
mise run test-editors    # Tree-sitter corpus + parse check across all .mr files
mise run test-site       # Node WASM lab tests + Headless Chrome CSP/responsive/XSS checks
mise run soak            # fast 2,000-seed deterministic simulation soak (~4 s)
mise run soak-20y        # full 520,000-seed (27.7 simulated years) multi-threaded soak (~13 min)
```

## License

MIT. See [LICENSE](LICENSE).
