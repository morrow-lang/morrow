# tree-sitter-morrow

A [Tree-sitter](https://tree-sitter.github.io/) grammar for Morrow v0.9 (`.mr` files). Zed, Neovim, and Helix use it for syntax highlighting, indentation, bracket matching, and the symbol outline.

The generated parser (`src/parser.c`, `src/grammar.json`, `src/node-types.json`, and `src/tree_sitter/`) is committed. Editors compile it directly, so you do not need Node.js or the Tree-sitter CLI just to use the grammar.

## What it covers

- Items: `import a.b [as alias]` and selective `import a.b { A, B }`, `[pub] const`, `[pub] type Name = Type`, `record` (with field defaults), `enum`, `impl TypeName { ... }` (with `self` and associated functions), `[pub] [pure] fn name[<T>](...) [uses [...]]`, `extern fn`, `expect pub [pure] fn ... [uses [...]]`, `expect pub const`, and `test "name"[(params)] { mock ... }`.
- Statements: `let [mut]`, irrefutable `let PATTERN = value` destructuring and `let PATTERN = value else { ... }`, assignments (`=`, `+=`, `-=`, `*=`, `/=`, `%=`), `for x in ...`, `for i, x in ...`, `while`, `while let`, `break`, `continue`, `return`.
- Expressions: pipelines `|>`, lambdas `|x| ...` and `|| ...`, `if` and `if let`, `match` with guards, or-patterns, and range patterns (`0..=9`, `b'0'..=b'9'`), ranges `..` and `..=`, record literals `Name(field: v)` / field puns `Name(x, y: v)` and updates `Name(..base, x)`, variants `Enum::Variant` and `module.Enum::Variant`, lists, maps (`[:]`, `["k": v]`), indexing, and `?`.
- Literals: integers and floats with `_` separators, ASCII byte literals (`b'a'`, `b'\n'`, `b'\x1f'`), strings with escapes, f-strings with format specs (`f"{x:?} {n:04x} {p:.2} {{literal}}"`), raw strings `r"..."` and `r#"..."#`, comments `//`, and doc comments `///`.

## How newlines work

Morrow ends a statement at a newline or `;`. A newline does not end the statement when:

- the line ends with an operator, `,`, `=`, `->`, `=>`, or `:`,
- the newline sits inside `(...)` or `[...]`, or
- the next line starts with `.`, `|>`, or `else`.

The external scanner in `src/scanner.c` handles this. It emits a hidden newline token only when the parser can end a statement at that point, and it looks ahead past blank and comment lines for a leading `.`, `|>`, or `else`. The scanner also lexes raw strings, because `r##"..."##` needs a matching count of `#` characters. It is plain C99 and builds without warnings under `-Wall -Wextra -Wpedantic`.

## Queries

| File | Used by | Purpose |
| --- | --- | --- |
| `queries/highlights.scm` | Zed, Neovim | Syntax highlighting. When several patterns match a node, the later one wins. |
| `queries/indents.scm` | Neovim | Auto-indentation (`@indent.begin`, `@indent.end`). Zed has its own version. |
| `queries/locals.scm` | Neovim | Scopes, definitions, and references. |
| `queries/outline.scm` | Zed | Symbol outline (`@item`, `@name`, `@context`). |
| `queries/brackets.scm` | Zed | Matching bracket pairs. |

The Zed extension keeps copies of `highlights.scm`, `outline.scm`, and `brackets.scm` in `editors/zed/languages/morrow/`. After changing one of them here, copy it there:

```sh
cp queries/{highlights,outline,brackets}.scm ../zed/languages/morrow/
```

Zed uses different indentation captures, so `editors/zed/languages/morrow/indents.scm` is maintained separately.

## Development

You need the [Tree-sitter CLI](https://tree-sitter.github.io/tree-sitter/creating-parsers/1-getting-started.html) 0.26 or newer.

```sh
# Regenerate src/ after editing grammar.js (ABI 14 keeps older editors working)
tree-sitter generate --abi 14

# Run the corpus tests in test/corpus/
tree-sitter test

# Parse every Morrow file in the repository; this must report zero failures
tree-sitter parse -p . --quiet --stat \
  ../../examples/*.mr ../../conformance/{run,host,limits}/*.mr

# Print the syntax tree of one file
tree-sitter parse -p . ../../examples/hello.mr
```

To update the expected trees after an intended grammar change, run `tree-sitter test --update` and review the diff.

## License

MIT, like the rest of Morrow.
