# Morrow v1.4 VM Semantics, Determinism & Resource Limits

## Recursive values

A recursive type can describe finite trees of different heights. The VM charges ordinary heap, fuel and call frames. Internal construction does not consume a call frame per node. Equality, debug output and release walk values without recursive native calls. Sharing a subtree cannot create a reference to an ancestor.

Host conversion and typed JSON count the root as depth zero and each nested value as one more level, including containers. The limit is 32. Excessive input yields `HostTypeMismatch` on import or an error result from typed JSON parsing. Excessive output from a recursive program traps with `CallDepthExceeded` on export, digest or JSON encoding. Raising the function call depth cannot increase the conversion limit. Checkpoint restore still limits heap nesting to 64 and pending host values to 32. Bound external data before constructing native host values.

## 1. Deterministic Value Semantics

### `Int` (`i64`)
- `+`, `-`, `*`, and unary `-` check for overflow and trap with `IntegerOverflow`.
- `/` truncates toward zero. `%` takes the sign of the dividend.
- Division or remainder by `0` traps with `DivisionByZero`.
- `i64::MIN / -1` traps with `IntegerOverflow`; `i64::MIN % -1` evaluates to `0`.

### `Float` (`f64`, finite-only)
- Allowed operations: `+`, `-`, `*`, `/`, unary `-`, `<`, `<=`, `abs`, `floor`, `ceil`, `round`, `trunc`, `sqrt`.
- After every arithmetic operation, builtin, literal parse, or host boundary import:
  - If `!x.is_finite()` (NaN or ±Infinity), trap with `FloatNotFinite` (or reject at host boundary).
  - If `x == 0.0`, normalize `-0.0` to `+0.0` (`0x0000_0000_0000_0000`).
- Every float value has a single canonical bit representation. `==` is reflexive and `<` is a strict total order.
- `Float.to_int()` truncates toward zero and traps with `IntegerOverflow` if out of `i64` range (`< -9223372036854775808.0` or `>= 9223372036854775808.0`).
- Formatting (`ToDisplay` / `Float.to_string()`): shortest round-trip decimal representation; integer-valued floats always include `.0` (for example `1.0`, `0.0`).
- Ports must disable FMA contraction (`-ffp-contract=off` in C/Zig).

### `Map<K, V>`
- Keys are restricted to `Int` (numeric order) or `String` (unsigned UTF-8 byte order).
- Stored as a flat sorted vector of `(key, value)` pairs; lookup uses binary search.
- Equal maps always iterate and export in the exact same order regardless of insertion history.

### `String`
- Immutable valid UTF-8 byte sequence (embedded NUL permitted).
- Ordering (`<`, `<=`) and equality compare unsigned bytes.
- `byte_len()` returns byte length; `char_len()` counts Unicode scalar values.
- `slice(lo, hi)` takes byte offsets and returns `None` if `lo < 0`, `hi < lo`, `hi > byte_len`, or either offset is not a UTF-8 char boundary.
- `trim()`, `to_ascii_lower()` and `to_ascii_upper()` operate on ASCII only.
- [Unicode case conversion](types.md#string-case-conversion) uses the mappings stored in the program image. Each call consumes one extra frame and pays the normal instruction, scan and allocation costs. For ASCII input, uppercase and lowercase use the ASCII builtins after a scalar count. Otherwise, and for all toggles, the helper splits the string into scalars, looks up mappings and joins the results. Temporary lists and strings count toward peak memory. The final join charges for the actual UTF-8 output length, including expansions.

### Bounded Formatting (`Format.debug` & `Format.spec`)
- `Format.debug` (`{x:?}`, builtin `65`) renders any value deterministically without truncation using an iterative two-pass traversal (no native recursion). Pass 1 walks the value graph, charges per-node and string-scan fuel, and checks the exact resulting logical string bytes against `limits.memory_bytes` before allocating output memory. Pass 2 writes the string into the pre-sized buffer.
- `Format.spec` (`{x:spec}`, builtin `66`) formats `Int`, `Float`, `Bool`, and `String` under a validated `PackedFormatSpec` (`width <= 256`, `precision <= 256`). Fuel and output logical bytes are charged before allocating the formatted string. Invalid packed bits trap with `BadBytecode`.

## 2. Reference-Counted Copy-On-Write Arena

Every runtime `Value` is a 16-byte `Copy` tagged value:
- Inline scalars: `Unit`, `Bool(bool)`, `Int(i64)`, `Float(f64)`, `ConstStr(u32)` (index into immutable program string pool; 0 run memory), `EmptyVariant { type_id, variant_idx }` (0 run memory).
- Heap handle: `HeapRef(u32)` indexing an arena slot with an explicit `rc: u32` and `HeapObject`:
  - `String(String)`
  - `List(Vec<Value>)`
  - `Map(Vec<(Value, Value)>)` (sorted)
  - `Record { type_id: u16, fields: Vec<Value> }`
  - `Variant { type_id: u16, variant_idx: u8, fields: Vec<Value> }`

Ownership rules:
- `Load` and `Dup` increment `rc`.
- `Take` moves a local onto the stack and writes `Unit` into the local without changing `rc`.
- `Store` writes the top of stack into a local and decrements the overwritten local's `rc`.
- Mutating opcodes (`FieldSet`, `FieldTake`, `ListSet`, `ListTake`, `ListPush`, `ListPop`, `MapInsert`, `MapTake`, `MapRemove`) mutate in place when `rc == 1`, or shallow-copy into a newly allocated slot (`rc = 1`, retaining children) when `rc > 1`.
- When `rc` drops to `0`, the object's logical bytes are credited back, children are released iteratively (no native recursion), and the slot returns to the arena free list.
- **Invariant:** After every completed or trapped run, the VM releases all remaining frame/stack values so `heap.live_objects() == 0` and `heap.live_bytes() == 0`.

## 3. Logical Memory Accounting (Version 1)

Memory limits are enforced against deterministic logical byte sizes (`u64`), independent of host allocator metadata or pointer width:

| Entity | Logical Bytes |
| --- | --- |
| Scalar, `ConstStr`, payload-free variant | `0` |
| Runtime `String` | `16 + byte_len` |
| `List` | `16 + 16 * len` |
| `Map` | `16 + 40 * len` |
| `Record` or payload-bearing `Variant` | `16 + 16 * field_count` |
| Call frame | `32 + 16 * (local_count + max_stack)` |

- **Charge before allocate:** Before any allocation or collection growth, if `live_bytes + delta > limits.memory_bytes`, trap with `OutOfMemory` immediately without mutating state.
- Within an instruction, new output objects are charged before input objects are released, making `mem_peak` deterministic across all ports.
- Entry arguments are imported and charged when the call starts; the root frame stays charged until return.

## 4. Fuel Schedule (Version 1)

Fuel is a `u64` budget per invocation. Every operation charges fuel **before** performing work. If `fuel_used + cost > limits.fuel`, the VM sets `fuel_used = limits.fuel` and traps with `OutOfFuel`.

Helper functions:
- `alloc_fuel(bytes) = ceil(bytes / 64)` (minimum 1 when `bytes > 0`, 0 when `bytes == 0`)
- `work_fuel(bytes) = ceil(bytes / 64)` (minimum 1 when `bytes > 0`, 0 when `bytes == 0`)
- `log2_ceil(n) = if n <= 1 { 1 } else { 64 - (n - 1).leading_zeros() }`

| Operation | Fuel Cost |
| --- | --- |
| Every dispatched instruction (base) | `1` |
| Any heap allocation or COW shallow copy of size `S` | `+ alloc_fuel(S)` |
| `Call` | `+ alloc_fuel(frame_bytes)` |
| `Concat(n)` | `+ alloc_fuel(result_bytes)` |
| `Eq` (structural) | `+ 1` per node visited + `work_fuel(min(len_a, len_b))` per string pair (never short-circuits on pointer identity) |
| `LtS`, `LeS` | `+ work_fuel(min(len_a, len_b))` |
| `MapGet`, `MapTake` | `+ log2_ceil(len) * key_cost` (`1` for `Int`, `1 + work_fuel(key_bytes)` for `String`) |
| `MapInsert`, `MapRemove` | `+ lookup_cost + ceil(len / 4)` |
| `CallHost` | `+ 1 + work_fuel(args_logical_bytes)` before call, plus any fuel charged by host via `HostCtx::charge_fuel`, plus `1 + work_fuel(result_logical_bytes)` on return |
| Builtins (`String`, `List`, `Map`, `Regex`, `Format`, etc.) | Exact deterministic formulas defined in `morrow_core::costs` and `format_builtin.rs` (single source of truth) |

## 5. Trap Model

Traps are terminal and uncatchable. Every `Trap` carries:
- `kind: TrapKind` (stable `u32` code shared with `morrow.h`):
  - `1 = OutOfFuel`
  - `2 = OutOfMemory`
  - `3 = CallDepthExceeded`
  - `4 = IntegerOverflow`
  - `5 = DivisionByZero`
  - `6 = FloatNotFinite`
  - `7 = IndexOutOfBounds`
  - `8 = KeyNotFound`
  - `9 = HostError`
  - `10 = HostTypeMismatch`
  - `11 = BadBytecode`
  - `12 = AssertionFailed`
- `message: String`
- `frames: Vec<TrapFrame>` (innermost to outermost, capped at 32 frames, plus `omitted_frames: u32`)
- `stats: RunStats { fuel_used, mem_peak }`

## 6. Stepped Execution & Deferred Host Calls

`Vm::start`, `Vm::resume(program, host, slice_fuel)`, `Vm::provide(program, reply, host_fuel)`, and `Vm::cancel` expose the VM as an explicit state machine:

- `Step::Done(Outcome)`: run completed cleanly; arena live count is `0`.
- `Step::Yielded`: soft fuel slice reached between instructions; run remains suspended and can be resumed or cancelled.
- `Step::HostCall(PendingCall)`: an `extern fn` returned `HostReply::Pending`; the host supplies the answer asynchronously via `Vm::provide` or cancels the run via `Vm::cancel`.
- **Slicing invariance:** Executing any program with any positive `slice_fuel` (down to `1`) and any mix of synchronous and deferred host replies yields bit-for-bit identical output, trap, `fuel_used`, and `mem_peak`.
- **`Vm::call_site()`:** Returns `(func_idx, pc)` of the instruction the active run is executing, or `None` when the VM is idle. After `Step::HostCall` it names the `CallHost` that produced the pending call, so a host can map a deferred call back to its source location through the program's `DEBUG` section, and impact analysis can match calls across program versions. It charges no fuel and changes no state.

## 7. Execution Checkpoints (`MRCK` v1)

A suspended run (after `Vm::start`, `Step::Yielded`, or `Step::HostCall`) can be frozen into an `MRCK` checkpoint with `Vm::snapshot(program, pending)` and thawed with `Vm::restore(program, bytes, max_limits)` in another process, on another architecture, or in WASM. Continuing a restored run is bit-for-bit identical to continuing the original: same output or trap, `fuel_used`, and `mem_peak`. The feature sits behind the `snapshot` cargo feature of `morrow-vm` (on by default in `morrow`).

### Layout

All integers are fixed-width little-endian. A checkpoint is exactly `total_len` bytes.

| Section | Contents |
|---|---|
| header (48 bytes) | `"MRCK"`, `u16` format `1`, `u16` fuel schedule version, `u16` builtin table version, `u16` flags (bit 0: a host call is pending; other bits must be 0), `u32` total_len, `[u8; 32]` SHA-256 of the canonical `MRBC` encoding of the program |
| state | `u64` fuel_limit, `u64` fuel_used, `u64` mem_limit, `u64` mem_peak, `u32` call_depth_limit, `u32` export function index |
| frames | `u32` count, then per frame from the root: `u32` func_idx, `u32` pc, `u32` operand stack length |
| heap | `u32` count, then each live object; object `i` refers only to objects `j < i` |
| values | per frame from the root: the function's `local_count` locals, then its operand stack values bottom first |
| pending | only when flags bit 0 is set: `u32` extern_idx, `u32` argc, then argc typed host values |

A **value** is a `u8` tag and its payload: `0` Unit, `1` Bool (`u8` 0 or 1), `2` Int (`i64`), `3` Float (`f64` bits), `4` program string (`u32` string index), `5` payload-free variant (`u16` type id, `u8` variant index), `6` heap reference (`u32` object index).

A **heap object** is a `u8` tag and its payload: `0` String (`u32` byte length, UTF-8), `1` List (`u32` length, values), `2` Map (`u32` entry count, key then value per entry), `3` Record (`u16` type id, `u32` field count, values), `4` Variant (`u16` type id, `u8` variant index, `u32` field count, values). Writers emit objects in post-order of a depth-first walk from the frames' locals and stacks, so the encoding of a given state is canonical.

A **pending argument** is a `u8` kind tag that must match the extern's declared parameter type, then: `0` Unit, `1` Bool (`u8`), `2` Int (`i64`), `3` Float (`f64` bits), `4` String (`u32` length, bytes), `5` List (`u32` length, items), `6` Map (`u32` entries, each key as `i64` or `u32` length plus bytes, then the value), `7` Record (`u32` field count, fields), `8` Variant (`u8` variant index, `u32` field count, fields). Type and variant names come from the program, not the checkpoint.

Reference counts, free lists, and derived frame fields are not stored; restore recomputes them.

### Restore validation

Restore treats the bytes as hostile and validates everything before touching the VM. On any error the VM is left unchanged and a `CheckpointError` is returned (`MORROW_ERR_CHECKPOINT` over the C ABI). It rejects:

- wrong magic, format, fuel schedule, or builtin table version; unknown flags; a `total_len` that differs from the input length; a program digest that differs from the program it is restored over; truncated input or trailing bytes;
- recorded limits above the host's `max_limits` ceilings or the hard maximums (rejected, never clamped), `fuel_used` above `fuel_limit`, `mem_peak` above `mem_limit`, more frames than `call_depth_limit`, and an export index that is not an export;
- frames that do not form a real call chain: the root frame must run the export; every caller (and a frame waiting on a host call) must sit just after a `Call` of the next frame's function (or `CallHost` of the pending extern) at a pc the verifier reached, with exactly the verifier's stack height there minus the call's arguments; a yielded top frame must hold exactly the verifier's height at its pc;
- heap graphs with forward or self references (cycles), dangling or unreachable objects, nesting deeper than 64, invalid UTF-8, non-finite floats or `-0.0`, map keys that are not all `Int` or all `String` or not strictly ascending, records and variants that do not match their nominal type, and heap variants without a payload;
- logical memory above `mem_limit` or above the recorded `mem_peak`, charged before each allocation;
- a pending section whose extern is not the one called at the top frame's call site, whose argument count differs, or whose arguments do not match the declared parameter types.

`MRCK` v1 validates structural integrity, program digest, and limits, but cannot tell a forged well-formed state from a genuine one. Hosts that store or transmit checkpoints across untrusted boundaries should wrap them in `MRSE` v1 (Section 8). Host state is not part of a checkpoint: hosts restore their own state and re-bind their functions.

## 8. Sealed Execution Checkpoints (`MRSE` v1)

`MRSE` v1 is a versioned, HMAC-SHA256 authenticated binary envelope around an unchanged `MRCK` v1 checkpoint (`morrow::sealed`, C ABI `morrow_checkpoint_seal` / `morrow_checkpoint_inspect_sealed` / `morrow_checkpoint_open`, and CLI `--seal-key` / `--seal-key-env` / `--seal-key-id` / `--seal-workflow`).

### Layout

All integers are fixed-width little-endian. Minimum length is 56 bytes (empty metadata and empty payload).

| Field | Size | Description |
| --- | --- | --- |
| `magic` | 4 | ASCII `"MRSE"` |
| `version` | 2 | `u16` format version (`1`) |
| `flags` | 2 | `u16` reserved flags (must be `0`) |
| `key_id_len` | 2 | `u16` UTF-8 byte length of `key_id` |
| `key_id` | `key_id_len` | UTF-8 key identifier for host key rotation |
| `workflow_id_len` | 2 | `u16` UTF-8 byte length of `workflow_id` |
| `workflow_id` | `workflow_id_len` | UTF-8 workflow or run identifier bound into the MAC |
| `created_at_ms` | 8 | `u64` caller-supplied timestamp in milliseconds |
| `payload_len` | 4 | `u32` byte length of `payload` |
| `payload` | `payload_len` | Unchanged `MRCK` v1 checkpoint bytes |
| `tag` | 32 | HMAC-SHA256 over all preceding bytes (header + metadata + payload) |

### Verification & Responsibilities

- **Header inspection:** Hosts may inspect `key_id`, `workflow_id`, and `created_at_ms` before verification so they can look up the matching key during rotation. Inspection parses bounds and UTF-8 only; it does not authenticate the envelope.
- **Authenticate before restore:** `open_sealed_checkpoint` / `restore_sealed` verifies exact length (no truncation or trailing bytes), rejects empty keys and non-zero flags, checks the HMAC-SHA256 tag in constant time over the entire envelope prefix, and checks any expected `workflow_id` before passing `payload` to `MRCK` restore. A failed check leaves the VM untouched.
- **Sans-I/O timestamp:** `created_at_ms` is always supplied by the host; Morrow never reads a wall clock inside its core library or VM.
- **Host responsibilities:** Hosts remain responsible for key generation, secret storage, key rotation, replay protection (for example single-use nonces or monotonic sequence tracking), and external side-effect deduplication.

## 9. Schedule Stability

- Fuel schedule version `1` (Section 4) and logical memory accounting version `1` (Section 3) are frozen for all of v1.x. Every v1.x VM charges the same fuel and the same logical bytes, in the same order, for the same image, arguments, limits, and host replies.
- The `fuel_schedule_version` field in the `MRBC` and `MRCK` headers names the schedule. A future schedule would use a new version number, and a v1.x VM rejects images and checkpoints that name a schedule it does not implement.
- Performance work must keep these numbers. For example, the VM's guarded fast paths (fused loops and scalar leaf calls) charge exactly what the plain interpreter would charge, and the deterministic simulation tests run both side by side and require identical results, fuel, and memory.
- `Limits` values are inputs, not part of the schedule. A host may change its own fuel and memory budgets at any time.

## 10. External Observation

Debuggers, Morrow Replay, the profiler, and branch coverage all observe a run from outside the interpreter loop. The loop itself has no hooks, counters, or tracing branches, so a run that nobody observes pays nothing for these tools. Observed runs are exact because of slicing invariance (Section 6): stepping one instruction at a time gives the same value or trap, `fuel_used`, and `mem_peak` as a blocking call.

| Tool | How it observes | What it reads |
| --- | --- | --- |
| `DebugSession` (`morrow::debug`, CLI `morrow debug`, DAP) | Re-executes one recorded run with `Vm::resume(.., 1)`, indexes every stop by `fuel_used`, and keeps periodic in-memory checkpoints for reverse steps. | `Vm::inspect` (frames and values), `Vm::position`, fuel and live memory. |
| `ReplaySession` (`morrow::replay`, Morrow Replay) | Holds timelines built from `DebugSession`s. A fork re-executes from the nearest checkpoint and answers host calls from the parent recording or from the caller. It never calls a live host. | Same as `DebugSession`, plus `Vm::call_site()` for host-call matching. |
| Profiler (`morrow::profile`, `morrow profile`) | Steps a direct call or a recorded transcript one instruction at a time and keeps a shadow call stack. | Fuel and live memory after every instruction, `Vm::position`. |
| Branch coverage (`morrow::explore`, `morrow explore`) | Steps a pure export one instruction at a time and records which way each conditional jump went. | `Vm::position` plus the `DebugSidecar` `branches` table. |

- `Vm::inspect` reads the VM through a shared reference: it charges no fuel, changes no reference counts, and allocates nothing in the run's arena. Its output is bounded by a node budget and a depth limit, so a hostile or huge heap cannot exhaust the observer.
- `Vm::inspect` and postmortem trap capture are behind the `inspect` cargo feature of `morrow-vm` (off by default). Postmortem capture also has to be switched on per VM; when it is on, a trapping run records its state before unwinding, which costs work on the trap path only.
- When an observed run diverges from its recording (for example a host call with different arguments), the tool stops and reports the divergence instead of inventing a reply.
