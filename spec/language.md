# Morrow v0.1 Language Grammar & Syntax

## 1. Source Encoding & Lexical Structure

- Source files use UTF-8 encoding and the `.mr` extension.
- **Comments:** `//` line comments and `///` doc comments run to end of line. Block comments are not part of v0.1.
- **Shebang:** a file may start with a shebang line: `#!` at byte offset 0 up to (not including) the first `\n` or end of file, for example `#!/usr/bin/env morrow`. It is trivia: it produces no token, and every later token keeps its exact byte offset, so diagnostics point at the original file. `#!` anywhere else is lexical error `E0011` ("a shebang (`#!`) is only allowed on the first line"); `#!` inside a string literal is ordinary text.
- **Identifiers:** `[A-Za-z_][A-Za-z0-9_]*`.
- **Keywords:** `import`, `pub`, `const`, `record`, `enum`, `fn`, `extern`, `let`, `mut`, `if`, `else`, `match`, `for`, `in`, `while`, `break`, `continue`, `return`, `true`, `false`.
- **Reserved words (deferred past v0.1):** `async`, `await`, `trait`, `impl`, `type`, `comptime`, `defer`, `loop`, `struct`, `self`, `Self`.
- **Statement termination:** Statements terminate at a newline or `;`. A newline is suppressed (does not terminate a statement) when:
  1. Inside `(...)` or `[...]`.
  2. Immediately following a binary operator, `|>`, `|`, `..=`, `,`, `=`, `->`, `=>`, `+=`, `-=`, `*=`, `/=`, `%=`, or `:`.
  3. Immediately preceding `.`, `|>`, or `else`.
- **Blocks:** Curly braces `{ ... }` delimit blocks and declarations. Whitespace is otherwise insignificant, allowing one-line hooks (`pub fn ok(s: String) -> Bool { s.starts_with("g") }`) and lossless reformatting.

## 2. Literals

| Kind | Syntax | Notes |
| --- | --- | --- |
| Unit | `()` | The sole value of `Unit`. |
| Bool | `true`, `false` | |
| Int | `0`, `42`, `1_000_000` | Signed 64-bit (`i64`). `-9223372036854775808` is valid via unary negation of literal magnitude. |
| Float | `0.0`, `3.14`, `1.5e-4`, `1_000.25` | Finite binary64 (`f64`). Non-finite literals are a compile error. |
| String | `"hello\n"` | Literal UTF-8 string. Never interpolates `{}`. Escapes: `\\`, `\"`, `\n`, `\r`, `\t`, `\0`, `\u{HEX}`. |
| Raw string | `r"no\escapes"`, `r#"multi\n"line""#` | Raw UTF-8 string; no escape processing, newlines permitted. |
| Interpolated string | `f"hi {name}, n={x + 1}"` | `{expr}` formats `Int`, `Float`, `Bool`, or `String`. `{{` and `}}` emit literal braces. Nested strings or blocks inside `{...}` are forbidden. |
| List | `[]`, `[1, 2, 3]` | Trailing comma allowed. |
| Map | `[:]`, `["a": 1, "b": 2]` | Trailing comma allowed. Duplicate keys: later entry wins. |
| Record | `Point(x: 1, y: 2)`, `Config()`, `Point(..base, x: 5)` | Named fields required; omitted fields with defaults take their default (`Name()` when every field has one); `..base` copies and overrides fields. |
| Enum variant | `Kind::Branch`, `Step::Cargo(flags)`, `mod.Kind::Branch` | Positional payloads. Prelude constructors `Some(x)`, `None`, `Ok(x)`, `Err(e)` require no prefix. |

## 3. Top-Level Items

Nothing executes at module load time. Every module consists of top-level items:

```ebnf
Module       = Item* ;
Item         = ImportDecl | ConstDecl | RecordDecl | EnumDecl | FnDecl | ExternFnDecl | TestDecl
             | ExpectFnDecl | ExpectConstDecl ;

ImportDecl   = "import" IDENT ;
ConstDecl    = ["pub"] "const" IDENT [":" TypeExpr] "=" ConstLiteral ;
RecordDecl   = ["pub"] "record" IDENT "{" FieldDecl* "}" ;
FieldDecl    = IDENT ":" TypeExpr ["=" DefaultExpr] [","] ;
EnumDecl     = ["pub"] "enum" IDENT "{" VariantDecl* "}" ;
VariantDecl  = IDENT ["(" TypeExpr ("," TypeExpr)* [","] ")"] [","] ;
FnDecl       = ["pub"] "fn" IDENT "(" ParamList ")" ["->" TypeExpr] Block ;
ExternFnDecl = ["pub"] "extern" "fn" IDENT "(" ParamList ")" ["->" TypeExpr] ;
TestDecl     = "test" STRING ["(" ParamList ")"] "{" MockDecl* Stmt* [Expr] "}" ;
MockDecl     = "mock" [IDENT "."] IDENT "=" Lambda ;
ExpectFnDecl    = "expect" "pub" "fn" IDENT "(" ParamList ")" ["->" TypeExpr] ;
ExpectConstDecl = "expect" "pub" "const" IDENT ["?"] ":" TypeExpr ;

ParamList    = [Param ("," Param)* [","]] ;
Param        = IDENT ":" TypeExpr ;
```

- `ConstLiteral` permits `Unit`, `Bool`, `Int` (including negated), `Float` (including negated), plain `String`, and `List<String>` string-list literals (root `pub const` declarations are also persisted in `MRBC v3` metadata).
- `DefaultExpr` is an expression restricted to pure constructor and literal forms (`E0034` otherwise): the `ConstLiteral` scalars, `None`, `Some(e)`, `Ok(e)`, `Err(e)`, enum variants (`Kind::Text`, `mod.Kind::Text`, `Step::Run(e)`), list literals (`[]`, `["a"]`), map literals (`[:]`, `["g": "git"]`), record constructors (`Plugins()`, `Plugins(allow_env: ["FOO"])`, `mod.Plugins()`), and references to `const` items in scope (`PORT`, `defaults.PORT`). Function calls, operators, lambdas, locals, indexing, `?`, conditionals, and blocks are rejected. Each default is typechecked once against its field type in the scope of the module that declares the record, so `[]` and `[:]` take their types from the field and an importer writing `zdeck.Config()` gets defaults resolved in `zdeck`. Omitted fields are filled at every construction site; a nested record constructor fills its own omitted fields from its defaults. Explicit fields are evaluated in source order before any default; each construction gets a fresh value. Defaults compile to ordinary construction code (no bytecode format change).
- `ExpectFnDecl` and `ExpectConstDecl` are interface contracts: an interface module states the `pub fn` exports and `pub const` values a guest module must provide (`?` marks an optional constant). `expect` is contextual, not a keyword: only `expect pub` at item level starts a contract, so locals, functions, and methods named `expect` (`opt.expect("msg")`) are unaffected. Contract types resolve in the declaring module; an `expect pub const` type must be `Unit`, `Bool`, `Int`, `Float`, `String`, or `List<String>` (`E0034`), and contract names are unique per module and kind (`E0104`). Contracts emit no code and do not register names, so importing an interface module compiles identically with or without them; tools such as `morrow bindgen` read them from the analysis (`ModuleAnalysis::expect_exports` and `expect_consts`).
- A `TestDecl` with parameters is a property test: `test "reverse is an involution"(xs: List<Int>) { ... }`. Parameters may have any value type (`Unit`, `Bool`, `Int`, `Float`, `String`, `List`, `Map`, `Option`, `Result`, records, and enums) and are bound in the test body like function parameters; mocks see only their extern's arguments. The test compiles to a private function whose `FuncDesc` signature carries the parameter types, so the `MRBC` format is unchanged. The test runner generates arguments outside the VM from a deterministic SplitMix64 draw tape seeded by `(seed, test name, case index)` (default seed `0x5EED0007`; `morrow test` runs 16 cases per property, `morrow test --fuzz` 256). Generated maps have sorted unique keys and floats are finite and canonical (never `NaN`, infinities, or `-0.0`). Integers include `0`, `1`, `-1`, `i64::MIN`, and `i64::MAX`. A case passes when the body returns; arguments that `Vm::start` refuses (for example, too large for the memory limit) discard the case. The first failing case is shrunk by editing its draw tape (deleting and zeroing chunks, lowering draws toward `0`) while the trap kind and innermost location stay the same (only the kind for `OutOfFuel`, `OutOfMemory`, and `CallDepthExceeded`), and the minimized case is recorded as a replayable transcript against the test runnable view, in which test and mock functions are exports.
- Omitting `-> TypeExpr` on `fn`, `extern fn`, or `expect pub fn` means `-> Unit`.
- Visibility: items are private to their module unless marked `pub`. Root module `pub fn` items are host-callable exports.
- Modules are supplied in memory via `SourceSet` (sans-I/O). `import foo` binds qualified access `foo.item` and `foo.Enum::Variant`. Import cycles are a compile error.
- Host interfaces are written as ordinary Morrow modules containing `pub record`, `pub enum`, and `pub extern fn` declarations.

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
Block     = "{" Stmt* [Expr] "}" ;
Stmt         = LetStmt | LetElseStmt | AssignStmt | ForStmt | WhileStmt | BreakStmt | ContinueStmt | ReturnStmt | ExprStmt ;

LetStmt      = "let" ["mut"] (IDENT | "_") [":" TypeExpr] "=" Expr ;
LetElseStmt  = "let" Pattern "=" Expr "else" Block ;
AssignStmt   = LValue ("=" | "+=" | "-=" | "*=" | "/=" | "%=") Expr ;
LValue       = IDENT ("." IDENT | "[" Expr "]")* ;
ForStmt      = "for" IDENT ["," IDENT] "in" Expr Block ;
WhileStmt    = "while" Expr Block ;
BreakStmt    = "break" ;
ContinueStmt = "continue" ;
ReturnStmt   = "return" [Expr] ;
ExprStmt     = Expr ;
```

- `for x in list` iterates elements of a `List<T>` snapshot; `for i, x in list` also binds the 0-based `Int` index.
- `for i in lo..hi` iterates `lo <= i < hi`; `for i in lo..=hi` iterates `lo <= i <= hi` (without overflowing at `i64::MAX`).
- `for k, v in map` iterates entries of a `Map<K, V>` snapshot in sorted key order.
- An `ExprStmt` must evaluate to `Unit`; discarding a non-`Unit` value requires `let _ = expr`.
- The final expression of a `Block` (with no trailing `;` if it is the tail expression) yields the block's value; otherwise the block yields `()`.

## 6. Expressions & Operator Precedence

From highest to lowest precedence:

1. Primary literals, grouped `(expr)`, `if`, `match`, blocks, identifiers, module-qualified items (`mod.item`, `Enum::Variant`, `mod.Enum::Variant`).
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
  - `_` (wildcard), `ident` (binding), `Bool`/`Int`/`String` literals
  - `None`, `Some(pat)`, `Ok(pat)`, `Err(pat)`
  - `[mod.]Enum::Variant` or `[mod.]Enum::Variant(pat, ...)` (nested sub-patterns allowed)
  - `[mod.]Record(field: pat, shorthand, ..)` (record patterns; `..` omits remaining fields)
  - `pat1 | pat2` (binding-free or-patterns)
- Inline lambdas (`|x| expr`, `|acc, x| expr`, `|| expr`) are accepted in higher-order `List`, `Option`, and `Result` methods and in `mock` declarations.

## 7. Canonical Formatting (`morrow fmt`)

- 4-space indentation, LF line endings, trailing newline at EOF.
- Spaces around binary operators and `=`, `->`, `=>`; no spaces inside `(...)` or `[...]`.
- No semicolons in formatted multi-line output.
- One blank line between top-level items.
- Trailing commas on multi-line argument/field/literal lists.
- A leading shebang line is kept verbatim on line 1 (a CRLF ending becomes LF), followed by one blank line when the source had one.
- Formatting is strictly idempotent: `fmt(fmt(src)) == fmt(src)`.

## 8. Standalone Scripts (`morrow` CLI)

- A script may start with a shebang (section 1) and run directly: `#!/usr/bin/env morrow` makes `./tool.mr args...` equivalent to `morrow run ./tool.mr args...`. Arguments after the script reach `sys.args()` and a `pub fn main(args: List<String>)`.
- `import sys` resolves to the built-in CLI host interface (`morrow_project::SYS_INTERFACE`) in every project-aware tool (`check`, `test`, `reach`, `run`, `lsp`). `sys` is reserved: a `--lib sys=...`, a `[libs] sys` entry, or a `sys.mr` under a module root is an error. Hosts that build their own `SourceSet` do not get `sys` unless they add the module themselves.
- Only `morrow run` implements `sys`, behind explicit permissions: `--allow-stdin`, `--allow-read[=path]`, `--allow-write[=path]`, `--allow-env[=VAR]`, `--allow-exec[=cmd]`, `--allow-clock`, or `-A`. `sys.args`, `sys.eprint`, `sys.eprintln`, and `sys.exit` need none; `sys.print` and `sys.println` need none but are refused with `--json`.
- Before executing any instruction, `morrow run` computes `export_reaches` for the export, checks every reachable `sys.*` signature against the interface, and refuses to start if a reachable function needs a permission that was not granted. `morrow run --plan [--json]` prints the same analysis without running.
- Scoped grants are enforced again on every call. Paths resolve through symlinks and must lie inside a granted root, compared whole component by component. A denied call traps with `HostError`, so a script cannot catch the denial.
- The core compiler, VM, and standard library stay sans-I/O: `sys` exists only as Morrow source plus the CLI's host implementation. `--record` transcripts (mode `0600` on Unix) capture every `sys` reply, so `morrow replay` reproduces a run offline without touching the filesystem, environment, or clock.
