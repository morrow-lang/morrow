#![no_std]

extern crate alloc;

pub mod ast;
pub mod format;
pub mod lexer;
pub mod parser;
pub mod token;

pub use ast::{
    AssignOp, BinOp, Block, ConstDecl, ConstLit, EnumDecl, Expr, ExprKind, ExternFnDecl, FieldDecl,
    FnDecl, ImportDecl, Item, LValue, LValueStep, MatchArm, Module, Param, Pattern, PatternKind,
    RecordDecl, Stmt, StmtKind, StringPart, TypeExpr, TypeExprKind, UnaryOp, VariantDecl,
};
pub use format::format_source;
pub use lexer::lex;
pub use parser::parse;
pub use token::{Token, TokenKind};
