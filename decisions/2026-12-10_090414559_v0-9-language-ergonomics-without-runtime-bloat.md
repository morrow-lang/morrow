+++
schema_version = 1
id = "01M9FK4C6Z143CZDHAJK61P1Q8"
title = "v0.9 language ergonomics without runtime bloat"
date = "2026-12-10"
status = "accepted"
tags = ["language", "syntax", "compiler", "ergonomics"]
+++

## Decision

Add same-module static impl methods, record field-pun construction, irrefutable let destructuring, ASCII byte literals as Int, selective non-extern imports, named function references in combinators, bounded f-string format specs with debug formatting, and declaration-site monomorphized generic functions; defer tuples, public Bytes, and proc-macro derive.

## Why

Real Morrow modules hit repetitive boilerplate around record fields, free functions, ASCII byte codes, and generic list helpers, while tuples, public Bytes, and syn/quote derive macros would bloat the 17-language FFI or break zero third-party dependencies.

## Consequences

- Static methods, field puns, destructuring, byte literals, and named combinator refs lower to existing bytecode without runtime tables or closures.
- Extern functions remain module-qualified so host calls stay visible at every call site.
- Generic functions monomorphize deterministically with specialization limits and no polymorphic recursion; exports stay concrete.
- Any new formatting builtins participate in lowest-version MRBC encoding and charge fuel before allocation.
