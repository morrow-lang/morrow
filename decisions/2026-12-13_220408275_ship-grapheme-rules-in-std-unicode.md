+++
schema_version = 1
id = "01M9RPYJ6KDNS4KKS6CH1FD1R7"
title = "Ship grapheme rules in std.unicode"
date = "2026-12-13"
status = "proposed"
tags = ["stdlib", "unicode", "compatibility"]
+++

## Decision

Implement extended grapheme boundaries and editor word motions in pure Morrow. Generate the Unicode 18.0 property ranges offline and ship them in std.unicode under std-core.

## Why

Editors need stable UTF-8 byte positions across hosts. A VM builtin would change the frozen v1.x builtin table. Calling a host library would make segmentation depend on the host and its Unicode version.

## Consequences

- Existing v1.x VMs can execute the compiled functions with ordinary fuel and memory accounting.
- Hosts compiling std-core carry the table source. A program that uses only std.text needs no grapheme data.
- Contextual boundaries can require looking back through a long run. Editor word motions group graphemes by class and do not implement dictionary segmentation.
- Updating Unicode requires regenerating the data and rerunning the matching GraphemeBreakTest corpus.
