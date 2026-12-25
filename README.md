<p align="center">
  <a href="https://morrow-lang.org/"><img src="site/assets/morrow-1-social.png" width="720" alt="Morrow, an embeddable scripting language. See what your code will do tomorrow."></a>
</p>

<p align="center">
  <a href="https://morrow-lang.org/#game">Try it live</a> ·
  <a href="https://youtu.be/xMgkaCNFiqE">Watch on YouTube (55s)</a> ·
  <a href="#install">Install</a> ·
  <a href="#embedding">Embed in your app</a> ·
  <a href="https://morrow-lang.org/docs.html">Documentation</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

Morrow is a small, statically typed programming language you embed in your app. You give a script a few functions it can call, set a budget for each run and let people change how your app behaves.

**Record a run, change the code and replay it offline.** Morrow shows which calls and results changed, down to individual fields. You can debug a tool that sends messages without sending another one.

[Morrow 1.5.1](https://github.com/morrow-lang/morrow/releases/tag/v1.5.1) lowers Linux CLI and Python wheel builds to glibc 2.28 (`manylinux_2_28`), switches `morrow init` and the guides to npm, PyPI and release archives, adds `snapshot()`, `restore()` and `replay()` to `@morrow-lang/morrow`, exports `morrow::VERSION`, enables strict configuration in the Nix package, and adds Kani proofs for the prover's arithmetic in CI. See [CHANGELOG.md](CHANGELOG.md#151---2026-12-20) (or the [web changelog](https://morrow-lang.org/changelog.html#v1.5.1)) and [how Morrow is tested](#how-morrow-is-tested).

[Morrow 1.5.0](https://github.com/morrow-lang/morrow/releases/tag/v1.5.0) proves refined values in more places, including `let` bindings inside contracts and `where` predicates, and closes several rare gaps where an invalid refined value got through. The compiler therefore rejects some unsound programs that 1.4 accepted. The simulation runs about ten times as many seeds, and its new refinement workload found two of the bugs this release fixes. See [CHANGELOG.md](CHANGELOG.md#150---2026-12-18) (or the [web changelog](https://morrow-lang.org/changelog.html#v1.5.0)).

[Morrow 1.4.1](https://github.com/morrow-lang/morrow/releases/tag/v1.4.1) cuts the time to compile the fleet example by 74% and compose 64 configuration layers by 57% compared with 1.4.0. See the [measurements and tradeoffs](benchmarks/config/performance.md).

[Morrow 1.4.0](https://github.com/morrow-lang/morrow/releases/tag/v1.4.0) adds [typed patches](docs/patches.md), refined collections and [strict configuration layers](docs/configuration.md). Trace a setting to its source or compare plans with and without an override. See the [migration guide](docs/migrating-to-1.4.md).

## One language, three apps

<p align="center">
  <a href="https://youtu.be/xMgkaCNFiqE"><img src="site/assets/morrow-watch.webp" width="640" alt="Watch Morrow 1.0 on YouTube. One language, three apps in 55 seconds."></a>
</p>

| Try it in your browser | What to change | What happens |
| --- | --- | --- |
| [Game](https://morrow-lang.org/#game) | Tell creatures to wander off when they crowd together. | In the same world, five of six survive to tick 100. The original rule kept two alive. |
| [Editor plugin](https://morrow-lang.org/#editor) | Type `ma`, then add a `t`. | A Morrow function narrows three suggestions to one, `match`. |
| [AI tool](https://morrow-lang.org/#tool) | Add a call to send a reply in a script that can only read tickets. | The compiler points to the forbidden call before the script runs. |

Each example runs the Morrow compiler and virtual machine in your browser.

## Install

With Homebrew, run `brew install niklas-heer/tap/morrow`.

You can also install the [Morrow CLI](https://crates.io/crates/morrow-lang-cli) with Rust 1.97 or newer.

```sh
cargo install morrow-lang-cli --version 1.5.1 --locked
morrow --version
```

Or [download a binary for Linux, macOS or Windows](https://github.com/morrow-lang/morrow/releases/tag/v1.5.1). The release includes the [JavaScript package](js/README.md#install), [Python wheels](python/README.md#install) and [VS Code extension](editors/README.md#vs-code).

For Arch Linux or Nix, follow the [platform instructions](https://morrow-lang.org/#install) and check `morrow --version`. To build from a checkout, run `cargo build --release -p morrow-lang-cli`.

## Quickstart

Here’s the editor plugin with a small `main` function so you can run it without an editor. Save it as [`complete.mr`](examples/complete.mr).

```morrow
pub pure fn complete(prefix: String) -> List<String> {
    let words = ["map", "match", "max", "print"]
    words.filter(|word| word.starts_with(prefix))
}

pub pure fn main() -> List<String> {
    complete("ma")
}

test "one more letter" {
    assert_eq(complete("mat"), ["match"])
}
```

Record what the editor would suggest for `ma`.

```sh
morrow test complete.mr
morrow run --record run.json complete.mr
# ["map", "match", "max"]
```

Copy `complete.mr` to `next.mr` and add `"main"` to the end of the word list. Replay the original request against the new plugin.

```sh
morrow impact --against run.json --baseline complete.mr next.mr
```

Morrow reports the new suggestion and exits with status 1 so CI can flag the change.

```diff
+ result.[3]: "main"
```

[Impact analysis](https://morrow-lang.org/docs.html#impact) covers the inputs you recorded. If a call's arguments change, Morrow reuses the recorded reply and labels later differences uncertain. If the script asks for a different or extra call, that replay stops as incomplete.

## Embedding

Generate a Rust app with a shell completion plugin. It asks the host for Git branches and suggests names for `git switch`. You can replay the recorded request with just the Morrow CLI.

```sh
morrow init --host rust --template plugin suggest
cd suggest
morrow test plugins/sample.mr
morrow replay plugins/sample.mr traces/sample.json
cargo run -- --watch
```

The last command starts the host and requires Rust and Cargo. Edit `plugins/sample.mr` while it runs. The host checks the interface, permissions and tests before switching to the new code. If a check fails, the previous version keeps running.

To embed Morrow in an existing Rust app, add `morrow-lang = "1.5"` to your dependencies and import `morrow` in your code.

Use `--template agent` for a support agent or `--template rules` for pricing rules.

The [project generator](https://morrow-lang.org/docs.html#morrow-init) also supports Go, Python and TypeScript. Before starting the host, follow the setup guide for your language.

- **Go** needs the [C header and static library](go/README.md#use-the-go-module-in-another-project). An [experimental package](go/embedded/README.md) works without cgo.
- **Python** needs the [matching wheel](python/README.md#install) in a virtual environment.
- **TypeScript** needs the [JavaScript package](js/README.md#install) in the generated project directory.

All 17 host bindings support pausing for a host reply and replaying recorded runs. The supported tier is covered by the [1.x compatibility contract](spec/compatibility.md#host-bindings); the experimental bindings wrap the stable C ABI v1 but their wrapper APIs are outside the 1.x stability promise.

| Integration | Guides |
| --- | --- |
| Native Rust | [Rust](https://morrow-lang.org/docs.html#rust) · [crates.io](https://crates.io/crates/morrow-lang) · [docs.rs](https://docs.rs/morrow-lang) |
| WebAssembly | [JavaScript and TypeScript](js/README.md) |
| C interface (supported in 1.x) | [C](c/include/morrow.h) · [C++](cpp/README.md) · [Zig](zig/README.md) · [Go](go/README.md) · [Python](python/README.md) · [Swift](swift/README.md) · [C#](csharp/README.md) · [Java and Kotlin](java/README.md) |
| Experimental (over C ABI v1) | [Ruby](ruby/README.md) · [Julia](julia/README.md) · [Odin](odin/README.md) · [Crystal](crystal/README.md) · [Nim](nim/README.md) · [D](d/README.md) · [Ada](ada/README.md) |

To let `morrow check`, `morrow test`, and the language server resolve your host's `.mr` interface without `--lib` flags, ship a `morrow.toml` manifest next to your scripts (see [Host manifests](docs/host-manifests.md)).

## What can a script do?

A script starts without access to files, the network, clocks or randomness. Your app exposes typed functions. A `uses` declaration limits which ones a function may call, even through helpers. A `pure fn` cannot call the host.

```morrow
pub extern fn read_ticket(id: String) -> String
pub extern fn post_reply(body: String)

pub fn draft(id: String) -> String uses [read_ticket] {
    let subject = read_ticket(id)
    f"Thanks for asking about {subject}."
}
```

Try adding `post_reply(subject)` after the first line of `draft`. The compiler rejects the call and shows how the function reached it. [Try the support agent](https://morrow-lang.org/#agent) to see how an explicit host policy also catches a private note that would go public.

The virtual machine limits instruction cost, logical memory and call depth. Your app controls the cost and effects of the host functions it provides. If you load untrusted bytecode, enforce privileged policies again in the host. A bytecode author can bypass checks compiled into the script.

[Try the sandbox challenge](https://morrow-lang.org/sandbox.html) · [Read the threat model](docs/sandbox-audit.md) · [Review the 1.x compatibility contract](spec/compatibility.md)

## More ways to use Morrow

| I want to… | Start here |
| --- | --- |
| Change a recorded reply and follow both outcomes | [Morrow Replay](https://morrow-lang.org/playground.html#replay) |
| Find an input where two versions disagree | [Compare and explore](https://morrow-lang.org/docs.html#compare-explore) |
| Check a rule in every state a workflow can reach | [State search](examples/README.md#searching-every-state) |
| Pause a deployment for approval and resume it later | [Sealed checkpoints](examples/durable_approval.mr) |
| Compose profiles and explain a setting | [Configuration guide](docs/configuration.md) and [package recipes](examples/recipes/README.md) |
| Check a config before deploying it | [Typed configuration](https://morrow-lang.org/config.html) |
| Generate a typed interface from MCP tools or JSON Schema | [Agent examples](examples/README.md#interfaces-from-mcp-tools-and-json-schema) |
| Run a standalone script with explicit permissions | [Standalone scripts](https://morrow-lang.org/docs.html#standalone) |
| Inspect instruction costs and memory use | [Profiler](https://morrow-lang.org/docs.html#profile) |
| Let `morrow check` and editors resolve host interfaces | [Host manifests (`morrow.toml`)](docs/host-manifests.md) |
| Write plugins with completions and inline test results | [Editor setup](editors/README.md) · [Standard library](https://morrow-lang.org/docs.html#stdlib) |

## Benchmarks

Morrow uses a bytecode interpreter and reference counting. It favors quick startup and predictable instruction costs. The language omits a JIT compiler and escaping closures.

The [benchmark suite](benchmarks/README.md) compares startup, plugin calls, JSON processing and numeric loops with Lua, LuaJIT, Rhai and native Rust. The [published measurements](benchmarks/results.json) cover **Morrow 1.4.1**.

## How Morrow is tested

The [specification](spec/README.md) and [conformance cases](conformance/README.md) define the behavior shared across implementations.

Morrow also tests itself with deterministic simulation. Each numbered seed generates programs and inputs, runs them in the VM and checks the results, often against an independent interpreter. The same seed always produces the same run, so any failure replays from its seed alone. The [latest full simulation](conformance/soak_report.json) made 349,539,447 VM runs across six workloads and found no failures. At 1,000 script runs a day, that equals about 960 years of use.

The six workloads attack generated programs, damaged bytecode, paused and cancelled runs, saved and restored runs, refined types and contracts, and damaged or sealed checkpoints. A short simulation runs in every `mise run check`, CI runs 100,000 new seeds each night, and the full simulation runs again before each release. The [conformance guide](conformance/README.md#deterministic-simulation-testing) describes each workload and tier.

An independent sandbox audit is still pending.

## Development

Preview the website with `mise run site` and open [localhost:8788](http://127.0.0.1:8788/).

Run the baseline checks with `mise run check`. The other tasks exercise specific parts of the project.

```sh
mise run check           # vrdx, fmt, check, no_std, strict clippy, nextest (with the fast simulation loop), doctests
mise run test-go-embedded # Go without cgo (experimental)
mise run test-ffi        # C99, C++20, Zig, Go -race, Python, C#, Java 22+ FFM, Node WASM
mise run test-ffi-extra  # Ruby, Julia, Crystal, Odin, D (ldc2 -w), and Nim bindings
mise run test-editors    # Tree-sitter corpus + parse check across all .mr files
mise run test-site       # Node WASM lab tests + Headless Chrome CSP/responsive/XSS checks
mise run soak            # On demand: 20,000-base-seed simulation soak (<1 min)
mise run soak-long       # Before each release: 5,200,000 base seeds, rewrites conformance/soak_report.json (~2 h)
```

Before publishing, use the [release checklist](docs/releasing.md) to verify the website, packages and editor extensions.

## License

MIT. See [LICENSE](LICENSE).
