//! `calc`: an expression front end (lexer, Pratt parser, evaluator, constant folder).
//!
//! ```
//! use calc::{parse, eval, Vars, Value};
//! let e = parse("(x + 2) * 3").unwrap();
//! let mut vars = Vars::new();
//! vars.set("x", 4i128);
//! assert_eq!(eval(&e, &vars).unwrap(), Value::Int(18));
//! ```
//!
//! Source text may come from anyone: parsing never panics, and more than 200 levels of nesting
//! or a tree taller than 1000 nodes (a chain such as `a + b + c` adds a level per operator) is a
//! [`CalcErrorKind::TooDeep`] error. So walking an [`Expr`] the parser returned is safe, on a
//! 2 MiB thread too.
// Source text is untrusted: no panics, no unchecked arithmetic.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::arithmetic_side_effects,
        clippy::as_conversions,
        clippy::wildcard_enum_match_arm
    ),
    warn(clippy::pedantic)
)]
// Pedantic lints that do not help here.
#![allow(
    clippy::enum_glob_use,          // `use BinOp::*` inside a match over all of them
    clippy::must_use_candidate,     // getters and constructors all over the public AST
    clippy::missing_errors_doc,     // the errors are `CalcError`, documented there
    clippy::match_same_arms,        // arms are kept apart where their reasons differ
    clippy::many_single_char_names, // operands are `a`, `b`, `l`, `r`
    clippy::single_match_else,      // style only
    clippy::return_self_not_must_use // builders
)]

pub mod ast;
pub mod error;
pub mod eval;
pub mod lexer;
pub mod parser;

pub use ast::{BinOp, Expr, ExprKind, UnOp};
pub use error::{CalcError, CalcErrorKind, Span};
pub use eval::{Env, IntWidth, NoEnv, Value, Vars, eval, simplify};
pub use lexer::{Lexer, Token, TokenIter, TokenKind, TokenSource, lex};
pub use parser::{Parser, parse, parse_tokens};

/// Parses and evaluates `src` with no variables (handy for literals such as `-0x10` or `2.5`).
pub fn parse_value(src: &str) -> Result<Value, CalcError> {
    eval(&parse(src)?, &NoEnv)
}
