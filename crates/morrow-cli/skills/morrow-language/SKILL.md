---
name: morrow-language
description: Write, test, format, profile, and debug Morrow (.mr) scripts, plugins, and capability-gated CLI tools. Covers refined types, host policies, requires/ensures contracts, property tests with assume, morrow impact, compare, explore, Morrow Replay, and 27 pure std.* modules.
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
morrow explain E0412                            # broken and fixed example for any error code
morrow fmt --write file.mr                      # canonical formatting
morrow test --json file.mr                      # run embedded tests (and 16 default fuzz cases for parameterized tests)
morrow test --fuzz --seed 42 file.mr            # deterministic shrinking property fuzzing (256 cases)
morrow test --filter parse --require-tests file.mr  # run matching tests; fail when there are none
morrow test --replay traces/ file.mr            # regression-replay production traces (--max-fuel-regression-pct, --allow-output-change)
morrow reach --json file.mr                     # inspect host functions reachable from each export
morrow reach --diff old.mr new.mr --fail-on=added  # fail CI if an update adds new host capabilities
morrow profile --lines file.mr                  # deterministic fuel, allocation, and peak-memory profile
morrow replay --diff old.json new.json          # diff two transcripts (or `morrow replay --diff file.mr trace.json`)
morrow impact --against traces/ --baseline reach.json file.mr  # replay recorded runs against a change, grouped by field
morrow impact --against traces/ --save-test g1 --out file.mr file.mr  # turn one change group into a regression test
morrow compare old.mr new.mr                    # shrunk counterexample where two versions of a pure export disagree
morrow explore --symbolic file.mr               # branch coverage with witnesses; bounded proofs of unreachable edges
morrow explore --rule ok --save-test file.mr file.mr  # visit every state of pure init/step functions; shortest failing path
morrow replay --fork 0 --reply @r.json --compare file.mr trace.json  # what-if: answer host call #0 differently
morrow interface from-mcp tools.json --expect run --out tools.mr  # generate typed host interface from MCP tools/list
morrow interface from-json-schema schema.json --out types.mr      # generate records/enums from JSON Schema (--check for drift)
morrow repl                                     # test expressions interactively (:type, :fuel, :load)
```

Pass `--lib name=path/to/iface.mr` (repeatable) if no `morrow.toml` sits in or above the file's directory.

## Language essentials

- **Immutable by default:** `let x = 1` cannot be reassigned (`E0210`). Use `let mut x = 1` for local mutation. All values have copy-on-write value semantics (no shared mutable aliases).
- **Primitives and ASCII bytes:** `Int` (checked 64-bit; `1_000`, `0xFF`, `0b1010`, `0o755`, and ASCII byte literals `b'a'`, `b'\n'`, `b'\x1f'` in `0..=255`), `Float` (always finite; `-0.0` normalizes to `0.0`), `Bool`, `String` (UTF-8; `"..."`, raw `r#"..."#`, f-strings `f"{x}"`), `Unit` (`()`). No implicit `Int`/`Float` casts; use `.to_float()` / `.to_int()`.
- **Bounded format specs and debug output:** Inside `f"..."`, `{val:?}` formats any Morrow value deterministically, and scalar specs `[<|>|^][0][width][.precision][x|X|b|o]` (width and precision `<= 256`) format scalars (`f"{n:04x}"`, `f"{p:.2}"`, `f"{s:<10}"`).
- Use `s.to_uppercase()` and `s.to_lowercase()` for whole strings, or `s.toggle_case()` to swap case per Unicode scalar. Recompute byte offsets after conversion. For ASCII protocols, `to_ascii_upper()` and `to_ascii_lower()` preserve offsets.
- **Collections:** `List<T>` (`[1, 2]`, `.map`, `.filter`, `.fold`, `.try_map`, `.sort_by_key`, `.unique`, `.chunk`, `.sha256` on bytes) and `Map<K, V>` (`["a": 1]`, empty `[:]`, keys are `Int` or `String`, always sorted, `.merge(other)`).
- **Records, field puns, destructuring, and enums:** Nominal types with field defaults, field puns (`Rule(name, priority)`), `..base` spread updates (`Rule(..base, priority)`), irrefutable `let Rule(name, priority) = r` destructuring (refutable patterns need `else { ... }`, `E0242`), and exhaustive `match` (including integer and byte ranges `200..300`, `b'0'..=b'9'`).
- **Static `impl` blocks:** Attach methods (`fn sum(self) -> Int`) and associated functions (`Point.origin()`) to a `record` or `enum` in its defining module. Calls dispatch statically with zero runtime overhead.
- **Compile-time capability contracts:** Annotate `fn`, `impl` methods, and `expect pub fn` with `pure fn` (zero reachable externs) or `uses [mod.cap1, mod.cap2]` (explicit upper bound; multi-line allowed). Never write `uses []` (`E0340`). Disallowed transitive extern calls fail at compile time with shortest-chain `E0342` diagnostics, and `expect` ceilings are enforced when loading `.mrb` bytecode.
- **Selective imports:** `import mod { Type, helper }` imports non-extern types, constants, and plain functions directly. `extern fn` items cannot be selectively imported (`E0106`), keeping host calls module-qualified.
- **Monomorphized generic functions:** Declare `fn take_top<T>(xs: List<T>, n: Int) -> List<T>`. Type parameters are inferred at call sites and specialized at compile time; root `pub fn` exports must stay concrete (`E0350`).
- **Errors as values:** Return `Option<T>` or `Result<T, E>`. Propagate with `?`, unwrap early with `let Some(x) = ... else { return ... }`, and chain with `.context("step")`.
- **Lambdas and named function refs:** Inline closures (`|x| x + 1`) and named function references (`xs.filter(is_even).map(Rule.score)`) work inside collection combinators. Inline closures also work in `mock` bindings. They cannot capture mutable locals or escape as standalone function values.
- **Refined types (`where`, `else`, `Type.of`):** `type Percent = Int where self >= 0 && self <= 100 else "a percent is between 0 and 100"` adds a pure predicate to a base type. The compiler proves the predicate where it can (literals, and values guarded by an earlier `if` or `return`). `Percent.of(x)` checks at runtime and returns `Option<Percent>`. Passing a value the compiler cannot prove is `E0410`; fix it with a guard or `Percent.of`.
- **Host policies:** a refined type on an `extern fn` parameter is a host policy (`pub extern fn charge(cents: Amount)`). A call that always breaks it is `E0412` with the policy's `else` message. When an omitted record field default breaks the policy, `E0412` names the default and carries a machine-applicable fix (`morrow fix`). The compiled code also re-checks the policy at runtime right before every host call.
- **Function contracts (`requires` / `ensures`):** write them between the signature and the body (`requires b != 0 else "b must not be zero"`, `ensures result >= 0`). `result` names the return value. They always run, on entry and on every return path. A call that always breaks a precondition is `E0420`; a return that always breaks a postcondition is `E0421`. A runtime failure traps with `AssertionFailed` at the broken clause; the `else` message appears in compile-time diagnostics.
- **Property tests with `assume(cond)`:** a `test "name"(x: Int, ...)` with typed parameters runs on generated inputs and shrinks failures. `assume(cond)` discards inputs that miss a precondition. Outside a `test` block it is `E0430`; use `requires` or an early return instead.
- **Ordinal mock lambdas:** a `mock` may take one extra trailing `Int`, the 0-based ordinal of this call among the test's calls to that extern: `mock charge = |cents, call| if call == 0 { Ok("ch_1") } else { Err("declined") }`. Generated tests from `morrow impact --save-test` and `morrow replay --save-test` use this for repeated calls.
- **Trees.** Give recursive records and enums a finite base case such as `children: List<Section> = []` or `None`. Use `const FAVORITES = ["dark", "light"]` for literal lists and `plugins.concat(["night_only"])` to append. Annotate empty lists when context cannot determine the element type.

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

## Verified v1.0 example: refined types, host policy, contracts, and property tests

```morrow
type Percent = Int where self >= 0 && self <= 100 else "a percent is between 0 and 100"

/// Host policy: the host never receives a zero or negative charge.
type Amount = Int where self > 0 else "a charge must be positive"

pub record Order {
    cents: Int,
    loyalty_years: Int = 0,
}

pub extern fn charge(cents: Amount) -> Result<String, String>

pure fn discount_for(order: Order) -> Percent {
    if order.loyalty_years >= 5 { 15 } else { 5 }
}

pure fn apply(cents: Int, p: Percent) -> Int
    requires cents >= 0 else "cents must not be negative"
    ensures result >= 0 && result <= cents
{
    cents - cents * p / 100
}

pub fn checkout(order: Order) -> Result<String, String> uses [charge] {
    if order.cents < 0 {
        return Err("negative order")
    }
    let total = apply(order.cents, discount_for(order))
    if total <= 0 {
        return Err("nothing to charge")
    }
    charge(total)
}

test "Percent.of checks a value at runtime" {
    assert_eq(Percent.of(42), Some(42))
    assert_eq(Percent.of(101), None)
}

test "a discount never raises the price"(cents: Int, years: Int) {
    assume(cents >= 0 && cents <= 1_000_000)
    let p = discount_for(Order(cents, loyalty_years: years))
    assert(apply(cents, p) <= cents)
}

test "the second charge is declined" {
    mock charge = |cents, call| if call == 0 { Ok("ch_1") } else { Err("declined") }
    assert_eq(checkout(Order(cents: 1000)), Ok("ch_1"))
    assert_eq(checkout(Order(cents: 1000)), Err("declined"))
}
```

## v1.0 error codes

| Code | Meaning | Usual fix |
| --- | --- | --- |
| `E0410` | Value not proven to satisfy a refined type | Guard with `if`/`return`, or use `Type.of(x)` and handle `None` |
| `E0412` | Call definitely breaks a host policy (often an omitted default) | Apply the machine-applicable fix: set the field explicitly |
| `E0420` | Call definitely breaks a `requires` precondition | Change the arguments, or guard the call |
| `E0421` | Return definitely breaks an `ensures` postcondition | Fix the returned value, or correct the contract |
| `E0430` | `assume(cond)` outside a `test` block | Use `requires` or check and return early |

Run `morrow explain <code>` for a broken and fixed example of each.

## Checking a change before it ships

- **`morrow impact --against traces/ [--baseline old.mr|reach.json] new.mr`** replays recorded runs with their recorded host replies and groups changes by kind, call site, and field path. It traces a changed field that came from an omitted default back to its constructor. `--baseline` adds a permission diff; without it permissions are unknown. `--inspect g1` shows one group, `--save-test g1` writes a regression test, and `--fail-on behavior|permissions|any|none` gates CI.
- **`morrow compare old.mr new.mr [--fn f] [--domain json]`** runs both versions of a pure export and shrinks the first disagreement. With a finite `--domain` that fits `--cases`, inputs are enumerated smallest first. `--save-test` pins the old result.
- **`morrow explore file.mr [--exhaustive] [--symbolic]`** reports each branch edge as reached (with the simplest input), proven unreachable, or uncovered.
- **`morrow explore --init init --step step --rule ok [--actions list] file.mr`** checks a state machine. All functions are pure: `init() -> S`, `step(S, A) -> S` or `Option<S>` (`None`: not possible), `ok(S) -> Bool`, and `list() -> List<A>` when `A` holds numbers, text, or lists. It runs every action in every reachable state and prints the shortest failing path. Bound counters in the model so the search can finish. `inconclusive` means the state limit was hit, not that the rule holds.
- **Status vocabulary:** reports use exactly `counterexample`, `searched`, `exhaustive_within_domain`, `proven`, and `inconclusive`. Never describe a `searched` result or an uncovered edge as a proof.
- **Morrow Replay:** `morrow replay --fork <call> --reply <json|@file>` (or `--reply-error`) re-runs a recorded transcript with one host reply changed, offline. `--provide` answers calls the recording cannot, `--compare` shows both timelines, `--out` saves a transcript, and `--save-test` writes a `test` block. The same actions exist in `morrow replay --debug`, `morrow dap`, and the VS Code Morrow Replay panel.

## Bundled pure standard library (27 modules)

Import with `import std.<name>` (use `<name>.fn(...)`, alias with `import std.math as m`, or selectively import items with `import std.text { pad_left }`). All 27 modules declare zero `extern fn`s.

For long lines, use `text.byte_prefix(line, 512)` to cap bytes or `text.truncate(line, 60, "…")` to cap scalars. `text.find_between(line, needle, lo, hi)` returns an absolute byte offset inside a bounded window. Use `unicode.next_grapheme(line, at)` for cursor movement and `unicode.word_at(line, at, false)` for editor word runs. Import `std.text` or `std.unicode` as needed. Loop directly over `xs.slice(lo, hi)` to avoid copying the slice.

- **Data formats:** `std.data`, `std.json`, `std.yaml`, `std.toml`, `std.kdl`, `std.ini`, `std.csv`
- **Units, networking, time:** `std.duration`, `std.size`, `std.net`, `std.url`, `std.semver`, `std.time`, `std.cron`, `std.regex` (linear-time Thompson NFA, cannot backtrack)
- **Core, crypto, CLI scripting:** `std.math`, `std.text`, `std.unicode`, `std.path`, `std.encoding`, `std.rand` (explicitly seeded PRNG), `std.crypto` (SHA-256, HMAC-SHA256, constant-time compare, UUIDv5), `std.bits`, `std.args`, `std.template`, `std.glob`, `std.diff`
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
