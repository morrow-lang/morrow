+++
schema_version = 1
id = "01M9KJ2H83AY8YH5MTX03CRTA9"
title = "Project scaffolding templates and v1.0 stability contract"
date = "2026-12-11"
status = "accepted"
tags = ["embedding", "init", "playground", "stability", "security", "v0.13", "v1.0"]
+++

## Decision

Add `morrow init --host <lang> --template <kind>` generating typed, live-reloading host projects via in-process bindgen, ship interactive homepage demos with shareable URLs, and publish explicit v1.0 surface stability guarantees and a sandbox audit preparation package.

## Why

New adopters should reach a working, permission-checked, replayable plugin host in under five minutes, and v1.0 adopters need clear compatibility boundaries and transparent threat modeling before an independent external security audit.

## Consequences

- Scaffolded templates reuse the CLI's own bindgen renderers so bindings never drift from the installed version.
- Live reload compiles, verifies contracts and capability ceilings, and runs tests before atomically swapping instances.
- v1.0 guarantees backward decoding of MRBC v2/v3, C ABI v1 compatibility, and strict transcript v1 replay.
- Audit documentation clearly separates verified internal invariants from a required external audit before claiming third-party sign-off.
