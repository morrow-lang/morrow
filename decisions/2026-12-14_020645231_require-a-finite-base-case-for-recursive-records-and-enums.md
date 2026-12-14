+++
schema_version = 1
id = "01M9S4TSZFZ1Z0M1C4SKFQS5DT"
title = "Require a finite base case for recursive records and enums"
date = "2026-12-14"
status = "proposed"
tags = ["language", "bytecode", "compatibility"]
+++

## Decision

Use one iterative type graph in the compiler and bytecode verifier. Accept each recursive record or enum only if its shape has a finite value. Keep values acyclic and apply depth checks at conversion boundaries.

## Why

A menu can end in an empty list. A required field of its own record type can never be constructed. Tracking subtree heights on updates would add unmetered work and affect checkpoint compatibility.

## Consequences

- Upgrade readers before distributing recursive programs.
- Host conversion and typed JSON allow 32 levels. Checkpoint heap nesting stays at 64.
- Existing acyclic definitions including empty enums keep their meaning.
