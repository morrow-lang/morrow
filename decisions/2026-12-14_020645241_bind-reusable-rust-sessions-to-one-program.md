+++
schema_version = 1
id = "01M9S4TSZS9Z2MVAF0SRG88E63"
title = "Bind reusable Rust sessions to one program"
date = "2026-12-14"
status = "proposed"
tags = ["rust", "embedding", "replay"]
+++

## Decision

A Session owns one immutable program, a prepared plan, a lazy image digest and a reusable VM. Each invocation borrows it exclusively and receives fresh limits and a host.

## Why

A plugin can serve many events. Rebuilding the arena and hashing the same image for every transcript cost time. Keeping permissions in the session could carry a grant across events.

## Consequences

- Capture transcripts before releasing the invocation. Cancellation has no completed transcript.
- Retained allocation capacity belongs to the worker. Drop the session to release it.
- Create another session for a different program. Hosts may transfer the cleared VM.
