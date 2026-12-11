+++
schema_version = 1
id = "01M9KJ2H7SCWS93143K7643556"
title = "Forkable time-travel timelines in Morrow Replay"
date = "2026-12-11"
status = "accepted"
tags = ["debugging", "replay", "time-travel", "dap", "wasm", "v0.11"]
+++

## Decision

Extend `DebugSession` with a resumable builder and `ReplaySession` manager supporting checkpoint-backed what-if host-reply forks, prefix-and-call-aligned side-by-side timeline comparison, and transcript/test export across CLI, DAP, VS Code, WASM, and Playground.

## Why

Strict replay proves exact reproduction but cannot explore alternative host responses. Forking from in-memory checkpoints lets developers test what-if paths locally without credentials or live side effects, while aligning by host calls avoids step-index drift.

## Consequences

- Forks never invoke a live host; unmatched calls pause in `AwaitingReply` for simulated input.
- Completed forks produce valid v1 transcripts compatible with replay, profiler, and regression test generation.
- DAP represents timelines as threads alongside custom `morrow/fork`, `morrow/provide`, `morrow/compare`, and `morrow/saveTest` requests.
- WASM enforces an aggregate checkpoint byte cap across all open debug sessions.
