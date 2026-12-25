# Morrow examples

These scripts show Morrow 1.0 on its own, as a capability-gated standalone CLI tool, and inside host applications. Each one passes `morrow check`, `morrow fmt --check`, and `morrow test`, and `crates/morrow-cli/tests/cli.rs` runs them on every test run.

Build the CLI first with `cargo build -p morrow-lang-cli`; the binary is `target/debug/morrow`.

## Programmable configuration

Start with the [machine and editor guide](../docs/configuration.md). Try [five package recipes](recipes/README.md) to see a host reuse pure plans, follow output references and replan dependents.

## Standalone script

`hello.mr` uses records with field defaults, enums, `match` with guards, `fold`/`filter`/`map`/`sort_by_key` with inline lambdas, the `|>` pipeline operator, f-strings, lists, and maps. It needs no host functions, so the CLI can run it directly:

```sh
morrow run examples/hello.mr
morrow run --json examples/hello.mr
morrow test examples/hello.mr
```

## Editor completions

[`complete.mr`](complete.mr) filters four words by prefix. Run `morrow run examples/complete.mr` to see the suggestions for `ma`. The [quickstart](../README.md#quickstart) shows how to record and replay the result after an edit.

## Host interfaces and plugins

A host application describes what it offers in an ordinary Morrow module: `pub record` and `pub enum` types plus `pub extern fn` declarations that the host implements. A plugin imports that module by name. Pass the interface module to the CLI with `--lib <name>=<path>`.

| Host | Interface | Plugin | What the host calls |
| --- | --- | --- | --- |
| zdeck, a shell completion engine | `zdeck.mr` | `zdeck_completer.mr` (completes `git` commands) | `complete(ctx)` |
| lithra, a package builder | `lithra.mr` | `lithra_package.mr` (builds ripgrep) | `package(target)` |
| support triage agent (MCP) | `mcp_tools.mr` | `agent_triage.mr` (capability-bounded triage) | `triage(task)` |
| durable approval workflow | `durable_approval.mr` | `durable_approval.mr` (pause, seal `MRSE`, resume) | `process_deploy(req)` |
| standalone CLI script (`sys`) | built-in `sys` | `sys_tool.mr` (`#!/usr/bin/env -S morrow run --allow-read`) | `main(args)` |

The zdeck completer filters branches with path-aware globs (`matches_glob`, where `*` stops at `/` and `**` crosses it), ranks them with `sort_by_key`, and builds rows with record updates such as `zdeck.Candidate(..base, weight: 1000)`. The lithra recipe reads JSON overrides with `parse_json()`, refuses unsupported targets with `if let` and record patterns, and logs a content hash of its build plan with `digest()`.

```sh
morrow check --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow check --lib lithra=examples/lithra.mr examples/lithra_package.mr
morrow disasm --lib lithra=examples/lithra.mr examples/lithra_package.mr
```

## Interfaces from MCP tools and JSON Schema

An AI agent host often already describes its tools with MCP. `morrow interface from-mcp` turns a captured `tools/list` result into a typed interface module, offline: one `pub extern fn` per tool, plus the records and enums its `inputSchema` and `outputSchema` need. `mcp_tools.json` is a support desk with four tools (`read_ticket`, `list_orders`, `post_reply`, and `delete_database`), and `mcp_tools.mr` is the interface generated from it. `agent_triage.mr` is the script an agent writes against that interface, with tests that mock every tool.

```sh
morrow interface from-mcp examples/mcp_tools.json --expect triage --out examples/mcp_tools.mr
morrow interface from-mcp examples/mcp_tools.json --expect triage --check examples/mcp_tools.mr
morrow test --lib mcp_tools=examples/mcp_tools.mr examples/agent_triage.mr
morrow reach --lib mcp_tools=examples/mcp_tools.mr examples/agent_triage.mr triage
```

`--check` fails when the checked-in interface no longer matches the schema. `morrow reach` prints `read_ticket`, `list_orders`, and `post_reply`: the script cannot call `delete_database`. `morrow interface from-json-schema <schema.json>` does the same for a plain JSON Schema document. Schemas Morrow cannot type exactly, such as recursive `$ref`s or unions other than `[T, null]`, fail with the JSON pointer of the offending schema, and validation keywords the types do not enforce are reported as warnings.

## Built-in tests

Each plugin ends with `test "..."` blocks. A `mock` line inside a test answers one host function with a lambda, so the test runs entirely in the sandbox:

```morrow
test "push completes remotes first" {
    mock zdeck.git_remotes = |cwd| ["origin", "upstream"]
    assert_eq(complete(at(["git", "push"], "u")) |> values, ["upstream"])
}
```

```sh
morrow test --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow test --json --lib lithra=examples/lithra.mr examples/lithra_package.mr
```

A test fails when it traps: a failed `assert`/`assert_eq`, a call to a host function the test did not mock, or running out of fuel or memory. Production builds (`morrow compile`, `morrow run`) leave test blocks out.

### Property tests

A test with typed parameters is a property test. `morrow test` runs it on generated inputs and, when one fails, shrinks it to a small counterexample with the same failure. `hello.mr` checks that every kind of world gets a label:

```morrow
test "every kind of world has a label"(kind: Kind, moons: Int) {
    let world = Planet(name: "X", moons: moons, kind: kind)
    assert(!label(world.kind).is_empty())
    assert_eq(Planet(..world, moons: 0).kind, kind)
}
```

A plain `morrow test` runs 16 cases per property. `--fuzz` runs 256 (or `--cases <N>`). The seed is fixed, so CI runs are reproducible; `--seed <N>` picks another and `--seed random` picks one and prints it. `--fuzz-out <dir>` saves each failing property's minimized arguments, a replayable transcript, and the test image:

```sh
morrow test --fuzz examples/hello.mr
morrow test --fuzz --seed 42 --fuzz-out fuzz-out examples/hello.mr
morrow replay --tests examples/hello.mr fuzz-out/<test>.transcript.json
```

## Searching every state

A property test tries some sequences of actions. When the logic is a state machine, `morrow explore` can try all of them. [`release_flow.mr`](release_flow.mr) describes a release workflow with three pure functions. `init` gives the first state and `step` applies an action. `only_approved_goes_live` is the rule that must always hold.

```sh
morrow explore --rule only_approved_goes_live examples/release_flow.mr
```

The search visits all 40 states and confirms the rule. Remove the `s.approved == s.version` check from `Retry` and it prints the shortest way to release an unapproved version, which takes eight actions. Add `--save-test <file.mr>` to keep that path as a test.

- **Function names:** `--init` and `--step` name the functions when they are not called `init` and `step`. A step may return `Option<State>`, where `None` means the action is not possible.
- **Actions:** an enum without numbers or text is listed automatically. For other action types, write `pub pure fn actions() -> List<Action>` with the values worth trying and pass `--actions actions`.
- **Keeping it finite:** a counter that only grows creates new states forever. Return `None` past a small bound, as `Edit` does after five versions, or keep the number of remaining actions in the state. At `--max-states` (10,000 by default) the search stops, reports `inconclusive` and says how many actions deep it checked every path.
- **Testing a plugin:** the functions must be pure, but the plugin needs no changes. Import it in a separate file and wrap its functions there.

## Inspecting what a plugin can do

`morrow schema` prints the capability manifest: every export, the host functions it may call, every extern signature, and every type. `morrow reach` lists only the host functions. Both read the bytecode and run nothing, so a host can vet a plugin before loading it.

```sh
morrow schema --lib zdeck=examples/zdeck.mr examples/zdeck_completer.mr
morrow reach --lib lithra=examples/lithra.mr examples/lithra_package.mr package
```

## Recording and replaying runs

`morrow run --record <file>` writes a transcript of the run: every host call with its arguments, reply, and extra fuel, plus the final value or trap and the exact fuel and memory counters. `morrow replay` runs the program again against the transcript, without the host, and fails on the first difference.

```sh
morrow run --record hello.json examples/hello.mr
morrow replay examples/hello.mr hello.json
```

`morrow run` binds no host functions and calls only exports without parameters. To run the plugins with real host functions, embed them from a host program. `crates/morrow/tests/end_to_end.rs` shows how with the Rust `Linker`, and `crates/morrow/tests/v02_end_to_end.rs` adds stepped runs with deferred host calls, recorded transcripts, and the test runner.
