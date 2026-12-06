# Morrow v0.1 Language Grammar & Syntax

## 1. Source Encoding & Lexical Structure

- Source files use UTF-8 encoding and the `.mr` extension.
- **Comments:** `//` line comments and `///` doc comments run to end of line. Block comments are not part of v0.1.
- **Identifiers:** `[A-Za-z_][A-Za-z0-9_]*`.
- **Keywords:** `import`, `pub`, `const`, `record`, `enum`, `fn`, `extern`, `let`, `mut`, `if`, `else`, `match`, `for`, `in`, `while`, `break`, `continue`, `return`, `true`, `false`.
- **Reserved words (deferred past v0.1):** `async`, `await`, `trait`, `impl`, `type`, `comptime`, `defer`, `loop`, `struct`, `self`, `Self`.
- **Statement termination:** Statements terminate at a newline or `;`. A newline is suppressed (does not terminate a statement) when:
  1. Inside `(...)` or `[...]`.
  2. Immediately following a binary operator, `,`, `=`, `->`, `=>`, `+=`, `-=`, `*=`, `/=`, `%=`, or `:`.
  3. Immediately preceding `.` or `else`.
- **Blocks:** Curly braces `{ ... }` delimit blocks and declarations. Whitespace is otherwise insignificant, allowing one-line hooks (`pub fn ok(s: String) -> Bool { s.starts_with("g") }`) and lossless reformatting.

## 2. Literals

| Kind | Syntax | Notes |
| --- | --- | --- |
| Unit | `()` | The sole value of `Unit`. |
| Bool | `true`, `false` | |
| Int | `0`, `42`, `1_000_000` | Signed 64-bit (`i64`). `-9223372036854775808` is valid via unary negation of literal magnitude. |
| Float | `0.0`, `3.14`, `1.5e-4`, `1_000.25` | Finite binary64 (`f64`). Non-finite literals are a compile error. |
| String | `"hello\n"` | Literal UTF-8 string. Never interpolates `{}`. Escapes: `\\`, `\"`, `\n`, `\r`, `\t`, `\0`, `\u{HEX}`. |
| Interpolated string | `f"hi {name}, n={x + 1}"` | `{expr}` formats `Int`, `Float`, `Bool`, or `String`. `{{` and `}}` emit literal braces. Nested strings or blocks inside `{...}` are forbidden in v0.1. |
| List | `[]`, `[1, 2, 3]` | Trailing comma allowed. |
| Map | `[:]`, `["a": 1, "b": 2]` | Trailing comma allowed. Duplicate keys: later entry wins. |
| Record | `Point(x: 1, y: 2)` or `mod.Point(x: 1, y: 2)` | Named fields required; order independent, evaluated left-to-right, stored in declaration order. |
| Enum variant | `Kind::Branch`, `Step::Cargo(flags)`, `mod.Kind::Branch` | Positional payloads. Prelude constructors `Some(x)`, `None`, `Ok(x)`, `Err(e)` require no prefix. |

## 3. Top-Level Items

Nothing executes at module load time. Every module consists of top-level items:

```ebnf
Module       = Item* ;
Item         = ImportDecl | ConstDecl | RecordDecl | EnumDecl | FnDecl | ExternFnDecl ;

ImportDecl   = "import" IDENT ;
ConstDecl    = ["pub"] "const" IDENT [":" TypeExpr] "=" ConstLiteral ;
RecordDecl   = ["pub"] "record" IDENT "{" FieldDecl* "}" ;
FieldDecl    = IDENT ":" TypeExpr [","] ;
EnumDecl     = ["pub"] "enum" IDENT "{" VariantDecl* "}" ;
VariantDecl  = IDENT ["(" TypeExpr ("," TypeExpr)* [","] ")"] [","] ;
FnDecl       = ["pub"] "fn" IDENT "(" ParamList ")" ["->" TypeExpr] Block ;
ExternFnDecl = ["pub"] "extern" "fn" IDENT "(" ParamList ")" ["->" TypeExpr] ;

ParamList    = [Param ("," Param)* [","]] ;
Param        = IDENT ":" TypeExpr ;
```

- `ConstLiteral` permits `Unit`, `Bool`, `Int` (including negated), `Float` (including negated), and plain `String` literals.
- Omitting `-> TypeExpr` on `fn` or `extern fn` means `-> Unit`.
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
Stmt      = LetStmt | AssignStmt | ForStmt | WhileStmt | BreakStmt | ContinueStmt | ReturnStmt | ExprStmt ;

LetStmt      = "let" ["mut"] (IDENT | "_") [":" TypeExpr] "=" Expr ;
AssignStmt   = LValue ("=" | "+=" | "-=" | "*=" | "/=" | "%=") Expr ;
LValue       = IDENT ("." IDENT | "[" Expr "]")* ;
ForStmt      = "for" IDENT ["," IDENT] "in" Expr Block ;
WhileStmt    = "while" Expr Block ;
BreakStmt    = "break" ;
ContinueStmt = "continue" ;
ReturnStmt   = "return" [Expr] ;
ExprStmt     = Expr ;
```

- `for x in list` iterates elements of a `List<T>` snapshot.
- `for i in lo..hi` iterates `Int` values `lo <= i < hi` (evaluating `lo` and `hi` once).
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
6. Range (non-assoc, valid in `for` header): `a..b`.
7. Comparison (non-assoc): `<`, `<=`, `>`, `>=`.
8. Equality (non-assoc): `==`, `!=`.
9. Logical AND (left-assoc, short-circuit): `&&`.
10. Logical OR (left-assoc, short-circuit): `||`.

### `if` and `match`

- `if cond { a } else if cond2 { b } else { c }` is an expression. `cond` must be `Bool`. An `if` without `else` must have a `Unit` body and has type `Unit`.
- `match scrutinee { pat => expr, ... }` is an expression. Arms are separated by `,` or newline. Pattern forms:
  - `_` (wildcard)
  - `ident` (binding)
  - `Bool`, `Int` (with optional leading `-`), or `String` literal
  - `None`, `Some(pat)`, `Ok(pat)`, `Err(pat)`
  - `[mod.]Enum::Variant` or `[mod.]Enum::Variant(pat, ...)` (nested sub-patterns allowed)

## 7. Canonical Formatting (`morrow fmt`)

- 4-space indentation, LF line endings, trailing newline at EOF.
- Spaces around binary operators and `=`, `->`, `=>`; no spaces inside `(...)` or `[...]`.
- No semicolons in formatted multi-line output.
- One blank line between top-level items.
- Trailing commas on multi-line argument/field/literal lists.
- Formatting is strictly idempotent: `fmt(fmt(src)) == fmt(src)`.
