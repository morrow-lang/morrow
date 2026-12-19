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

Keep the Kani proof harnesses for the static prover's interval and variant-set operations. Run them in a separate, non-blocking CI job when a pull request changes `crates/morrow-compiler/src/prove*`, and once a week. Keep them out of `mise run check`.

Kani is a model checker for Rust. It turns a test-like harness into a logic formula and either proves the harness's assertions for every possible input or returns a counterexample.

## Why

Internal refinements have no runtime check (see `spec/compatibility.md`), so a prover bug lets an invalid value through. Deterministic simulation testing samples inputs. It rarely builds intervals that end near `i64::MIN` or `i64::MAX`, where interval code tends to break. Kani checks every input, and most harnesses finish in seconds.

A spike on branch `spike/kani` verified 27 harnesses with Kani 0.68.0. Each one checks that the facts the prover derives still describe the value the VM computes:

- Over the full `i64` range: `+`, `-`, unary `-`, ordering comparisons, `==` on `Int` facts, the join of two intervals, narrowing by a comparison (including `!=`), the `for` range variable, and the `byte_len()` and `char_len()` facts with their narrowing.
- `/` and `%` over the full range when the divisor is not a single constant (the result is unknown) or lies in `[-2, 2]`. That range covers division by zero and `i64::MIN / -1`.
- `/` and `%` with any divisor, but only with interval ends within `2^15`.
- The UTF-8 bound that `char_len()` relies on (between `ceil(n / 4)` and `n` chars in `n` bytes), for strings up to 4 bytes.
- The 256-bit variant sets: `set`, `below`, `len`, `indices`, `disjoint`, and the bit part of a join.

No harness found a soundness bug. To check that the harnesses can fail, I put seven small bugs into the prover one at a time. The matching harness failed for six. The seventh change did not alter behavior.

## Cost

- Setup: `cargo install --locked kani-verifier`, then `cargo kani setup`. Setup downloads a 485 MB bundle and Kani's own nightly toolchain (`nightly-2026-08-21`, 1.5 GB). It does not conflict with the pinned 1.100.1 toolchain: run `cargo kani` from `crates/morrow-compiler` and it uses its own compiler.
- Run time on a 16-core workstation: 24 harnesses need about 3 CPU minutes together. Bounded `/` and `%` take 5 to 7 minutes each, and the UTF-8 harness about 2. The whole suite took 8 minutes with `cargo kani -j 4`, about 17 CPU minutes. I estimate 15 to 25 minutes on a 4-core GitHub runner, including setup. I did not measure that.
- Code: no new dependency. The harnesses compile only under `cfg(kani)`, and the workspace declares that cfg so the `unexpected_cfgs` lint stays quiet. The spike moved seven small pieces of `Prover` methods into plain functions so harnesses can call them. Behavior is unchanged.

## Limits

- The harnesses cover about 270 of the prover's 5,400 lines. They do not reach effect tracking, loops, joins of environments, refinement tags or payload facts. The soundness bug fixed in a51aef6 (narrowing a match field after a guard assigned it) was of that kind, and these harnesses would not have caught it.
- Interval `*` is not verified. No multiplication harness finished within 9 minutes, even with interval ends within `2^7`. 64-bit multiplication and division are hard for the SAT solver behind Kani.
- The harnesses restate the VM's `Int` semantics and, in one harness, the control flow of the narrowing methods. A change to either must update the harnesses.
- Kani has two performance traps here. Dropping a prover value whose shape is unknown makes CBMC, the checker Kani runs, unroll recursive drop code without end. Harnesses without a loop unwind bound also did not finish. The harnesses work around both, and the module comment explains how.

## Alternatives

- Drop Kani. Keep the extracted functions and add unit tests over boundary values. This costs nothing in CI and runs in `mise run check`, but it samples inputs like the simulation does.
- Run the harnesses in `mise run check`. Rejected: they need a nightly toolchain and minutes per run.

## Consequences

- Regressions in interval arithmetic, narrowing and variant sets fail a proof, not a sampled test.
- Someone has to bump Kani now and then and fix harnesses when prover functions change.
- The optional job adds runner minutes and a 2 GB toolchain download, unless the job caches it.
