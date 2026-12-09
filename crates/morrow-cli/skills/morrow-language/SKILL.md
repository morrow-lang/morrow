---
name: morrow-language
description: Write, test, format, and debug Morrow (.mr) scripts, plugins, and capability-gated CLI tools using the morrow compiler, test runner, REPL, and 26 pure std.* modules.
morrow-skill: "1"
---

# Writing Morrow (.mr)

Morrow is a statically typed, deterministic, sandboxed language. Core `.mr` modules have zero ambient I/O: every external action enters through a host-declared `extern fn` (or the CLI `sys` module when running standalone scripts).

## Agent edit-verify loop

Run these commands after editing any `.mr` file:

```sh
morrow check --json file.mr                     # diagnostics, spans, and machine-applicable fixes
morrow fix --dry-run --json file.mr             # preview safe automatic fixes (e.g. adding `mut`)
morrow fix file.mr                              # apply safe fixes in place
morrow explain E0210                            # broken and fixed example for any error code
morrow fmt --write file.mr                      # canonical formatting
morrow test --json file.mr                      # run embedded tests (and 16 default fuzz cases for parameterized tests)
morrow test --fuzz --seed 42 file.mr            # deterministic shrinking property fuzzing (256 cases)
morrow reach --json file.mr                     # inspect host functions reachable from each export
morrow reach --diff old.mr new.mr --fail-on=added  # fail CI if an update adds new host capabilities
morrow repl                                     # test expressions interactively (:type, :fuel, :load)
```

Pass `--lib name=path/to/iface.mr` (repeatable) if no `morrow.toml` sits in or above the file's directory.

## Language essentials

- **Immutable by default:** `let x = 1` cannot be reassigned (`E0210`). Use `let mut x = 1` for local mutation. All values have copy-on-write value semantics (no shared mutable aliases).
- **Primitives:** `Int` (checked 64-bit; supports `1_000`, `0xFF`, `0b1010`, `0o755`), `Float` (always finite; `-0.0` normalizes to `0.0`), `Bool`, `String` (UTF-8; `"..."`, raw `r#"..."#`, f-strings `f"{x}"`), `Unit` (`()`). No implicit `Int`/`Float` casts; use `.to_float()` / `.to_int()`.
- **Collections:** `List<T>` (`[1, 2]`, `.map`, `.filter`, `.fold`, `.try_map`, `.sort_by_key`, `.unique`, `.chunk`, `.sha256` on bytes) and `Map<K, V>` (`["a": 1]`, empty `[:]`, keys are `Int` or `String`, always sorted, `.merge(other)`).
- **Records and enums:** Nominal types with field defaults, `..base` spread updates, and exhaustive `match` (including integer ranges `200..300`, `500..=599`).
- **Errors as values:** Return `Option<T>` or `Result<T, E>`. Propagate with `?`, unwrap early with `let Some(x) = ... else { return ... }`, and chain with `.context("step")`.
- **Lambdas:** Inline closures (`|x| x + 1`) work inside collection combinators and `mock` bindings. They cannot capture mutable locals or escape as standalone function values.
- **No recursive user types:** Built-in generics (`List`, `Map`, `Option`, `Result`) plus flat records and enums avoid cycles, so the VM runs with reference counting and zero GC pauses.

## Verified module example

```morrow
import std.text

pub record Rule {
    name: String,
    priority: Int = 10,
}

fn bucket(code: Int) -> String {
    match code {
        200..300 => "ok",
        400..500 => "client_error",
        500..=599 => "server_error",
        _ => "other",
    }
}

pub fn summarize(codes: List<Int>) -> Map<String, Int> {
    let mut counts: Map<String, Int> = [:]
    for code in codes.unique() {
        let key = bucket(code)
        let prev = counts.get(key).unwrap_or(0)
        counts.insert(key, prev + 1)
    }
    counts
}

test "bucket and unique counts" {
    let base = Rule(name: "health")
    let high = Rule(..base, priority: 100)
    assert_eq(high.priority, 100)
    assert_eq(text.pad_left("7", 3, "0"), "007")
    let out = summarize([200, 200, 404, 503])
    assert_eq(out.get("ok"), Some(1))
    assert_eq(out.get("client_error"), Some(1))
    assert_eq(out.get("server_error"), Some(1))
}
```

## Bundled pure standard library (26 modules)

Import with `import std.<name>` (use `<name>.fn(...)`, or alias with `import std.math as m`). All 26 modules declare zero `extern fn`s:

- **Data formats:** `std.data`, `std.json`, `std.yaml`, `std.toml`, `std.kdl`, `std.ini`, `std.csv`
- **Units, networking, time:** `std.duration`, `std.size`, `std.net`, `std.url`, `std.semver`, `std.time`, `std.cron`, `std.regex` (linear-time Thompson NFA, cannot backtrack)
- **Core, crypto, CLI scripting:** `std.math`, `std.text`, `std.path`, `std.encoding`, `std.rand` (explicitly seeded PRNG), `std.crypto` (SHA-256, HMAC-SHA256, constant-time compare, UUIDv5), `std.bits`, `std.args`, `std.template`, `std.glob`, `std.diff`

- **Parameterized fuzz tests:** declare `test "name"(xs: List<Int>, n: Int) { ... }` to run deterministic shrinking fuzz tests with `morrow test --fuzz --seed <N> --fuzz-out <dir>`. Replay any shrunk failure with `morrow replay --tests file.mr <transcript>` or step backward through it with `morrow replay --tests --debug file.mr <transcript>`.

## Standalone capability-gated scripts

Start executable scripts with `#!/usr/bin/env morrow` and `import sys`. Every `sys` permission stays denied by default:

```sh
morrow run --plan tool.mr                              # list exact sys permissions before running
morrow --allow-read=. tool.mr -- arg1                  # run with confined directory access
morrow run -e '[1, 2, 1].unique()'                     # quick pure one-liner
morrow run --pause-after 100 --save-checkpoint ck.mrck tool.mr  # freeze mid-run to portable bytes
morrow resume ck.mrck tool.mr                          # thaw and finish from the exact instruction
morrow run --record trace.json tool.mr                 # record host replies
morrow replay tool.mr trace.json                       # replay offline with zero permissions
morrow replay --debug tool.mr trace.json               # time-travel debug the recorded run (or `morrow dap` for IDE DAP)
```
