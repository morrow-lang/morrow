+++
schema_version = 1
id = "01M984F6WPKKMBVTK5P5MEKYV2"
title = "Shared std.data Event Model, Pure Config Codecs (JSON/YAML/TOML/KDL), and Granular Stdlib Features"
date = "2026-12-07"
status = "accepted"
tags = ["stdlib", "config", "json", "yaml", "toml", "kdl", "features"]
+++

## Decision

Add a shared non-recursive event stream module std.data (Event enum plus RFC 6901 JSON Pointer Doc) and symmetric pure Morrow format modules: std.json (pretty/compact/get/merge/events/write), std.yaml (YAML 1.2 Core single and multi-document parse/emit plus to_json/from_json), std.toml (keeping all v0.3 APIs intact while adding from_json/write TOML emission), and std.kdl (KDL v2 flat node model plus to_json/from_json). Add four pure config utility modules: std.duration, std.size, std.net (IPv4/IPv6 + CIDR), and std.url. Feature-gate format and utility families individually in morrow-std and morrow (std-core, std-semver, std-ini, std-json, std-toml, std-yaml, std-kdl, std-units, std-net, std-url, regex) under the default stdlib umbrella.

## Why

A flat event stream avoids adding recursive types or a dynamic Any type while enabling any-to-any conversion across JSON, YAML, TOML, and KDL through Morrow's built-in to_json and parse_json boundary. Pure .mr implementations keep VM-only hosts at zero extra bytes, and granular Cargo features let compiling hosts such as zdeck include only the formats they actually use.

## Consequences

- Zero breaking changes to existing v0.3 std.toml or std.ini callers.
- CLI, Rust host API, scripts, and browser WASM share the exact same format encoders and parsers.
- Hosts can trim binary size by selecting only the std-* features they need.
