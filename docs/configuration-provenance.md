# Trace configuration inputs and layer effects

Strict composition can answer two questions about a layered configuration:

- **Where did this input come from?** `morrow config explain <file.mr> <path>` lists every write to one input. The path can now point inside a list, map, option or enum, such as `opts.hosts[1].port` or `opts.env.HOME`.
- **What does this layer change?** `morrow config explain --without-layer <layer> <file.mr>` runs the export twice, with every layer and without the named one. It prints what differs in the composed inputs and in the result.

Neither report guesses why an output has its value. The first reports observed input writes. The second compares two complete, validated results.

## Follow an entry inside a list or map

Lists, maps, options and enum values replace as a whole: a later layer that sets `hosts` replaces the entire list. An entry inside such a value therefore changes whenever any layer writes the enclosing value. The explanation records one event for each of those writes, including writes that drop the entry.

Take this config, `app.mr`, and two layers, `base.json` and `prod.json`:

```morrow
type Port = Int where self >= 1 && self <= 65535

pub record Host {
    name: String,
    port: Port = 80,
}

pub record Opts {
    name: String,
    hosts: List<Host> = [],
    env: Map<String, String> = [:],
    replicas: Int = 1,
}

pub record Plan {
    name: String,
    firewall: List<Int>,
    replicas: Int,
}

pub fn main(opts: Opts) -> Result<Plan, String> {
    if opts.replicas > 10 {
        return Err("at most 10 replicas")
    }
    let mut firewall = [22]
    for host in opts.hosts {
        firewall = firewall.concat([host.port])
    }
    Ok(Plan(name: opts.name, firewall: firewall, replicas: opts.replicas))
}
```

```json
{"opts": {"name": "svc", "hosts": [{"name": "a"}, {"name": "b", "port": 8443}], "env": {"HOME": "/srv"}}}
```

```json
{"opts": {"hosts": [{"name": "a", "port": 443}], "env": {}}}
```

```sh
morrow config explain app.mr opts.hosts[1].port --layer base.json --layer prod.json
```

```text
opts.hosts[1].port is absent
  (absent)  absent  app.mr:10:25
  8443  set  base.json
  (absent)  remove  prod.json
```

The first event is the declared default `[]`, which has no second host. `base.json` adds the port. `prod.json` replaces the list with one host, so the second entry is gone.

`opts.hosts[0].port` shows a default filled inside a layer's own element:

```text
opts.hosts[0].port = 443
  (absent)  absent  app.mr:10:25
  80  default  app.mr:5:18  via base.json
  443  set  prod.json
```

`base.json` wrote the first host without a port, so the field default at `app.mr:5:18` supplied it. The `via` label names the layer whose write contained that element.

### Path syntax

A path starts with the parameter name and uses the same spelling as composition errors:

| Segment | Meaning |
| --- | --- |
| `.field` | A record field |
| `[2]` | A list index, without sign or leading zeros |
| `.key` | A map entry whose key has no `.`, `[`, `]` or `"` |
| `["a.b"]` | Any map entry, written as a JSON string |
| `[8080]` or `.8080` | An entry of a map with `Int` keys |
| `.Ok`, `.Err` | The payload of a `Result` |
| `.On` | The payload of an enum variant with one value |
| `.Pair[1]` | One value of a variant with several |

Options are transparent. `opts.tls.cert` reads the certificate inside `Some`, and `None` counts as no entry. The command checks the path against the parameter types before it composes anything, so `opts.hosts[0].prot` fails with `did you mean opts.hosts[0].port?`.

### Event kinds

| Kind | Meaning |
| --- | --- |
| `default` | The value came from a declared default. A `via` layer means the default filled a field inside that layer's write. `implicit None` marks an option without a declared default. |
| `set` | The layer wrote the value explicitly, even if it equals the previous one. |
| `remove` | The layer replaced the enclosing value with one that lacks this entry. |
| `clear` | Like `remove`, but the replacement was empty, or an enclosing option became `None`. |
| `absent` | The write left no entry, and there was none before. |

The first line shows the final value, or `is absent` when the last write left no entry.

### JSON report

`--json` prints a versioned report. Paths to a record field keep format version 1, byte for byte. Paths inside a list, map, option or enum use version 2:

```json
{"format":"morrow-config-explanation","version":2,"path":"opts.env.HOME","present":false,
 "events":[{"kind":"absent","source":"app.mr:11:32"},
           {"kind":"set","source":"base.json","value":"/srv"},
           {"kind":"clear","source":"prod.json"}]}
```

Version 2 adds the top-level `present` flag and the kinds `remove`, `clear` and `absent`. A filled default carries an optional `layer` field. An event has no `value` when no entry existed.

### Limits

Only the observed entry is stored, not its siblings. Values and labels share a budget of 64 KiB per explanation, and composition fails with a limit error when the history would exceed it. A command composes at most 64 layers, so an explanation holds at most 66 events. Observing a path never changes the composed arguments.

Treat the report like the input itself. It can contain secrets, including overwritten and removed values.

## Measure what one layer changes

```sh
morrow config explain app.mr --layer base.json --layer prod.json --without-layer prod.json
```

```text
effect of layer `prod.json` on `main` (fuel 100000, memory 1048576, depth 64 for each plan)
  with layer: validated sha256:b463a16029f9082f8dd1dd54ef9d989b091ff68594cbd3616ee207bfce8b9fd3
  without layer: validated sha256:fd68ca8ae48032539588d13a382293c1fd324dc4e5ebfee79f4a57ce3c3c2077
input changes (without -> with):
  - /opts/env/HOME: "/srv"
  ~ /opts/hosts/0/port: 80 -> 443
  - /opts/hosts/1: {"name":"b","port":8443}
output changes (without -> with):
  ~ /firewall/1: 80 -> 443
  - /firewall/2: 8443
```

The command works as follows:

1. It reads and converts every layer file once. TOML, YAML and KDL adapters run once, and both plans read the same converted text.
2. It composes the inputs from every layer, then from every layer except the named one. Other layers keep their order.
3. It runs the export on each input on a fresh VM under the same fuel, memory and call depth limits. Contracts and refinements run as usual.
4. When both runs succeed, it diffs the typed inputs and the typed results by JSON Pointer. `-` means the value exists only without the layer, and `+` only with it.

The layer name is the text given to `--layer`. Use `--without-layer=--arg` for the layer built from `--arg` values. A name must match exactly one layer.

### When a plan cannot be validated

The comparison needs two complete, validated plans. When one is missing, the command says so and prints no diff. Removing `base.json` drops the required `name`:

```text
effect of layer `base.json` on `main` (fuel 100000, memory 1048576, depth 64 for each plan)
  with layer: validated sha256:b463a16029f9082f8dd1dd54ef9d989b091ff68594cbd3616ee207bfce8b9fd3
  without layer: unavailable: composition failed: opts.name: missing required value
comparison unavailable: both plans must validate under the same limits
```

This also happens when the run without the layer traps, runs out of fuel, or breaks a contract. The command still exits with status 0, because the configuration itself is valid. When the plan with every layer fails, the configuration itself is invalid, and the command fails exactly like `morrow config eval`.

The diff reports values, not reasons. If a layer changes both `replicas` and `web.port`, and the output `url` changes, the report does not claim which input moved the URL. Remove a different layer, or compare two runs with `morrow config diff`, to narrow it down.

Lists are compared by index. Inserting one element at the front shows every later index as changed.

### JSON report

`--json` prints format `morrow-config-layer-effect`, version 1. It names the export, the layer and the shared limits. Each plan has a status. A `validated` plan carries its result digest, fuel and peak memory. An `unavailable` plan carries the failing stage, kind and message. Then come `available` and the `inputs` and `outputs` diffs. Each diff uses the operations of `morrow config diff --json`. When the changed values exceed 1 MiB, later changes are counted in `omitted` instead of listed.

## Rust API

```rust
let input = program.compose("main", &layers, ComposeOptions::default().explain("opts.hosts[1].port"))?;
let history = input.explanation.expect("observed");
println!("{history}");            // version 1 or 2 text
let json = history.to_json();     // `history.version()` tells which

let effect = program.explain_layer("main", &layers, "prod.json", ComposeOptions::default(), limits)?;
if let Some(outputs) = effect.output_diff() {
    for change in &outputs.entries { /* DiffEntry by JSON Pointer */ }
}
```

`explain_layer` returns an error only when the request cannot be compared at all. That covers an unknown or repeated layer name, a missing export, an export that can reach a host function, and oversized input. A plan that does not compose or validate becomes part of the report. `with_layer_compose_error` and `with_layer_error` expose a failure of the complete plan, including a trap for rendering.
