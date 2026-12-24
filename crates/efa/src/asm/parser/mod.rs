//! Parser of `.efa` (grammar: `docs/efa-syntax.md`, section 2). Turns the lexer's tokens into
//! the [`ast`]. Purely syntactic: names are not resolved, mnemonics are not checked, operand
//! arity and types are the lowering's business.
//!
//! Errors are recorded and parsing resumes at the next line. Inside a function body a bad
//! statement is skipped up to its end of line (or up to a `}` that stands alone), a function
//! whose `}` is missing is reported once (at the next top-level keyword or at the end of the
//! file). The parser never panics: tokens are only read through checked accessors, and every
//! loop is guaranteed to make progress.

mod body;
mod items;
mod operand;
#[cfg(test)]
mod tests;

use super::ast::{
    AParam, AType, CallSugar, ConstDecl, ConstExpr, DataDecl, DataKind, EventForm, EventImportDecl, FieldDecl, FuncDecl, GlobalDecl, Ident,
    ImportDecl, Inst, Item, MemoryDecl, Module, Operand, Param, ProvideDecl, ProvideEventDecl, ScratchDecl, Signature, Span, Stmt,
    StmtKind, StructDecl, TableDecl, TableEntry, Ty, TypeRef, UseDecl,
};
use super::diag::Diagnostic;
use super::lexer::{lex, Token, TokenKind};
use efevm::{Op, Shape};

/// Maximum nesting of operands (`f(g(h(...)))`), so hostile input cannot overflow the stack.
const MAX_DEPTH: u32 = 64;

/// Errors kept per file.
const MAX_ERRORS: usize = 1000;

/// Longest constant expression, in tokens: the evaluator recurses over the tree.
const MAX_EXPR_TOKENS: usize = 1000;

/// Words that start a top-level item; none of them is a valid first word of a statement.
const ITEM_KEYWORDS: [&str; 12] =
    ["import", "memory", "const", "global", "table", "fn", "export", "use", "pub", "provide", "struct", "scratch"];

/// Item keywords added for multi-file programs (efa-syntax 16.9): reserved, so a data item
/// named after one of them gets an error that says so.
const NEW_KEYWORDS: [&str; 5] = ["use", "pub", "provide", "struct", "scratch"];

/// The operand position (0-based) of an instruction that is a constant expression: the offset
/// of a load or store, the value of a `const.T`.
#[expect(clippy::wildcard_enum_match_arm, reason = "only the named shapes differ")]
fn const_operand_index(mnemonic: &str) -> Option<usize> {
    let op = Op::ALL.iter().find(|o| o.name() == mnemonic)?;
    match op.shape() {
        Shape::Load | Shape::Store => Some(2),
        Shape::ConstI32 | Shape::ConstI64 | Shape::ConstF32 | Shape::ConstF64 => Some(1),
        _ => None,
    }
}

/// Can `kind` follow an operand inside one constant expression? (An operator, or a literal
/// that starts with `-`, which the lexer reads as a negative number.)
#[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
fn continues_expr(kind: &TokenKind) -> bool {
    match kind {
        TokenKind::Plus
        | TokenKind::Minus
        | TokenKind::Star
        | TokenKind::Slash
        | TokenKind::Percent
        | TokenKind::Amp
        | TokenKind::Pipe
        | TokenKind::Caret
        | TokenKind::Shl
        | TokenKind::Shr => true,
        TokenKind::Int(v) => *v < 0,
        TokenKind::Float(t) => t.starts_with('-') && !t.starts_with("-nan:"),
        _ => false,
    }
}

/// A syntax error that has already been recorded; the caller recovers.
struct Abort;

type PResult<T> = Result<T, Abort>;

static EOF_TOKEN: Token = Token { kind: TokenKind::Eof, span: Span::none() };

pub(super) fn parse(tokens: &[Token], src: &str, file: &str) -> (Module, Vec<Diagnostic>) {
    let mut p = Parser {
        toks: tokens,
        pos: 0,
        prev: Span::none(),
        file,
        lines: src.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect(),
        diags: Vec::new(),
        depth: 0,
        in_body: false,
        // Lines where the lexer already reported an error: a second error there is noise.
        reported: lex(src, file).1.iter().map(|d| d.line).collect(),
    };
    let module = p.module();
    (module, p.diags)
}

/// How a token is named in "found ..." messages.
fn describe(kind: &TokenKind) -> String {
    match kind {
        TokenKind::Name(n) => format!("`{n}`"),
        TokenKind::Int(v) => format!("`{v}`"),
        TokenKind::Float(s) => format!("`{s}`"),
        TokenKind::Char(_) => "a character literal".to_string(),
        TokenKind::Str(_) => "a string literal".to_string(),
        TokenKind::LBrace => "`{`".to_string(),
        TokenKind::RBrace => "`}`".to_string(),
        TokenKind::LParen => "`(`".to_string(),
        TokenKind::RParen => "`)`".to_string(),
        TokenKind::LBracket => "`[`".to_string(),
        TokenKind::RBracket => "`]`".to_string(),
        TokenKind::Comma => "`,`".to_string(),
        TokenKind::Colon => "`:`".to_string(),
        TokenKind::Equals => "`=`".to_string(),
        TokenKind::Arrow => "`->`".to_string(),
        TokenKind::Amp => "`&`".to_string(),
        TokenKind::Plus => "`+`".to_string(),
        TokenKind::Minus => "`-`".to_string(),
        TokenKind::Star => "`*`".to_string(),
        TokenKind::Slash => "`/`".to_string(),
        TokenKind::Percent => "`%`".to_string(),
        TokenKind::Pipe => "`|`".to_string(),
        TokenKind::Caret => "`^`".to_string(),
        TokenKind::Tilde => "`~`".to_string(),
        TokenKind::Shl => "`<<`".to_string(),
        TokenKind::Shr => "`>>`".to_string(),
        TokenKind::Newline => "end of line".to_string(),
        TokenKind::Eof => "end of file".to_string(),
    }
}

struct Parser<'a> {
    toks: &'a [Token],
    pos: usize,
    /// Span of the last consumed token that is not a Newline or Eof.
    prev: Span,
    file: &'a str,
    lines: Vec<&'a str>,
    diags: Vec<Diagnostic>,
    depth: u32,
    /// Inside a function body: a `}` on a statement line ends the statement (and the function).
    in_body: bool,
    /// Lines that already carry a diagnostic; at most one is reported per line.
    reported: Vec<u32>,
}

impl<'a> Parser<'a> {
    fn tok_at(&self, n: usize) -> &'a Token {
        let toks: &'a [Token] = self.toks;
        toks.get(self.pos.saturating_add(n)).unwrap_or(&EOF_TOKEN)
    }

    fn tok(&self) -> &'a Token {
        self.tok_at(0)
    }

    fn kind(&self) -> &'a TokenKind {
        &self.tok().kind
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.kind() == kind
    }

    fn at_eol(&self) -> bool {
        matches!(self.kind(), TokenKind::Newline | TokenKind::Eof)
    }

    /// Consumes the current token (never past the end) and returns its span.
    fn bump(&mut self) -> Span {
        let tok = self.tok();
        if self.pos < self.toks.len() {
            self.pos = self.pos.saturating_add(1);
        }
        if !matches!(tok.kind, TokenKind::Newline | TokenKind::Eof) {
            self.prev = tok.span;
        }
        tok.span
    }

    /// Consumes a Newline if there is one.
    fn eat_newline(&mut self) {
        if matches!(self.kind(), TokenKind::Newline) {
            self.bump();
        }
    }

    /// Is token `i` a `}` that stands alone on its line (as far as the token stream shows)?
    fn is_closing_brace(&self, i: usize) -> bool {
        let kind_at = |j: usize| self.toks.get(j).map(|t| &t.kind);
        matches!(kind_at(i), Some(TokenKind::RBrace))
            && matches!(kind_at(i.saturating_add(1)), None | Some(TokenKind::Newline | TokenKind::Eof))
            && (i == 0 || matches!(kind_at(i.saturating_sub(1)), Some(TokenKind::Newline | TokenKind::Comma)))
    }

    // ---- diagnostics --------------------------------------------------------------------

    fn push_diag(&mut self, span: Span, msg: String, note: Option<String>) {
        let mut span = span;
        if span.line == 0 {
            if let Some(last) = self.toks.last() {
                span = last.span;
            }
        }
        if self.diags.len() >= MAX_ERRORS || (span.line != 0 && self.reported.contains(&span.line)) {
            return;
        }
        self.reported.push(span.line);
        let text =
            if span.line == 0 { "" } else { self.lines.get(crate::num::usize_of(span.line).saturating_sub(1)).copied().unwrap_or("") };
        let mut d = Diagnostic::with_line(self.file, text, span, msg);
        d.note = note;
        self.diags.push(d);
    }

    /// Records an error and returns the marker that aborts the current construct.
    fn error(&mut self, span: Span, msg: impl Into<String>) -> Abort {
        self.push_diag(span, msg.into(), None);
        Abort
    }

    /// Records an error at the current token: "expected WHAT, found TOKEN".
    fn expected(&mut self, what: &str) -> Abort {
        let tok = self.tok();
        let msg = format!("expected {}, found {}", what, describe(&tok.kind));
        self.error(tok.span, msg)
    }

    #[expect(clippy::needless_pass_by_value, reason = "callers pass variant literals")]
    fn expect_tok(&mut self, kind: TokenKind, what: &str) -> PResult<Span> {
        if self.at(&kind) {
            Ok(self.bump())
        } else {
            Err(self.expected(what))
        }
    }

    fn ident(&mut self, what: &str) -> PResult<Ident> {
        if let TokenKind::Name(n) = self.kind() {
            let span = self.bump();
            Ok(Ident { name: n.clone(), span })
        } else {
            Err(self.expected(what))
        }
    }

    /// The statement must end here: consumes the Newline, or reports what was found instead.
    fn finish_line(&mut self, after: &str) -> PResult<()> {
        if self.at_eol() || self.brace_ends_stmt() {
            self.eat_newline();
            Ok(())
        } else {
            Err(self.expected(&format!("end of line after {after}")))
        }
    }

    /// In a body, a `}` after a statement closes the function (after an error); it is left
    /// for the body loop.
    fn brace_ends_stmt(&mut self) -> bool {
        if self.in_body && matches!(self.kind(), TokenKind::RBrace) {
            let span = self.tok().span;
            self.push_diag(span, "`}` must stand alone on its line".to_string(), None);
            true
        } else {
            false
        }
    }

    // ---- recovery -----------------------------------------------------------------------

    fn skip_line(&mut self) {
        while !self.at_eol() {
            self.bump();
        }
        self.eat_newline();
    }

    /// Skips through the next `}` that stands alone on its line (or to the end of the file).
    fn skip_body(&mut self) {
        loop {
            if matches!(self.kind(), TokenKind::Eof) {
                return;
            }
            if self.is_closing_brace(self.pos) {
                self.bump();
                self.eat_newline();
                return;
            }
            self.bump();
        }
    }

    /// After a failed top-level item: skip the line; when it opens a block (ends with `{`),
    /// skip the whole block too so its lines do not produce a flood of errors.
    fn recover_top(&mut self) {
        while !self.at_eol() {
            self.bump();
        }
        let opens_block = self.pos > 0 && matches!(self.toks.get(self.pos.saturating_sub(1)).map(|t| &t.kind), Some(TokenKind::LBrace));
        self.eat_newline();
        if opens_block {
            self.skip_body();
        }
    }

    /// After a failed statement: skip to the end of the line, but never past a `}` that
    /// stands alone (a comma continuation may have swallowed the newline before it).
    fn recover_stmt(&mut self) {
        while !self.at_eol() && !self.is_closing_brace(self.pos) {
            self.bump();
        }
        self.eat_newline();
    }

    // ---- module -------------------------------------------------------------------------
}
