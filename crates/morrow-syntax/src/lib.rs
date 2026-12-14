#![no_std]

extern crate alloc;

pub mod ast;
#[cfg(feature = "fmt")]
pub mod format;
pub mod lexer;
pub mod parser;
mod patch;
pub mod token;

pub use ast::{
    AssignOp, BinOp, Block, CapName, CapSpec, ConstDecl, ConstItem, ConstLit, ConstStr,
    ContractClause, ContractKind, ContractMessage, EnumDecl, ExpectConstDecl, ExpectFnDecl, Expr,
    ExprKind, ExternFnDecl, FieldDecl, FnDecl, FormatAlign, FormatRadix, FormatSpec, Ident,
    ImplDecl, ImplMethod, ImportDecl, Item, LValue, LValueStep, MAX_FORMAT_PRECISION,
    MAX_FORMAT_WIDTH, MatchArm, MockDecl, Module, Param, PatchDecl, PatchOverride, Pattern,
    PatternKind, RecordDecl, RecordUpdateExpr, Refinement, Stmt, StmtKind, StringPart, TestDecl,
    TypeAliasDecl, TypeExpr, TypeExprKind, UnaryOp, VariantDecl, WhileLetStmt,
};
#[cfg(feature = "fmt")]
pub use format::format_source;
pub use lexer::{lex, shebang_line};
pub use parser::{PatchedModule, parse, parse_with_patches};
pub use token::{Token, TokenKind};
