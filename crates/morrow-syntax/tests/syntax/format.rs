use morrow_core::CompileLimits;
use morrow_syntax::format_source;

use crate::common::{SRC, block_sexpr, codes, format_ok, module_sexpr, parse_ok};
use crate::corpus::{LITHRA, ZDECK, ZDECK_HOST};

#[track_caller]
fn assert_formats(input: &str, expected: &str) {
    assert_eq!(format_ok(input), expected);
    assert_eq!(
        format_ok(expected),
        expected,
        "expected output is not a fixed point"
    );
}

#[test]
fn canonical_modules_are_fixed_points() {
    for src in [ZDECK_HOST, ZDECK, LITHRA] {
        assert_eq!(format_ok(src), src);
    }
}

#[test]
fn normalizes_spacing_and_layout() {
    let input = "import  git\n\
                 pub   const   MAX:Int=1_000\n\
                 const NEG = - 5\n\
                 const PI=3.14\n\
                 const NAME=\"morrow\\t\"\n\
                 record Point{x:Int,y:Int}\n\
                 pub enum Step { Cargo(List<String>), Shell(String,Int), Done }\n\
                 pub extern fn read(path:String)->Result<String,String>\n\
                 fn add(a:Int,b:Int)->Int{a+b}\n\
                 pub fn main()->Int{\n\
                 let mut total=0;for i in 0..10{total+=i}\n\
                 if total>10{return total}else if total==0{return 0}\n\
                 match total{0=>1,-1=>2,_=>total*2}\n\
                 }";
    let expected = "import git

pub const MAX: Int = 1_000

const NEG = -5

const PI = 3.14

const NAME = \"morrow\\t\"

record Point {
    x: Int,
    y: Int,
}

pub enum Step {
    Cargo(List<String>),
    Shell(String, Int),
    Done,
}

pub extern fn read(path: String) -> Result<String, String>

fn add(a: Int, b: Int) -> Int { a + b }

pub fn main() -> Int {
    let mut total = 0
    for i in 0..10 {
        total += i
    }
    if total > 10 {
        return total
    } else if total == 0 {
        return 0
    }
    match total {
        0 => 1,
        -1 => 2,
        _ => total * 2,
    }
}
";
    assert_formats(input, expected);
}

#[test]
fn preserves_comments_and_single_blank_lines() {
    let input = "// header comment\n\n\n\
                 /// Doc for f\n\
                 fn f() {\n\
                 // leading\n\
                 let x = 1 // trailing\n\n\n\n\
                 // after blank\n\
                 g(x)\n\
                 }\n\
                 // end\n";
    let expected = "// header comment

/// Doc for f
fn f() {
    // leading
    let x = 1 // trailing

    // after blank
    g(x)
}

// end
";
    assert_formats(input, expected);
}

#[test]
fn comments_in_lists_fields_and_arms() {
    let input = "record R {\n// first\nx: Int, // x\ny: Int\n// tail\n}\n\
                 fn f() {\nlet xs = [1, // one\n2]\nmatch x {\n// arm\n1 => 2, // two\n_ => 3\n}\n\
                 call(a, // why\n b)\n}\n";
    let expected = "record R {
    // first
    x: Int, // x
    y: Int,
    // tail
}

fn f() {
    let xs = [
        1, // one
        2,
    ]
    match x {
        // arm
        1 => 2, // two
        _ => 3,
    }
    call(
        a, // why
        b,
    )
}
";
    assert_formats(input, expected);
}

#[test]
fn comment_inside_single_line_expression_moves_after_statement() {
    let input = "fn f() {\n    let x = a +\n        // why\n        b\n    x\n}\n";
    let expected = "fn f() {\n    let x = a + b\n    // why\n    x\n}\n";
    assert_formats(input, expected);
}

#[test]
fn expands_multi_line_lists_and_records() {
    let input = "fn f() {\n\
                 let p = Point(x: 1,\n    y: 2)\n\
                 let xs = [\n1, 2, 3\n]\n\
                 let m = [\"a\": 1, \"b\": 2,]\n\
                 let n = [\n\"a\": [1, 2],\n]\n\
                 let e = [:]\n\
                 let l = []\n\
                 call(a, b,)\n\
                 xs.push(\nfoo(1)\n)\n\
                 }";
    let expected = "fn f() {
    let p = Point(
        x: 1,
        y: 2,
    )
    let xs = [
        1,
        2,
        3,
    ]
    let m = [\"a\": 1, \"b\": 2]
    let n = [
        \"a\": [1, 2],
    ]
    let e = [:]
    let l = []
    call(a, b)
    xs.push(
        foo(1),
    )
}
";
    assert_formats(input, expected);
}

#[test]
fn multi_line_parameters() {
    let input = "pub fn f(a: Int,\nb: String) -> Int { a }\nextern fn g(\nx: Int)";
    let expected = "pub fn f(
    a: Int,
    b: String,
) -> Int { a }

extern fn g(
    x: Int,
)
";
    assert_formats(input, expected);
}

#[test]
fn minimal_parentheses_by_precedence() {
    let cases = [
        ("(1 + 2) * 3", "(1 + 2) * 3"),
        ("1 + (2 * 3)", "1 + 2 * 3"),
        ("(a - b) - c", "a - b - c"),
        ("a - (b - c)", "a - (b - c)"),
        ("a / (b * c)", "a / (b * c)"),
        ("-(a + b)", "-(a + b)"),
        ("-(-a)", "--a"),
        ("!(a && b)", "!(a && b)"),
        ("(a == b) == c", "(a == b) == c"),
        ("a == (b == c)", "a == (b == c)"),
        ("(a < b) == (c < d)", "a < b == c < d"),
        ("(a || b) && c", "(a || b) && c"),
        ("((x))?.foo", "x?.foo"),
        ("(-1).abs()", "(-1).abs()"),
        ("(a + b).len()", "(a + b).len()"),
        ("(a..b)", "a..b"),
        ("(a + 1)..(b * 2)", "a + 1..b * 2"),
        (
            "(-9223372036854775808).abs()",
            "(-9223372036854775808).abs()",
        ),
        ("-(9223372036854775807)", "-9223372036854775807"),
        ("- 9223372036854775808", "-9223372036854775808"),
        ("x [0]", "x[0]"),
    ];
    for (input, expected) in cases {
        let src = format!("fn t() {{\n    {input}\n}}\n");
        let out = format_ok(&src);
        assert_eq!(
            out,
            format!("fn t() {{ {expected} }}\n")
                .replace("{ ", "{\n    ")
                .replace(" }\n", "\n}\n"),
            "{input}"
        );
    }
}

#[test]
fn reformatting_preserves_the_ast() {
    for src in [ZDECK_HOST, ZDECK, LITHRA] {
        let messy = src
            .replace("    ", " ")
            .replace(" -> ", "->")
            .replace(" {\n", "{\n");
        let out = format_ok(&messy);
        assert_eq!(out, src);
    }
    let src = "fn t() {\n    a + (b - c) * -d % e..f\n}\n";
    let before = block_sexpr(crate::common::fn_body(&parse_ok(src)));
    let after = block_sexpr(crate::common::fn_body(&parse_ok(&format_ok(src))));
    assert_eq!(before, after);
    for src in [ZDECK_HOST, ZDECK, LITHRA] {
        let squashed = src.replace("\n\n", "\n");
        assert_eq!(
            module_sexpr(&parse_ok(src)),
            module_sexpr(&parse_ok(&format_ok(&squashed)))
        );
    }
}

#[test]
fn string_escaping_is_canonical() {
    let input = "fn t() {\n    let a = \"q\\\"b\\\\s\\n\\r\\t\\0\\u{41}\\u{7}\\u{1F600}é{}\"\n    \
                 let b = f\"x{{y}}\\u{7b}{n}\\\"\"\n}\n";
    let expected = "fn t() {\n    let a = \"q\\\"b\\\\s\\n\\r\\t\\0A\\u{7}\u{1F600}é{}\"\n    \
                    let b = f\"x{{y}}{{{n}\\\"\"\n}\n";
    assert_formats(input, expected);
}

#[test]
fn fstring_holes_are_formatted() {
    assert_formats(
        "fn t() {\n    f\"n={x+1} {a .b( c ,d)}\"\n}\n",
        "fn t() {\n    f\"n={x + 1} {a.b(c, d)}\"\n}\n",
    );
}

#[test]
fn blocks_if_and_match_layout() {
    let input = "fn a() -> Int {1}\n\
                 fn b() {}\n\
                 fn c() {\n}\n\
                 fn d() -> Int {\n    1\n}\n\
                 fn e() { f(); g(); }\n\
                 fn h() { let v = if c { 1 } else { 2 }\nlet w = if c {\n1\n} else { 2 }\nwhile x { step() }\nif c {} else { g() }\n}\n\
                 fn i() { match x {} }\n\
                 fn j() { let b = { let y = 1; y }\n}\n";
    let expected = "fn a() -> Int { 1 }

fn b() {}

fn c() {}

fn d() -> Int {
    1
}

fn e() {
    f()
    g()
}

fn h() {
    let v = if c { 1 } else { 2 }
    let w = if c {
        1
    } else {
        2
    }
    while x { step() }
    if c {} else { g() }
}

fn i() { match x {} }

fn j() {
    let b = {
        let y = 1
        y
    }
}
";
    assert_formats(input, expected);
}

#[test]
fn newline_continuations_are_joined() {
    let input = "fn t() {\n    let x = a +\n        b\n    let y = foo\n        .bar()\n        .baz()\n    if c {\n        1\n    }\n    else {\n        2\n    }\n}\n";
    let expected = "fn t() {\n    let x = a + b\n    let y = foo.bar().baz()\n    if c {\n        1\n    } else {\n        2\n    }\n}\n";
    assert_formats(input, expected);
}

#[test]
fn statements_and_patterns() {
    let input = "fn t() {\nlet mut x:List<Int>=[]\nx[0]+=1;x.y.z-=2;a*=3;b/=4;c%=5\nfor k,v in m{continue}\nreturn\n}\n\
                 fn u() { match v { Some( Some( x ) )=>x, git.Kind::Remote( a,_ )=>1, Kind::A=>2, Unit()=>3, None=>4, \"s\"=>5, true=>6, -  3=>7, -9223372036854775808=>8 } }\n";
    let expected = "fn t() {
    let mut x: List<Int> = []
    x[0] += 1
    x.y.z -= 2
    a *= 3
    b /= 4
    c %= 5
    for k, v in m {
        continue
    }
    return
}

fn u() {
    match v {
        Some(Some(x)) => x,
        git.Kind::Remote(a, _) => 1,
        Kind::A => 2,
        Unit() => 3,
        None => 4,
        \"s\" => 5,
        true => 6,
        -3 => 7,
        -9223372036854775808 => 8,
    }
}
";
    assert_formats(input, expected);
}

#[test]
fn numeric_literals_keep_source_spelling() {
    let input = "const A = 1_000\nconst B = -2.50\nconst C = 1e3\nconst D = -9_223_372_036_854_775_808\nfn t() { 0x }\n";
    // `0x` is a malformed literal, so formatting fails with the parse diagnostics.
    let err = format_source(SRC, input, &CompileLimits::default()).unwrap_err();
    assert_eq!(codes(&err), vec!["E0017"]);
    let input = "const A = 1_000\nconst B = - 2.50\nconst C = 1e3\nconst D = -9_223_372_036_854_775_808\nfn t() { 0_1 + 2.0e-3 }\n";
    let expected = "const A = 1_000

const B = -2.50

const C = 1e3

const D = -9_223_372_036_854_775_808

fn t() { 0_1 + 2.0e-3 }
";
    assert_formats(input, expected);
}

#[test]
fn empty_and_comment_only_sources() {
    assert_eq!(format_ok(""), "");
    assert_eq!(format_ok("\n\n"), "");
    assert_eq!(format_ok("// a\n\n\n// b"), "// a\n\n// b\n");
    assert_eq!(format_ok("import a import b"), "import a\n\nimport b\n");
    assert_eq!(
        format_ok("record E {}\nenum F {\n}"),
        "record E {}\n\nenum F {}\n"
    );
}

#[test]
fn crlf_input_produces_lf_output() {
    let input = "fn t() {\r\n    let x = 1\r\n    x\r\n}\r\n";
    assert_eq!(format_ok(input), "fn t() {\n    let x = 1\n    x\n}\n");
}

#[test]
fn syntax_errors_are_returned() {
    let err = format_source(SRC, "fn t( {", &CompileLimits::default()).unwrap_err();
    assert_eq!(codes(&err), vec!["E0030"]);
    let limits = CompileLimits {
        max_diagnostics: 0,
        ..CompileLimits::default()
    };
    let err = format_source(SRC, "fn t( {", &limits).unwrap_err();
    assert_eq!(codes(&err), vec!["E0030"]);
}

#[test]
fn formats_const_string_lists() {
    assert_formats(
        "pub const   COMMANDS:List<String>=[\"git\" ,\"gh\",]\nconst E: List<String> = [ ]",
        "pub const COMMANDS: List<String> = [\"git\", \"gh\"]\n\nconst E: List<String> = []\n",
    );
    assert_formats(
        "const PATTERNS: List<String> = [\n  r\"\\d+\", // digits\n  \"a\\tb\"\n]",
        "const PATTERNS: List<String> = [\n    r\"\\d+\", // digits\n    \"a\\tb\",\n]\n",
    );
}

#[test]
fn preserves_a_leading_shebang_line() {
    assert_formats(
        "#!/usr/bin/env morrow\nimport  sys\npub fn main( ){ }\n",
        "#!/usr/bin/env morrow\nimport sys\n\npub fn main() {}\n",
    );
    assert_formats(
        "#!/usr/bin/env -S morrow run --allow-read\r\n\r\nimport sys\r\n",
        "#!/usr/bin/env -S morrow run --allow-read\n\nimport sys\n",
    );
    assert_formats("#!/usr/bin/env morrow", "#!/usr/bin/env morrow\n");
}
