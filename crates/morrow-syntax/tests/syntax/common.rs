//! Shared helpers: parse/format wrappers and a compact S-expression AST printer.

use std::fmt::Write as _;

use morrow_core::{CompileLimits, Diagnostic, SourceId, Span};
use morrow_syntax::{
    BinOp, Block, Expr, ExprKind, Item, MatchArm, MockDecl, Module, Pattern, PatternKind, Stmt,
    StmtKind, StringPart, Token, TokenKind, TypeExpr, TypeExprKind, UnaryOp, format_source, lex,
    parse,
};

pub const SRC: SourceId = SourceId(7);

pub fn lex_all(text: &str) -> (Vec<Token>, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let tokens = lex(SRC, text, &mut diags);
    (tokens, diags)
}

/// Lex `text`, asserting no diagnostics, and return kinds without the final `Eof`.
pub fn kinds(text: &str) -> Vec<TokenKind> {
    let (tokens, diags) = lex_all(text);
    assert!(diags.is_empty(), "unexpected lex diagnostics: {diags:?}");
    let mut kinds: Vec<TokenKind> = tokens.into_iter().map(|t| t.kind).collect();
    assert_eq!(kinds.pop(), Some(TokenKind::Eof));
    kinds
}

pub fn parse_with(text: &str, limits: &CompileLimits) -> (Module, Vec<Diagnostic>) {
    let mut diags = Vec::new();
    let module = parse(SRC, text, limits, &mut diags);
    (module, diags)
}

pub fn parse_ok(text: &str) -> Module {
    let (module, diags) = parse_with(text, &CompileLimits::default());
    assert!(
        diags.is_empty(),
        "unexpected diagnostics for {text:?}: {diags:?}"
    );
    module
}

pub fn parse_errs(text: &str) -> Vec<Diagnostic> {
    let (_, diags) = parse_with(text, &CompileLimits::default());
    assert!(!diags.is_empty(), "expected diagnostics for {text:?}");
    diags
}

pub fn codes(diags: &[Diagnostic]) -> Vec<&'static str> {
    diags.iter().map(|d| d.code).collect()
}

/// Byte span of the first occurrence of `needle` in `text`.
pub fn span_of(text: &str, needle: &str) -> Span {
    let start = text.find(needle).expect("needle present");
    let end = start.checked_add(needle.len()).expect("no overflow");
    Span::new(
        SRC,
        u32::try_from(start).expect("fits"),
        u32::try_from(end).expect("fits"),
    )
}

pub fn slice(text: &str, span: Span) -> &str {
    let start = usize::try_from(span.start).expect("fits");
    let end = usize::try_from(span.end).expect("fits");
    text.get(start..end).expect("span on char boundaries")
}

/// Body of the single function in `module`.
pub fn fn_body(module: &Module) -> &Block {
    match module.items.as_slice() {
        [Item::Fn(f)] => &f.body,
        other => panic!("expected one fn item, got {other:?}"),
    }
}

/// Parse `expr` as the tail of a function body and print it as an S-expression.
pub fn expr_sexpr(expr: &str) -> String {
    expr_sexpr_with(expr, "")
}

/// Like [`expr_sexpr`], with `prelude` items (e.g. imports) before the function.
pub fn expr_sexpr_with(expr: &str, prelude: &str) -> String {
    let text = format!("{prelude}\nfn t() {{\n{expr}\n}}\n");
    let module = parse_ok(&text);
    let body = match module.items.last() {
        Some(Item::Fn(f)) => &f.body,
        other => panic!("expected fn, got {other:?}"),
    };
    assert!(
        body.stmts.is_empty(),
        "expected only a tail: {:?}",
        body.stmts
    );
    sexpr(body.tail.as_deref().expect("tail expression"))
}

pub fn format_ok(text: &str) -> String {
    match format_source(SRC, text, &CompileLimits::default()) {
        Ok(out) => {
            let again = format_source(SRC, &out, &CompileLimits::default())
                .unwrap_or_else(|d| panic!("formatted output does not parse: {d:?}\n{out}"));
            assert_eq!(again, out, "formatter is not idempotent");
            out
        }
        Err(diags) => panic!("format failed for {text:?}: {diags:?}"),
    }
}

fn join<T>(items: &[T], f: impl Fn(&T) -> String) -> String {
    items.iter().map(f).collect::<Vec<_>>().join(" ")
}

const fn binop(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::NotEq => "!=",
        BinOp::Lt => "<",
        BinOp::LtEq => "<=",
        BinOp::Gt => ">",
        BinOp::GtEq => ">=",
        BinOp::And => "&&",
        BinOp::Or => "||",
        BinOp::Range => "..",
        BinOp::RangeInclusive => "..=",
    }
}

fn qualified(module: Option<&String>, name: &str) -> String {
    module.map_or_else(|| name.to_string(), |m| format!("{m}.{name}"))
}

pub fn type_sexpr(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Named { module, name } => qualified(module.as_ref(), name),
        TypeExprKind::List(t) => format!("List<{}>", type_sexpr(t)),
        TypeExprKind::Option(t) => format!("Option<{}>", type_sexpr(t)),
        TypeExprKind::Map(k, v) => format!("Map<{}, {}>", type_sexpr(k), type_sexpr(v)),
        TypeExprKind::Result(t, e) => format!("Result<{}, {}>", type_sexpr(t), type_sexpr(e)),
    }
}

pub fn pattern_sexpr(p: &Pattern) -> String {
    match &p.kind {
        PatternKind::Wildcard => "_".to_string(),
        PatternKind::Or(alternatives) => format!("(or {})", join(alternatives, pattern_sexpr)),
        PatternKind::Record {
            module,
            name,
            fields,
            has_rest,
        } => {
            let mut parts: Vec<String> = fields
                .iter()
                .map(|(f, p, _)| format!("{f}: {}", pattern_sexpr(p)))
                .collect();
            if *has_rest {
                parts.push("..".to_string());
            }
            format!(
                "(record {} {})",
                qualified(module.as_ref(), name),
                parts.join(" ")
            )
        }
        PatternKind::Binding(name) => format!("${name}"),
        PatternKind::Bool(b) => b.to_string(),
        PatternKind::Int(v) => v.to_string(),
        PatternKind::IntRange {
            start,
            end,
            inclusive,
        } => {
            if *inclusive {
                format!("{start}..={end}")
            } else {
                format!("{start}..{end}")
            }
        }
        PatternKind::String(s) => format!("{s:?}"),
        PatternKind::Variant {
            module,
            enum_name,
            variant_name,
            args,
        } => {
            let mut head = String::new();
            if let Some(m) = module {
                head.push_str(m);
                head.push('.');
            }
            if let Some(e) = enum_name {
                head.push_str(e);
                head.push_str("::");
            }
            head.push_str(variant_name);
            if args.is_empty() {
                head
            } else {
                format!("({head} {})", join(args, pattern_sexpr))
            }
        }
    }
}

pub fn block_sexpr(b: &Block) -> String {
    let mut parts: Vec<String> = b.stmts.iter().map(stmt_sexpr).collect();
    if let Some(tail) = &b.tail {
        parts.push(format!("=> {}", sexpr(tail)));
    }
    format!("{{{}}}", parts.join("; "))
}

pub fn stmt_sexpr(s: &Stmt) -> String {
    match &s.kind {
        StmtKind::Let {
            mutable,
            name,
            ty,
            value,
        } => {
            let m = if *mutable { "mut " } else { "" };
            let t = ty
                .as_ref()
                .map_or_else(String::new, |t| format!(": {}", type_sexpr(t)));
            format!("let {m}{name}{t} = {}", sexpr(value))
        }
        StmtKind::Assign { target, op, value } => {
            let mut lv = target.root.clone();
            for step in &target.steps {
                match step {
                    morrow_syntax::LValueStep::Field { name, .. } => {
                        lv.push('.');
                        lv.push_str(name);
                    }
                    morrow_syntax::LValueStep::Index { index, .. } => {
                        write!(lv, "[{}]", sexpr(index)).expect("write to String");
                    }
                }
            }
            format!("{lv} {op:?} {}", sexpr(value))
        }
        StmtKind::For {
            var,
            var2,
            iter,
            body,
        } => {
            let v2 = var2.as_ref().map_or_else(String::new, |v| format!(", {v}"));
            format!("for {var}{v2} in {} {}", sexpr(iter), block_sexpr(body))
        }
        StmtKind::While { cond, body } => format!("while {} {}", sexpr(cond), block_sexpr(body)),
        StmtKind::Break => "break".to_string(),
        StmtKind::Continue => "continue".to_string(),
        StmtKind::Return(None) => "return".to_string(),
        StmtKind::Return(Some(e)) => format!("return {}", sexpr(e)),
        StmtKind::Expr(e) => sexpr(e),
        StmtKind::LetElse {
            pattern,
            value,
            else_block,
        } => format!(
            "let {} = {} else {}",
            pattern_sexpr(pattern),
            sexpr(value),
            block_sexpr(else_block)
        ),
        StmtKind::LetPattern { pattern, value } => {
            format!("let {} = {}", pattern_sexpr(pattern), sexpr(value))
        }
        StmtKind::WhileLet(w) => format!(
            "while let {} = {} {}",
            pattern_sexpr(&w.pattern),
            sexpr(&w.value),
            block_sexpr(&w.body)
        ),
    }
}

pub fn sexpr(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Unit => "()".to_string(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Int(v) => v.to_string(),
        ExprKind::Float(v) => format!("{v:?}"),
        ExprKind::String(s) => format!("{s:?}"),
        ExprKind::FString(parts) => {
            let parts: Vec<String> = parts
                .iter()
                .map(|p| match p {
                    StringPart::Literal(s) => format!("{s:?}"),
                    StringPart::Expr(e) => sexpr(e),
                    StringPart::Formatted { expr, spec } => {
                        format!("({} :{})", sexpr(expr), spec.canonical_text())
                    }
                })
                .collect();
            format!("(f {})", parts.join(" "))
        }
        ExprKind::List(items) => format!("[{}]", join(items, sexpr)),
        ExprKind::Map(entries) if entries.is_empty() => "[:]".to_string(),
        ExprKind::Map(entries) => format!(
            "[{}]",
            join(entries, |(k, v)| format!("{}: {}", sexpr(k), sexpr(v)))
        ),
        ExprKind::Ident(name) => name.clone(),
        ExprKind::VariantPath {
            module,
            enum_name,
            variant_name,
        } => format!("{}::{variant_name}", qualified(module.as_ref(), enum_name)),
        ExprKind::RecordInit {
            module,
            name,
            fields,
        } => format!(
            "(record {} {})",
            qualified(module.as_ref(), name),
            join(fields, |(f, v, _)| format!("{f}: {}", sexpr(v)))
        ),
        ExprKind::Unary { op, expr } => {
            let op = match op {
                UnaryOp::Neg => "-",
                UnaryOp::Not => "!",
            };
            format!("({op} {})", sexpr(expr))
        }
        ExprKind::Binary { op, left, right } => {
            format!("({} {} {})", binop(*op), sexpr(left), sexpr(right))
        }
        ExprKind::Field { target, field, .. } => format!("(. {} {field})", sexpr(target)),
        ExprKind::Index { target, index } => format!("(index {} {})", sexpr(target), sexpr(index)),
        ExprKind::Call { callee, args } if args.is_empty() => format!("(call {})", sexpr(callee)),
        ExprKind::Call { callee, args } => {
            format!("(call {} {})", sexpr(callee), join(args, sexpr))
        }
        ExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } if args.is_empty() => format!("(method {} {method})", sexpr(receiver)),
        ExprKind::MethodCall {
            receiver,
            method,
            args,
            ..
        } => format!(
            "(method {} {method} {})",
            sexpr(receiver),
            join(args, sexpr)
        ),
        ExprKind::Try(inner) => format!("(? {})", sexpr(inner)),
        ExprKind::If {
            cond,
            then_block,
            else_expr,
        } => {
            let else_part = else_expr
                .as_ref()
                .map_or_else(String::new, |e| format!(" {}", sexpr(e)));
            format!(
                "(if {} {}{else_part})",
                sexpr(cond),
                block_sexpr(then_block)
            )
        }
        ExprKind::Match { scrutinee, arms } => {
            format!("(match {} {})", sexpr(scrutinee), join(arms, arm_sexpr))
        }
        ExprKind::Block(b) => block_sexpr(b),
        ExprKind::RecordUpdate(_)
        | ExprKind::Lambda { .. }
        | ExprKind::Pipe { .. }
        | ExprKind::IfLet { .. } => v02_sexpr(e),
    }
}

fn arm_sexpr(a: &MatchArm) -> String {
    let guard = a
        .guard
        .as_ref()
        .map_or_else(String::new, |g| format!(" if {}", sexpr(g)));
    format!(
        "[{}{guard} => {}]",
        pattern_sexpr(&a.pattern),
        sexpr(&a.body)
    )
}

/// S-expressions for the expression kinds added in v0.2.
fn v02_sexpr(e: &Expr) -> String {
    match &e.kind {
        ExprKind::RecordUpdate(u) => {
            let mut parts = vec![format!("..{}", sexpr(&u.base))];
            parts.extend(
                u.fields
                    .iter()
                    .map(|(f, v, _)| format!("{f}: {}", sexpr(v))),
            );
            format!(
                "(update {} {})",
                qualified(u.module.as_ref(), &u.name),
                parts.join(" ")
            )
        }
        ExprKind::Lambda { params, body } => {
            format!("(lambda ({}) {})", lambda_params(params), sexpr(body))
        }
        ExprKind::Pipe { left, right } => format!("(|> {} {})", sexpr(left), sexpr(right)),
        ExprKind::IfLet {
            pattern,
            value,
            then_block,
            else_expr,
        } => {
            let else_part = else_expr
                .as_ref()
                .map_or_else(String::new, |e| format!(" {}", sexpr(e)));
            format!(
                "(if-let {} {} {}{else_part})",
                pattern_sexpr(pattern),
                sexpr(value),
                block_sexpr(then_block)
            )
        }
        _ => sexpr(e),
    }
}

fn lambda_params(params: &[(String, Option<TypeExpr>, Span)]) -> String {
    params
        .iter()
        .map(|(name, ty, _)| {
            ty.as_ref()
                .map_or_else(|| name.clone(), |t| format!("{name}: {}", type_sexpr(t)))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn mock_sexpr(m: &MockDecl) -> String {
    format!(
        "mock {} = (lambda ({}) {})",
        qualified(m.module.as_ref(), &m.name),
        lambda_params(&m.params),
        sexpr(&m.body)
    )
}

fn params_sexpr(params: &[morrow_syntax::Param]) -> String {
    params
        .iter()
        .map(|p| format!("{}: {}", p.name, type_sexpr(&p.ty)))
        .collect::<Vec<_>>()
        .join(", ")
}

fn ret_sexpr(ty: Option<&TypeExpr>) -> String {
    ty.map_or_else(String::new, |t| format!(" -> {}", type_sexpr(t)))
}

/// Span-free rendering of a whole module.
///
/// A block's tail and a trailing expression statement print the same way, because
/// the formatter drops semicolons and so may turn one into the other.
#[allow(clippy::too_many_lines)]
pub fn module_sexpr(module: &Module) -> String {
    let items: Vec<String> = module
        .items
        .iter()
        .map(|item| match item {
            Item::Import(d) => {
                let alias = d
                    .alias
                    .as_ref()
                    .map_or_else(String::new, |a| format!(" as {}", a.name));
                format!("import {}{alias}", d.module_name())
            }
            Item::TypeAlias(d) => format!(
                "{}type {} = {}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                type_sexpr(&d.ty)
            ),
            Item::Const(d) => format!(
                "{}const {}{} = {:?}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                d.ty.as_ref()
                    .map_or_else(String::new, |t| format!(": {}", type_sexpr(t))),
                d.value
            ),
            Item::Record(d) => format!(
                "{}record {} {{{}}}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                d.fields
                    .iter()
                    .map(|f| format!(
                        "{}: {}{}",
                        f.name,
                        type_sexpr(&f.ty),
                        f.default
                            .as_ref()
                            .map_or_else(String::new, |d| format!(" = {}", sexpr(d)))
                    ))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Item::Enum(d) => format!(
                "{}enum {} {{{}}}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                d.variants
                    .iter()
                    .map(|v| format!("{}({})", v.name, join(&v.payload, type_sexpr)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Item::Fn(d) => format!(
                "{}fn {}({}){} {}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                params_sexpr(&d.params),
                ret_sexpr(d.ret_ty.as_ref()),
                block_sexpr(&d.body)
            ),
            Item::ExternFn(d) => format!(
                "{}extern fn {}({}){}",
                if d.is_pub { "pub " } else { "" },
                d.name,
                params_sexpr(&d.params),
                ret_sexpr(d.ret_ty.as_ref())
            ),
            Item::ExpectFn(d) => format!(
                "expect pub fn {}({}){}",
                d.name,
                params_sexpr(&d.params),
                ret_sexpr(d.ret_ty.as_ref())
            ),
            Item::ExpectConst(d) => format!(
                "expect pub const {}{}: {}",
                d.name,
                if d.optional { "?" } else { "" },
                type_sexpr(&d.ty)
            ),
            Item::Test(d) => {
                let mocks: Vec<String> = d.mocks.iter().map(mock_sexpr).collect();
                format!(
                    "test {:?} [{}] {}",
                    d.name,
                    mocks.join("; "),
                    block_sexpr(&d.body)
                )
            }
            Item::Impl(d) => {
                let methods: Vec<String> = d
                    .methods
                    .iter()
                    .map(|m| {
                        let self_s = if m.self_param.is_some() {
                            if m.params.is_empty() {
                                "self".to_string()
                            } else {
                                format!("self, {}", params_sexpr(&m.params))
                            }
                        } else {
                            params_sexpr(&m.params)
                        };
                        format!(
                            "{}fn {}({self_s}){} {}",
                            if m.is_pub { "pub " } else { "" },
                            m.name,
                            ret_sexpr(m.ret_ty.as_ref()),
                            block_sexpr(&m.body)
                        )
                    })
                    .collect();
                format!("impl {} {{{}}}", d.target.name, methods.join("; "))
            }
        })
        .collect();
    items.join("\n").replace("; => ", "; ").replace("{=> ", "{")
}
