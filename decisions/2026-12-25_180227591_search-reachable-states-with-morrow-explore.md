+++
schema_version = 1
id = "01MAQ5WNC7AADW6B25T778TQH5"
title = "Search reachable states with morrow explore"
date = "2026-12-25"
status = "accepted"
tags = ["testing", "verification", "cli"]
+++

## Decision

Extend `morrow explore` with a breadth-first search over the states of three pure exports: a start function, a step function, and an optional rule. Actions come from every value of a finite action type, from a `--domain`, or from a pure export that lists them.

## Why

Random property tests missed an eight-action bug in a small release workflow in 39 of 40 default runs. A state search found it in under a millisecond. A trial on Zeile's `split_app` plugin showed that real action types carry text and records, so a listing export is needed, and that real states can grow forever.

## Consequences

- Reports reuse the existing verdicts: `exhaustive_within_domain` only when every state was visited, and `inconclusive` at the state limit, with the depth that was fully checked.
- The machine is described in ordinary Morrow. The language, bytecode, and VM stay unchanged.
- Steps that call the host are refused. Authors bound endless state spaces in the model itself.
