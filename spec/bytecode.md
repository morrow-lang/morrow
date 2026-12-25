# Morrow v1.6 Bytecode Format & ISA

## 1. Instruction Encoding

Every instruction is a fixed 32-bit unsigned integer (`u32`), stored little-endian in `.mrb` images:

- Bits `0..8`: `opcode: u8`
- Bits `8..32`: `operand: u32` (`0..=0x00FF_FFFF`)

Jump targets are instruction indices (`0..func.code_len`) within the current function, preventing mid-instruction jumps.

## 2. Opcode Table

Reserved type IDs for built-in sum types:
- `TypeId(0)` = `Option`: variant `0` = `None` (arity 0), variant `1` = `Some` (arity 1).
- `TypeId(1)` = `Result`: variant `0` = `Ok` (arity 1), variant `1` = `Err` (arity 1).
- User nominal types start at `TypeId(2)`.

For `MakeVariant`, `operand = (type_id << 8) | variant_idx` (`type_id: u16`, `variant_idx: u8`).

| Hex | Name | Operand | Stack Effect (`before -> after`) | Semantics |
| --- | --- | --- | --- | --- |
| `0x00` | `Nop` | `0` | `->` | No operation. |
| `0x01` | `Unit` | `0` | `-> ()` | Push `Unit`. |
| `0x02` | `True` | `0` | `-> true` | Push `true`. |
| `0x03` | `False` | `0` | `-> false` | Push `false`. |
| `0x04` | `Const` | `const_idx` | `-> val` | Push `Int`, `Float`, or `ConstStr` (zero run memory). |
| `0x05` | `Pop` | `0` | `v ->` | Pop and release `v`. |
| `0x06` | `Dup` | `0` | `v -> v, v` | Retain and duplicate top of stack. |
| `0x07` | `Load` | `slot` | `-> v` | Retain local `slot` and push copy. |
| `0x08` | `Store` | `slot` | `v ->` | Move `v` into local `slot`, releasing previous value. |
| `0x09` | `Take` | `slot` | `-> v` | Move local `slot` onto stack, writing `Unit` to `slot` (RC unchanged). |
| `0x10` | `Jump` | `target_pc` | `->` | Set `pc = target_pc`. |
| `0x11` | `JumpIfFalse` | `target_pc` | `b ->` | Pop `Bool`; if `false`, `pc = target_pc`. |
| `0x12` | `JumpIfTrue` | `target_pc` | `b ->` | Pop `Bool`; if `true`, `pc = target_pc`. |
| `0x13` | `Call` | `func_idx` | `a0..aN -> r` | Call internal function `func_idx`. |
| `0x14` | `CallHost` | `extern_idx` | `a0..aN -> r` | Marshal args to host, invoke extern, marshal result. |
| `0x15` | `Builtin` | `builtin_id` | `a0..aN -> r` | Invoke fixed builtin from versioned table. |
| `0x16` | `Ret` | `0` | `r ->` | Release frame locals and return `r` to caller. |
| `0x17` | `Trap` | `trap_code` | `->` | Immediately trap with `TrapKind(trap_code)`. |
| `0x20` | `AddI` | `0` | `a, b -> r` | Checked `i64` add (`IntegerOverflow`). |
| `0x21` | `SubI` | `0` | `a, b -> r` | Checked `i64` sub (`IntegerOverflow`). |
| `0x22` | `MulI` | `0` | `a, b -> r` | Checked `i64` mul (`IntegerOverflow`). |
| `0x23` | `DivI` | `0` | `a, b -> r` | Truncating `i64` div (`DivisionByZero`, `IntegerOverflow` on `MIN / -1`). |
| `0x24` | `RemI` | `0` | `a, b -> r` | `i64` rem (`DivisionByZero`, `MIN % -1 == 0`). |
| `0x25` | `NegI` | `0` | `a -> r` | Checked `i64` negate (`IntegerOverflow` on `MIN`). |
| `0x26` | `LtI` | `0` | `a, b -> bool` | `a < b`. |
| `0x27` | `LeI` | `0` | `a, b -> bool` | `a <= b`. |
| `0x2A` | `AddF` | `0` | `a, b -> r` | Finite `f64` add (`FloatNotFinite`, `-0.0 -> +0.0`). |
| `0x2B` | `SubF` | `0` | `a, b -> r` | Finite `f64` sub. |
| `0x2C` | `MulF` | `0` | `a, b -> r` | Finite `f64` mul. |
| `0x2D` | `DivF` | `0` | `a, b -> r` | Finite `f64` div (div by `0.0` produces Inf -> `FloatNotFinite`). |
| `0x2E` | `NegF` | `0` | `a -> r` | Finite `f64` negate (`-0.0 -> +0.0`). |
| `0x2F` | `LtF` | `0` | `a, b -> bool` | `a < b`. |
| `0x30` | `LeF` | `0` | `a, b -> bool` | `a <= b`. |
| `0x32` | `Not` | `0` | `b -> !b` | Boolean negation. |
| `0x33` | `Eq` | `0` | `a, b -> bool` | Structural deep equality; releases `a` and `b`. |
| `0x34` | `LtS` | `0` | `a, b -> bool` | Unsigned UTF-8 byte-wise `a < b`; releases `a`, `b`. |
| `0x35` | `LeS` | `0` | `a, b -> bool` | Unsigned UTF-8 byte-wise `a <= b`; releases `a`, `b`. |
| `0x36` | `Concat` | `count` | `s0..sN -> s` | Pop `count` strings, concatenate into new string. |
| `0x37` | `ToDisplay` | `0` | `v -> s` | Format `Int`, `Float`, `Bool`, or pass through `String`. |
| `0x40` | `MakeRecord` | `type_id` | `f0..fN -> rec` | Allocate record of `type_id` from `N` fields. |
| `0x41` | `FieldGet` | `field_idx` | `rec -> val` | Retain `rec.fields[field_idx]`, release `rec`, push value. |
| `0x42` | `FieldSet` | `field_idx` | `rec, val -> rec'` | COW set `field_idx` to `val`, push updated record. |
| `0x43` | `FieldTake` | `field_idx` | `rec -> rec', val` | COW swap `field_idx` with `Unit`, push `rec'` then `val`. |
| `0x44` | `MakeVariant` | `(ty<<8)\|v` | `p0..pN -> var` | Construct enum variant (`N` from type table). |
| `0x45` | `IsVariant` | `variant_idx` | `var -> var, bool` | Peek enum on stack, push `tag == variant_idx`. |
| `0x46` | `VariantGet` | `field_idx` | `var -> var, val` | Peek enum on stack, retain payload `field_idx` and push. |
| `0x50` | `MakeList` | `count` | `e0..eN -> list` | Allocate list of `count` elements. |
| `0x51` | `ListLen` | `0` | `list -> len` | Release `list`, push `Int` length. |
| `0x52` | `ListGet` | `0` | `list, idx -> val` | Bounds-checked retain `list[idx]`, release `list` (`IndexOutOfBounds`). |
| `0x53` | `ListSet` | `0` | `list, idx, val -> list'` | COW set `list[idx] = val` (`IndexOutOfBounds`). |
| `0x54` | `ListTake` | `0` | `list, idx -> list', val` | COW swap `list[idx]` with `Unit`, push `list'` then `val`. |
| `0x55` | `ListPush` | `0` | `list, val -> list'` | COW append `val` to `list`. |
| `0x56` | `ListPop` | `0` | `list -> list', opt` | COW pop last element; pushes updated `list'` then `Option<T>`. |
| `0x60` | `MakeMap` | `pair_count` | `k0,v0.. -> map` | Build sorted map from `pair_count` pairs (later key wins). |
| `0x61` | `MapLen` | `0` | `map -> len` | Release `map`, push `Int` length. |
| `0x62` | `MapGet` | `0` | `map, key -> val` | Binary search `key`, retain value, release `map` (`KeyNotFound`). |
| `0x63` | `MapInsert` | `0` | `map, key, val -> map'` | COW sorted insert/replace. |
| `0x64` | `MapTake` | `0` | `map, key -> map', val` | COW swap entry value with `Unit`, push `map'` then `val` (`KeyNotFound`). |
| `0x65` | `MapRemove` | `0` | `map, key -> map', opt` | COW remove `key`; pushes updated `map'` then `Option<V>`. |
| `0x66` | `MapEntryAt` | `0` | `map, idx -> key, val` | Retain key and value at sorted index `idx`, release `map` (`IndexOutOfBounds`). |
| `0x70` | `AssertEq` | `0` | `a, b ->` | Structural deep equality; traps `AssertionFailed` (12) if `a != b`. |
| `0x71` | `JsonDecode` | `type_ref_idx` | `str -> Result<T, String>` | Strict RFC 8259 decode into `type_refs[idx]`. |
| `0x72` | `JsonEncode` | `type_ref_idx` | `val -> str` | Canonical compact JSON encode of `type_refs[idx]`. |

`>` compiles as `Le` + `Not`; `>=` compiles as `Lt` + `Not`; `!=` compiles as `Eq` + `Not`. Because floats are finite-only, these identities are exact for `Int`, `Float`, and `String`.

## 3. Builtin ID Table (Versions 2 and 3)

Builtins `0..=58` belong to builtin table version `2`. Builtins `59..=66` require builtin table version `3` (and therefore `MRBC` format version `3`).

| ID | Name | Arity | Table | ID | Name | Arity | Table |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `0` | `IntToString` | 1 | v2 | `34` | `ListJoin` | 2 | v2 |
| `1` | `IntToFloat` | 1 | v2 | `35` | `MapIsEmpty` | 1 | v2 |
| `2` | `IntAbs` | 1 | v2 | `36` | `MapGetOpt` | 2 | v2 |
| `3` | `IntMin` | 2 | v2 | `37` | `MapContainsKey` | 2 | v2 |
| `4` | `IntMax` | 2 | v2 | `38` | `MapKeys` | 1 | v2 |
| `5` | `FloatToString` | 1 | v2 | `39` | `MapValues` | 1 | v2 |
| `6` | `FloatToInt` | 1 | v2 | `40` | `OptionIsSome` | 1 | v2 |
| `7` | `FloatAbs` | 1 | v2 | `41` | `OptionIsNone` | 1 | v2 |
| `8` | `FloatFloor` | 1 | v2 | `42` | `OptionUnwrapOr` | 2 | v2 |
| `9` | `FloatCeil` | 1 | v2 | `43` | `ResultIsOk` | 1 | v2 |
| `10` | `FloatRound` | 1 | v2 | `44` | `ResultIsErr` | 1 | v2 |
| `11` | `FloatTrunc` | 1 | v2 | `45` | `ResultUnwrapOr` | 2 | v2 |
| `12` | `FloatSqrt` | 1 | v2 | `46` | `ListSort` | 1 | v2 |
| `13` | `BoolToString` | 1 | v2 | `47` | `ListSortByKeys` | 2 | v2 |
| `14` | `StringByteLen` | 1 | v2 | `48` | `ListFirst` | 1 | v2 |
| `15` | `StringCharLen` | 1 | v2 | `49` | `ListLast` | 1 | v2 |
| `16` | `StringIsEmpty` | 1 | v2 | `50` | `StringStripPrefix` | 2 | v2 |
| `17` | `StringStartsWith` | 2 | v2 | `51` | `StringStripSuffix` | 2 | v2 |
| `18` | `StringEndsWith` | 2 | v2 | `52` | `StringFind` | 2 | v2 |
| `19` | `StringContains` | 2 | v2 | `53` | `StringLines` | 1 | v2 |
| `20` | `StringSlice` | 3 | v2 | `54` | `StringMatchesGlob` | 2 | v2 |
| `21` | `StringSplit` | 2 | v2 | `55` | `StringSha256` | 1 | v2 |
| `22` | `StringTrim` | 1 | v2 | `56` | `StringBytes` | 1 | v2 |
| `23` | `StringToAsciiLower` | 1 | v2 | `57` | `StringChars` | 1 | v2 |
| `24` | `StringToAsciiUpper` | 1 | v2 | `58` | `ListToUtf8` | 1 | v2 |
| `25` | `StringReplace` | 3 | v2 | `59` | `RegexIsMatch` | 2 | v3 |
| `26` | `StringParseInt` | 1 | v2 | `60` | `RegexFind` | 3 | v3 |
| `27` | `StringParseFloat` | 1 | v2 | `61` | `ListSha256` | 1 | v3 |
| `28` | `ListIsEmpty` | 1 | v2 | `62` | `ListUnique` | 1 | v3 |
| `29` | `ListGetOpt` | 2 | v2 | `63` | `ListChunk` | 2 | v3 |
| `30` | `ListSlice` | 3 | v2 | `64` | `MapMerge` | 2 | v3 |
| `31` | `ListConcat` | 2 | v2 | `65` | `FormatDebug` | 1 | v3 |
| `32` | `ListContains` | 2 | v2 | `66` | `FormatSpec` | 2 | v3 |
| `33` | `ListReverse` | 1 | v2 | | | | |

### `PackedFormatSpec` Encoding (`FormatSpec`, ID `66`)

`FormatSpec` pops `(value, packed_spec_int)` where `packed_spec_int` is a non-negative `i64` constant encoding:

- Bits `0..=1`: `align` (`0` = default, `1` = left `<`, `2` = right `>`, `3` = center `^`)
- Bit `2`: `zero_pad` (`0` or `1`; must be `0` when `align != 0`)
- Bits `3..=5`: `radix` (`0` = dec, `1` = lower hex `x`, `2` = upper hex `X`, `3` = bin `b`, `4` = oct `o`)
- Bit `6`: `has_precision` (`0` or `1`)
- Bits `8..=16`: `width` (`0..=256`)
- Bits `20..=28`: `precision` (`0..=256`; must be `0` when `has_precision == 0`)
- All other bits must be `0`.

## 4. `MRBC` Binary Image Format (Versions 2 and 3)

`encode` writes the lowest `(format_version, builtin_table_version)` that can represent a program:

- **Format v2 (9 sections):** used when `pub_consts` is empty and no builtin with ID `>= 59` is called (byte-for-byte compatible with Morrow v0.2).
- **Format v3 (10 sections):** used when the program declares root `pub const` values or calls any v3 builtin (`59..=66`). `builtin_table_version` is `3` only when a v3 builtin is actually called; otherwise it remains `2`.
- `decode` accepts both v2 and v3 and rejects headers claiming a higher version than the program requires, so `encode(decode(bytes)) == bytes`.

Little-endian binary layout:

- **Header (20 bytes):**
  - Magic: `[b'M', b'R', b'B', b'C']`
  - `format_version: u16` (`2` or `3`)
  - `fuel_schedule_version: u16` (`1`)
  - `builtin_table_version: u16` (`2` or `3`)
  - `flags: u16` (`0`)
  - `total_len: u32` (must equal exact input byte slice length; max 4 MiB)
  - `section_count: u32` (`9` for v2, `10` for v3)
- **Sections (fixed order):**
  1. `STRINGS`: `u32` count, followed by `(u32 byte_len, UTF-8 bytes)` entries.
  2. `CONSTS`: `u32` count, followed by tagged entries (`0 = Int(i64)`, `1 = Float(f64 bits, finite & non-negative zero)`, `2 = String(u32 str_idx)`).
  3. `TYPES`: `u32` count of user nominal types (starting at `TypeId(2)`), each encoded as Record (`0`, name, fields) or Enum (`1`, name, variants).
  4. `EXTERNS`: `u32` count of `(qualified_name, param_types, return_type)`.
  5. `FUNCS`: `u32` count of `(name, is_export, param_types, return_type, local_count, max_stack, code_start, code_len)`.
  6. `CODE`: `u32` word count, followed by `u32` instructions.
  7. `DEBUG`: `u32` source name count + names, followed by `u32` entry count of `(func_idx, pc, source_id, byte_start, byte_end, line, col)`.
  8. `TYPEREFS`: `u32` count of `TypeRef` descriptors referenced by `JsonDecode` / `JsonEncode`.
  9. `TESTS`: `u32` count of `(name, func_idx, mocks: [(extern_idx, mock_func_idx)])` (empty in production builds).
  10. `PUBLIC_CONSTS` (v3 only): `u32` count, then per entry `(u32 name_len, UTF-8 name, u8 tag, payload)` where tag is `0` Unit, `1` Bool (`u8` 0/1), `2` Int (`i64`), `3` Float (`f64` bits), `4` String (`u32` string index), or `5` `List<String>` (`u32` length, then `u32` string indices).

## 5. Canonical Lowering & Load-Time Verification

- **Deterministic lowering:** Fuel and peak logical memory are observable, so lowering is fixed and canonical. Static `impl` methods, record field puns, irrefutable `let` destructuring, ASCII byte literals, selective imports, named combinator function references, monomorphized generic functions, refined types, `requires` / `ensures` contracts, and `assume` all lower to the existing instruction set with no new opcodes and no new trap kinds.
- `String.to_uppercase()`, `String.to_lowercase()` and `String.toggle_case()` each lower to a `Call` to one private function per reachable method. The compiler embeds its Unicode tables as string constants. All three functions use only v2 instructions and builtins. The caller retains the method's source span. The private functions contribute no user source locations or coverage branches.
- **Contract and refinement checks:** Each runtime check (listed in [types.md](types.md) Section 8) lowers to `<predicate>; JumpIfTrue ok; Trap 12 (AssertionFailed); ok:`, with the debug location set to the clause's source span. A function with `ensures` clauses stores every return value (tail, `return`, `?`) into one result slot with `Store`, jumps to a shared epilogue that runs the clauses, then `Take`s the slot and ends in the function's only `Ret`. A checked extern call evaluates its arguments into temporaries, runs the refinement and `requires` checks, emits `CallHost`, then runs the result refinement and `ensures` checks. `R.of(x)` evaluates the predicate over a temporary and produces `Some(x)` or `None` with ordinary branches. A test that calls `assume(cond)` lowers each call to `if !cond { return false }` and returns `true` after its last statement. Functions and tests without these features lower exactly as before, so their `MRBC` bytes do not change.
- **COW local mutation:** `xs.push(v)` lowers to `Take xs; <v>; ListPush; Store xs`. Nested `a.b[i] = v` uses `Take a; FieldTake b; <i>; <v>; ListSet; FieldSet b; Store a`.
- **Direct list slice loops.** In `for x in xs.slice(lo, hi)`, the compiler evaluates the receiver and bounds once in source order. It retains the original list snapshot and visits only the clamped half-open interval. Indexed loops expose a zero-based index relative to the slice. Empty and inverted ranges have no iterations. The loop uses existing integer and list instructions and allocates no slice. Mutating the original list can still copy it. A slice used as a value retains normal allocation semantics. Recompilation can change fuel and peak memory.
- **Loops:** `for x in list` evaluates `list` into a hidden local snapshot, loops `idx = 0..len` via `Load snap; Load idx; ListGet`. `for k, v in map` uses `MapEntryAt`. `for i in lo..hi` evaluates `lo` and `hi` once.
- **Verification on load (`decode` / `validate`):**
  1. Checks magic, minimal required versions, exact total length, hard caps (4 MiB image, 4,096 locals+stack per frame, type depth <= 32, a finite base case for each cyclic record or enum as defined in [types.md](types.md#type-graph-constraints)).
  2. Checks every UTF-8 string, finite normalized float constant, and table index bound.
  3. Verifies every function's jump targets, fallthrough termination (`Ret` or `Trap`), builtin table version compatibility, and abstract stack-height consistency at every PC and control-flow join (zero underflow, never exceeds `max_stack`).
  4. Only validated images produce a `Program`.
- **What verification does not check:** The verifier knows nothing about refinements, contracts, or capability ceilings in the source. It guarantees memory safety, stack discipline, and bounded execution, not that a program contains the checks its source declared. See [compatibility.md](compatibility.md) for the host's side of that boundary.

## 6. v1.0 Compatibility Freeze

- **Frozen formats:** `MRBC` format versions `2` and `3`, fuel schedule version `1`, and builtin table versions `2` and `3` are frozen for all of v1.x. v1.0 adds no opcodes, no builtins, no sections, no header flags, and no trap kinds.
- **Decoding guarantee:** Every v1.x `decode` accepts every image that the v1.0 `decode` accepts, and every v1.x VM runs it with the same value or trap, `fuel_used`, and `mem_peak` as the v1.0 VM.
- **Lowest-version encoding stays:** `encode` keeps writing the lowest version that can represent the program, so `encode(decode(bytes)) == bytes` holds for every valid image.
- **Future formats:** A later format (for example `MRBC` v4) would carry a new `format_version` in the header. v1.x decoders reject it with `DecodeError` instead of guessing.
- **Reproducibility scope:** The guarantee covers a given image. The same source compiled by two different compiler releases may produce different bytes and different fuel counts, because canonical lowering may improve between releases. Hosts that pin fuel or memory budgets should ship and pin the `.mrb` image, not the source. The full contract is in [compatibility.md](compatibility.md).

## 7. Debug Sidecar (`DebugSidecar`)

`compile_with_debug_sidecar` returns a `Program` plus a `DebugSidecar`. The sidecar travels beside the program and is never stored inside the `MRBC` image, so the image bytes and their SHA-256 digest are identical with or without it. Collecting provenance never changes emitted code. The sidecar records `program_sha256` (lowercase hex SHA-256 of the encoded image it describes) and four tables:

| Table | One entry per | Fields |
| --- | --- | --- |
| `funcs` | Function, indexed by function index | Named local slots: `slot`, `name`, and the source byte range `[scope_start, scope_end)` where the name is in scope. Unnamed slots are compiler temporaries. |
| `constructions` | Emitted `MakeRecord` instruction | `func_idx`, `pc`, `type_id`, `defaulted_fields` (field indices filled from declared defaults because the constructor omitted them), `source_idx`, and the constructor's byte `span`. |
| `defaults` | Declared record field default | `type_id`, `field_idx`, `source_idx`, the default expression's byte `span`, and its constant `default_value` when it can be computed without the VM. |
| `branches` | Conditional jump (`JumpIfFalse` / `JumpIfTrue`) | `func_idx`, `pc`, `kind` (`if`, `match_arm`, `while`, `and`, `or`, or `synthetic` for compiler-internal jumps), `source_idx`, and the branch's byte `span`. |

`source_idx` indexes `Program::debug_sources`. Debuggers use `funcs` to name locals, impact analysis uses `constructions` and `defaults` to prove that a changed field came from an omitted default, and coverage tools use `branches` to map jumps back to source. The sidecar is an in-memory Rust structure with no serialized wire format; consumers match it to a program by `program_sha256`.
