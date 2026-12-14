# Strict configuration inputs

This section specifies the optional source-based configuration interface in the CLI and the Rust `strict-config` feature. A configuration export uses ordinary Morrow types. [Typed patches](../conformance/run/typed_patch.mr) and [refined updates](../conformance/check/config_refined_update.mr) use the existing record rules.

## Composition

1. Compile the source graph once. Pair the verified program with the compiler's parameter names, field defaults, source spans and representable integer bounds. The image alone lacks this information. See the [shared host fixture](../conformance/config/README.md).
2. Each layer supplies an object keyed by export parameter name. Empty layers contribute nothing. Source map literals keep their final write to each key. Reject duplicate keys within a JSON document and unknown parameters or record fields at any depth. Keys are case sensitive. An error can stop composition at the first invalid input.
3. For each non-optional record, group supplied fields by declaration in layer order and recurse. An empty object supplies the record, even when it supplies no fields. An omitted record is missing unless its parent supplies a default. A required field may be supplied by any layer.
4. Every other type replaces as a unit, including a list, map, option, enum or result containing records. Decode records inside each replacement with their own defaults. An omitted field preserves any earlier write. Explicit `false`, `0`, `[]` and `{}` for a map are writes. JSON `null` clears an option or represents `Unit`. A later non-null option starts with a fresh payload.
5. Where no layer writes a value, use the enclosing constructor's field value, then the field declaration's default, then implicit `None` for an option. Otherwise report a missing value at its input path. Non-option parameters are required. Configuration decoding can omit an option without a declared default even where a source constructor requires a named operand.
6. Check each explicit write for shape and recognized integer ranges, including writes that a later layer replaces. The last write wins. With `deny_conflicts`, reject unequal explicit writes to one leaf using typed host equality. Equal writes are allowed. Defaults never conflict. Maps compare in key order and lists in element order.
7. Invoke the pure export once with the completed arguments. The ordinary export checks run on these values, including predicates outside the recognized subset. An overwritten value need not satisfy an arbitrary guest predicate. A trap or an outer `Err` fails evaluation. Calling `compose` alone does not establish guest contracts.

The CLI processes repeated `--layer` paths in command order, then all `--arg` values as one final layer. Each name may occur once there. `--layer` and `--deny-conflicts` imply `--strict`. Non-JSON files use the standard library adapters described in the [guide](../docs/configuration.md). Strict diff reads one snapshot. Each adapter call uses the smaller limit for each resource across the two configs. Each export runs under its own limits.

## Schema and validation

`config schema --of input --strict` describes **one complete named input** in JSON Schema Draft 2020-12. A partial layer can omit required keys. The schema closes records, permits arbitrary valid map keys, and uses references for named types. A parent constructor that supplies a child record gives that property a local schema with its inherited defaults. Schema defaults are annotations. Morrow applies them during composition.

A named integer constant can supply a bound. Integer bounds include the signed 64-bit range. The compiler recognizes a conjunction of comparisons of `self` against integer constants using `<`, `<=`, `>`, `>=` and `==`, including reversed comparisons. It intersects the complete parent chain or omits the refinement when it cannot translate any part exactly. The schema cannot express every guest check, resource limit, finite float conversion, exact integer token spelling, duplicate JSON key or the full range of decimal integer map keys. The decoder and export remain authoritative.

Legacy `--arg`, `parse_typed_json_arg` and guest `json.decode` retain their existing rules. They ignore unknown record keys, do not insert source defaults and use `None` for missing options. Legacy input schemas already reject extra properties. No existing image, bytecode, C ABI, fuel schedule, checkpoint or transcript changes.

## Explanations and limits

`config explain` validates the export first. Its JSON report has `format` equal to `morrow-config-explanation`, `version` equal to 1, a string `path` and ordered `events`. Each event has a `kind`, a `source` string and a typed JSON `value`. A `default` gives a source location, an `absent` event identifies implicit `None` and a `set` names a layer. Equal writes remain visible. The final event supplies the input. Layer labels come from the host. A path starts at a parameter and follows record fields to a leaf. Collection elements, record parents, derived outputs and unobserved paths have no independent history. An unavailable path is an error.

The SDK accepts at most 64 layers and 4 MiB of JSON and labels in total. The CLI also limits raw input to 4 MiB. All documents together may contain 262,144 JSON values, counting each container and scalar once. JSON nesting is limited to 64. Typed conversion uses the VM host-value depth limit. The record and default expansion budget is 16 MiB. Charge 64 per record field plus the record type name in bytes. Copied defaults cost 128 per value plus string, string map key, variant and type name bytes. Schema annotations have a separate 16 MiB budget for default values. A constructor with no explicit fields can reuse the named definition.

Strict compilation also limits expanded default expressions to 16 MiB. It charges 128 per expression plus literal string bytes for each completed declaration and each omitted default inserted into another declaration. `E0112` reports excess expansion. Ordinary compilation keeps the existing rules. An explanation accepts a path up to 4096 bytes and at most 64 KiB of compact values and source labels. These host bounds are separate from exact VM accounting and do not measure native heap usage.

## Session reuse

`ConfigSession` owns one prepared program. Reject exports with reachable host calls. Match successful outcomes by export identity, typed arguments and all limits. Capacity zero disables memoization. The `config-cache` feature works without the compiler. It charges 128 per entry plus the same weight as copied defaults for each argument and result. The default weight limit is 16 MiB. An oversized result or argument skips insertion without evicting other entries. A local hash can exclude candidates. It cannot establish equality.

A hit returns the original outcome and statistics, promotes the entry and executes no instructions. A miss runs with a closed host. Traps, errors and refused calls create no entries. Evict the least recently used results until both limits hold. Record, replay, checkpoint and debugging operations require a real execution.
