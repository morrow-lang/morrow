# Morrow v1.4 Type System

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
| `type Name = T where pred` | Refined type: the values of `T` that satisfy `pred` (Section 8). Erased to `T` at runtime. |

### Type Graph Constraints

- Nominal types have declaration identity (`(module, name)`).
- Recursive records and enums must admit a finite value. Start with scalars, empty lists and maps, and `None`. A record or variant becomes possible when all its fields are possible. An enum needs one possible variant and a `Result` needs either branch. Repeat until no type changes. This test considers shapes after erasing refinements. Reject each cyclic declaration still missing a finite value (`E0110`). An empty enum supplies no base case. Acyclic empty enums remain legal.
- For example, `record Section { children: List<Section> }` can end in `[]`. Mutual recursion through `Option` can end in `None`. Both `record Loop { next: Loop }` and `enum Loop { More(Loop) }` would require infinitely many values. Alias expansion cycles and cycles in omitted field defaults also fail with `E0110`. Values are immutable snapshots with no back edges.
- **Max alias chain:** 64 aliases (`E0111`). An alias counts itself plus the longest chain of aliases its definition refers to, so `type P1 = P0 where ...` over `type P0 = Int where ...` has a chain of 2. The limit holds in any declaration order, and every refinement on an accepted chain is checked.
- **Max type nesting depth:** 32 levels (`E0111`). Count a reference to a cyclic nominal type as one level and check each declaration separately. Expand acyclic dependencies as before.
- No implicit numeric conversions (`1 + 2.0` is a type error; use `.to_float()` / `.to_int()`).

### Collection inference

A declared or expected collection type supplies the element, key and value types. Otherwise use a sibling that determines the missing type. For example, `[[], [1]]` is a `List<List<Int>>`, `["x": [], "y": [1]]` is a `Map<String, List<Int>>` and `[None, Some(1)]` is a `List<Option<Int>>`. A branch of an `if` or `match` can supply the same context. Evaluate expressions in source order. All elements must agree. Give an explicit type when no sibling determines the whole type, as in `[[], []]` or `[Ok(1), Err("e")]` (`E0201`).

## 2. Operators, Built-In Methods & Static `impl` Methods

- `==`, `!=`: defined structurally on any two values of the same type `T` (including records, enums, lists, maps).
- `<`, `<=`, `>`, `>=`: defined on `Int`, `Float`, and `String`.
- `+`: `Int + Int -> Int`, `Float + Float -> Float`, `String + String -> String`. To join lists, use `a.concat(b)`. List addition and `+=` report `E0204`.
- `-`, `*`, `/`: `Int` or `Float` (matching operands).
- `%`: `Int` only.
- Unary `-`: `Int` or `Float`. Unary `!`: `Bool`.
- `&&`, `||`: `Bool`, short-circuiting.
- Indexing `x[i]`: `List<T>[Int] -> T` (traps `IndexOutOfBounds`), `Map<K, V>[K] -> V` (traps `KeyNotFound`).

### Built-In Methods (Dot Syntax)

The compiler resolves methods statically from the receiver type. [Bytecode](bytecode.md) lists the builtin IDs and describes how the compiler lowers other methods.

- **`Int`:** `.to_string() -> String`, `.to_float() -> Float`, `.abs() -> Int`, `.min(Int) -> Int`, `.max(Int) -> Int`
- **`Float`:** `.to_string() -> String`, `.to_int() -> Int`, `.abs() -> Float`, `.floor() -> Float`, `.ceil() -> Float`, `.round() -> Float`, `.trunc() -> Float`, `.sqrt() -> Float`
- **`Bool`:** `.to_string() -> String`
- **`String`:** `.byte_len() -> Int`, `.char_len() -> Int`, `.is_empty() -> Bool`, `.starts_with(String) -> Bool`, `.ends_with(String) -> Bool`, `.contains(String) -> Bool`, `.strip_prefix(String) -> Option<String>`, `.strip_suffix(String) -> Option<String>`, `.find(String) -> Option<Int>`, `.lines() -> List<String>`, `.bytes() -> List<Int>`, `.chars() -> List<String>`, `.matches_glob(String) -> Bool`, `.sha256() -> String`, `.parse_json() -> Result<T, String>`, `.slice(Int, Int) -> Option<String>`, `.split(String) -> List<String>`, `.trim() -> String`, `.to_ascii_lower() -> String`, `.to_ascii_upper() -> String`, `.to_lowercase() -> String`, `.to_uppercase() -> String`, `.toggle_case() -> String`, `.replace(String, String) -> String`, `.parse_int() -> Option<Int>`, `.parse_float() -> Option<Float>`
- **`List<T>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.first() -> Option<T>`, `.last() -> Option<T>`, `.get(Int) -> Option<T>`, `.slice(Int, Int) -> List<T>`, `.concat(List<T>) -> List<T>`, `.contains(T) -> Bool`, `.reverse() -> List<T>`, `.sort() -> List<T>` (`Int`/`Float`/`String`), `.unique() -> List<T>`, `.chunk(Int) -> List<List<T>>`, `.join(String) -> String` (`T = String`), `.to_utf8() -> Option<String>` (`T = Int`), `.sha256() -> Result<String, String>` (`T = Int`), higher-order inline combinators (`.map`, `.filter`, `.fold`, `.any`, `.all`, `.find`, `.flat_map`, `.sort_by_key`, `.group_by`, `.try_map`), plus mutating methods on mutable lvalues: `.push(T) -> Unit`, `.pop() -> Option<T>`, `.set(Int, T) -> Unit`
- **`Map<K, V>`:** `.len() -> Int`, `.is_empty() -> Bool`, `.get(K) -> Option<V>`, `.contains_key(K) -> Bool`, `.keys() -> List<K>`, `.values() -> List<V>`, `.merge(Map<K, V>) -> Map<K, V>`, plus mutating methods on mutable lvalues: `.insert(K, V) -> Unit`, `.remove(K) -> Option<V>`
- **`Option<T>`:** `.is_some() -> Bool`, `.is_none() -> Bool`, `.unwrap_or(T) -> T`, `.map(f) -> Option<U>`, `.and_then(f) -> Option<U>`, `.ok_or(E) -> Result<T, E>`
- **`Result<T, E>`:** `.is_ok() -> Bool`, `.is_err() -> Bool`, `.unwrap_or(T) -> T`, `.map(f) -> Result<U, E>`, `.map_err(f) -> Result<T, F>`, `.and_then(f) -> Result<U, E>`, `.context(String) -> Result<T, String>` (`E = String`)
- **Any JSON-encodable `T`:** `.to_json() -> String`, `.digest() -> String` (canonical SHA-256 of `.to_json()`)
- **Prelude assertions:** `assert(cond: Bool) -> Unit`, `assert_eq(a: T, b: T) -> Unit` (trap `AssertionFailed` on failure)

Higher-order combinators accept either an inline lambda (`|x| x + 1`) or a named function reference (`double`, `mod.helper`, `Type.assoc`) whose arity and types match the combinator slot. Named function references lower at compile time to direct `Call` instructions with zero closure allocation.

### String case conversion

Use `s.to_uppercase()` or `s.to_lowercase()` for Unicode text. Both methods return a new `String` and need no import. They apply Unicode 18.0 default full case mappings to the whole string. They ignore the host locale and perform no normalization.

```morrow
test "Unicode and ASCII case conversion" {
    assert_eq("Straße".to_uppercase(), "STRASSE")
    assert_eq("İ".to_lowercase(), "i\u{307}") // i plus a combining dot
    assert_eq("ΟΣ".to_lowercase(), "ος")      // final sigma
    assert_eq("ΟΣΑ".to_lowercase(), "οσα")
    assert_eq("Größe 1".toggle_case(), "gRÖSSE 1")
    assert_eq("Straße".to_ascii_upper(), "STRAßE")
}
```

For Greek `Σ`, lowercasing skips case-ignorable characters on either side. It produces `ς` when a cased character precedes the sigma and no cased character follows it. Otherwise it produces `σ`. Converting each scalar separately loses this context.

Use `s.toggle_case() -> String` to swap case one Unicode scalar at a time. For each scalar, Morrow takes its full uppercase mapping if that changes it. Otherwise it takes the lowercase mapping of that scalar in isolation. For example, `"ΟΣ".toggle_case()` returns `"οσ"`. Toggling twice can change the original text because `ß` becomes `SS` and then `ss`.

Both the byte length and the scalar count can change. Recompute byte offsets with `byte_len()` after editing text. For ASCII protocols, `to_ascii_upper()` and `to_ascii_lower()` change only ASCII letters and preserve byte offsets.

### Text offsets and editor navigation

The `std-core` modules below use zero-based UTF-8 byte offsets. No method changes the meaning of `String.slice`, `byte_len` or `char_len`.

- `text.is_char_boundary(s, at)` accepts zero, the end and the start of each scalar. `text.char_at(s, at)` returns `Some(scalar)` only at a scalar start.
- `text.floor_char_boundary` and `text.ceil_char_boundary` clamp to the string and round down or up. `text.prev_char_boundary` and `text.next_char_boundary` clamp first, then move strictly backward or forward when possible. Each needs at most four boundary probes.
- `text.byte_prefix(s, n)` keeps the longest complete scalar prefix within `n` bytes. `text.truncate(s, n, suffix)` keeps at most `n` scalars, including the suffix only if the input needs cutting and the suffix fits. Nonpositive limits return `""`. Both can split a grapheme. Neither needs to build a list of the input's scalars.
- `text.find_between(s, needle, start, end)` clamps the half-open window, rounds its edges inward to scalar boundaries and returns the first match's absolute byte offset. An inverted rounded window or a missing match gives `None`.
- `unicode.is_grapheme_boundary`, `unicode.prev_grapheme` and `unicode.next_grapheme` use Unicode 18.0 extended grapheme clusters. Movement clamps first and stops at the string ends. Boundaries may depend on earlier text, including the parity of a run of regional indicators.
- `unicode.kind_at(s, at)` classifies the scalar containing a byte as `WordKind::Space` (Unicode whitespace or outside the string), `Word` (alphanumeric or underscore) or `Punct` (everything else). Editor motions classify each grapheme by its first scalar. A run groups consecutive graphemes of one kind. With `big = true`, word and punctuation runs merge.
- `unicode.word_at(s, at, big)` returns a half-open `Range` around the nearest byte, including whitespace runs. Empty input gives `[0, 0)`. `next_word_start` skips the current run and following spaces, stopping at the string end. `prev_word_start` seeks the previous non-space run start. `next_word_end` seeks the first exclusive non-space run end beyond the current grapheme. These last two return `-1` if none exists. These rules describe editor movement and do not segment natural language into words.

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

## 8. Refined Types, Contracts, and Subtyping

### Erasure

A refined type `type R = B where pred` is not a new runtime type. The compiler erases `R` to its base type `B` everywhere: in `MRBC` function, extern, and type tables, in `HostValue` conversion, in JSON encoding, and in bindgen output. The predicate survives only as ordinary compiled checks. Programs that use no refinements, contracts, or `assume` compile to byte-identical `MRBC` images as before refinements existed.

### Subtyping

Refinement subtyping is one-directional and needs no conversion code:

- **Refined to base (free):** A value of `R` is accepted anywhere `B` is expected (`let n: Int = percent`, passing a `Percent` to `fn f(n: Int)`). No check runs.
- **Base to refined (proven or checked):** A value of `B` is accepted where `R` is expected only when the compiler proves it satisfies `pred`. Otherwise the program must check it at runtime with `R.of(x)`, which returns `Option<R>`. Bind the result as `let p: Option<R> = R.of(x)` and match on it.
- A value of one refined type is accepted where a different refined type is expected only when the compiler proves the target predicate.

### Where refined types may appear

A refined type, or a plain alias of one (`type Level = Percent`), may be written as:

- the type of a `fn`, `impl` method, `extern fn`, or `expect pub fn` parameter or result;
- the type of a record field;
- the annotation of a `let` binding.

List elements, map keys and values, option payloads, either branch of a result and enum payloads can carry refinements. These positions compose, including through plain aliases declared in other modules. For example, `type Ports = List<Port>` is valid, as is `Map<String, Option<Ports>>`. Ordinary functions, methods, record fields, annotated locals and extern signatures support these types.

An alias carrying nested element obligations may expand to at most 4,096 type nodes. Resolution charges at most 262,144 expanded nodes across repeated uses of these aliases. Both result arms count, even if only one carries a predicate. Exceeding either limit reports `E0111`. The compiler also checks nested introductions in field defaults even when the program never constructs the record.

The compiler rejects positions where it cannot enforce the predicate with `E0413`. These include

- a further `where` clause over a container of refined elements, and nested refinement annotations in `expect` signatures,
- introducing refined elements in a contract or predicate through typed bindings, direct construction, mutation or calls requiring those elements (move the operation into a pure helper),
- the type of a constant;
- a lambda or `mock` parameter annotation;
- a property test parameter (take the base type and discard inputs with `assume(...)`).

At an internal use the compiler must prove all possible elements satisfy the expected predicate. An empty collection contributes no obligation. Reads, iteration, payload bindings, filtering and sorting preserve known element facts. A map operation producing new values requires proof for its result. A generic function or method may declare concrete predicates on parameters or results, including `fn pick<T>(tag: T, port: Port) -> Port`. Substitution for a type variable still uses the erased base type and can lose facts. There is no implicit runtime scan to convert an arbitrary `List<Int>` to `List<Port>`. For dynamic data, call `Port.of` on each value and append the successful payloads to a typed list. A wrapper record also preserves the checked field through generic calls.

The compiler generates a shared validation function for each recursive type that needs boundary checks. It follows actual child values, with the usual fuel, memory and call-depth limits. A program may need at most 256 of these private validators (`E0413`). A record type whose fields are refined may appear anywhere, including inside containers (`List<Line>` where `Line` has a `cents: Cents` field). Morrow code can only build such a record through a checked construction, and values that enter from outside are checked at runtime at any depth.

### Where the compiler proves refinements

A static prover runs after typechecking and only adds diagnostics. It never removes or changes the runtime checks listed below, so fuel and memory accounting are the same whatever it proves. It walks each function body once in evaluation order, with its `requires` clauses on entry and its `ensures` clauses at every return, and each refinement predicate once at its declaration. It tracks:

- integer intervals, exact strings, string length bounds, and known string prefixes;
- record field values, including fields filled from declared defaults (with their source location);
- possible enum, `Option`, and `Result` variants and their payloads. A variant learned only from a comparison or a pattern (`a != None`) has an unknown payload. Two values compare equal only when their payloads are known and equal, so two narrowed `Some(_)` values are never assumed equal, and `a != b` rules a variant out of `a` only when `b` is a payload-free variant (`None`, `Visibility::Public`);
- which refined types a value already satisfies (refined parameters and results, record fields, annotated `let` bindings, and `Some(x)` from `R.of`).

Immutable `let` values carry their facts forward. `if`, `match`, `&&`, and `||` narrow facts along each branch, an early `return` narrows the code after it, and joins keep only facts that hold on every incoming branch. Each operand of a `&&` / `||` chain is evaluated once, so the cost grows with the chain's length, not exponentially. Assignments, mutating methods, and loop bodies drop facts they may change. Side effects are kept where they happen: a `match` guard's assignments are visible to the arms after it (joined with the state before the guard), and once a guard may have written the field a `match` tests (that field, a record containing it, or the whole local), later patterns no longer narrow that field (rebuilding a record from itself, `j = Job(..j, attempts: 1)`, writes only the fields it sets); a `fold` initializer's assignments persist after the `fold`, and anything a combinator body may assign is unknown inside it and after it.

Each function body has a budget of 200,000 abstract steps and each predicate evaluation a budget of 4,000. The walk that proves the obligations inside a predicate's declaration has a predicate's budget. A predicate evaluated for a fact stops when its budget runs out and is unknown. A function or declaration walk past its budget keeps the facts it already established and goes on in time linear in its size: conditions and patterns still narrow when they only compare locals, fields, lengths, and literals, but nothing is evaluated a second time to narrow by it. Every obligation is still checked, and anything not provable from the facts at hand, literals, constants, and known refined types is reported; those `E0410` diagnostics carry a note to split the function. Anything the prover cannot model is unknown. The prover never reports a fact it cannot show.

The compiler requires a proof (`E0410` otherwise, or `E0412` for a host policy) where a refined type is expected for:

- arguments to `fn` and `impl` method parameters, and returned values;
- annotated `let` bindings, at the binding and at every later assignment or mutation of the variable;
- annotated `let` bindings (named or `_`) and call arguments inside `requires` / `ensures` clauses and `where` predicates. A `requires` clause is proven on entry, after the parameters' refinements and the earlier `requires` clauses. An `ensures` clause is proven at each return with `result` bound to the returned value, after the earlier `ensures` clauses. The clauses of an `extern fn` are proven at each call, with its arguments and its reply. A `where` predicate is proven at its declaration for any `self` of the base type that satisfies the refined types the alias is declared over. It may rely on the refined fields and enum payloads inside `self`, because every runtime check validates them before the predicate (see "Runtime checks");
- record fields at construction (including omitted fields that take a default) and in `Name(..base, f: v)` updates;
- enum construction, collection writes (including push, set, insert and indexed assignment), and replacement of a collection or an enclosing value,
- field assignments `r.f = v` and compound assignments `r.f += v` (and `-=`, `*=`, `/=`, `%=`): the new value must satisfy the refinement of field `f`. In addition, every record field on the path whose type is refined, such as `o.inner` in `o.inner.p = v` where `inner: Valid` and `type Valid = Raw where self.p > 0`, must still satisfy its refinement with the updated value. A path through a list or map index (`xs[i].inner.p = v`) makes the updated value unknown, so only a refinement provable without facts passes there.

### Runtime checks

Every check is ordinary bytecode: evaluate the predicate, `JumpIfTrue` past a `Trap AssertionFailed`. The compiler always emits these checks, even when it proved them:

| Site | When the check runs |
| --- | --- |
| Refined parameter of a root `pub fn` export | Prologue of the export, parameter by parameter: after the refined fields and elements inside that argument, and before the next parameter's checks and the `requires` clauses. Hosts can pass any value of the base type. |
| Refined `extern fn` parameter (host policy) | Right after that argument is evaluated and the refined fields inside it are checked, before the next argument is evaluated. All argument checks run before the `requires` clauses and `CallHost`. |
| Refined `extern fn` result | Right after the host replies, after the refined fields inside the result. |
| Refined record fields inside a root `pub fn` export argument | Prologue of the export, before the parameter's own refinement. Every refined field is checked at any depth: nested records, enum and `Option` / `Result` payloads, list elements, and map values. |
| Refined record fields inside an `extern fn` argument or result | Each argument right after it is evaluated (before its parameter refinement and its refined elements), results right after the host replies (before the result refinement and its refined elements). |
| Refined record fields inside a `parse_json()` result | Right after decoding. A violation does not trap: the result is ``Err("JSON value does not satisfy the refined fields of `T`")``. |
| Refined record fields inside a generated property test input | At the start of the test. A failing input is discarded like a failed `assume(...)`. |
| `requires` clause | On entry (after export refinement checks). On an `extern fn`, before `CallHost`. |
| `ensures` clause | On every normal return: tail value, `return`, and `?`. On an `extern fn`, after the host replies. |
| `R.of(x)` | At the call; produces `Some(x)` or `None` instead of trapping. |

Checks of one value run inside out. The refined fields and enum payloads inside it come first, each field's own inner fields and elements before the field's refinement. Its refined elements come next: list members in order, and map entries in sorted key order with each refined key checked before its value. Its own refinement chain comes last, innermost alias first. A `where` predicate therefore only runs on a value whose inner refinements hold. When a host passes `{"n": 0}` for `type Q = R where g(self)` with `record R { n: Positive }`, the export traps `AssertionFailed` at the check of `n`, before `g` runs. For `Map<P, R>` with `type P = Int where self > 0` and `record R { n: Positive }`, every value's `n` is checked first, then each key against `P`.

The same boundary rules apply to refined elements and enum payloads. Validate each present payload, list member and map value before use. For direct container types a typed `parse_json()` binding or function result provides the target, including `let xs: List<Port> = text.parse_json()?`. Invalid elements return `Err`. If a use lacks a checked target and the compiler cannot prove the elements, it rejects the program. These loops and branches consume ordinary fuel. [Strict input decoding](configuration.md) also reports paths for representable integer bounds. The VM assertion itself does not include an element path.

A function with `ensures` clauses routes every return path through one shared epilogue: the return value is stored once in a result slot, the clauses run, and the function ends in its only `Ret`. Functions without contracts keep their previous lowering.

A failed check traps with `AssertionFailed`. The trap's innermost frame points at the clause (or the refinement's `where` clause), so diagnostics and stack traces show which rule failed.

### Trust boundary

The runtime checks live in the guest's compiled bytecode. The VM does not know about refinements or contracts. A program compiled by the reference compiler from source always contains them. A hand-crafted or modified `.mrb` image can leave them out and still pass bytecode verification. Hosts that load bytecode from an untrusted source must re-validate privileged inputs inside their own `extern fn` callbacks (see [compatibility.md](compatibility.md) and `docs/sandbox-audit.md`).

### Contract and refinement diagnostics

| Code | Meaning |
| --- | --- |
| `E0410` | A value where a refined type is expected definitely breaks its predicate (`value does not satisfy refined type ...`), or the compiler cannot prove it holds (`cannot prove value satisfies refined type ...`, with a `Type.of(value)` hint). |
| `E0412` | A call always breaks a host policy: a refined `extern fn` parameter, or a refined type with `else "message"`. The message is the policy's `else` text. When an omitted record field default causes it, the diagnostic names the default and offers a machine-applicable fix that adds the required field. |
| `E0413` | A refinement appears where the compiler cannot enforce it. See "Where refined types may appear". Use the base type with `R.of` or a record with a refined field. |
| `E0420` | A call's arguments always break the callee's `requires` clause. The message is the clause's `else` text when present. |
| `E0421` | A returned value always breaks the function's `ensures` clause. |
| `E0430` | `assume(...)` appears outside a `test` body. |

Predicates and clauses also use existing codes: a non-`Bool` predicate is `E0200`, and a predicate or clause that can reach an `extern fn` is `E0342`.

## 9. Explicitly Deferred

To keep the specification compact and portable across Rust, C, C++, Zig, Go, Python, Swift, C#, Java/Kotlin, Odin, Crystal, Ruby, Julia, D, Nim, Ada, and JS/TS WASM:

- User-defined generic nominal types (`record Box<T>`) and traits/typeclasses.
- Tuples and a dedicated public `Bytes` host type (ASCII byte literals evaluate to `Int` and byte buffers use `List<Int>`).
- Escaping closures and first-class function values (inline lambdas and named function references work in combinators; inline lambdas work in `mock`).
- Cyclic values with back references.
- Labeled loops, macros, `comptime`, and arbitrary computed constants.
- Multi-threaded shared-memory concurrency inside scripts (resumable stepped execution and portable checkpoints are supported).
- Locale-specific casing, dictionary word segmentation and transcendental `libm` float functions.
