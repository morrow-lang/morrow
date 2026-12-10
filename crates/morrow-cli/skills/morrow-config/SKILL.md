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

## Authoring guidelines

- **Use typed records with defaults, field puns, `impl` helpers, and `..base` overrides** to avoid copy-pasted environment blocks and catch typos at `morrow check`. Annotate config entry points with `pub pure fn` to enforce zero host calls at compile time.
- **Generate starter schemas from existing JSON Schema:** run `morrow interface from-json-schema schema.json --out types.mr` (`--check` in CI) to turn an existing Draft 2020-12 JSON Schema into typed Morrow records and enums.
- **Return `Result<Config, String>`** when validating invariants (port ranges, non-overlapping CIDRs, valid durations/sizes). `morrow config eval` unwraps `Ok(v)` and fails cleanly with the `Err(msg)` string.
- **Parse units and network specs with `std.*`:** `std.duration.parse("30s")`, `std.size.parse("512MiB")`, `std.net.parse_cidr("10.0.0.0/8")`, `std.url.parse(...)`, `std.cron.parse(...)`.
- **Remember TOML/KDL root rules:** TOML and KDL require a record or map at the root. TOML omits `None` record fields and rejects `None` inside lists.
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
