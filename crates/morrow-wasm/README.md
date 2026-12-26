# Morrow browser ABI v1

The browser loads the same compiler, standard library, and VM used by native Morrow hosts. The module has zero WebAssembly imports. Run it in a worker to keep compilation and sandbox execution off the UI thread.

```sh
cargo build --target wasm32-unknown-unknown --profile size -p morrow-wasm
node crates/morrow-wasm/tests/verify_wasm.mjs
```

The module exports `memory`, `morrow_abi()`, `morrow_alloc(len)`, `morrow_free(ptr, len)`, and `morrow_call(ptr, len)`. Allocate a request buffer and write UTF-8 JSON into linear memory. Call `morrow_call` with that pointer and length. The result is a JavaScript `BigInt` with the response pointer in the high 32 bits and the byte length in the low 32 bits. A zero allocation pointer or call result indicates allocation failure. Create a fresh memory view after each call because the module can grow its memory. Free both buffers with their original lengths.

## Requests

Every request has an `op`. Source-based operations take the entry module name in `root` and a `sources` object that maps module names to source text. The compiler supplies its bundled standard library automatically.

| Operation | Request fields | Result |
| --- | --- | --- |
| `version` | | Package version, ABI version, and bundled standard library module names. |
| `check` | `root`, `sources` | `schema_json` on success. Compilation errors include structured `diagnostics`, `rendered` text, and `fixes`. |
| `apply_fixes` | `root`, `sources` | Updated root `source` and the number of machine-applicable fixes `applied`. |
| `format` | `source` | Formatted source or diagnostics. |
| `compile` | `root`, `sources` | Program `handle`, bytecode `sha256`, byte size, and `schema`. Each export lists reachable host functions in `may_call`. |
| `run_tests` | `root`, `sources`, optional `fuel`, `memory`, and `depth` | Pass and fail counts and each test's result, counters, and trap if it failed. |
| `start` | `handle`, `export`, optional `args_json` or `args_tagged`, `tagged`, `fuel`, `memory`, `depth`, and `defer_all` | A new `session`, or a trap if the VM cannot start within the budget. |
| `start_step` | The fields of `start`, optional `slice_fuel` | Starts a call and runs its first slice. The reply is that of `step`, plus a `session` if the run hasn't finished. |
| `step` | `session`, optional `slice_fuel` | One of `yielded`, `host_call`, `done`, or `trap`, with fuel and peak memory counters. |
| `provide` | `session`, either `value_json`, `value_tagged`, or a host `error` string, optional `extra_fuel` | Acknowledgement or a terminal trap. |
| `cancel` | `session` | Releases the session. |
| `drop` | `handle` | Releases the program handle. Active sessions retain the program. |
| `replay` | `handle`, `transcript_json` | Verifies the digest, host calls, final outcome, and resource counters against a Morrow transcript. |
| `config_eval` | `root`, `sources`, optional `export` (`main`), `args_json` or `args_tagged`, `fuel`, `memory`, `depth` | Statically enforces purity, evaluates a config export, and returns canonical `json`, `json_pretty`, `yaml`, `toml`, `kdl`, `sha256`, and Draft 2020-12 `json_schema` in one call. |
| `config_diff` | `old_json`, `new_json` | Semantic RFC 6901 JSON Pointer diff and canonical SHA-256 digests between two config snapshots. |
| `reach_diff` | `old_source` or `old_reach_json` (a saved `morrow reach --json` snapshot), `new_source`, optional `libs` (module name to source, shared by both sides), `root` (`main`), and `export` | `widened`, `changed`, the versioned `diff` document, `rendered` text, and `new_reach` (the new snapshot). Compares `(export, extern)` edges by qualified name and canonical structural extern signatures. A static upper bound on reachable externs. |
| `verify_contract` | `contract_json` and either `handle` or `source` with optional `libs` and `root` | `valid` and every violation in `errors`, from the same verifier as `morrow_program_verify_contract_json`. |
| `bench_sandboxes` | Optional `count` | Creates fresh VMs and runs a small function in each. Returns the count, capped at 10,000, and total fuel. |
| `vm_snapshot` | `session` | Freezes a paused session into base64 `MRCK` v1 `checkpoint` bytes. The session keeps running. |
| `vm_restore` | `handle`, `checkpoint`, optional `fuel`, `memory`, `depth` ceilings, `tagged`, and `defer_all` | A new `session` that continues the frozen run, or an error when the bytes are invalid or record higher limits than the ceilings. |
| `profile_run` | `handle` or `root` and `sources`; then `export` with `args_json` or `args_tagged` and limits, or a recorded `transcript_json`; optional `max_steps` (at most 5,000,000) | The deterministic `morrow-profile` v1 `report` (per-function, per-line, and per-stack fuel, allocation, and peak memory), the same report as `profile_json` text, and `attributed_fuel`. Without a transcript, host calls fail, so profile pure exports or replay a recording. |
| `profile_diff` | `base_json`, `head_json`, optional `max_fuel_regression_pct` and `max_memory_regression_pct` (such as `"5"` or `"2.5%"`) | The `diff` document with fuel, memory, and instruction deltas, per-function regressions and improvements, and an `ok` verdict against the budgets. |
| `checkpoint_seal` | `key` (UTF-8 HMAC key), `session` or base64 `checkpoint`, optional `key_id` (`default`), `workflow_id`, and `created_at_ms` | Base64 `MRSE` v1 `sealed` envelope, its size, the 32-byte `tag_hex`, and the authenticated metadata. The host supplies `created_at_ms`; the module never reads a clock. |
| `checkpoint_inspect_sealed` | `sealed` | Unauthenticated `key_id`, `workflow_id`, `created_at_ms`, and sizes, so a host can pick a key before it verifies. |
| `checkpoint_open` | `sealed`, `key`, optional `expected_workflow_id`; with `handle` also the `vm_restore` fields | Checks the HMAC tag and workflow before the VM sees a byte. With `handle`, restores into a new `session` like `vm_restore`; without it, returns the inner `checkpoint`. A wrong key, a flipped bit, or another workflow fails with `rejected before restore: ...`. |
| `interface_from_mcp` | `tools_json` (an MCP `tools/list` result), optional `returns` (`result` or `direct`), `expect`, and `source_name` | The generated `.mr` interface `source` and a `report` of its types, functions, and warnings. Schemas it cannot represent fail with `pointer` and `message`. |
| `replay_regression` | `handle` or `root` and `sources`, `transcript_json`, optional `allow_output_change`, `max_fuel_regression_pct`, `max_memory_regression_pct`, and limit overrides | Replays a recorded run against changed code. Returns the `report` (`pass`, `changed`, or `mismatch`, with fuel and memory deltas), a structured `diff`, the `new_transcript`, and `divergence_text` for the first host call that no longer matches. |

`args_json` accepts a JSON array or a string containing one. Omit it for an export without arguments. `value_json` accepts a string containing the reply's JSON or a non-string JSON value. Use JSON text for integers beyond JavaScript's safe integer range. The bridge decodes values using the export or extern signature. It accepts plain typed JSON and Morrow's tagged host values, including `$record`, `$variant`, and `$map`. A `host_call` returns the qualified `extern_name` and an `args_json` array. The `done` state returns `value_canonical` for display and the host value in `value_json`.

`defer_all` defaults to true. Set it to false to trap on any external call. A session waits after a `host_call` until it receives a valid reply or is cancelled. Traps include structured `trap` data and rendered source context. Completion, a trap, or cancellation releases the session. Invalid requests return `ok: false` with an error message or diagnostics. Test failures and VM traps are successful RPC responses with their own result fields.

## Exact tagged values

Set `tagged: true` or `tagged_values: true` on `start` to receive `args_tagged` on host calls and `value_tagged` on completion. The session remembers this setting across steps. Without the flag, the session returns `args_json` and `value_json`. The bridge validates tagged arguments and host replies against their declared types.

| Morrow type | Tagged JSON |
| --- | --- |
| Unit | `{"$t":"unit"}` |
| Bool, Float, String | `{"$t":"bool","v":true}`, `{"$t":"float","v":3.14}`, `{"$t":"str","v":"text"}` |
| Int | `{"$t":"int","v":"9223372036854775807"}` with a signed decimal string |
| List, Map | `{"$t":"list","v":[item]}`, `{"$t":"map","v":[[key,item]]}` |
| Option, Result | `{"$t":"none"}`, `{"$t":"some","v":item}`, `{"$t":"ok","v":item}`, `{"$t":"err","v":item}` |
| Record, variant | `{"$t":"record","name":"Point","fields":[item]}`, `{"$t":"variant","type":"Choice","name":"Found","payload":[item]}` |

Each `item` or `key` in the table is a tagged value. Set `tagged: true` on `compile` or `check` to also receive a `consts_tagged` array in schema constant order.
