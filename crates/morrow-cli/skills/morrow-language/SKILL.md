---
name: morrow-language
description: Write, test, format, profile, and debug Morrow (.mr) scripts, plugins, and capability-gated CLI tools using the morrow compiler, test runner, REPL, and 26 pure std.* modules.
morrow-skill: "1"
---

# Writing Morrow (.mr)

Morrow is a statically typed, deterministic, sandboxed language. Core `.mr` modules have zero ambient I/O: every external action enters through a host-declared `extern fn` (or the CLI `sys` module when running standalone scripts).

## Agent edit-verify loop

Run these commands after editing any `.mr` file:

```sh
morrow check --json file.mr                     # diagnostics, spans, and machine-applicable fixes
morrow fix --dry-run --json file.mr             # preview safe automatic fixes (e.g. adding `mut`, `uses []` -> `pure fn`)
morrow fix file.mr                              # apply safe fixes in place
morrow explain E0342                            # broken and fixed example for any error code
morrow fmt --write file.mr                      # canonical formatting
morrow test --json file.mr                      # run embedded tests (and 16 default fuzz cases for parameterized tests)
morrow test --fuzz --seed 42 file.mr            # deterministic shrinking property fuzzing (256 cases)
morrow test --replay traces/ file.mr            # regression-replay production traces (--max-fuel-regression-pct, --allow-output-change)
morrow reach --json file.mr                     # inspect host functions reachable from each export
morrow reach --diff old.mr new.mr --fail-on=added  # fail CI if an update adds new host capabilities
morrow profile file.mr                          # deterministic fuel, allocation, and peak-memory profile
morrow replay --diff old.json new.json          # diff two transcripts (or `morrow replay --diff file.mr trace.json`)
morrow interface from-mcp tools.json --expect run --out tools.mr  # generate typed host interface from MCP tools/list
morrow interface from-json-schema schema.json --out types.mr      # generate records/enums from JSON Schema (--check for drift)
morrow repl                                     # test expressions interactively (:type, :fuel, :load)
```

Pass `--lib name=path/to/iface.mr` (repeatable) if no `morrow.toml` sits in or above the file's directory.

## Language essentials

- **Immutable by default:** `let x = 1` cannot be reassigned (`E0210`). Use `let mut x = 1` for local mutation. All values have copy-on-write value semantics (no shared mutable aliases).
- **Primitives and ASCII bytes:** `Int` (checked 64-bit; `1_000`, `0xFF`, `0b1010`, `0o755`, and ASCII byte literals `b'a'`, `b'\n'`, `b'\x1f'` in `0..=255`), `Float` (always finite; `-0.0` normalizes to `0.0`), `Bool`, `String` (UTF-8; `"..."`, raw `r#"..."#`, f-strings `f"{x}"`), `Unit` (`()`). No implicit `Int`/`Float` casts; use `.to_float()` / `.to_int()`.
- **Bounded format specs and debug output:** Inside `f"..."`, `{val:?}` formats any Morrow value deterministically, and scalar specs `[<|>|^][0][width][.precision][x|X|b|o]` (width and precision `<= 256`) format scalars (`f"{n:04x}"`, `f"{p:.2}"`, `f"{s:<10}"`).
- **Collections:** `List<T>` (`[1, 2]`, `.map`, `.filter`, `.fold`, `.try_map`, `.sort_by_key`, `.unique`, `.chunk`, `.sha256` on bytes) and `Map<K, V>` (`["a": 1]`, empty `[:]`, keys are `Int` or `String`, always sorted, `.merge(other)`).
- **Records, field puns, destructuring, and enums:** Nominal types with field defaults, field puns (`Rule(name, priority)`), `..base` spread updates (`Rule(..base, priority)`), irrefutable `let Rule(name, priority) = r` destructuring (refutable patterns need `else { ... }`, `E0242`), and exhaustive `match` (including integer and byte ranges `200..300`, `b'0'..=b'9'`).
- **Static `impl` blocks:** Attach methods (`fn sum(self) -> Int`) and associated functions (`Point.origin()`) to a `record` or `enum` in its defining module. Calls dispatch statically with zero runtime overhead.
- **Compile-time capability contracts:** Annotate `fn`, `impl` methods, and `expect pub fn` with `pure fn` (zero reachable externs) or `uses [mod.cap1, mod.cap2]` (explicit upper bound; multi-line allowed). Never write `uses []` (`E0340`). Disallowed transitive extern calls fail at compile time with shortest-chain `E0342` diagnostics, and `expect` ceilings are enforced when loading `.mrb` bytecode.
- **Selective imports:** `import mod { Type, helper }` imports non-extern types, constants, and plain functions directly. `extern fn` items cannot be selectively imported (`E0106`), keeping host calls module-qualified.
- **Monomorphized generic functions:** Declare `fn take_top<T>(xs: List<T>, n: Int) -> List<T>`. Type parameters are inferred at call sites and specialized at compile time; root `pub fn` exports must stay concrete (`E0350`).
- **Errors as values:** Return `Option<T>` or `Result<T, E>`. Propagate with `?`, unwrap early with `let Some(x) = ... else { return ... }`, and chain with `.context("step")`.
- **Lambdas and named function refs:** Inline closures (`|x| x + 1`) and named function references (`xs.filter(is_even).map(Rule.score)`) work inside collection combinators. Inline closures also work in `mock` bindings. They cannot capture mutable locals or escape as standalone function values.
- **No recursive user types:** Built-in generics (`List`, `Map`, `Option`, `Result`) plus flat records and enums avoid cycles, so the VM runs with reference counting and zero GC pauses.

## Verified module example

```morrow
import std.text

pub record Rule {
    name: String,
    priority: Int = 10,
}

impl Rule {
    pure fn labeled(self) -> String {
        f"{self.name}:{self.priority:03}"
    }
}

pure fn take_top<T>(xs: List<T>, n: Int) -> List<T> {
    xs.slice(0, n)
}

pure fn is_digit_byte(b: Int) -> Bool {
    match b {
        b'0'..=b'9' => true,
        _ => false,
    }
}

pure fn bucket(code: Int) -> String {
    match code {
        200..300 => "ok",
        400..500 => "client_error",
        500..=599 => "server_error",
        _ => "other",
    }
}

pub pure fn summarize(codes: List<Int>) -> Map<String, Int> {
    let mut counts: Map<String, Int> = [:]
    for code in codes.unique() {
        let key = bucket(code)
        let prev = counts.get(key).unwrap_or(0)
        counts.insert(key, prev + 1)
    }
    counts
}

test "v0.9 ergonomics, byte ranges, and unique counts" {
    let name = "health"
    let base = Rule(name)
    let high = Rule(..base, priority: 42)
    let Rule(name: rule_name, priority) = high
    assert_eq(rule_name, "health")
    assert_eq(priority, 42)
    assert_eq(high.labeled(), "health:042")
    assert_eq(take_top(["a", "b", "c"], 2), ["a", "b"])
    assert_eq("a7b9".bytes().filter(is_digit_byte), [b'7', b'9'])
    assert_eq(f"{255:04x} {base:?}", "00ff Rule(name: \"health\", priority: 10)")
    assert_eq(text.pad_left("7", 3, "0"), "007")
    let out = summarize([200, 200, 404, 503])
    assert_eq(out.get("ok"), Some(1))
    assert_eq(out.get("client_error"), Some(1))
    assert_eq(out.get("server_error"), Some(1))
}
```

## Bundled pure standard library (26 modules)

Import with `import std.<name>` (use `<name>.fn(...)`, alias with `import std.math as m`, or selectively import items with `import std.text { pad_left }`). All 26 modules declare zero `extern fn`s:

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
morrow run --pause-after 100 --save-checkpoint ck.mrck tool.mr  # freeze mid-run to portable MRCK v1 bytes
morrow run --pause-after 100 --save-checkpoint ck.mrse \
  --seal-key-env MORROW_SEAL_KEY --seal-key-id k1 --seal-workflow wf-1 tool.mr  # HMAC-SHA256 MRSE v1 sealed checkpoint
morrow resume ck.mrse --seal-key-env MORROW_SEAL_KEY --seal-workflow wf-1 tool.mr  # authenticate and thaw
morrow run --record trace.json tool.mr                 # record host replies
morrow replay tool.mr trace.json                       # strict offline replay with zero permissions
morrow replay --diff tool.mr trace.json                # regression-diff a modified script against a recorded trace
morrow replay --debug tool.mr trace.json               # time-travel debug the recorded run (or `morrow dap` for IDE DAP)
```
