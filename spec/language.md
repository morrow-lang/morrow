# Morrow v0.9 Language Grammar & Syntax

## 1. Source Encoding & Lexical Structure

- Source files use UTF-8 encoding and the `.mr` extension.
- **Comments:** `//` line comments and `///` doc comments run to end of line. Block comments are not part of Morrow.
- **Shebang:** A file may start with a shebang line: `#!` at byte offset 0 up to (not including) the first `\n` or end of file, for example `#!/usr/bin/env morrow`. It is trivia: it produces no token, and every later token keeps its exact byte offset so diagnostics point at the original file. `#!` anywhere else is lexical error `E0011` ("a shebang (`#!`) is only allowed on the first line"); `#!` inside a string literal is ordinary text.
- **Identifiers:** `[A-Za-z_][A-Za-z0-9_]*`.
- **Keywords:** `import`, `pub`, `const`, `type`, `record`, `enum`, `impl`, `self`, `fn`, `extern`, `let`, `mut`, `if`, `else`, `match`, `for`, `in`, `while`, `break`, `continue`, `return`, `true`, `false`.
- **Contextual keywords:** `as` (in `import`), `expect` (before `pub` at item level), `test` (before a string literal at item level), `mock` (inside a `test` body), `pure` (directly before `fn`), and `uses` (directly before `[` on `fn`, `expect pub fn`, or `impl` method signatures). Outside those positions they remain ordinary identifiers.
- **Reserved words (deferred):** `async`, `await`, `trait`, `comptime`, `defer`, `loop`, `struct`, `Self`.
- **Statement termination:** Statements terminate at a newline or `;`. A newline is suppressed (does not terminate a statement) when:
  1. Inside `(...)` or `[...]`.
  2. Immediately following a binary operator, `|>`, `|`, `..`, `..=`, `,`, `=`, `->`, `=>`, `+=`, `-=`, `*=`, `/=`, `%=`, or `:`.
  3. Immediately preceding `.`, `|>`, or `else`.
  4. Between a function, `impl` method, or `expect pub fn` signature and its `uses [...]` clause, or before `{` of an item body.
- **Blocks:** Curly braces `{ ... }` delimit blocks and declarations. Whitespace is otherwise insignificant, allowing one-line hooks (`pub fn ok(s: String) -> Bool { s.starts_with("g") }`) and lossless reformatting.

## 2. Literals

| Kind | Syntax | Notes |
| --- | --- | --- |
| Unit | `()` | The sole value of `Unit`. |
| Bool | `true`, `false` | |
| Int | `0`, `42`, `1_000_000`, `0xFF`, `0b1010`, `0o755` | Signed 64-bit (`i64`). `-9223372036854775808` is valid via unary negation of literal magnitude. |
| ASCII byte | `b'a'`, `b'\n'`, `b'\x1f'`, `b'\xFF'` | Evaluates to an `Int` constant in `0..=255`. Accepts one printable ASCII character (`0x20..=0x7E`) or an escape (`\n`, `\r`, `\t`, `\\`, `\'`, `\"`, `\0`, `\xHH`). Malformed byte literals emit `E0018` or `E0015`. Valid in expressions, `const` items, and patterns (including ranges `b'0'..=b'9'`). |
| Float | `0.0`, `3.14`, `1.5e-4`, `1_000.25` | Finite binary64 (`f64`). Non-finite literals are a compile error (`E0012`). |
| String | `"hello\n"` | Literal UTF-8 string. Never interpolates `{}`. Escapes: `\\`, `\"`, `\n`, `\r`, `\t`, `\0`, `\u{HEX}`. |
| Raw string | `r"no\escapes"`, `r#"multi\n"line""#` | Raw UTF-8 string; no escape processing, newlines permitted. |
| Interpolated string | `f"hi {name}, {n:04x}, {p:.2}, {val:?}"` | `{expr}` formats `Int`, `Float`, `Bool`, or `String`. `{expr:?}` formats any value in deterministic debug form. `{expr:spec}` supports bounded scalar formatting `[<\|>\|^][0][width][.precision][x\|X\|b\|o]` with width `<= 256` and precision `<= 256` (`E0016` on invalid specs). `{{` and `}}` emit literal braces. Nested strings or `{` blocks inside `{...}` are forbidden. |
| List | `[]`, `[1, 2, 3]` | Trailing comma allowed. |
| Map | `[:]`, `["a": 1, "b": 2]` | Trailing comma allowed. Duplicate keys: later entry wins. |
| Record | `Point(x: 1, y: 2)`, `Point(x, y)`, `Candidate(value, kind: k)`, `Config()`, `Point(..base, x)` | Named fields and field puns (`x` means `x: x` when `x` is a local or parameter matching a record field); omitted fields with defaults take their default (`Name()` when every field has one); `..base` copies and overrides fields. |
| Enum variant | `Kind::Branch`, `Step::Cargo(flags)`, `mod.Kind::Branch` | Positional payloads. Prelude constructors `Some(x)`, `None`, `Ok(x)`, `Err(e)` require no prefix. |

## 3. Top-Level Items

Nothing executes at module load time. Every module consists of top-level items:

```ebnf
Module          = Item* ;
Item            = ImportDecl | ConstDecl | TypeAliasDecl | RecordDecl | EnumDecl | ImplDecl
                | FnDecl | ExternFnDecl | TestDecl | ExpectFnDecl | ExpectConstDecl ;

ImportDecl      = "import" ModulePath ["as" IDENT | "{" IDENT ("," IDENT)* [","] "}"] ;
ModulePath      = IDENT ("." IDENT)* ;
ConstDecl       = ["pub"] "const" IDENT [":" TypeExpr] "=" ConstLiteral ;
TypeAliasDecl   = ["pub"] "type" IDENT "=" TypeExpr ;
RecordDecl      = ["pub"] "record" IDENT "{" FieldDecl* "}" ;
FieldDecl       = IDENT ":" TypeExpr ["=" DefaultExpr] [","] ;
EnumDecl        = ["pub"] "enum" IDENT "{" VariantDecl* "}" ;
VariantDecl     = IDENT ["(" TypeExpr ("," TypeExpr)* [","] ")"] [","] ;
ImplDecl        = "impl" IDENT "{" MethodDecl* "}" ;
MethodDecl      = ["pub"] ["pure"] "fn" IDENT [TypeParams] "(" MethodParamList ")" ["->" TypeExpr] [UsesClause] Block ;
MethodParamList = ["self" [","]] ParamList ;
FnDecl          = ["pub"] ["pure"] "fn" IDENT [TypeParams] "(" ParamList ")" ["->" TypeExpr] [UsesClause] Block ;
ExternFnDecl    = ["pub"] "extern" "fn" IDENT "(" ParamList ")" ["->" TypeExpr] ;
TestDecl        = "test" STRING ["(" ParamList ")"] "{" MockDecl* Stmt* [Expr] "}" ;
MockDecl        = "mock" [IDENT "."] IDENT "=" Lambda ;
ExpectFnDecl    = "expect" "pub" ["pure"] "fn" IDENT "(" ParamList ")" ["->" TypeExpr] [UsesClause] ;
ExpectConstDecl = "expect" "pub" "const" IDENT ["?"] ":" TypeExpr ;

TypeParams      = "<" IDENT ("," IDENT)* [","] ">" ;
UsesClause      = "uses" "[" CapPath ("," CapPath)* [","] "]" ;
CapPath         = IDENT ("." IDENT)* ;
ParamList       = [Param ("," Param)* [","]] ;
Param           = IDENT ":" TypeExpr ;
```

- **Imports:** `import a.b` binds the last segment (`b`) for qualified access (`b.item`, `b.Enum::Variant`); `import a.b as x` binds `x` instead. Selective imports (`import a.b { Candidate, Kind, helper }`) bind only the listed non-extern items (types, constants, and plain functions) directly in the importing module without binding the module name. Selectively importing an `extern fn` is rejected (`E0106`) so host calls remain module-qualified at every call site. Import cycles are a compile error.
- **Type aliases:** `[pub] type Name = TypeExpr` introduces a transparent alias resolved during compilation. Recursive aliases are rejected (`E0110`).
- **Constants:** `ConstLiteral` permits `Unit`, `Bool`, `Int` (including ASCII byte literals and negated integers), `Float` (including negated), plain `String`, and `List<String>` string-list literals. Root `pub const` declarations are persisted in `MRBC v3` metadata.
- **Record field defaults:** `DefaultExpr` is restricted to pure constructor and literal forms (`E0034` otherwise): `ConstLiteral` scalars, `None`, `Some(e)`, `Ok(e)`, `Err(e)`, enum variants (`Kind::Text`, `mod.Kind::Text`, `Step::Run(e)`), list literals (`[]`, `["a"]`), map literals (`[:]`, `["g": "git"]`), record constructors (`Plugins()`, `Plugins(allow_env: ["FOO"])`, `mod.Plugins()`), and references to `const` items in scope (`PORT`, `defaults.PORT`). Function calls, operators, lambdas, locals, indexing, `?`, conditionals, and blocks are rejected. Each default is typechecked once against its field type in the declaring module's scope, filled at every construction site, and compiled to ordinary construction code with no bytecode format change.
- **Static `impl` blocks:** `impl TypeName { ... }` attaches methods and associated functions to a `record` or `enum` defined in the same module. Methods whose first parameter is plain `self` (no type annotation) are invoked via dot syntax (`val.method(args)`) and dispatch statically without vtables or dynamic lookup. Methods without `self` are associated functions invoked as `TypeName.func(args)` (or `mod.TypeName.func(args)`). `impl` methods may be `pub`, generic (`<T>`), and carry `pure` or `uses [...]` capability ceilings.
- **Compile-time capability contracts (`pure` and `uses [...]`):**
  - `pure fn` declares an empty host-capability ceiling (the function must not transitively reach any `extern fn`).
  - `uses [cap1, cap2]` declares an explicit upper bound of canonical `extern fn` names (`zdeck.env`, `sys.read_text`, or unqualified for root externs). Multi-line `uses [...]` clauses are permitted on `fn`, `impl` methods, and body-less `expect pub fn` declarations.
  - Each ceiling has one canonical spelling: `uses []` and combining `pure` with `uses [...]` are rejected (`E0340`, with a machine-applicable fix for `uses []`). Every name in `uses [...]` must resolve to an `extern fn` in scope (`E0341`).
  - Transitive calls to any disallowed extern fail at compile time (`E0342`) with a deterministic shortest call-chain diagnostic (ties broken alphabetically) and multi-span labels along every hop.
  - Capability ceilings govern reachable `extern fn` calls only; they do not imply termination or trap freedom.
- **Generic functions:** `fn name<T, U>(...)` declares compile-time monomorphized generic functions (and `impl` methods). Type arguments are inferred from call-site arguments; root module `pub fn` exports must remain concrete (`E0350`). Polymorphic recursion and unbounded specialization depth/count are rejected (`E0351`). Each specialization emits a concrete function in bytecode with a readable name (for example `take_top<Int>`) in stack traces.
- **Interface contracts (`expect`):** `ExpectFnDecl` and `ExpectConstDecl` state the `pub fn` exports (including optional `pure` or `uses [...]` capability ceilings) and `pub const` values a guest module must provide (`?` marks an optional constant). Contract types resolve in the declaring module; an `expect pub const` type must be `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>` (`E0034`), and contract names are unique per module and kind (`E0104`). When an `expect pub fn` carries a `pure` or `uses [...]` ceiling, the compiler verifies matching root exports at compile time (`E0342`), and the shared structural contract manifest hashes and enforces that ceiling against loaded `MRBC` bytecode reachability (`verify_contract_json` and `morrow bindgen`).
- **Embedded and property tests (`test`):** A `TestDecl` with parameters is a property test (`test "reverse is an involution"(xs: List<Int>) { ... }`). Parameters may have any value type and are bound like function parameters; mocks see only their extern's arguments. The test runner generates arguments outside the VM from a deterministic SplitMix64 draw tape seeded by `(seed, test name, case index)` (default seed `0x5EED0007`; `morrow test` runs 16 cases per property, `morrow test --fuzz` 256). Generated maps have sorted unique keys and floats are finite and canonical. Failing cases shrink deterministically by editing the draw tape while preserving trap kind and innermost location, and are recorded as replayable transcripts against the test runnable view.
- **Return type and visibility:** Omitting `-> TypeExpr` on `fn`, `extern fn`, `expect pub fn`, or an `impl` method means `-> Unit`. Items are private to their module unless marked `pub`. Root module `pub fn` items are host-callable exports.
- **Sans-I/O modules:** Modules are supplied in memory via `SourceSet`. Host interfaces are ordinary Morrow modules containing `pub record`, `pub enum`, `pub extern fn`, and optional `expect` declarations.

## 4. Types

```ebnf
TypeExpr = "Unit" | "Bool" | "Int" | "Float" | "String"
         | "List" "<" TypeExpr ">"
         | "Map" "<" TypeExpr "," TypeExpr ">"
         | "Option" "<" TypeExpr ">"
         | "Result" "<" TypeExpr "," TypeExpr ">"
         | [IDENT "."] IDENT ;
```

## 5. Statements & Control Flow

```ebnf
Block          = "{" Stmt* [Expr] "}" ;
Stmt           = LetStmt | LetPatternStmt | LetElseStmt | AssignStmt
               | ForStmt | WhileStmt | WhileLetStmt | BreakStmt | ContinueStmt | ReturnStmt | ExprStmt ;

LetStmt        = "let" ["mut"] (IDENT | "_") [":" TypeExpr] "=" Expr ;
LetPatternStmt = "let" Pattern "=" Expr ;
LetElseStmt    = "let" Pattern "=" Expr "else" Block ;
AssignStmt     = LValue ("=" | "+=" | "-=" | "*=" | "/=" | "%=") Expr ;
LValue         = IDENT ("." IDENT | "[" Expr "]")* ;
ForStmt        = "for" IDENT ["," IDENT] "in" Expr Block ;
WhileStmt      = "while" Expr Block ;
WhileLetStmt   = "while" "let" Pattern "=" Expr Block ;
BreakStmt      = "break" ;
ContinueStmt   = "continue" ;
ReturnStmt     = "return" [Expr] ;
ExprStmt       = Expr ;
```

- `LetPatternStmt` (`let Point(x, y) = p` or `let Outer(inner: Inner(v), ..) = o`) destructures any irrefutable pattern without needing `else`. A refutable pattern without `else` is rejected (`E0242`).
- `for x in list` iterates elements of a `List<T>` snapshot; `for i, x in list` also binds the 0-based `Int` index.
- `for i in lo..hi` iterates `lo <= i < hi`; `for i in lo..=hi` iterates `lo <= i <= hi` (without overflowing at `i64::MAX`).
- `for k, v in map` iterates entries of a `Map<K, V>` snapshot in sorted key order.
- An `ExprStmt` must evaluate to `Unit`; discarding a non-`Unit` value requires `let _ = expr`.
- The final expression of a `Block` (with no trailing `;` if it is the tail expression) yields the block's value; otherwise the block yields `()`.

## 6. Expressions & Operator Precedence

From highest to lowest precedence:

1. Primary literals, `self`, grouped `(expr)`, `if`, `match`, blocks, identifiers, module-qualified items (`mod.item`, `Enum::Variant`, `mod.Enum::Variant`).
2. Postfix: call `f(args...)`, field `x.f`, method `x.m(args...)`, index `x[i]`, propagate `x?`.
3. Unary prefix: `-x`, `!x`.
4. Multiplicative (left-assoc): `*`, `/`, `%`.
5. Additive (left-assoc): `+`, `-`.
6. Range (non-assoc, valid in `for` header): `a..b`, `a..=b`.
7. Comparison (non-assoc): `<`, `<=`, `>`, `>=`.
8. Equality (non-assoc): `==`, `!=`.
9. Logical AND (left-assoc, short-circuit): `&&`.
10. Logical OR (left-assoc, short-circuit): `||`.
11. Pipeline (left-assoc): `|>` (`a |> f(b)` desugars to `f(a, b)`; `a |> mod.f` to `mod.f(a)`).

### `if`, `if let`, and `match`

- `if cond { a } else if cond2 { b } else { c }` and `if let pat = expr { a } [else { b }]` are expressions. `cond` must be `Bool`. An `if` without `else` must have a `Unit` body and has type `Unit`.
- `match scrutinee { pat [if guard] => expr, ... }` is an expression. Arms are separated by `,` or newline. Guarded arms do not contribute to exhaustiveness. Pattern forms:
  - `_` (wildcard), `ident` (binding), `Bool`/`Int`/`b'x'`/`String` literals
  - Integer and ASCII byte ranges: `lo..hi` (exclusive) and `lo..=hi` (inclusive), such as `200..300`, `500..=599`, or `b'0'..=b'9'`
  - `None`, `Some(pat)`, `Ok(pat)`, `Err(pat)`
  - `[mod.]Enum::Variant` or `[mod.]Enum::Variant(pat, ...)` (nested sub-patterns allowed)
  - `[mod.]Record(field: pat, shorthand, ..)` (record patterns; `..` omits remaining fields)
  - `pat1 | pat2` (binding-free or-patterns)
- Inline lambdas (`|x| expr`, `|acc, x| expr`, `|| expr`) and named function references (`double`, `mod.helper`, `Type.assoc`) are accepted in higher-order `List`, `Option`, and `Result` combinators. Inline lambdas are also used in `mock` declarations.

## 7. Canonical Formatting (`morrow fmt`)

- 4-space indentation, LF line endings, trailing newline at EOF.
- Spaces around binary operators and `=`, `->`, `=>`; no spaces inside `(...)` or `[...]`.
- No semicolons in formatted multi-line output.
- One blank line between top-level items.
- Trailing commas on multi-line argument, field, capability, import, and literal lists.
- A leading shebang line is kept verbatim on line 1 (a CRLF ending becomes LF), followed by one blank line when the source had one.
- Formatting is strictly idempotent: `fmt(fmt(src)) == fmt(src)`.

## 8. Standalone Scripts (`morrow` CLI)

- A script may start with a shebang (Section 1) and run directly: `#!/usr/bin/env morrow` makes `./tool.mr args...` equivalent to `morrow run ./tool.mr args...`. Arguments after the script reach `sys.args()` and a `pub fn main(args: List<String>)`.
- `import sys` resolves to the built-in CLI host interface (`morrow_project::SYS_INTERFACE`) in every project-aware tool (`check`, `test`, `reach`, `run`, `lsp`). `sys` is reserved: a `--lib sys=...`, a `[libs] sys` entry, or a `sys.mr` under a module root is an error. Hosts that build their own `SourceSet` do not get `sys` unless they add the module themselves.
- Only `morrow run` implements `sys`, behind explicit permissions: `--allow-stdin`, `--allow-read[=path]`, `--allow-write[=path]`, `--allow-env[=VAR]`, `--allow-exec[=cmd]`, `--allow-clock`, or `-A`. `sys.args`, `sys.eprint`, `sys.eprintln`, and `sys.exit` need none; `sys.print` and `sys.println` need none but are refused with `--json`.
- Before executing any instruction, `morrow run` computes `export_reaches` for the export, checks every reachable `sys.*` signature against the interface, and refuses to start if a reachable function needs a permission that was not granted. `morrow run --plan [--json]` prints the same analysis without running.
- Scoped grants are enforced again on every call. Paths resolve through symlinks and must lie inside a granted root, compared whole component by component. A denied call traps with `HostError`, so a script cannot catch the denial.
- The core compiler, VM, and standard library stay sans-I/O: `sys` exists only as Morrow source plus the CLI's host implementation. `--record` transcripts (mode `0600` on Unix) capture every `sys` reply, so `morrow replay` reproduces a run offline without touching the filesystem, environment, or clock.
