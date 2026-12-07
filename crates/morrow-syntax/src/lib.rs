#![no_std]

extern crate alloc;

pub mod ast;
#[cfg(feature = "fmt")]
pub mod format;
pub mod lexer;
pub mod parser;
pub mod token;

pub use ast::{
    AssignOp, BinOp, Block, ConstDecl, ConstLit, ConstStr, EnumDecl, ExpectConstDecl, ExpectFnDecl,
    Expr, ExprKind, ExternFnDecl, FieldDecl, FnDecl, Ident, ImportDecl, Item, LValue, LValueStep,
    MatchArm, MockDecl, Module, Param, Pattern, PatternKind, RecordDecl, RecordUpdateExpr, Stmt,
    StmtKind, StringPart, TestDecl, TypeAliasDecl, TypeExpr, TypeExprKind, UnaryOp, VariantDecl,
    WhileLetStmt,
};
#[cfg(feature = "fmt")]
pub use format::format_source;
pub use lexer::{lex, shebang_line};
pub use parser::parse;
pub use token::{Token, TokenKind};
