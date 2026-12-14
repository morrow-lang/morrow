---
name: morrow-config
description: Author, validate, render, diff, and generate JSON Schema for typed Morrow configuration files targeting JSON, YAML, TOML, and KDL.
morrow-skill: "1"
---

# Typed Configuration with Morrow

Morrow evaluates pure exports (functions that reach zero `extern fn`s) deterministically and renders them to JSON, YAML, TOML, or KDL with a canonical SHA-256 stamp.

## Core CLI workflow

```sh
morrow config eval deploy.mr --pretty                               # compact or pretty JSON
morrow config eval deploy.mr --format yaml --stamp -o deploy.yaml   # stamped YAML
morrow config eval deploy.mr --format toml --check deploy.toml      # CI drift check (exits 1 on drift)
morrow config eval deploy.mr --format kdl                           # KDL v2 output
morrow config eval deploy.mr --arg env='"prod"' --format yaml       # pass typed JSON args
morrow config diff old.mr new.mr --json --exit-code                 # semantic JSON Pointer diff
morrow config schema deploy.mr --of output                          # Draft 2020-12 JSON Schema
morrow config schema deploy.mr --of input                           # JSON Schema for export parameters
```

## Compose inputs

Use `morrow config eval app.mr --layer shared.json --layer local.toml` for sparse data. Each document names the parameters. Later layers override individual record fields. Lists, maps and options replace as a unit. Omission preserves a value and JSON null clears an option. Use `--deny-conflicts` to reject different explicit values. Compute derived settings once in the export.

`morrow config schema app.mr --of input --strict` describes a complete document with field defaults and recognized integer ranges. `morrow config explain app.mr opts.web.port --layer shared.json --json` shows observed inputs. Use `opts.hosts[0].port` for a collection entry. Replace the path with `--without-layer shared.json` to compare two validated plans.

Declare `patch WebPatch for Web` to carry an edit in memory. Apply it with `WebPatch(port: Some(443)).apply(base)`. Omission keeps a field. `Some(None)` clears an option. Keep JSON edits in sparse layers because nested options lose that distinction. Use `List<Port>` for a checked list of ports.

## Authoring guidelines

- **Use typed records with defaults, field puns, `impl` helpers, and `..base` overrides** to avoid copy-pasted environment blocks and catch typos at `morrow check`. Annotate config entry points with `pub pure fn` to enforce zero host calls at compile time.
- **Generate starter schemas from existing JSON Schema:** run `morrow interface from-json-schema schema.json --out types.mr` (`--check` in CI) to turn an existing Draft 2020-12 JSON Schema into typed Morrow records and enums.
- **Encode value rules as refined types (v1.0):** `pub type Port = Int where self >= 1 && self <= 65535 else "a port is between 1 and 65535"` on a record field turns a bad literal such as `Listener(port: 0)` into a compile error (`E0412` with your message; `E0410` when the value cannot be proven). Convert computed or `--arg` values with `Port.of(x)`, which returns `Option<Port>`. The legacy JSON Schema keeps the base type (`integer`) and does not encode the predicate, so keep runtime validation for files edited by hand.
- **Add `requires` / `ensures` to helpers** that derive values (`ensures result >= 1`). They always run, and a failure stops `morrow config eval` with an `AssertionFailed` trap at the broken clause instead of rendering a bad file.
- **Return `Result<Config, String>`** when validating invariants (port ranges, non-overlapping CIDRs, valid durations/sizes). `morrow config eval` unwraps `Ok(v)` and fails cleanly with the `Err(msg)` string.
- **Parse units and network specs with `std.*`:** `std.duration.parse("30s")`, `std.size.parse("512MiB")`, `std.net.parse_cidr("10.0.0.0/8")`, `std.url.parse(...)`, `std.cron.parse(...)`.
- **Remember TOML/KDL root rules:** TOML and KDL require a record or map at the root. TOML omits `None` record fields and rejects `None` inside lists.
- **Check config changes before rendering:** `morrow config diff old.mr new.mr` shows the semantic diff of the output, and `morrow compare --fn render old.mr new.mr` searches for inputs where two versions of a parameterized pure export disagree.
- **Embed tests in the same file** so `morrow test deploy.mr` verifies every environment profile before CI renders anything.

## Verified config example

```morrow
import std.duration

import std.net

import std.size

pub record Service {
    name: String,
    replicas: Int = 2,
    timeout_ms: Int,
    memory_bytes: Int,
    labels: Map<String, String> = [:],
}

pub pure fn render(replicas: Int) -> Result<Service, String> {
    let vpc = net.parse_cidr("10.24.0.0/16")?
    let pod = net.parse_ip("10.24.8.14")?
    if !net.contains(vpc, pod) {
        return Err("pod IP must stay inside the VPC CIDR")
    }
    if replicas < 1 || replicas > 20 {
        return Err("replicas must be between 1 and 20")
    }
    let base = Service(
        name: "billing-api",
        timeout_ms: duration.parse("15s")?,
        memory_bytes: size.parse("512MiB")?,
        labels: ["tier": "backend"],
    )
    Ok(Service(..base, replicas))
}

pub pure fn main() -> Result<Service, String> {
    render(4)
}

test "default deployment validates" {
    let Ok(svc) = main() else {
        assert(false)
        return
    }
    assert_eq(svc.replicas, 4)
    assert_eq(svc.timeout_ms, 15000)
}
```

## Verified refined-type config example

```morrow
pub type Port = Int where self >= 1 && self <= 65535 else "a port is between 1 and 65535"

pub record Listener {
    host: String = "0.0.0.0",
    port: Port,
}

pure fn listener(port: Int) -> Result<Listener, String> {
    let Some(p) = Port.of(port) else {
        return Err(f"invalid port {port}")
    }
    Ok(Listener(port: p))
}

pub pure fn main() -> Result<Listener, String> {
    listener(8080)
}

test "ports are checked" {
    assert_eq(main(), Ok(Listener(port: 8080)))
    assert_eq(listener(70000), Err("invalid port 70000"))
}
```
