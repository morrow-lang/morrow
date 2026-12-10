# Morrow v0.9 Type System

## 1. Built-In & Nominal Types

| Type | Semantics |
| --- | --- |
| `Unit` | Single value `()`. |
| `Bool` | `true` or `false`. |
| `Int` | Signed 64-bit integer (`i64`). ASCII byte literals (`b'a'`, `b'\n'`, `b'\x1f'`) have type `Int` with values in `0..=255`. |
| `Float` | Finite IEEE 754 binary64 (`f64`), `-0.0` normalized to `+0.0`. |
| `String` | Valid UTF-8 immutable byte sequence. |
| `List<T>` | Homogeneous dynamic sequence of `T`. |
| `Map<K, V>` | Sorted map from `K` (`Int` or `String` only) to `V`. |
| `Option<T>` | Built-in enum: `None` (variant 0), `Some(T)` (variant 1). |
| `Result<T, E>` | Built-in enum: `Ok(T)` (variant 0), `Err(E)` (variant 1). |
| `record Name` | Nominal product type with named fields in declaration order. |
| `enum Name` | Nominal sum type with named variants and 0..N positional payload fields. |
| `type Alias = T` | Transparent compile-time alias to `T` (creates no distinct nominal type). |

### Type Graph Constraints

- Nominal types have declaration identity (`(module, name)`).
- **No recursive types:** A record, enum, or type alias must not reference itself directly or indirectly (including through `List`, `Map`, `Option`, or `Result`; rejected with `E0110`).
- **Max type nesting depth:** 32 levels (`E0111`).
- No implicit numeric conversions (`1 + 2.0` is a type error; use `.to_float()` / `.to_int()`).

## 2. Operators, Built-In Methods & Static `impl` Methods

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
- **`String`:** `.byte_len() -> Int`, `.char_len() -> Int`, `.is_empty() -> Bool`, `.starts_with(String) -> Bool`, `.ends_with(String) -> Bool`, `.contains(String) -> Bool`, `.strip_prefix(String) -> Option<String>`, `.strip_suffix(String) -> Option<String>`, `.find(String) -> Option<Int>`, `.lines() -> List<String>`, `.bytes() -> List<Int>`, `.chars() -> List<String>`, `.matches_glob(String) -> Bool`, `.sha256() -> String`, `.parse_json() -> Result<T, String>`, `.slice(Int, Int) -> Option<String>`, `.split(String) -> List<String>`, `.trim() -> String`, `.to_ascii_lower() -> String`, `.to_ascii_upper() -> String`, `.replace(String, String) -> String`, `.parse_int() -> Option<Int>`, `.parse_float() -> Option<Float>`
- **`List<T>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.first() -> Option<T>`, `.last() -> Option<T>`, `.get(Int) -> Option<T>`, `.slice(Int, Int) -> List<T>`, `.concat(List<T>) -> List<T>`, `.contains(T) -> Bool`, `.reverse() -> List<T>`, `.sort() -> List<T>` (`Int`/`Float`/`String`), `.unique() -> List<T>`, `.chunk(Int) -> List<List<T>>`, `.join(String) -> String` (`T = String`), `.to_utf8() -> Option<String>` (`T = Int`), `.sha256() -> Result<String, String>` (`T = Int`), higher-order inline combinators (`.map`, `.filter`, `.fold`, `.any`, `.all`, `.find`, `.flat_map`, `.sort_by_key`, `.group_by`, `.try_map`), plus mutating methods on mutable lvalues: `.push(T) -> Unit`, `.pop() -> Option<T>`, `.set(Int, T) -> Unit`
- **`Map<K, V>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.get(K) -> Option<V>`, `.contains_key(K) -> Bool`, `.keys() -> List<K>`, `.values() -> List<V>`, `.merge(Map<K, V>) -> Map<K, V>`, plus mutating methods on mutable lvalues: `.insert(K, V) -> Unit`, `.remove(K) -> Option<V>`
- **`Option<T>`:** `.is_some() -> Bool`, `.is_none() -> Bool`, `.unwrap_or(T) -> T`, `.map(f) -> Option<U>`, `.and_then(f) -> Option<U>`, `.ok_or(E) -> Result<T, E>`
- **`Result<T, E>`:** `.is_ok() -> Bool`, `.is_err() -> Bool`, `.unwrap_or(T) -> T`, `.map(f) -> Result<U, E>`, `.map_err(f) -> Result<T, F>`, `.and_then(f) -> Result<U, E>`, `.context(String) -> Result<T, String>` (`E = String`)
- **Any JSON-encodable `T`:** `.to_json() -> String`, `.digest() -> String` (canonical SHA-256 of `.to_json()`)
- **Prelude assertions:** `assert(cond: Bool) -> Unit`, `assert_eq(a: T, b: T) -> Unit` (trap `AssertionFailed` on failure)

Higher-order combinators accept either an inline lambda (`|x| x + 1`) or a named function reference (`double`, `mod.helper`, `Type.assoc`) whose arity and types match the combinator slot. Named function references lower at compile time to direct `Call` instructions with zero closure allocation.

### Static `impl` Methods

- An `impl TypeName { ... }` block may appear only in the module that declares `record TypeName` or `enum TypeName`.
- Methods with a leading `self` receiver parameter receive `self` by immutable value and dispatch statically to a mangled internal function (`TypeName.method`). Built-in methods on `TypeName` (`.to_json()`, `.digest()`) remain available; user methods cannot shadow built-ins or duplicate method names on the same type.
- Associated functions (without `self`) are called with `TypeName.func(args)` or `mod.TypeName.func(args)`.

## 3. Bidirectional Local Type Inference & Generic Functions

Morrow uses bidirectional type checking with **no Hindley-Milner unification variables**:

- **Explicit annotations required:** function and method parameters, non-`Unit` function return types, `extern fn` signatures, record field types, enum payload types.
- **Inferred locally:** `let [mut] x = expr`, `let Pattern = expr`, and `const X = literal`.
- **Expected-type propagation:** An expected type flows downward from `let x: T = ...`, function arguments, record field values, `return` expressions, `if` branches, `match` arms, and block tail expressions into `[]`, `[:]`, `None`, `Ok(v)`, and `Err(e)`.
- **Unresolved type parameters:** If `[]`, `[:]`, `None`, `Ok(v)`, or `Err(e)` lacks sufficient context (for example `let xs = []` or `let r = Ok(1)` with no annotation), the compiler emits diagnostic `E0201` asking for an explicit type annotation.

### Monomorphized Generic Functions (`fn f<T>(...)`)

- Functions and `impl` methods may declare type parameters (`fn take_top<T>(xs: List<T>, n: Int) -> List<T>`).
- Every type parameter must appear in at least one parameter type so calls infer concrete type arguments strictly from call-site arguments; inconsistent argument types emit `E0350`.
- Root module `pub fn` exports and `extern fn` / `expect pub fn` signatures must remain concrete (not generic; `E0350`), keeping the FFI and host ABI monomorphic.
- Each distinct concrete instantiation is specialized at compile time into an ordinary bytecode function with a readable name (such as `take_top<Int>`) used in stack traces.
- Polymorphic recursion (a generic function instantiating itself with growing type arguments) and specialization counts or depths exceeding compiler bounds are rejected with `E0351`.

## 4. Bounded Format Specifiers & Debug Formatting

Inside `f"..."` strings:

- Plain `{expr}` accepts `Int`, `Float`, `Bool`, or `String` and lowers to `ToDisplay`.
- `{expr:?}` accepts any Morrow value (scalars, strings, lists, maps, options, results, records, and enums) and lowers to `BuiltinId::FormatDebug` (`65`).
- Scalar format specifiers `{expr:spec}` follow `[<|>|^][0][width][.precision][x|X|b|o]` with `width <= 256` and `precision <= 256`, and lower to `BuiltinId::FormatSpec` (`66`):
  - Alignment (`<`, `>`, `^`) and `width` apply to `Int`, `Float`, `Bool`, and `String`.
  - Zero-padding (`0`) applies to `Int` and `Float` and cannot be combined with explicit alignment.
  - Precision (`.N`) applies to `Float`.
  - Radix (`x`, `X`, `b`, `o`) applies to `Int`.
  - Invalid syntax or out-of-range bounds emit `E0016`; type-mismatched modifiers fail typechecking.

## 5. Compile-Time Capability Contracts (`pure` and `uses [...]`)

- Any `fn`, `impl` method, or `expect pub fn` may carry a capability ceiling:
  - `pure fn` permits zero reachable `extern fn` calls.
  - `uses [cap1, cap2]` permits only the listed canonical `extern fn` names (`module.func`, or `func` for root externs).
- `uses []` and `pure` + `uses [...]` are rejected (`E0340`). Unknown extern names in `uses [...]` emit `E0341`.
- After typechecking and monomorphization, the compiler verifies every annotated function (and every root export governed by an imported `expect` contract) over the transitive HIR call graph. Any reachable disallowed extern fails compilation with `E0342`, reporting the deterministic shortest call chain (ties broken alphabetically) with multi-span labels on every hop.
- Capability ceilings on `expect pub fn` items are included in the canonical structural contract JSON and SHA-256 digest (`morrow::contract` and `morrow bindgen`) and verified against loaded `MRBC` bytecode reachability at load time.

## 6. Mutability & Pure Value Semantics

- Every value has pure value semantics: assigning a variable or passing an argument never creates an observable mutable alias.
- `let x = ...` binds immutably. Function and method parameters (including `self`) are immutable.
- `let mut x = ...` allows:
  - Direct rebinding: `x = expr`, `x += expr`, etc.
  - Path mutation: `x.field = expr`, `x[i] = expr`, `x.nested[i].field = expr`.
  - Mutating collection methods on mutable lvalues: `x.push(v)`, `x.pop()`, `x.set(i, v)`, `x.insert(k, v)`, `x.remove(k)`.
- Because the runtime implements value semantics with reference-counted copy-on-write, mutating an unshared (`rc == 1`) collection operates in place in O(1) amortized time while preserving pure value semantics if another binding holds a copy.

## 7. Exhaustiveness & Control-Flow Typing

- `match` must be exhaustive:
  - `Bool`: must cover both `true` and `false` (or a wildcard/binding).
  - `Option`, `Result`, and user `enum`: must cover every variant (recursively checking nested patterns) or include an unguarded wildcard/binding arm.
  - `Int` (including `b'x'` literals and ranges `lo..hi`, `lo..=hi`) and `String`: must include a wildcard or binding arm.
  - Unreachable arms after a covering pattern emit warning `W0001`.
- Irrefutable `let <Pattern> = <Expr>` requires the pattern to match every value of the expression's type (for example a record pattern with irrefutable sub-patterns); refutable patterns without `else` emit `E0242`.
- `?` operator:
  - On `Option<T>`: enclosing function must return `Option<U>`. Evaluates to `T` on `Some(v)`, or returns `None` immediately.
  - On `Result<T, E>`: enclosing function must return `Result<U, E>` with the exact same error type `E`. Evaluates to `T` on `Ok(v)`, or returns `Err(e)` immediately.
- `break` and `continue` are valid only inside `for` or `while`.
- `return`, `break`, and `continue` have the bottom (diverging) type and unify with any branch type in `if` or `match`.

## 8. Explicitly Deferred

To keep the specification compact and portable across Rust, C, C++, Zig, Go, Python, Swift, C#, Java/Kotlin, Odin, Crystal, Ruby, Julia, D, Nim, Ada, and JS/TS WASM:

- User-defined generic nominal types (`record Box<T>`) and traits/typeclasses.
- Tuples and a dedicated public `Bytes` host type (ASCII byte literals evaluate to `Int` and byte buffers use `List<Int>`).
- Escaping closures and first-class function values (inline lambdas and named function references work in combinators; inline lambdas work in `mock`).
- Recursive data types (trees, graphs, and recursive enums).
- Labeled loops, macros, `comptime`, and arbitrary computed constants.
- Multi-threaded shared-memory concurrency inside scripts (resumable stepped execution and portable checkpoints are supported).
- Unicode grapheme/case tables and transcendental `libm` float functions.
