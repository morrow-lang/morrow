# Compose settings before deriving a plan

A production profile opens the firewall. The machine chooses port 443. Compute the firewall after both choices so it opens 443 even when the shared profile said 8000.

Build the CLI from the repository root and try the [machine](../examples/config/machine.mr).

```sh
cargo build -p morrow-lang-cli
export PATH="$PWD/target/debug:$PATH"
cd examples/config
morrow config eval machine.mr --layer shared.json --layer development.json
morrow config eval machine.mr --layer shared.json --layer production.json --layer atlas.json
morrow config explain machine.mr machine.web.port --layer shared.json --layer production.json --layer atlas.json
```

Production yields `"firewall":[22,443]`. The explanation shows only the inputs that set the port. Production changes visibility and clears the banner.

```text
machine.web.port = 443
  8080  default  machine.mr:6:18
  8000  set  shared.json
  443  set  atlas.json
```

Append `--arg 'machine={"web":{"port":8443}}'` to either production command. Both the service and firewall follow the new port. Add `--json` to an explanation for a versioned event list. Treat this report like the input itself. It can contain secrets, including overwritten values.

To compare validated plans, remove one layer for a second evaluation.

```sh
morrow config explain machine.mr --layer shared.json --layer production.json --layer atlas.json --without-layer atlas.json
```

The comparison shows one input change, `/machine/web/port`, and two output changes, `/web/port` and `/firewall/1`. All three move from 8000 to 443 when Atlas is present. See [entry histories and layer effects](configuration-provenance.md) for missing entries, validation failures and the JSON reports.

To test one output, run the following command.

```sh
morrow config explain machine.mr --layer shared.json --layer production.json --layer atlas.json --output-path /firewall/1
```

The report shows that restoring port 8000 changes the second rule. Setting `web.public` back to false removes it. Disabling the service while it is public fails validation, so that trial gives no answer.

## Choose a way to contribute

- **Code** can use a pure function from `Machine` to `Machine`. The `secure` function builds two [named patches](patches.md) and applies them in order. Write `patch WebPatch for Web` once, then use `WebPatch(port: Some(443)).apply(base)`. A single local edit can use `Web(..base, port: 443)`. Record updates keep the usual static checks, value semantics, formatter and editor support.
- **In-memory edits** can also use an ordinary [patch record](../conformance/run/typed_patch.mr). In source, `None` keeps a field and `Some(None)` clears an option. Legacy typed JSON represents both by `null`. In strict JSON a declared patch omits unchanged fields and uses `null` for a clear. The editor uses `FontEdit` with `Keep`, `Clear` and `Set` for edits that cross the wire. Apply independent changes with `base.apply(project).apply(local)`.
- **Data files** can use sparse records. An omitted field keeps its earlier value. A present option with `null` clears it. Lists and maps replace entirely. To append, prepend, remove or merge, send explicit operations like the [editor](../examples/config/editor.mr).

```sh
morrow config eval editor.mr --layer workspace.json
morrow config eval machine.mr --fn services --strict --arg 'base={}' \
  --arg 'changes=[{"Install":["docs",{"owner":"team"}]},{"SetPort":["docs",8443]}]'
morrow test editor.mr
morrow test machine.mr
```

The editor applies edits in list order. `Before` and `After` preserve duplicates, `Disable` removes all instances, `Bind` merges keys with the new binding winning and `Unbind` ignores an absent key. The machine’s `services` export requires an owner when installing a service. `SetPort` updates an existing service by name. `Remove` deletes a key. The machine deliberately sorts and deduplicates firewall ports. These are choices made in each export.

## Validate a file

```sh
morrow config schema machine.mr --of input --strict
morrow config schema machine.mr --of output --strict
morrow config eval machine.mr --strict --arg 'machine={}'
# Each command below demonstrates a failure.
morrow config eval machine.mr --strict --arg 'machine={"web":{"prot":80}}'
morrow config eval machine.mr --strict --arg 'machine={"extraPorts":[80,0]}'
morrow config eval machine.mr --deny-conflicts --layer shared.json --layer atlas.json
```

The machine declares `extraPorts: List<Port>`. The compiler proves writes to the list and the export checks incoming elements. Strict decoding checks each layer against the same integer bounds, even if a later layer replaces the list. The errors suggest `port`, name `machine.extraPorts[1]`, and identify both conflicting layers. `--deny-conflicts` allows identical writes. Leave it off when an override is intentional. Compare two source revisions with the same layers using `morrow config diff old.mr new.mr --layer shared.json --json`. Use `morrow impact` on recorded calls for evidence about changes to code. An input history cannot tell you which branch produced a firewall rule.

| Input | Missing field | Unknown record key | Refinement |
| --- | --- | --- | --- |
| Source constructor | Declared default or compile error | Compile error | Checked by compiler or guest |
| Legacy typed JSON | Missing option becomes None, others fail | Ignored | Guest checks at supported boundaries |
| Strict layers | Preserve earlier value, then declared default, then implicit None for options | Error with path | Integer ranges per write, full guest checks on final arguments |

The schema describes a complete document. A sparse profile can omit required keys. A schema validator cannot enforce arbitrary guest predicates. An assertion in a guest predicate can point to the parameter or declaration without naming a nested field. Return a domain error with a path when that distinction matters. See the [exact rules and limits](../spec/configuration.md).

JSON is the SDK input. The CLI converts `.toml`, `.yaml`, `.yml` and `.kdl` files through the bundled `std.toml`, `std.yaml` and `std.kdl` `to_json` functions. Their supported subsets and errors apply. Each conversion gets its own VM budget. TOML has no null. Use a final JSON layer, a named edit like `FontEdit::Clear`, or a final `--arg` to clear an option.

See [C, Python, Go and Zig](configuration-bindings.md) or [JavaScript and TypeScript](../js/README.md#configuration-layers) for examples in other languages.

## Embed the same workflow in Rust

Enable `strict-config` on `morrow-lang`. The feature needs the compiler and adds no third-party dependency. An image-only host can enable just `config-cache` to use `ConfigSession`. A host can supply sources and layers from memory. For each revision, keep one compiled configuration and a session per worker.

```rust
use morrow::{Limits, SourceSet, config::{ConfigLayer, ConfigProgram, ConfigSession}};

fn example() -> Result<(), Box<dyn std::error::Error>> {
    let mut sources = SourceSet::new();
    sources.add("app", "record App { jobs: Int = 4 } pub pure fn main(app: App) -> Int { app.jobs }")?;
    let config = ConfigProgram::compile(&sources, "app", &Default::default())?;
    let layer = ConfigLayer { name: "local", json: r#"{"app":{}}"# };
    let input = config.compose("main", &[layer], Default::default())?;
    let mut session = ConfigSession::new(config.program().clone(), 0);
    let (run, lookup) = session.eval("main", &input.args, Limits::default())?;
    println!("{lookup:?} {:?} {:?}", run.value, run.stats);
    Ok(())
}
```

For machine-readable errors, match `ComposeError.kind`. Inspect `path`, `layer` and `previous_layer` when available. A missing parameter has no source label. Use `ComposeOptions::default().deny_conflicts(true).explain("app.jobs")` to reject conflicts and observe one input.

Reuse `input.args` when the layers stay the same. `CacheEnvelope` reuses verified program images for ordinary execution. Strict decoding needs source metadata, so keep the `ConfigProgram` together. Two sources can produce identical images while declaring different unused defaults.

Start with capacity zero. Enable a small result cache for repeated calls with modest arguments and results. A hit requires exact typed equality. Misses copy the arguments and outcome when they fit. In addition to capacity, `new` limits retained value weight to 16 MiB. `with_budget` lets you choose that ceiling. `retained_bytes()` reports the current weight. Budget native allocation overhead separately. `stats()` reports hits, misses, refusals, evictions and oversized results. `clear()` drops retained results. Charge the returned statistics even on hits when enforcing a cumulative budget. To record a transcript, call `Session::record` with the prepared arguments.

The [five-package example](../examples/recipes/README.md) passes dependency digests explicitly. The host can schedule independent graph levels on separate sessions. A program change starts a fresh session. The [benchmarks](../benchmarks/config/README.md) separate compilation, preparation, decoding and reuse.
