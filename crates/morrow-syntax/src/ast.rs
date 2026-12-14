use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use morrow_core::Span;

/// Parsed Morrow module.
#[derive(Debug, Clone, PartialEq)]
pub struct Module {
    pub items: Vec<Item>,
    pub span: Span,
}

/// Top-level declaration item.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Import(ImportDecl),
    Const(ConstDecl),
    Record(RecordDecl),
    Enum(EnumDecl),
    Fn(FnDecl),
    ExternFn(ExternFnDecl),
    Test(TestDecl),
    TypeAlias(TypeAliasDecl),
    /// Contextual interface contract `expect pub fn name(params) [-> Ret]`.
    ExpectFn(ExpectFnDecl),
    /// Contextual interface contract `expect pub const NAME[?]: Type`.
    ExpectConst(ExpectConstDecl),
    /// Same-module static `impl TypeName { ... }` block.
    Impl(ImplDecl),
}

/// One canonical extern capability name inside `uses [...]` (e.g. `zdeck.env`, `sys.read_text`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapName {
    pub path: Vec<Ident>,
    pub span: Span,
}

impl CapName {
    /// Canonical dotted capability name (`zdeck.env`).
    pub fn canonical_name(&self) -> String {
        let mut out = String::new();
        for (idx, seg) in self.path.iter().enumerate() {
            if idx > 0 {
                out.push('.');
            }
            out.push_str(&seg.name);
        }
        out
    }
}

/// Compile-time capability ceiling on a function, `impl` method, or `expect pub fn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapSpec {
    /// `pure fn ...` — empty ceiling (no host externs reachable).
    Pure(Span),
    /// `uses [cap1, cap2, ...]` — allowed host extern ceiling.
    Uses { caps: Vec<CapName>, span: Span },
}

impl CapSpec {
    pub const fn span(&self) -> Span {
        match self {
            Self::Pure(span) | Self::Uses { span, .. } => *span,
        }
    }
}

/// Same-module static `impl TypeName { ... }` block.
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    pub target: Ident,
    pub methods: Vec<ImplMethod>,
    pub span: Span,
}

/// One method or associated function inside an `impl TypeName` block.
#[derive(Debug, Clone, PartialEq)]
pub struct ImplMethod {
    pub is_patch_apply: bool,
    pub is_pub: bool,
    pub name: String,
    pub name_span: Span,
    pub type_params: Vec<Ident>,
    /// Span of the leading `self` parameter for instance methods; `None` for associated functions.
    pub self_param: Option<Span>,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub caps: Option<CapSpec>,
    /// `requires` / `ensures` contract clauses, in source order.
    pub contracts: Vec<ContractClause>,
    pub body: Block,
    pub span: Span,
}

/// Plain string literal message after `else` in a refinement or contract clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContractMessage {
    pub text: String,
    pub span: Span,
}

/// Kind of a function contract clause.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractKind {
    /// `requires <pred>`: checked against the arguments on entry.
    Requires,
    /// `ensures <pred>`: checked against the parameters and `result` on every return.
    Ensures,
}

impl ContractKind {
    /// Source keyword of the clause.
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Requires => "requires",
            Self::Ensures => "ensures",
        }
    }
}

/// `requires <pred> [else "message"]` or `ensures <pred> [else "message"]`.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractClause {
    pub kind: ContractKind,
    pub pred: Expr,
    pub message: Option<ContractMessage>,
    /// From the keyword through the message (or the predicate).
    pub span: Span,
}

/// `where <pred> [else "message"]` refinement of a type alias.
#[derive(Debug, Clone, PartialEq)]
pub struct Refinement {
    /// Predicate over `self` (of the alias's base type).
    pub pred: Expr,
    pub message: Option<ContractMessage>,
    /// From `where` through the message (or the predicate).
    pub span: Span,
}

/// Identifier with its exact source span.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

/// Non-generic type alias: `[pub] type Name = TypeExpr [where pred [else "message"]]`.
///
/// With a `where` clause the alias is a refined type: values of the base type that satisfy
/// the predicate.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeAliasDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: TypeExpr,
    pub refinement: Option<Refinement>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MockDecl {
    pub module: Option<String>,
    pub name: String,
    pub params: Vec<(String, Option<TypeExpr>, Span)>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TestDecl {
    pub name: String,
    /// Typed parameters of a property test (`test "name"(xs: List<Int>) { ... }`); empty for
    /// a plain test. `morrow test` generates their values and shrinks failing inputs.
    pub params: Vec<Param>,
    pub mocks: Vec<MockDecl>,
    pub body: Block,
    pub span: Span,
}

/// `import a.b`, `import a.b as alias`, or `import a.b { Item1, Item2 }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportDecl {
    /// Dotted module path segments (never empty for a parsed import).
    pub path: Vec<Ident>,
    pub alias: Option<Ident>,
    /// Selectively imported item names (`import a.b { Foo, Bar }`); empty for module imports.
    pub items: Vec<Ident>,
    pub span: Span,
}

impl ImportDecl {
    /// Whether this is a selective item import (`import m { A, B }`).
    pub const fn is_selective(&self) -> bool {
        !self.items.is_empty()
    }
    /// Canonical dotted module name (`a.b`).
    pub fn module_name(&self) -> String {
        let mut out = String::new();
        for (idx, seg) in self.path.iter().enumerate() {
            if idx > 0 {
                out.push('.');
            }
            out.push_str(&seg.name);
        }
        out
    }

    /// Local name the import binds: the alias, or the last path segment.
    pub fn binding_name(&self) -> &str {
        self.alias
            .as_ref()
            .or_else(|| self.path.last())
            .map_or("", |ident| ident.name.as_str())
    }

    /// Span of the binding name (the alias, or the last path segment).
    pub fn binding_span(&self) -> Span {
        self.alias
            .as_ref()
            .or_else(|| self.path.last())
            .map_or(self.span, |ident| ident.span)
    }

    /// Span covering the dotted module path.
    pub fn path_span(&self) -> Span {
        match (self.path.first(), self.path.last()) {
            (Some(first), Some(last)) => first.span.merge(last.span),
            _ => self.span,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConstLit {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    /// `["git", "gh"]` or an empty `[]`: a list whose elements are all plain strings.
    StringList(Vec<ConstStr>),
    /// `[1, 2]`, `[["a"], []]`: a list with at least one element that is not a plain string.
    List(Vec<ConstItem>),
    /// `[:]`, `["rs": "rust"]`, `[1: [2.0]]`: a map literal of constant keys and values.
    Map(Vec<(ConstItem, ConstItem)>),
}

/// One element, key, or value of a constant collection literal.
#[derive(Debug, Clone, PartialEq)]
pub struct ConstItem {
    pub value: ConstLit,
    pub span: Span,
}

/// One plain string element of a [`ConstLit::StringList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstStr {
    pub value: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConstDecl {
    pub is_pub: bool,
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub value: ConstLit,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: String,
    pub ty: TypeExpr,
    /// Default value expression (`= ...`). The compiler accepts only pure constructor and
    /// literal forms here (literals, `None`/`Some`/`Ok`/`Err`, enum variants, list and map
    /// literals, nested record constructors, and `const` references).
    pub default: Option<Expr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordDecl {
    pub is_pub: bool,
    pub name: String,
    pub fields: Vec<FieldDecl>,
    pub span: Span,
}

/// Typed patch declaration `[pub] patch Name for Target [{ field: SubPatch, ... }]`.
///
/// `patch` is contextual: only `patch Name for` at item level starts one. [`crate::parse`]
/// lowers each patch to an ordinary `record Name` whose fields mirror `Target`'s as
/// `Option<FieldType> = None` plus a generated `impl Name { pub pure fn apply(self, base:
/// Target) -> Target }`. A body override `field: SubPatch` replaces the mirrored field with
/// a nested patch (default `SubPatch()`) that `apply` applies to `base.field`.
/// [`crate::parse_with_patches`] returns the declarations unlowered for source tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchDecl {
    pub is_pub: bool,
    /// Span of the contextual `patch` keyword.
    pub keyword: Span,
    pub name: Ident,
    /// Record being patched; it must be declared in the same module.
    pub target: Ident,
    /// Explicit nested sub-patch fields, in source order.
    pub overrides: Vec<PatchOverride>,
    /// Span of the `{ ... }` body when one is written.
    pub body: Option<Span>,
    pub span: Span,
}

/// One `field: SubPatch` line in a patch body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchOverride {
    pub field: Ident,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantDecl {
    pub name: String,
    pub payload: Vec<TypeExpr>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnumDecl {
    pub is_pub: bool,
    pub name: String,
    pub variants: Vec<VariantDecl>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnDecl {
    pub is_pub: bool,
    pub name: String,
    pub type_params: Vec<Ident>,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub caps: Option<CapSpec>,
    /// `requires` / `ensures` contract clauses, in source order.
    pub contracts: Vec<ContractClause>,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExternFnDecl {
    pub is_pub: bool,
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    /// `requires` / `ensures` contract clauses, checked around the host call.
    pub contracts: Vec<ContractClause>,
    pub span: Span,
}

/// Interface contract for a guest export: `expect pub fn name(params) [-> Ret]`.
///
/// Signature only (no body). It emits no code; tools such as `morrow bindgen` read it to
/// generate typed invokers for the functions a guest module must export. The `///` doc
/// comment above it is recovered from the source text like any other item.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpectFnDecl {
    pub name: String,
    pub params: Vec<Param>,
    pub ret_ty: Option<TypeExpr>,
    pub caps: Option<CapSpec>,
    /// `requires` / `ensures` clauses inherited by the guest export.
    pub contracts: Vec<ContractClause>,
    pub span: Span,
}

/// Interface contract for a guest `pub const`: `expect pub const NAME[?]: Type`.
///
/// `optional` is set by the `?` after the name. It emits no code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectConstDecl {
    pub name: String,
    pub optional: bool,
    pub ty: TypeExpr,
    pub span: Span,
}

/// Syntactic type expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeExpr {
    pub kind: TypeExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExprKind {
    Named {
        module: Option<String>,
        name: String,
    },
    List(Box<TypeExpr>),
    Map(Box<TypeExpr>, Box<TypeExpr>),
    Option(Box<TypeExpr>),
    Result(Box<TypeExpr>, Box<TypeExpr>),
}

/// Brace-delimited block containing statements and an optional tail expression.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub tail: Option<Box<Expr>>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Assign,
    AddAssign,
    SubAssign,
    MulAssign,
    DivAssign,
    RemAssign,
}

/// Target of an assignment statement (`x`, `x.f`, `x[i].f`, etc.).
#[derive(Debug, Clone, PartialEq)]
pub struct LValue {
    pub root: String,
    pub root_span: Span,
    pub steps: Vec<LValueStep>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LValueStep {
    Field { name: String, span: Span },
    Index { index: Expr, span: Span },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtKind {
    Let {
        mutable: bool,
        name: String,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    LetElse {
        pattern: Box<Pattern>,
        value: Box<Expr>,
        else_block: Box<Block>,
    },
    /// Irrefutable destructuring `let <Pattern> = <Expr>` without `else`.
    LetPattern {
        pattern: Box<Pattern>,
        value: Box<Expr>,
    },
    Assign {
        target: LValue,
        op: AssignOp,
        value: Expr,
    },
    For {
        var: String,
        var2: Option<String>,
        iter: Expr,
        body: Block,
    },
    While {
        cond: Expr,
        body: Block,
    },
    /// `while let PATTERN = value { body }` (boxed to keep `Stmt` compact).
    WhileLet(Box<WhileLetStmt>),
    Break,
    Continue,
    Return(Option<Expr>),
    Expr(Expr),
}

/// `while let PATTERN = value { body }`.
#[derive(Debug, Clone, PartialEq)]
pub struct WhileLetStmt {
    pub pattern: Pattern,
    pub value: Expr,
    pub body: Block,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    NotEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    And,
    Or,
    Range,
    RangeInclusive,
}

/// Maximum padding width permitted in an `f"..."` format specifier.
pub const MAX_FORMAT_WIDTH: u16 = 256;
/// Maximum float precision permitted in an `f"..."` format specifier.
pub const MAX_FORMAT_PRECISION: u16 = 256;

/// Alignment option in an `f"..."` scalar format specifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatAlign {
    Left,
    Right,
    Center,
}

/// Integer radix option in an `f"..."` format specifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatRadix {
    LowerHex,
    UpperHex,
    Binary,
    Octal,
}

/// Parsed bounded format specifier after `:` in an `f"..."` interpolation hole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatSpec {
    /// `{x:?}` — deterministic debug rendering of any Morrow value.
    Debug { span: Span },
    /// Bounded scalar formatting (`<`, `>`, `^`, `0`, width <= 256, `.N`, `x`/`X`/`b`/`o`).
    Scalar {
        align: Option<FormatAlign>,
        zero_pad: bool,
        width: Option<u16>,
        precision: Option<u16>,
        radix: Option<FormatRadix>,
        span: Span,
    },
}

impl FormatSpec {
    pub const fn span(&self) -> Span {
        match self {
            Self::Debug { span } | Self::Scalar { span, .. } => *span,
        }
    }

    /// Canonical source spelling of this specifier (without the leading `:`).
    pub fn canonical_text(&self) -> String {
        match self {
            Self::Debug { .. } => String::from("?"),
            Self::Scalar {
                align,
                zero_pad,
                width,
                precision,
                radix,
                ..
            } => {
                let mut out = String::new();
                if let Some(a) = align {
                    out.push(match a {
                        FormatAlign::Left => '<',
                        FormatAlign::Right => '>',
                        FormatAlign::Center => '^',
                    });
                }
                if *zero_pad {
                    out.push('0');
                }
                if let Some(w) = width {
                    let _ = core::fmt::Write::write_fmt(&mut out, format_args!("{w}"));
                }
                if let Some(p) = precision {
                    let _ = core::fmt::Write::write_fmt(&mut out, format_args!(".{p}"));
                }
                if let Some(r) = radix {
                    out.push(match r {
                        FormatRadix::LowerHex => 'x',
                        FormatRadix::UpperHex => 'X',
                        FormatRadix::Binary => 'b',
                        FormatRadix::Octal => 'o',
                    });
                }
                out
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum StringPart {
    Literal(String),
    Expr(Expr),
    Formatted { expr: Expr, spec: FormatSpec },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MatchArm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatternKind {
    Wildcard,
    Binding(String),
    Bool(bool),
    Int(i64),
    IntRange {
        start: i64,
        end: i64,
        inclusive: bool,
    },
    String(String),
    /// Enum variant pattern: `Some(x)`, `None`, `Ok(v)`, `Err(e)`, `Kind::Branch`, `mod.Kind::Branch(a, b)`.
    Variant {
        module: Option<String>,
        enum_name: Option<String>,
        variant_name: String,
        args: Vec<Pattern>,
    },
    Record {
        module: Option<String>,
        name: String,
        fields: Vec<(String, Pattern, Span)>,
        has_rest: bool,
    },
    Or(Vec<Pattern>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    FString(Vec<StringPart>),
    List(Vec<Expr>),
    Map(Vec<(Expr, Expr)>),
    Ident(String),
    /// Qualified enum variant without call parens (`Kind::Branch`, `mod.Kind::Branch`).
    VariantPath {
        module: Option<String>,
        enum_name: String,
        variant_name: String,
    },
    /// Record literal with named fields: `Point(x: 1, y: 2)` or `mod.Point(x: 1, y: 2)`.
    RecordInit {
        module: Option<String>,
        name: String,
        fields: Vec<(String, Expr, Span)>,
    },
    RecordUpdate(Box<RecordUpdateExpr>),
    Lambda {
        params: Vec<(String, Option<TypeExpr>, Span)>,
        body: Box<Expr>,
    },
    Pipe {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Field {
        target: Box<Expr>,
        field: String,
        field_span: Span,
    },
    Index {
        target: Box<Expr>,
        index: Box<Expr>,
    },
    /// Function call (`foo(a, b)`), module function call (`mod.foo(a)`),
    /// prelude constructor (`Some(x)`, `Ok(x)`, `Err(e)`), or enum constructor (`Step::Cargo(x)`).
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    /// Dot method call (`xs.push(v)`, `s.starts_with(p)`).
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        method_span: Span,
        args: Vec<Expr>,
    },
    Try(Box<Expr>),
    If {
        cond: Box<Expr>,
        then_block: Block,
        else_expr: Option<Box<Expr>>,
    },
    IfLet {
        pattern: Box<Pattern>,
        value: Box<Expr>,
        then_block: Box<Block>,
        else_expr: Option<Box<Expr>>,
    },
    Match {
        scrutinee: Box<Expr>,
        arms: Vec<MatchArm>,
    },
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordUpdateExpr {
    pub module: Option<String>,
    pub name: String,
    pub base: Box<Expr>,
    pub fields: Vec<(String, Expr, Span)>,
}
