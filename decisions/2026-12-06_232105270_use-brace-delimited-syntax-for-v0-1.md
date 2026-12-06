+++
schema_version = 1
id = "01M96TJDZPY121S4FV6XZNCB7X"
title = "Use brace-delimited syntax for v0.1"
date = "2026-12-06"
status = "proposed"
tags = ["syntax", "language"]
+++

## Decision

Morrow v0.1 uses curly braces `{}` for blocks with newline-or-semicolon statement termination, named record constructors `Point(x: 1, y: 2)`, `Enum::Variant` paths, `List<T>` type syntax, and explicit `f"..."` string interpolation.

## Why

Both Council members independently favored braces over indentation because host-embedded snippets in Rust, C, Zig, Go, and TOML survive re-indentation, one-line hooks fit naturally, the formatter can recover layout from tokens, and lexer ports stay tiny across four languages. Plain strings stay literal so shell/JSON braces never accidentally interpolate.

## Consequences

- Consistent, minimal lexer and lossless formatter across Rust, C, Zig, and Go.
- Diverges from the archived morrow-native indentation prototype; reversible before 1.0 if user feedback prefers indentation.
