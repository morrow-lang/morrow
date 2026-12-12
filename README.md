<p align="center">
  <a href="https://morrow-lang.org/"><img src="site/assets/morrow-1-social.png" width="720" alt="Morrow, an embeddable scripting language. See what your code will do tomorrow."></a>
</p>

<p align="center">
  <a href="https://morrow-lang.org/#checkout">Try it live</a> ·
  <a href="#install">Install</a> ·
  <a href="#embedding">Embed in your app</a> ·
  <a href="https://morrow-lang.org/docs.html">Documentation</a> ·
  <a href="https://morrow-lang.org/changelog.html">Changelog</a>
</p>

Morrow is a small, statically typed scripting language you embed in your app. Let customers write pricing rules, contributors build plugins or an AI agent call tools. Your app decides which functions a script can call and how much work it can do.

When someone edits a script, **replay the same requests against the new code**. Morrow shows which calls and results changed, down to individual fields. Replay runs offline, so you can investigate a refund without issuing it twice.

## Can a bigger discount cost more?

A shop offers free shipping on orders of $50 or more. You raise the discount from 5% to 8%. Here's what happens when Morrow replays one $53 order.

| | Original · 5% | Replay · 8% |
| --- | ---: | ---: |
| Discount | −$2.65 | −$4.24 |
| Shipping | Free | $4.95 |
| **Customer pays** | **$50.35** | **$53.71** |

The customer pays **$3.36 more**. The rule checks for free shipping *after* the discount. At 8% off, the order drops to $48.76 and loses free shipping.

[Change the rule in your browser](https://morrow-lang.org/#checkout) or [replay 60 sample orders and generate a regression test](https://morrow-lang.org/#orders).

## Install

On macOS or Linux, install the CLI with Homebrew.

```sh
brew install niklas-heer/tap/morrow
```

[Download a binary for Linux, macOS or Windows](https://github.com/morrow-lang/morrow/releases/latest) or [install with Arch Linux or Nix](https://morrow-lang.org/#install). To build from source, run `cargo build --release -p morrow-cli`.

## Quickstart

Save this [checkout rule](site/demos/checkout.mr) as `checkout.mr` in an empty directory. All amounts are in cents.

```morrow
pub record Receipt {
    discount: Int,
    shipping: Int,
    total: Int,
}

pub pure fn main() -> Receipt {
    let subtotal = 5300
    let percent = 5
    let discount = subtotal * percent / 100
    let net = subtotal - discount
    let shipping = if net >= 5000 { 0 } else { 495 }
    Receipt(discount, shipping, total: net + shipping)
}
```

Record the original order. Make a copy with the bigger discount and ask Morrow to compare the receipts.

```sh
morrow run --record order.json checkout.mr
sed 's/percent = 5/percent = 8/' checkout.mr > next.mr
morrow impact --against order.json --baseline checkout.mr next.mr
```

The report includes these changes. The command exits with status 1 when it finds a difference, so you can use it in CI.

```diff
- result.discount: 265
+ result.discount: 424
- result.shipping: 0
+ result.shipping: 495
- result.total: 5035
+ result.total: 5371
```

If the shop wants to qualify orders **before** the discount, change `net >= 5000` to `subtotal >= 5000` in `next.mr`. Run the same impact command again. The shipping difference disappears and the customer pays $48.76.

[Impact analysis](https://morrow-lang.org/docs.html#impact) covers the inputs you recorded. If a call's arguments change, Morrow reuses the recorded reply and labels later differences uncertain. If the script asks for a different or extra call, that replay stops as incomplete.

## Embedding

Generate a Rust app with a pricing plugin, tests and two recorded orders. You can run the tests and replay a recording with just the Morrow CLI.

```sh
morrow init --host rust --template rules shop
cd shop
morrow test plugins/sample.mr
morrow replay plugins/sample.mr traces/sample.json
cargo run -- --watch
```

The last command starts the host and requires Rust and Cargo. Edit `plugins/sample.mr` while it runs. The host checks the interface, permissions and tests before switching to the new code. If a check fails, the previous version keeps running.

When Cargo fetches the `v1.0.0` tag, it may report an invalid package name, `{{package}}`, in Morrow's template directory. Cargo can still build your app. Later checkouts give the template a separate filename.

For shell completions, use `--template plugin`. For a support agent, use `--template agent`.

The [project generator](https://morrow-lang.org/docs.html#morrow-init) also supports `go`, `python` and `typescript`. Their hosts need additional setup. Follow the generated README and the [Go header and library instructions](go/README.md#use-the-go-module-in-another-project) if you use Go.

All **17 host bindings** support pausing for a host reply and replaying recorded runs.

| Integration | Guides |
| --- | --- |
| Native Rust | [Rust](https://morrow-lang.org/docs.html#rust) |
| WebAssembly | [JavaScript and TypeScript](js/README.md) |
| C interface | [C](c/include/morrow.h) · [C++](cpp/README.md) · [Zig](zig/README.md) · [Go](go/README.md) · [Swift](swift/README.md) · [C#](csharp/README.md) · [Java and Kotlin](java/README.md) |
| Other bindings over the C interface | [Python](python/README.md) · [Ruby](ruby/README.md) · [Julia](julia/README.md) · [Odin](odin/README.md) · [Crystal](crystal/README.md) · [Nim](nim/README.md) · [D](d/README.md) · [Ada](ada/README.md) |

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
| Pause a deployment for approval and resume it later | [Sealed checkpoints](examples/durable_approval.mr) |
| Check a config before deploying it | [Typed configuration](https://morrow-lang.org/config.html) |
| Generate a typed interface from MCP tools or JSON Schema | [Agent examples](examples/README.md#interfaces-from-mcp-tools-and-json-schema) |
| Run a standalone script with explicit permissions | [Standalone scripts](https://morrow-lang.org/docs.html#standalone) |
| Inspect instruction costs and memory use | [Profiler](https://morrow-lang.org/docs.html#profile) |
| Write plugins with completions and inline test results | [Editor setup](editors/README.md) · [Standard library](https://morrow-lang.org/docs.html#stdlib) |

## Benchmarks

Morrow uses a bytecode interpreter and reference counting. It favors quick startup and predictable instruction costs. The language omits a JIT compiler, recursive types and escaping closures.

The [benchmark suite](benchmarks/README.md) compares startup, plugin calls, JSON processing and numeric loops with Lua, LuaJIT, Rhai and native Rust. The [published measurements](benchmarks/results.json) cover **Morrow 0.9**.

## How Morrow is tested

The [specification](spec/README.md) and [conformance cases](conformance/README.md) define the behavior shared across implementations. The [1.0 simulation](conformance/soak_report.json) ran 10,112,513 VM executions with zero reported failures. It tested generated programs, damaged bytecode and interruptions. An independent sandbox audit is still pending.

## Development

Run the baseline checks with `mise run check`. The other tasks exercise specific parts of the project.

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
