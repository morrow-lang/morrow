# Morrow v0.1 Type System

## 1. Built-In & Nominal Types

| Type | Semantics |
| --- | --- |
| `Unit` | Single value `()`. |
| `Bool` | `true` or `false`. |
| `Int` | Signed 64-bit integer (`i64`). |
| `Float` | Finite IEEE 754 binary64 (`f64`), `-0.0` normalized to `+0.0`. |
| `String` | Valid UTF-8 immutable byte sequence. |
| `List<T>` | Homogeneous dynamic sequence of `T`. |
| `Map<K, V>` | Sorted map from `K` (`Int` or `String` only) to `V`. |
| `Option<T>` | Built-in enum: `None` (variant 0), `Some(T)` (variant 1). |
| `Result<T, E>` | Built-in enum: `Ok(T)` (variant 0), `Err(E)` (variant 1). |
| `record Name` | Nominal product type with named fields in declaration order. |
| `enum Name` | Nominal sum type with named variants and 0..N positional payload fields. |

### Type Graph Constraints

- Nominal types have declaration identity (`(module, name)`).
- **No recursive types in v0.1:** A record or enum must not reference itself directly or indirectly (including through `List`, `Map`, `Option`, or `Result`).
- **Max type nesting depth:** 32 levels.
- No implicit numeric conversions (`1 + 2.0` is a type error; use `.to_float()` / `.to_int()`).

## 2. Operators & Built-In Methods

- `==`, `!=`: defined structurally on any two values of the same type `T` (including records, enums, lists, maps).
- `<`, `<=`, `>`, `>=`: defined on `Int`, `Float`, and `String`.
- `+`: `Int + Int -> Int`, `Float + Float -> Float`, `String + String -> String`.
- `-`, `*`, `/`: `Int` or `Float` (matching operands).
- `%`: `Int` only.
- Unary `-`: `Int` or `Float`. Unary `!`: `Bool`.
- `&&`, `||`: `Bool`, short-circuiting.
- Indexing `x[i]`: `List<T>[Int] -> T` (traps `IndexOutOfBounds`), `Map<K, V>[K] -> V` (traps `KeyNotFound`).

### Built-In Methods (Dot Syntax)

Receiver types dispatch statically to fixed `BuiltinId` entries (see [bytecode.md](bytecode.md)):

- **`Int`:** `.to_string() -> String`, `.to_float() -> Float`, `.abs() -> Int`, `.min(Int) -> Int`, `.max(Int) -> Int`
- **`Float`:** `.to_string() -> String`, `.to_int() -> Int`, `.abs() -> Float`, `.floor() -> Float`, `.ceil() -> Float`, `.round() -> Float`, `.trunc() -> Float`, `.sqrt() -> Float`
- **`Bool`:** `.to_string() -> String`
- **`String`:** `.byte_len() -> Int`, `.char_len() -> Int`, `.is_empty() -> Bool`, `.starts_with(String) -> Bool`, `.ends_with(String) -> Bool`, `.contains(String) -> Bool`, `.strip_prefix(String) -> Option<String>`, `.strip_suffix(String) -> Option<String>`, `.find(String) -> Option<Int>`, `.lines() -> List<String>`, `.matches_glob(String) -> Bool`, `.sha256() -> String`, `.parse_json() -> Result<T, String>`, `.slice(Int, Int) -> Option<String>`, `.split(String) -> List<String>`, `.trim() -> String`, `.to_ascii_lower() -> String`, `.to_ascii_upper() -> String`, `.replace(String, String) -> String`, `.parse_int() -> Option<Int>`, `.parse_float() -> Option<Float>`
- **`List<T>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.first() -> Option<T>`, `.last() -> Option<T>`, `.get(Int) -> Option<T>`, `.slice(Int, Int) -> List<T>`, `.concat(List<T>) -> List<T>`, `.contains(T) -> Bool`, `.reverse() -> List<T>`, `.sort() -> List<T>` (`Int`/`Float`/`String`), `.unique() -> List<T>`, `.chunk(Int) -> List<List<T>>`, `.join(String) -> String` (`T = String`), `.to_utf8() -> Result<String, String>` (`T = Int`), `.sha256() -> Result<String, String>` (`T = Int`), higher-order inline combinators (`.map`, `.filter`, `.fold`, `.any`, `.all`, `.find`, `.flat_map`, `.sort_by_key`, `.group_by`, `.try_map`), plus mutating methods on mutable lvalues: `.push(T) -> Unit`, `.pop() -> Option<T>`, `.set(Int, T) -> Unit`
- **`Map<K, V>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.get(K) -> Option<V>`, `.contains_key(K) -> Bool`, `.keys() -> List<K>`, `.values() -> List<V>`, `.merge(Map<K, V>) -> Map<K, V>`, plus mutating methods on mutable lvalues: `.insert(K, V) -> Unit`, `.remove(K) -> Option<V>`
- **`Option<T>`:** `.is_some() -> Bool`, `.is_none() -> Bool`, `.unwrap_or(T) -> T`, `.map(|x| ...) -> Option<U>`, `.and_then(|x| ...) -> Option<U>`, `.ok_or(E) -> Result<T, E>`
- **`Result<T, E>`:** `.is_ok() -> Bool`, `.is_err() -> Bool`, `.unwrap_or(T) -> T`, `.map(|x| ...) -> Result<U, E>`, `.map_err(|e| ...) -> Result<T, F>`, `.and_then(|x| ...) -> Result<U, E>`
- **Any JSON-encodable `T`:** `.to_json() -> String`, `.digest() -> String` (canonical SHA-256 of `.to_json()`)
- **Prelude assertions:** `assert(cond: Bool) -> Unit`, `assert_eq(a: T, b: T) -> Unit` (trap `AssertionFailed` on failure)

## 3. Bidirectional Local Type Inference

Morrow v0.1 uses bidirectional type checking with **no Hindley-Milner unification variables**:

- **Explicit annotations required:** function parameters, non-`Unit` function return types, `extern fn` signatures, record field types, enum payload types.
- **Inferred locally:** `let [mut] x = expr` and `const X = literal`.
- **Expected-type propagation:** An expected type flows downward from `let x: T = ...`, function arguments, record field values, `return` expressions, `if` branches, `match` arms, and block tail expressions into `[]`, `[:]`, `None`, `Ok(v)`, and `Err(e)`.
- **Unresolved type parameters:** If `[]`, `[:]`, `None`, `Ok(v)`, or `Err(e)` lacks sufficient context (e.g. `let xs = []` or `let r = Ok(1)` with no annotation), emit diagnostic `E0201` asking for an explicit type annotation.

## 4. Mutability & Pure Value Semantics

- Every value has pure value semantics: assigning a variable or passing an argument never creates an observable mutable alias.
- `let x = ...` binds immutably. Function parameters are immutable.
- `let mut x = ...` allows:
  - Direct rebinding: `x = expr`, `x += expr`, etc.
  - Path mutation: `x.field = expr`, `x[i] = expr`, `x.nested[i].field = expr`.
  - Mutating collection methods on mutable lvalues: `x.push(v)`, `x.pop()`, `x.set(i, v)`, `x.insert(k, v)`, `x.remove(k)`.
- Because the runtime implements value semantics with reference-counted copy-on-write, mutating an unshared (`rc == 1`) collection operates in place in O(1) amortized time while preserving pure value semantics if another binding holds a copy.

## 5. Exhaustiveness & Control-Flow Typing

- `match` must be exhaustive:
  - `Bool`: must cover both `true` and `false` (or a wildcard/binding).
  - `Option`, `Result`, and user `enum`: must cover every variant (recursively checking nested patterns) or include an unguarded wildcard/binding arm.
  - `Int` and `String`: must include a wildcard or binding arm.
  - Unreachable arms after a covering pattern emit warning `W0001`.
- `?` operator:
  - On `Option<T>`: enclosing function must return `Option<U>`. Evaluates to `T` on `Some(v)`, or returns `None` immediately.
  - On `Result<T, E>`: enclosing function must return `Result<U, E>` with the **exact same** error type `E`. Evaluates to `T` on `Ok(v)`, or returns `Err(e)` immediately.
- `break` and `continue` are valid only inside `for` or `while`.
- `return`, `break`, and `continue` have the bottom (diverging) type and unify with any branch type in `if` or `match`.

## 6. Explicitly Deferred Past v0.2

To keep the specification compact and portable across Rust, C, C++, Zig, Go, Python, and Swift:
- User-defined generic types, traits/typeclasses, and `impl` methods.
- Escaping closures and first-class function values (inline lambdas on combinators and `mock` are supported in v0.2).
- Recursive data types (trees/graphs/JSON-like recursive enums).
- Labeled loops, macros, `comptime`, and non-scalar constants.
- Multi-threaded shared-memory concurrency inside scripts (resumable stepped execution is supported in v0.2).
- Unicode grapheme/case tables and transcendental `libm` float functions.
