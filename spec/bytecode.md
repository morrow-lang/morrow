# Morrow v0.1 Bytecode Format & ISA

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

## 3. Builtin ID Table (Version 2)

| ID | Name | Arity | ID | Name | Arity |
| --- | --- | --- | --- | --- | --- |
| `0` | `IntToString` | 1 | `28` | `ListIsEmpty` | 1 |
| `1` | `IntToFloat` | 1 | `29` | `ListGetOpt` | 2 |
| `2` | `IntAbs` | 1 | `30` | `ListSlice` | 3 |
| `3` | `IntMin` | 2 | `31` | `ListConcat` | 2 |
| `4` | `IntMax` | 2 | `32` | `ListContains` | 2 |
| `5` | `FloatToString` | 1 | `33` | `ListReverse` | 1 |
| `6` | `FloatToInt` | 1 | `34` | `ListJoin` | 2 |
| `7` | `FloatAbs` | 1 | `35` | `MapIsEmpty` | 1 |
| `8` | `FloatFloor` | 1 | `36` | `MapGetOpt` | 2 |
| `9` | `FloatCeil` | 1 | `37` | `MapContainsKey` | 2 |
| `10` | `FloatRound` | 1 | `38` | `MapKeys` | 1 |
| `11` | `FloatTrunc` | 1 | `39` | `MapValues` | 1 |
| `12` | `FloatSqrt` | 1 | `40` | `OptionIsSome` | 1 |
| `13` | `BoolToString` | 1 | `41` | `OptionIsNone` | 1 |
| `14` | `StringByteLen` | 1 | `42` | `OptionUnwrapOr` | 2 |
| `15` | `StringCharLen` | 1 | `43` | `ResultIsOk` | 1 |
| `16` | `StringIsEmpty` | 1 | `44` | `ResultIsErr` | 1 |
| `17` | `StringStartsWith` | 2 | `45` | `ResultUnwrapOr` | 2 |
| `18` | `StringEndsWith` | 2 | `46` | `ListSort` | 1 |
| `19` | `StringContains` | 2 | `47` | `ListSortByKeys` | 2 |
| `20` | `StringSlice` | 3 | `48` | `ListFirst` | 1 |
| `21` | `StringSplit` | 2 | `49` | `ListLast` | 1 |
| `22` | `StringTrim` | 1 | `50` | `StringStripPrefix` | 2 |
| `23` | `StringToAsciiLower` | 1 | `51` | `StringStripSuffix` | 2 |
| `24` | `StringToAsciiUpper` | 1 | `52` | `StringFind` | 2 |
| `25` | `StringReplace` | 3 | `53` | `StringLines` | 1 |
| `26` | `StringParseInt` | 1 | `54` | `StringMatchesGlob` | 2 |
| `27` | `StringParseFloat` | 1 | `55` | `StringSha256` | 1 |

## 4. `MRBC` Binary Image Format (Version 2)

Little-endian binary layout:

- **Header (20 bytes):**
  - Magic: `[b'M', b'R', b'B', b'C']`
  - `format_version: u16` (`2`)
  - `fuel_schedule_version: u16` (`1`)
  - `builtin_table_version: u16` (`2`)
  - `flags: u16` (`0`)
  - `total_len: u32` (must equal exact input byte slice length; max 4 MiB)
  - `section_count: u32` (`9`)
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

## 5. Canonical Lowering & Load-Time Verification

- **No optimizer in v0.1:** Fuel and peak logical memory are observable, so lowering is fixed and unoptimized.
- **COW local mutation:** `xs.push(v)` lowers to `Take xs; <v>; ListPush; Store xs`. Nested `a.b[i] = v` uses `Take a; FieldTake b; <i>; <v>; ListSet; FieldSet b; Store a`.
- **Loops:** `for x in list` evaluates `list` into a hidden local snapshot, loops `idx = 0..len` via `Load snap; Load idx; ListGet`. `for k, v in map` uses `MapEntryAt`. `for i in lo..hi` evaluates `lo` and `hi` once.
- **Verification on load (`decode` / `validate`):**
  1. Checks magic, versions, exact total length, hard caps (4 MiB image, 4,096 locals+stack per frame, type depth <= 32, acyclic type graph).
  2. Checks every UTF-8 string, finite normalized float constant, and table index bound.
  3. Verifies every function's jump targets, fallthrough termination (`Ret` or `Trap`), and abstract stack-height consistency at every PC and control-flow join (zero underflow, never exceeds `max_stack`).
  4. Only validated images produce a `Program`.
