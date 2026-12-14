//! `morrow explain`: long-form documentation for every diagnostic code.

use std::fmt::Write as _;

use crate::args::ExplainArgs;
use crate::report::{self, Failure};

/// How the examples of an entry are checked by the unit tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "only the unit tests compile the examples")
)]
enum Verify {
    /// `broken` reports the code and `fixed` compiles cleanly as a single `main` module.
    Both,
    /// The example needs several files, huge input, or a compiler bug to reproduce.
    No,
}

/// One documented diagnostic code.
struct Entry {
    code: &'static str,
    title: &'static str,
    explanation: &'static str,
    broken: &'static str,
    fixed: &'static str,
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "only the unit tests compile the examples")
    )]
    verify: Verify,
}

const ENTRIES: &[Entry] = &[
    Entry {
        code: "E0002",
        title: "invalid module set",
        explanation: "The host passed a module set that cannot be compiled: a module name is \
empty, reserved for the standard library (`std` or `std.*`), or used twice. Fix the names \
the host registers, or the `--lib` names on the command line.",
        broken: "morrow check --lib std=mystd.mr main.mr",
        fixed: "morrow check --lib mystd=mystd.mr main.mr",
        verify: Verify::No,
    },
    Entry {
        code: "E0010",
        title: "reserved word used as an identifier",
        explanation: "Keywords such as `let`, `match`, `fn`, `impl`, and `self`, and words \
reserved for future versions such as `loop`, `trait`, and `async`, cannot name variables, \
functions, or fields.",
        broken: "fn count() -> Int {\n    let loop = 3\n    loop\n}",
        fixed: "fn count() -> Int {\n    let laps = 3\n    laps\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0011",
        title: "unexpected character",
        explanation: "The lexer found a character that does not start any token. Logical \
operators are doubled (`&&`, `||`); there are no bitwise operators.",
        broken: "fn both(a: Bool, b: Bool) -> Bool {\n    a & b\n}",
        fixed: "fn both(a: Bool, b: Bool) -> Bool {\n    a && b\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0012",
        title: "float literal is not finite",
        explanation: "A float literal overflows binary64 and would become infinity. Morrow \
floats are always finite; write a value within range.",
        broken: "fn huge() -> Float {\n    1e999\n}",
        fixed: "fn huge() -> Float {\n    1e300\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0013",
        title: "integer literal out of range",
        explanation: "`Int` is a signed 64-bit integer. Literals above 9223372036854775807 do \
not fit; only `-9223372036854775808` is allowed, directly after unary `-`.",
        broken: "fn big() -> Int {\n    9223372036854775808\n}",
        fixed: "fn big() -> Int {\n    9223372036854775807\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0014",
        title: "unterminated string literal",
        explanation: "A string literal is missing its closing quote. Plain strings end on the \
same line; use a raw string `r#\"...\"#` for text that spans lines.",
        broken: "fn greet() -> String {\n    \"hello\n}",
        fixed: "fn greet() -> String {\n    \"hello\"\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0015",
        title: "invalid escape sequence",
        explanation: "Strings support the escapes `\\\\`, `\\\"`, `\\n`, `\\r`, `\\t`, `\\0`, \
and `\\u{HEX}`. Any other backslash sequence is an error; escape the backslash or use a raw \
string.",
        broken: "fn dir() -> String {\n    \"C:\\path\"\n}",
        fixed: "fn dir() -> String {\n    r\"C:\\path\"\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0016",
        title: "malformed f-string",
        explanation: "An `f\"...\"` string has an empty `{}` interpolation, an unmatched `}`, \
a nested `{` inside an interpolation, or an invalid format specification (such as width or \
precision above 256, or an unknown specifier). Write `{{` and `}}` for literal braces.",
        broken: "fn hello(name: String) -> String {\n    f\"hello {}\"\n}",
        fixed: "fn hello(name: String) -> String {\n    f\"hello {name}\"\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0017",
        title: "malformed numeric literal",
        explanation: "A number has an invalid suffix or a misplaced `_` separator. Literals \
carry no units or type suffixes, and every `_` must be followed by a digit.",
        broken: "fn width() -> Int {\n    10px\n}",
        fixed: "fn width() -> Int {\n    10\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0018",
        title: "malformed ASCII byte literal",
        explanation: "Byte literals `b'...'` represent a single ASCII byte (`0..=255`) as an \
`Int`. Supported escapes are `\\n`, `\\r`, `\\t`, `\\\\`, `\\'`, `\\0`, and `\\xHH`.",
        broken: "fn byte() -> Int {\n    b'ab'\n}",
        fixed: "fn byte() -> Int {\n    b'a'\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0020",
        title: "syntax nesting too deep",
        explanation: "Expressions or blocks nest deeper than the compiler's limit, which keeps \
parsing bounded for untrusted input. Split the expression with `let` bindings or helper \
functions.",
        broken: "fn deep() -> Int {\n    ((((((((((((((((((((1))))))))))))))))))))  // ...hundreds of levels\n}",
        fixed: "fn deep() -> Int {\n    let inner = 1\n    inner\n}",
        verify: Verify::No,
    },
    Entry {
        code: "E0021",
        title: "source file too large",
        explanation: "A module exceeds the maximum source size. Split it into several modules \
and `import` them.",
        broken: "// main.mr: a single file larger than the source size limit",
        fixed: "// main.mr\nimport tables\n\n// tables.mr holds the bulk data",
        verify: Verify::No,
    },
    Entry {
        code: "E0030",
        title: "syntax error",
        explanation: "The parser expected one thing and found another. The message names \
both; the most common causes are an unclosed `(`, `[`, or `{`, a missing comma, or record \
syntax without the record name.",
        broken: "fn one( -> Int {\n    1\n}",
        fixed: "fn one() -> Int {\n    1\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0031",
        title: "invalid assignment target",
        explanation: "Only a variable, a field path (`p.x`), or an index path (`xs[0]`) can \
appear on the left of `=` or a compound assignment.",
        broken: "fn bump() -> Int {\n    let mut x = 1\n    x + 1 = 2\n    x\n}",
        fixed: "fn bump() -> Int {\n    let mut x = 1\n    x = x + 1\n    x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0032",
        title: "chained comparison",
        explanation: "Comparison and range operators are non-associative, so `a < b < c` is \
rejected instead of silently comparing a `Bool` with `c`. Combine the tests with `&&`.",
        broken: "fn in_range(x: Int) -> Bool {\n    0 < x < 10\n}",
        fixed: "fn in_range(x: Int) -> Bool {\n    0 < x && x < 10\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0034",
        title: "value is not a constant expression",
        explanation: "`const` values and record field defaults are evaluated without running \
code. Use scalar literals or homogeneous lists and maps of literals. Annotate ambiguous empty collections. Root `pub const` metadata supports Unit, Bool, Int, Float, plain String and List<String>. A \
record field default may also be `None`, `Some(..)`, `Ok(..)`, `Err(..)`, an enum variant, a \
list or map literal (`[]` and `[:]` take their types from the field), a nested record \
constructor such as `Plugins()` or `Plugins(allow_env: [\"HOME\"])` (which fills its own \
defaults), or a `const` of the declaring module or an imported module. Function calls, \
operators, lambdas, locals, conditionals, and blocks are not allowed; compute derived values \
in a function. An `expect pub const` must have one of the `pub const` types above.",
        broken: "fn default_port() -> Int {\n    8080\n}\n\nrecord Config {\n    port: Int = default_port(),\n}",
        fixed: "const DEFAULT_PORT = 8080\n\nrecord Config {\n    port: Int = DEFAULT_PORT,\n    tags: List<String> = [],\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0100",
        title: "module not found",
        explanation: "The root module or an imported module is not in the module set. Pass \
it with `--lib <name>=<path>`, list it under `[libs]` in `morrow.toml`, or place it below \
a `[modules].roots` directory.",
        broken: "import geometry\n\nfn area() -> Int {\n    geometry.square(3)\n}",
        fixed: "# morrow.toml\n[libs]\ngeometry = \"lib/geometry.mr\"",
        verify: Verify::No,
    },
    Entry {
        code: "E0101",
        title: "import cycle",
        explanation: "Modules import each other in a cycle. Move the shared items into a third \
module that both import.",
        broken: "// a.mr\nimport b\n\n// b.mr\nimport a",
        fixed: "// a.mr\nimport shared\n\n// b.mr\nimport shared",
        verify: Verify::No,
    },
    Entry {
        code: "E0102",
        title: "private item or conflicting import",
        explanation: "An item of another module is used but not marked `pub`, or two imports \
bind the same name. Mark the item `pub`, or give one import an alias with `as`.",
        broken: "// geometry.mr\nfn square(n: Int) -> Int { n * n }\n\n// main.mr\nimport geometry\nfn nine() -> Int { geometry.square(3) }",
        fixed: "// geometry.mr\npub fn square(n: Int) -> Int { n * n }",
        verify: Verify::No,
    },
    Entry {
        code: "E0103",
        title: "unknown name",
        explanation: "A variable, function, type, or module item is not defined where it is \
used. Check the spelling (the hint suggests the closest name), declare it with `let`, or \
`import` its module.",
        broken: "fn total() -> Int {\n    let count = 1\n    count + missing\n}",
        fixed: "fn total() -> Int {\n    let count = 1\n    let missing = 2\n    count + missing\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0104",
        title: "duplicate definition",
        explanation: "Two items in one module share a name, a module is imported twice, or an \
item reuses a reserved built-in name. Rename or remove one of them.",
        broken: "fn twice(x: Int) -> Int { x * 2 }\nfn twice(x: Int) -> Int { x + x }",
        fixed: "fn twice(x: Int) -> Int { x * 2 }\nfn double(x: Int) -> Int { x + x }",
        verify: Verify::Both,
    },
    Entry {
        code: "E0105",
        title: "invalid test name",
        explanation: "Test names must be non-empty and unique within a module, so reports \
and `morrow test --json` can identify every test.",
        broken: "test \"adds\" {\n    assert_eq(1 + 1, 2)\n}\n\ntest \"adds\" {\n    assert_eq(2 + 2, 4)\n}",
        fixed: "test \"adds one\" {\n    assert_eq(1 + 1, 2)\n}\n\ntest \"adds two\" {\n    assert_eq(2 + 2, 4)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0106",
        title: "cannot selectively import an `extern fn`",
        explanation: "Selective imports (`import host { Candidate, helper }`) allow types, \
constants, and plain functions, but never `extern fn` items. Host calls must remain \
module-qualified at every call site so capability usage stays visible.",
        broken: "// main.mr\nimport host { fetch }\n\nfn run() -> Int {\n    fetch()\n}",
        fixed: "// main.mr\nimport host\n\nfn run() -> Int {\n    host.fetch()\n}",
        verify: Verify::No,
    },
    Entry {
        code: "E0110",
        title: "infinite recursive type, cyclic alias, or cyclic default",
        explanation: "A type alias expands to itself, a recursive record or enum has no finite \
value, or a record field default evaluates itself in a cycle. Recursive records and enums are \
allowed when each recursive type has a finite value. Break the cycle through `Option<...>`, `List<...>`, \
`Map<K, ...>`, a `Result` with a finite side, or an `enum` with a finite base variant. Type \
aliases expand transparently, so they can never be cyclic.",
        broken: "record Node {\n    value: Int,\n    next: Node,\n}",
        fixed: "record Node {\n    value: Int,\n    next: Option<Node>,\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0111",
        title: "type nests too deeply",
        explanation: "A type nests more levels than the compiler allows, or a type alias \
expands through too many other aliases. Flatten it with a named record.",
        broken: "type Grid = List<List<List<List<List<List<List<List<Int>>>>>>>>  // ...and deeper",
        fixed: "record Cell { value: Int }\ntype Grid = List<List<Cell>>",
        verify: Verify::No,
    },
    Entry {
        code: "E0112",
        title: "strict configuration defaults are too large",
        explanation: "Repeated nesting can expand a short source file into many copies of a default. Strict configuration limits the total expanded defaults. Supply large collections as inputs or construct them once in a metered function.",
        broken: "record Group { a: Child = Child(), b: Child = Child() } // repeated at many levels",
        fixed: "record Group { children: List<Child> = [] }",
        verify: Verify::No,
    },
    Entry {
        code: "E0200",
        title: "mismatched types",
        explanation: "A value has a different type than its context requires: a `let` \
annotation, a parameter, a return type, a field, or a constant annotation.",
        broken: "fn five() -> Int {\n    let n: Int = \"five\"\n    n\n}",
        fixed: "fn five() -> Int {\n    let n: Int = 5\n    n\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0201",
        title: "cannot infer type",
        explanation: "An empty list `[]`, an empty map `[:]`, `None`, `Ok(..)`, or `Err(..)` has \
no context to fix its element types. Add a type annotation.",
        broken: "fn empty() -> Int {\n    let xs = []\n    xs.len()\n}",
        fixed: "fn empty() -> Int {\n    let xs: List<Int> = []\n    xs.len()\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0202",
        title: "wrong number of arguments",
        explanation: "A function, method, constructor, or `mock` is called with a different \
number of arguments than it declares.",
        broken: "fn add(a: Int, b: Int) -> Int { a + b }\n\nfn three() -> Int {\n    add(1)\n}",
        fixed: "fn add(a: Int, b: Int) -> Int { a + b }\n\nfn three() -> Int {\n    add(1, 2)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0203",
        title: "unknown field, method, or variant",
        explanation: "The value's type has no field, method, or enum variant with that name. \
The hint suggests the closest existing name; methods are called with `()`.",
        broken: "record Point { x: Int, y: Int }\n\nfn depth(p: Point) -> Int {\n    p.z\n}",
        fixed: "record Point { x: Int, y: Int }\n\nfn depth(p: Point) -> Int {\n    p.x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0204",
        title: "invalid operation for this type",
        explanation: "An operator, compound assignment, or loop form does not apply to the \
operand types, for example `-=` on a `String`, or two loop variables over a range. Join lists with `left.concat(right)` instead of `+`.",
        broken: "fn sum() -> Int {\n    let mut total = 0\n    for i, x in 0..3 {\n        total += x\n    }\n    total\n}",
        fixed: "fn sum() -> Int {\n    let mut total = 0\n    for x in 0..3 {\n        total += x\n    }\n    total\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0205",
        title: "invalid map key type",
        explanation: "Map keys must be `Int` or `String`, so iteration order and equality are \
deterministic.",
        broken: "fn flags() -> Int {\n    let m: Map<Bool, Int> = [:]\n    m.len()\n}",
        fixed: "fn flags() -> Int {\n    let m: Map<String, Int> = [:]\n    m.len()\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0206",
        title: "invalid record construction",
        explanation: "Records are built with named fields (`Point(x: 1, y: 2)`) or field-pun \
shorthand (`Point(x, y)`), and every field must exist on the record.",
        broken: "record Point { x: Int, y: Int }\n\nfn origin() -> Point {\n    Point(0, 0)\n}",
        fixed: "record Point { x: Int, y: Int }\n\nfn origin() -> Point {\n    Point(x: 0, y: 0)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0207",
        title: "invalid use of a name",
        explanation: "A name is used in a way its kind does not allow: a module used as a \
value, an enum variant with a payload used without one, or `mock` on a function that is not \
an `extern fn`. Only host functions can be mocked in tests.",
        broken: "fn fetch(key: String) -> Int { 1 }\n\ntest \"fetch is mocked\" {\n    mock fetch = |key| 2\n    assert_eq(fetch(\"a\"), 2)\n}",
        fixed: "extern fn fetch(key: String) -> Int\n\ntest \"fetch is mocked\" {\n    mock fetch = |key| 2\n    assert_eq(fetch(\"a\"), 2)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0210",
        title: "mutation of an immutable binding",
        explanation: "Bindings are immutable unless declared with `let mut`. Assignments, \
compound assignments, and mutating methods such as `push` need a mutable local; items and \
temporaries can never be mutated. `morrow fix` applies the `let mut` fix automatically.",
        broken: "fn count() -> Int {\n    let x = 1\n    x = 2\n    x\n}",
        fixed: "fn count() -> Int {\n    let mut x = 1\n    x = 2\n    x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0220",
        title: "`?` cannot convert the error type",
        explanation: "`?` returns the error early, so the error type of the operand must match \
the enclosing function's `Result` error type. Convert it with `.map_err(...)` first, or \
change the return type.",
        broken: "fn parse(s: String) -> Result<Int, String> { Err(s) }\n\nfn run() -> Result<Int, Int> {\n    let n = parse(\"1\")?\n    Ok(n)\n}",
        fixed: "fn parse(s: String) -> Result<Int, String> { Err(s) }\n\nfn run() -> Result<Int, String> {\n    let n = parse(\"1\")?\n    Ok(n)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0221",
        title: "`break` or `continue` outside a loop",
        explanation: "`break` and `continue` are only valid inside `for` or `while`.",
        broken: "fn stop() {\n    break\n}",
        fixed: "fn stop() {\n    while true {\n        break\n    }\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0225",
        title: "`let ... else` block does not diverge",
        explanation: "The `else` block of `let pattern = value else { ... }` runs when the \
pattern does not match, so it must leave the scope with `return`, `break`, or `continue`.",
        broken: "fn value(o: Option<Int>) -> Int {\n    let Some(x) = o else {\n        0\n    }\n    x\n}",
        fixed: "fn value(o: Option<Int>) -> Int {\n    let Some(x) = o else {\n        return 0\n    }\n    x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0230",
        title: "unused value",
        explanation: "An expression statement must have type `Unit`. Silently dropping a \
result hides bugs, so discard it explicitly with `let _ = ...`.",
        broken: "fn double(x: Int) -> Int { x * 2 }\n\nfn run() -> Int {\n    double(2)\n    0\n}",
        fixed: "fn double(x: Int) -> Int { x * 2 }\n\nfn run() -> Int {\n    let _ = double(2)\n    0\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0240",
        title: "non-exhaustive match",
        explanation: "A `match` must handle every possible value. Add arms for the patterns \
the message lists, or a final `_ => ...` arm. Guarded arms do not count toward \
exhaustiveness.",
        broken: "enum Light { Red, Green }\n\nfn go(l: Light) -> Bool {\n    match l {\n        Light::Green => true,\n    }\n}",
        fixed: "enum Light { Red, Green }\n\nfn go(l: Light) -> Bool {\n    match l {\n        Light::Green => true,\n        Light::Red => false,\n    }\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0241",
        title: "wrong number of fields in a pattern",
        explanation: "A variant pattern must list exactly as many sub-patterns as the variant \
has payload fields. Use `_` for fields you do not need.",
        broken: "enum Shape { Circle(Float), Dot }\n\nfn radius(s: Shape) -> Float {\n    match s {\n        Shape::Circle(r, extra) => r,\n        Shape::Dot => 0.0,\n    }\n}",
        fixed: "enum Shape { Circle(Float), Dot }\n\nfn radius(s: Shape) -> Float {\n    match s {\n        Shape::Circle(r) => r,\n        Shape::Dot => 0.0,\n    }\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0242",
        title: "refutable pattern in `let` binding",
        explanation: "A `let <pattern> = <value>` binding without `else` only accepts an \
irrefutable pattern that matches every value of its type (such as a record destructuring). \
For a refutable pattern like `Some(x)` or an enum variant, add a diverging `else { ... }` \
block.",
        broken: "fn unwrap_or_zero(o: Option<Int>) -> Int {\n    let Some(x) = o\n    x\n}",
        fixed: "fn unwrap_or_zero(o: Option<Int>) -> Int {\n    let Some(x) = o else {\n        return 0\n    }\n    x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0245",
        title: "or-pattern binds a variable",
        explanation: "Alternatives joined with `|` cannot bind variables. Match the \
alternatives in separate arms to use their values.",
        broken: "enum Size { Small(Int), Large(Int) }\n\nfn amount(s: Size) -> Int {\n    match s {\n        Size::Small(n) | Size::Large(n) => n,\n    }\n}",
        fixed: "enum Size { Small(Int), Large(Int) }\n\nfn amount(s: Size) -> Int {\n    match s {\n        Size::Small(n) => n,\n        Size::Large(n) => n,\n    }\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0310",
        title: "lambda outside a supported position",
        explanation: "Lambdas are only accepted inline as arguments to higher-order `List`, \
`Option`, and `Result` methods (such as `map`, `filter`, and `fold`) and in `mock` \
declarations. They cannot be stored in variables.",
        broken: "fn bump(xs: List<Int>) -> List<Int> {\n    let f = |x| x + 1\n    xs\n}",
        fixed: "fn bump(xs: List<Int>) -> List<Int> {\n    xs.map(|x| x + 1)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0311",
        title: "expected an inline lambda or function reference",
        explanation: "Higher-order methods take an inline lambda (`|x| ...`) or a named \
function reference (`double`, `mod.helper`), not an arbitrary value.",
        broken: "fn all(xs: List<Int>) -> List<Int> {\n    xs.map(42)\n}",
        fixed: "fn double(x: Int) -> Int { x * 2 }\n\nfn all(xs: List<Int>) -> List<Int> {\n    xs.map(double)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0312",
        title: "lambda mutates an enclosing local",
        explanation: "Lambdas may read locals of the enclosing function but not assign or \
mutate them. Accumulate with `fold`, or use a `for` loop.",
        broken: "fn total(xs: List<Int>) -> Int {\n    let mut sum = 0\n    let _ = xs.map(|x| {\n        sum += x\n        x\n    })\n    sum\n}",
        fixed: "fn total(xs: List<Int>) -> Int {\n    let mut sum = 0\n    for x in xs {\n        sum += x\n    }\n    sum\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0313",
        title: "control flow escapes a lambda",
        explanation: "`return`, `?`, `break`, and `continue` cannot leave a lambda body; the \
lambda's value is its final expression.",
        broken: "fn bump(xs: List<Int>) -> List<Int> {\n    xs.map(|x| {\n        return x + 1\n    })\n}",
        fixed: "fn bump(xs: List<Int>) -> List<Int> {\n    xs.map(|x| x + 1)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0320",
        title: "type has no JSON form",
        explanation: "`to_json` and `parse_json` need a type with a canonical, unambiguous JSON \
form. Maps with `Int` keys, `Option<Unit>`, and nested `Option<Option<_>>` have none.",
        broken: "fn encode() -> String {\n    let m: Map<Int, String> = [:]\n    m.to_json()\n}",
        fixed: "fn encode() -> String {\n    let m: Map<String, String> = [:]\n    m.to_json()\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0340",
        title: "invalid capability contract spelling",
        explanation: "Each capability contract has one canonical spelling: write `pure fn` \
for an empty capability ceiling (never `uses []`), and do not combine `pure` with `uses [...]`.",
        broken: "fn answer() -> Int uses [] {\n    42\n}",
        fixed: "pure fn answer() -> Int {\n    42\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0341",
        title: "unknown extern in `uses [...]`",
        explanation: "Every entry in a `uses [...]` capability ceiling must name an `extern fn` \
in scope using the canonical name `morrow reach` prints (for example `zdeck.env` or \
`sys.read_text`).",
        broken: "fn run() -> Int uses [missing] {\n    1\n}",
        fixed: "extern fn clock() -> Int\n\nfn run() -> Int uses [clock] {\n    clock()\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0342",
        title: "capability contract violation",
        explanation: "A function annotated with `pure` or `uses [...]` (or an exported function \
checked against an `expect` capability ceiling) transitively reaches an `extern fn` that its \
capability contract does not permit. Either remove the disallowed call or add the capability \
to `uses [...]`.",
        broken: "extern fn clock() -> Int\n\npure fn now() -> Int {\n    clock()\n}",
        fixed: "extern fn clock() -> Int\n\nfn now() -> Int uses [clock] {\n    clock()\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0350",
        title: "invalid generic function declaration or call",
        explanation: "Generic functions (`fn f<T>(...)`) are monomorphized at compile time. \
Root module `pub fn` exports must be concrete (not generic), type parameters must be unique \
and inferable from the call arguments, and every occurrence of a type parameter must unify to \
the same concrete type.",
        broken: "pub fn id<T>(x: T) -> T {\n    x\n}",
        fixed: "fn id<T>(x: T) -> T {\n    x\n}\n\npub fn id_int(x: Int) -> Int {\n    id(x)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0351",
        title: "polymorphic recursion or specialization limit exceeded",
        explanation: "A generic function cannot instantiate itself recursively with an \
ever-growing type argument (polymorphic recursion), and monomorphization is capped at a \
bounded number of specializations and nesting depth.",
        broken: "fn grow<T>(x: T) -> Int {\n    grow([x])\n}\n\nfn run() -> Int {\n    grow(1)\n}",
        fixed: "fn depth(xs: List<Int>) -> Int {\n    xs.len()\n}\n\nfn run() -> Int {\n    depth([1])\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0410",
        title: "value does not satisfy a refined type",
        explanation: "A refined type (`type Percent = Int where self >= 0 && self <= 100`) is \
its base type plus a pure predicate. Where a refined type is expected (an argument, a return \
value, a `let` annotation, or a record field), the compiler must prove the value satisfies \
the predicate: from literals, constants, earlier comparisons, or another value of the same \
refined type. When the value definitely violates the predicate, or the compiler cannot prove \
it holds, check it at runtime with `Percent.of(value)`, which returns `Option<Percent>`. \
Refined values are accepted anywhere their base type is expected.",
        broken: "type Percent = Int where self >= 0 && self <= 100\n\nfn label(p: Percent) -> Int {\n    p\n}\n\nfn run(x: Int) -> Int {\n    label(x)\n}",
        fixed: "type Percent = Int where self >= 0 && self <= 100\n\nfn label(p: Percent) -> Int {\n    p\n}\n\nfn run(x: Int) -> Int {\n    match Percent.of(x) {\n        Some(p) => label(p),\n        None => 0,\n    }\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0412",
        title: "argument violates a host policy",
        explanation: "A host policy is a refined type on an `extern fn` parameter, or a refined \
type with an `else \"message\"`. The host relies on it, so a call that always breaks it is a \
compile error with the policy's message. When an omitted record field takes a declared \
default that breaks the policy, the diagnostic names the default and offers a fix that adds \
the required field. The runtime check before the host call stays in place either way.",
        broken: "enum Visibility {\n    Public,\n    Internal,\n}\n\nrecord Note {\n    body: String,\n    visibility: Visibility = Visibility::Public,\n}\n\ntype InternalNote = Note where self.visibility == Visibility::Internal else \"an internal note could become public\"\n\nextern fn post_note(note: InternalNote)\n\nfn run() {\n    post_note(Note(body: \"triage\"))\n}",
        fixed: "enum Visibility {\n    Public,\n    Internal,\n}\n\nrecord Note {\n    body: String,\n    visibility: Visibility = Visibility::Public,\n}\n\ntype InternalNote = Note where self.visibility == Visibility::Internal else \"an internal note could become public\"\n\nextern fn post_note(note: InternalNote)\n\nfn run() {\n    post_note(Note(body: \"triage\", visibility: Visibility::Internal))\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0413",
        title: "refined type used where its predicate is not checked",
        explanation: "Morrow checks a refined type's predicate on function and `extern fn` \
parameters and results, record fields, and `let` bindings. It cannot check the predicate for \
every element of a container or in a generic signature, so v1.0 rejects a refined type in \
these places: a type argument of `List`, `Map`, `Option`, or `Result` (also through a plain \
alias such as `type Levels = List<Percent>`), an enum variant payload, a generic function \
signature, a constant, a lambda or mock parameter, and a property test parameter. Use the \
base type there and check each value with `Percent.of(value)` where you use it, or wrap the \
value in a record with a `Percent` field. Records are checked: a host argument, a host \
result, or a `parse_json` result whose record fields hold refined types is checked at runtime \
at any depth, including inside lists and options.",
        broken: "type Percent = Int where self >= 0 && self <= 100\n\nextern fn set_levels(levels: List<Percent>)\n\nfn run() {\n    set_levels([10, 20])\n}",
        fixed: "type Percent = Int where self >= 0 && self <= 100\n\nrecord Level {\n    value: Percent,\n}\n\nextern fn set_levels(levels: List<Level>)\n\nfn run() {\n    set_levels([Level(value: 10), Level(value: 20)])\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0420",
        title: "call always violates a precondition",
        explanation: "A `requires` clause is a precondition checked when the function is \
entered; a call that breaks it traps. When the compiler can show that a call's arguments \
always break the clause, the call is a compile error. Change the arguments, or check the \
condition before calling.",
        broken: "fn ratio(a: Int, b: Int) -> Int\n    requires b != 0 else \"b must not be zero\"\n{\n    a / b\n}\n\nfn run() -> Int {\n    ratio(10, 0)\n}",
        fixed: "fn ratio(a: Int, b: Int) -> Int\n    requires b != 0 else \"b must not be zero\"\n{\n    a / b\n}\n\nfn run() -> Int {\n    ratio(10, 2)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0421",
        title: "return value always violates a postcondition",
        explanation: "An `ensures` clause is a postcondition over the parameters and `result`, \
checked on every normal return (the final expression, `return`, and `?`). When the compiler \
can show that a returned value always breaks the clause, the return is a compile error.",
        broken: "fn clamp(x: Int) -> Int\n    ensures result >= 0\n{\n    if x < 0 {\n        return -1\n    }\n    x\n}",
        fixed: "fn clamp(x: Int) -> Int\n    ensures result >= 0\n{\n    if x < 0 {\n        return 0\n    }\n    x\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0430",
        title: "`assume` outside a test",
        explanation: "`assume(cond)` discards the current test case when `cond` is false, so a \
property test only checks inputs that meet its precondition. It has no meaning outside a \
`test` block. In ordinary code, use `if` or `assert` instead.",
        broken: "fn half(x: Int) -> Int {\n    assume(x % 2 == 0)\n    x / 2\n}",
        fixed: "fn half(x: Int) -> Int {\n    x / 2\n}\n\ntest \"halving an even number doubles back\"(x: Int) {\n    assume(x % 2 == 0 && x < 1000000 && x > -1000000)\n    assert(half(x) * 2 == x)\n}",
        verify: Verify::Both,
    },
    Entry {
        code: "E0900",
        title: "internal compiler error",
        explanation: "The compiler produced bytecode that failed its own validation. This is \
a bug in Morrow, not in your script; please report it with the smallest script that \
reproduces it.",
        broken: "",
        fixed: "",
        verify: Verify::No,
    },
    Entry {
        code: "W0001",
        title: "unreachable match arm",
        explanation: "Earlier arms already cover every value this arm matches, so it can never \
run. Remove it, or move it above the arm that covers it.",
        broken: "fn sign(n: Int) -> String {\n    match n {\n        _ => \"any\",\n        0 => \"zero\",\n    }\n}",
        fixed: "fn sign(n: Int) -> String {\n    match n {\n        0 => \"zero\",\n        _ => \"any\",\n    }\n}",
        verify: Verify::Both,
    },
];

/// Upper-case `code`, and read a bare number such as `210` as `E0210`.
fn normalize(code: &str) -> String {
    let upper = code.trim().to_ascii_uppercase();
    if !upper.is_empty() && upper.chars().all(|c| c.is_ascii_digit()) {
        format!("E{upper:0>4}")
    } else {
        upper
    }
}

fn find(code: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|e| e.code == code)
}

fn indent(out: &mut String, snippet: &str) {
    for line in snippet.lines() {
        if line.is_empty() {
            out.push('\n');
        } else {
            let _ = writeln!(out, "    {line}");
        }
    }
}

fn render(entry: &Entry) -> String {
    let mut out = format!("{}: {}\n\n{}\n", entry.code, entry.title, entry.explanation);
    if !entry.broken.is_empty() {
        out.push_str("\nBroken:\n\n");
        indent(&mut out, entry.broken);
    }
    if !entry.fixed.is_empty() {
        out.push_str("\nFixed:\n\n");
        indent(&mut out, entry.fixed);
    }
    out
}

fn list() -> String {
    let mut out = String::new();
    for entry in ENTRIES {
        let _ = writeln!(out, "{}  {}", entry.code, entry.title);
    }
    out
}

pub fn explain(args: &ExplainArgs) -> Result<(), Failure> {
    let code = match args {
        ExplainArgs::List => return report::stdout(&list()),
        ExplainArgs::Code(code) => normalize(code),
    };
    if let Some(entry) = find(&code) {
        return report::stdout(&render(entry));
    }
    // Prefer a code from the same family (`E02xx` for `E021O`), then any code.
    let family = code.get(..3).unwrap_or(&code);
    let suggestion = morrow_core::closest(
        &code,
        ENTRIES
            .iter()
            .map(|e| e.code)
            .filter(|c| c.starts_with(family)),
    )
    .or_else(|| morrow_core::closest(&code, ENTRIES.iter().map(|e| e.code)))
    .map(|close| format!("; did you mean `{close}`?"))
    .unwrap_or_default();
    Err(Failure::Error(format!(
        "unknown error code `{code}`{suggestion} (run `morrow explain --list` for every code)"
    )))
}

#[cfg(test)]
mod tests {
    use morrow::{CompileOptions, Severity, SourceSet};

    use super::*;

    fn analyze(text: &str) -> Vec<morrow::Diagnostic> {
        let mut sources = SourceSet::new();
        sources.add("main", text).unwrap();
        let options = CompileOptions {
            limits: morrow::CompileLimits::default(),
            include_tests: true,
        };
        let diags = morrow::analyze(&sources, "main", &options).diagnostics;
        if !diags.is_empty() {
            return diags;
        }
        // Some checks (such as test names) run only in a full compile.
        morrow::compile_with_options(&sources, "main", &options)
            .err()
            .map(morrow::CompileError::into_diagnostics)
            .unwrap_or_default()
    }

    #[test]
    fn examples_reproduce_their_code_and_fixes_compile() {
        let mut problems = Vec::new();
        for entry in ENTRIES.iter().filter(|e| e.verify == Verify::Both) {
            let broken = analyze(entry.broken);
            if !broken.iter().any(|d| d.code == entry.code) {
                problems.push(format!(
                    "{}: broken example reports {:?}",
                    entry.code,
                    broken
                        .iter()
                        .map(|d| (d.code, d.message.as_str()))
                        .collect::<Vec<_>>()
                ));
            }
            let fixed = analyze(entry.fixed);
            if !fixed.is_empty() {
                problems.push(format!(
                    "{}: fixed example reports {:?}",
                    entry.code,
                    fixed
                        .iter()
                        .map(|d| (d.code, d.message.as_str()))
                        .collect::<Vec<_>>()
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }

    #[test]
    fn entries_are_sorted_unique_and_documented() {
        let codes: Vec<&str> = ENTRIES.iter().map(|e| e.code).collect();
        let mut sorted = codes.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(codes, sorted);
        for entry in ENTRIES {
            assert!(!entry.title.is_empty() && !entry.explanation.is_empty());
        }
        // Every warning code the CLI can print is documented.
        assert!(
            analyze(find("W0001").unwrap().broken)
                .iter()
                .any(|d| d.severity == Severity::Warning)
        );
    }

    #[test]
    fn normalizes_and_suggests() {
        assert_eq!(normalize(" e0210 "), "E0210");
        assert_eq!(normalize("210"), "E0210");
        assert_eq!(normalize("w0001"), "W0001");
        for typo in ["E021O", "e210"] {
            let Err(Failure::Error(message)) = explain(&ExplainArgs::Code(String::from(typo)))
            else {
                panic!("unknown code must fail");
            };
            assert!(message.contains("did you mean `E0210`?"), "{message}");
        }
        let Err(Failure::Error(message)) = explain(&ExplainArgs::Code(String::from("X9999")))
        else {
            panic!("unknown code must fail");
        };
        assert!(!message.contains("did you mean"), "{message}");
        assert!(render(find("E0210").unwrap()).contains("let mut x = 1"));
    }
}
