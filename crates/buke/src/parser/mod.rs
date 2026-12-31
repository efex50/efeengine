//! Recursive-descent parser with precedence climbing.
//!
//! It is error-recovering: a syntax error records a diagnostic, skips to the end of the
//! logical line (and over an indented block that hangs off it) and carries on, so one broken
//! statement never hides the rest of the file, and an AST is always returned. The REPL uses
//! the same entry point ([`parse`]) for one multi-line input.

use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use crate::lexer::{Tok, Token, lex};

mod expr;
mod stmt;
#[cfg(test)]
mod tests;

/// The result of [`parse`]: the tree plus all lexer and parser diagnostics, sorted by position.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub program: Program,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses a whole source text (a file or one REPL input). Never panics.
pub fn parse(src: &str) -> Parsed {
    parse_from(src, 0)
}

/// Parses `src` with node IDs starting at `base_id` (used to merge synthetic prelude ASTs).
pub(crate) fn parse_from(src: &str, base_id: u32) -> Parsed {
    let lexed = lex(src);
    let mut p = Parser {
        toks: lexed.tokens,
        pos: 0,
        diags: lexed.diagnostics,
        next_id: base_id,
        heights: Vec::new(),
        height_base: base_id,
        depth: 0,
        nest: 0,
        ended_suite: false,
    };
    let program = p.program();
    let mut diagnostics = p.diags;
    diagnostics.sort_by_key(|d| (d.span.line, d.span.col));
    Parsed { program, diagnostics }
}

/// Maximum nesting of expressions and blocks before the parser gives up on a construct.
const MAX_DEPTH: u32 = 96;

/// Maximum height of an expression tree. `a + a + ...` and `a.b.c...` nest without recursing in
/// the parser, but every later stage (and `Drop`) recurses over the tree.
const MAX_HEIGHT: u32 = 200;

type PResult<T> = Result<T, ()>;

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    diags: Vec<Diagnostic>,
    next_id: u32,
    /// Height of each expression, indexed by `id - height_base`.
    heights: Vec<u32>,
    height_base: u32,
    depth: u32,
    /// Number of enclosing blocks (0 at the top level).
    nest: u32,
    /// True when the statement currently being parsed ended with an indented `fn` suite (`Dedent` already consumed).
    ended_suite: bool,
}

#[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
fn assign_op(t: &Tok) -> Option<AssignOp> {
    Some(match t {
        Tok::Assign => AssignOp::Set,
        Tok::PlusEq => AssignOp::Add,
        Tok::MinusEq => AssignOp::Sub,
        Tok::StarEq => AssignOp::Mul,
        Tok::SlashEq => AssignOp::Div,
        Tok::SlashSlashEq => AssignOp::FloorDiv,
        Tok::PercentEq => AssignOp::Mod,
        Tok::AmpEq => AssignOp::BitAnd,
        Tok::PipeEq => AssignOp::BitOr,
        Tok::CaretEq => AssignOp::BitXor,
        Tok::ShlEq => AssignOp::Shl,
        Tok::ShrEq => AssignOp::Shr,
        _ => return None,
    })
}

impl Parser {
    fn tok_at(&self, n: usize) -> &Tok {
        static EOF: Tok = Tok::Eof;
        self.toks.get(self.pos.saturating_add(n)).map_or(&EOF, |t| &t.tok)
    }

    fn peek(&self) -> &Tok {
        self.tok_at(0)
    }

    fn span(&self) -> Span {
        self.toks.get(self.pos).or(self.toks.last()).map(|t| t.span).unwrap_or_default()
    }

    fn prev_span(&self) -> Span {
        if self.pos == 0 { self.span() } else { self.toks.get(self.pos.saturating_sub(1)).map(|t| t.span).unwrap_or_default() }
    }

    fn bump(&mut self) -> Span {
        let sp = self.span();
        if self.pos.saturating_add(1) < self.toks.len() {
            self.pos = self.pos.saturating_add(1);
        }
        sp
    }

    fn at(&self, t: &Tok) -> bool {
        std::mem::discriminant(self.peek()) == std::mem::discriminant(t)
    }

    fn eat(&mut self, t: &Tok) -> bool {
        if self.at(t) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn id(&mut self) -> ExprId {
        let id = ExprId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn error_at<T>(&mut self, span: Span, msg: impl Into<String>) -> PResult<T> {
        self.diags.push(Diagnostic::error(span, msg));
        Err(())
    }

    fn note(&mut self, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::error(span, msg));
    }

    fn unexpected<T>(&mut self, expected: &str) -> PResult<T> {
        // Tokens the lexer already complained about do not get a second diagnostic.
        if matches!(self.peek(), Tok::Error) {
            return Err(());
        }
        let found = self.peek().describe();
        let sp = self.span();
        self.error_at(sp, format!("expected {expected}, found {found}"))
    }

    fn expect(&mut self, t: &Tok) -> PResult<Span> {
        if self.at(t) {
            Ok(self.bump())
        } else {
            let what = format!("`{}`", t.text().unwrap_or("?"));
            self.unexpected(&what)
        }
    }

    fn ident(&mut self, what: &str) -> PResult<Ident> {
        if let Tok::Ident(name) = self.peek() {
            let name = name.clone();
            let span = self.bump();
            let id = self.id();
            Ok(Ident { id, name, span })
        } else {
            self.unexpected(what)
        }
    }

    fn enter(&mut self) -> PResult<()> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH {
            let sp = self.span();
            self.depth = self.depth.saturating_sub(1);
            return self.error_at(sp, "this construct is nested too deeply");
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ---- recovery ---------------------------------------------------------------------

    /// Skips an indented block; the current token is its `Indent`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    fn skip_block(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.peek() {
                Tok::Indent => depth = depth.saturating_add(1),
                Tok::Dedent => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        self.bump();
                        return;
                    }
                }
                Tok::Eof => return,
                _ => {}
            }
            self.bump();
        }
    }

    /// Resynchronises after an error: skips the rest of the logical line and a block that
    /// hangs off it.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    fn sync(&mut self) {
        loop {
            match self.peek() {
                Tok::Newline => {
                    self.bump();
                    if self.at(&Tok::Indent) {
                        self.skip_block();
                    }
                    return;
                }
                Tok::Indent => {
                    self.skip_block();
                    return;
                }
                Tok::Eof | Tok::Dedent => return,
                _ => {
                    self.bump();
                }
            }
        }
    }

    /// Skips to the end of the current line without touching a following block.
    fn skip_line(&mut self) {
        while !matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Dedent) {
            self.bump();
        }
        self.eat(&Tok::Newline);
    }

    // ---- statements -------------------------------------------------------------------
}
