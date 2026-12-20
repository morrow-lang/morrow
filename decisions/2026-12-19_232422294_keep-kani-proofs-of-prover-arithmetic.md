+++
schema_version = 1
id = "01MA89XSCPGNZ7XBZ9G6HX8PM3"
title = "Keep Kani proofs of prover arithmetic"
date = "2026-12-19"
status = "proposed"
tags = ["compiler", "refinements", "testing", "verification"]
related_to = ["01M9KJ2H7WMG2Q5BQTTDM32S7E", "01M9SBA34TFZ5VD6F45Q9PM5GB"]
+++

## Decision

Keep the Kani proof harnesses for the static prover's interval and variant-set operations. Run them in a separate, non-blocking CI job when a pull request changes `crates/morrow-compiler/src/prove*`, and once a week. Keep them out of `mise run check`. Pin `kani-verifier` to the version the harnesses were last checked with.

Kani is a model checker for Rust. It turns a test-like harness into a logic formula and either proves the harness's assertions for every possible input or returns a counterexample.

## Why

Internal refinements have no runtime check (see `spec/compatibility.md`), so a prover bug lets an invalid value through. Deterministic simulation testing samples inputs. It feeds `i64::MIN` and `i64::MAX` as concrete values, but the intervals it builds come from small predicate constants such as `-5` to `100`, so it rarely builds an interval that ends near either extreme, where interval code tends to break. Kani checks every input within each harness's bounds, and most harnesses finish in seconds.

A spike on branch `spike/kani` verified 28 harnesses with Kani 0.68.0. They prove selected soundness properties within the bounds below: the facts the prover derives still describe the value the VM computes. Most allow a less precise answer, so a prover that returned "unknown" everywhere would pass them; they catch wrong facts, not lost precision.

- Over the full `i64` range: `+`, `-`, unary `-`, ordering comparisons, `==` on `Int` facts, the join of two intervals, narrowing by a comparison (including `!=`), the `for` range variable, the `byte_len()` and `char_len()` facts, and narrowing by a `byte_len()` comparison. The `char_len()` path for an exactly known string is not covered.
- `/` and `%` over the full range when the divisor is not a single constant (the result is unknown) or lies in `[-2, 2]`. The prover's result is computed before the VM's, so these also check that the prover does not panic on division by zero or `i64::MIN / -1`.
- `/` and `%` with any divisor, but only when both operand intervals lie within `±2^15`. A full-width dividend divided by a constant such as `3` is not checked.
- The UTF-8 bound that `char_len()` relies on (between `ceil(n / 4)` and `n` chars in `n` bytes), for strings up to 4 bytes.
- The 256-bit variant sets: `set`, `below`, `len`, `is_empty` and `disjoint` for every set, the bit part of a join, and `indices` on the empty set, on sets of up to two members, and on any set whose members share one 64-bit word.

No harness found a soundness bug. To check that the harnesses can fail, I put seven small bugs into the prover one at a time. The matching harness failed for six. The seventh change did not alter behavior.

## Cost

- Setup: `cargo install --locked kani-verifier`, then `cargo kani setup`. Setup downloads a 485 MB bundle and Kani's own nightly toolchain (`nightly-2026-08-21`, 1.5 GB). It does not conflict with the pinned 1.100.1 toolchain: run `cargo kani` from `crates/morrow-compiler` and it uses its own compiler.
- Run time on a 16-core workstation: 25 harnesses need about 4 CPU minutes together. Bounded `/` and `%` take 5 to 8 minutes each, and the UTF-8 harness about 2. The suite of 27 took 8 minutes with `cargo kani -j 4`, about 17 CPU minutes; the one-word `indices` harness added after review takes another minute. I estimate 15 to 25 minutes on a 4-core GitHub runner, including setup. I did not measure that.
- Code: no new dependency. The harnesses compile only under `cfg(kani)`, and the workspace declares that cfg so the `unexpected_cfgs` lint stays quiet. The spike moved eight small pieces of `Prover` methods and one of `Variants::join` into plain functions so harnesses can call them. Behavior is unchanged; a review compared each against the original.

## Limits

- The harnesses cover about 270 of the prover's 5,400 lines. They do not reach effect tracking, loops, joins of environments, refinement tags or payload facts. The soundness bug fixed in a51aef6 (narrowing a match field after a guard assigned it) was of that kind, and these harnesses would not have caught it.
- Interval `*` is not verified. No multiplication harness finished within 9 minutes, even with interval ends within `2^7`. 64-bit multiplication and division are hard for the SAT solver behind Kani.
- The harnesses restate the VM's `Int` semantics and, in one harness, the control flow of the narrowing methods. A change to either must update the harnesses.
- Kani has two performance traps here. Dropping a prover value whose shape is unknown makes CBMC, the checker Kani runs, unroll recursive drop code without end. Harnesses without a loop unwind bound also did not finish. The harnesses work around both, and the module comment explains how.

## Alternatives

- Drop Kani. Keep the extracted functions and add unit tests over boundary values. This costs nothing in CI and runs in `mise run check`, but it samples inputs like the simulation does.
- Run the harnesses in `mise run check`. Rejected: they need a nightly toolchain and minutes per run.
- Run only the 25 fast harnesses on pull requests and all of them weekly. This keeps pull-request runs to about 4 CPU minutes, but a pull request that breaks bounded `/` or `%` would only fail a week later.

## Consequences

- A regression that makes interval arithmetic, narrowing or a variant set produce a wrong fact within the harnesses' bounds fails a proof, not a sampled test. A regression that only loses precision passes.
- Someone has to bump Kani now and then and fix harnesses when prover functions change.
- The optional job adds runner minutes and a 2 GB toolchain download, unless the job caches it.
