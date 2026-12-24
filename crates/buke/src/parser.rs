//! Recursive-descent parser with precedence climbing.
//!
//! It is error-recovering: a syntax error records a diagnostic, skips to the end of the
//! logical line (and over an indented block that hangs off it) and carries on, so one broken
//! statement never hides the rest of the file, and an AST is always returned. The REPL uses
//! the same entry point ([`parse`]) for one multi-line input.

use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use crate::lexer::{Tok, Token, lex};

/// The result of [`parse`]: the tree plus all lexer and parser diagnostics, sorted by position.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub program: Program,
    pub diagnostics: Vec<Diagnostic>,
}

/// Parses a whole source text (a file or one REPL input). Never panics.
pub fn parse(src: &str) -> Parsed {
    let lexed = lex(src);
    let mut p = Parser { toks: lexed.tokens, pos: 0, diags: lexed.diagnostics, next_id: 0, depth: 0, nest: 0, func_depth: 0 };
    let program = p.program();
    let mut diagnostics = p.diags;
    diagnostics.sort_by_key(|d| (d.span.line, d.span.col));
    Parsed { program, diagnostics }
}

/// Maximum nesting of expressions and blocks before the parser gives up on a construct.
const MAX_DEPTH: u32 = 96;

type PResult<T> = Result<T, ()>;

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    diags: Vec<Diagnostic>,
    next_id: u32,
    depth: u32,
    /// Number of enclosing blocks (0 at the top level).
    nest: u32,
    func_depth: u32,
}

fn assign_op(t: &Tok) -> Option<AssignOp> {
    Some(match t {
        Tok::Assign => AssignOp::Set,
        Tok::PlusEq => AssignOp::Add,
        Tok::MinusEq => AssignOp::Sub,
        Tok::StarEq => AssignOp::Mul,
        Tok::SlashEq => AssignOp::Div,
        Tok::SlashSlashEq => AssignOp::FloorDiv,
        Tok::PercentEq => AssignOp::Mod,
        _ => return None,
    })
}

impl Parser {
    // ---- token access ----------------------------------------------------------------

    fn tok_at(&self, n: usize) -> &Tok {
        static EOF: Tok = Tok::Eof;
        self.toks.get(self.pos + n).map(|t| &t.tok).unwrap_or(&EOF)
    }

    fn peek(&self) -> &Tok {
        self.tok_at(0)
    }

    fn span(&self) -> Span {
        self.toks.get(self.pos).or(self.toks.last()).map(|t| t.span).unwrap_or_default()
    }

    fn prev_span(&self) -> Span {
        if self.pos == 0 { self.span() } else { self.toks.get(self.pos - 1).map(|t| t.span).unwrap_or_default() }
    }

    fn bump(&mut self) -> Span {
        let sp = self.span();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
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
        self.next_id += 1;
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
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            let sp = self.span();
            self.depth -= 1;
            return self.error_at(sp, "this construct is nested too deeply");
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    // ---- recovery ---------------------------------------------------------------------

    /// Skips an indented block; the current token is its `Indent`.
    fn skip_block(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.peek() {
                Tok::Indent => depth += 1,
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

    fn program(&mut self) -> Program {
        let mut stmts = Vec::new();
        loop {
            match self.peek() {
                Tok::Eof => break,
                Tok::Newline | Tok::Dedent => {
                    self.bump();
                }
                Tok::Indent => {
                    let sp = self.span();
                    self.note(sp, "unexpected indent");
                    self.skip_block();
                }
                _ => self.stmt_into(&mut stmts),
            }
        }
        Program { stmts, node_count: self.next_id, scripts: Vec::new(), components: Vec::new(), events: Vec::new(), provides: Vec::new() }
    }

    fn stmt_into(&mut self, out: &mut Vec<Stmt>) {
        let start = self.pos;
        match self.statement() {
            Ok(Some(s)) => out.push(s),
            Ok(None) => {}
            Err(()) => self.sync(),
        }
        if self.pos == start && !self.at(&Tok::Eof) {
            self.bump();
        }
    }

    fn statement(&mut self) -> PResult<Option<Stmt>> {
        match self.peek() {
            Tok::Func => self.func_stmt(),
            Tok::If => self.if_stmt().map(Some),
            Tok::While => self.while_stmt().map(Some),
            Tok::For => self.for_stmt().map(Some),
            Tok::Match => self.match_stmt().map(Some),
            Tok::Class => self.class_stmt(Vec::new()),
            Tok::At => self.decorated_stmt(),
            Tok::Error => {
                // Already reported by the lexer (reserved word, bad literal): drop the line.
                self.sync();
                Ok(None)
            }
            _ => {
                let s = self.simple_stmt()?;
                self.end_of_line()?;
                Ok(Some(s))
            }
        }
    }

    fn end_of_line(&mut self) -> PResult<()> {
        match self.peek() {
            Tok::Newline => {
                self.bump();
                Ok(())
            }
            Tok::Eof | Tok::Dedent => Ok(()),
            _ => self.unexpected("end of line"),
        }
    }

    fn simple_stmt(&mut self) -> PResult<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Var => self.var_stmt()?,
            Tok::Const => self.const_stmt()?,
            Tok::Return => {
                self.bump();
                if matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Dedent) {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.expr()?))
                }
            }
            Tok::Break => {
                self.bump();
                StmtKind::Break
            }
            Tok::Continue => {
                self.bump();
                StmtKind::Continue
            }
            Tok::Pass => {
                self.bump();
                StmtKind::Pass
            }
            Tok::Import => self.import_stmt()?,
            Tok::From => self.import_from_stmt()?,
            Tok::Func | Tok::If | Tok::While | Tok::For | Tok::Match => {
                return self.unexpected("a simple statement");
            }
            Tok::Elif | Tok::Else => {
                let what = self.peek().describe();
                let sp = self.span();
                return self.error_at(sp, format!("{what} without a matching `if`"));
            }
            _ => self.expr_or_assign()?,
        };
        Ok(Stmt { span: start.join(self.prev_span()), kind })
    }

    fn var_stmt(&mut self) -> PResult<StmtKind> {
        self.bump();
        let name = self.ident("a variable name")?;
        if self.eat(&Tok::ColonEq) {
            let init = self.expr()?;
            return Ok(StmtKind::Var { name, ty: None, init: Some(init), infer: true });
        }
        let ty = if self.eat(&Tok::Colon) { Some(self.type_expr()?) } else { None };
        let init = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
        Ok(StmtKind::Var { name, ty, init, infer: false })
    }

    fn const_stmt(&mut self) -> PResult<StmtKind> {
        self.bump();
        let name = self.ident("a constant name")?;
        if self.eat(&Tok::ColonEq) {
            let init = self.expr()?;
            return Ok(StmtKind::Const { name, ty: None, init, infer: true });
        }
        let ty = if self.eat(&Tok::Colon) { Some(self.type_expr()?) } else { None };
        self.expect(&Tok::Assign)?;
        let init = self.expr()?;
        Ok(StmtKind::Const { name, ty, init, infer: false })
    }

    fn dotted(&mut self) -> PResult<Vec<Ident>> {
        let mut path = vec![self.ident("a module name")?];
        while self.eat(&Tok::Dot) {
            path.push(self.ident("a name after `.`")?);
        }
        Ok(path)
    }

    fn import_stmt(&mut self) -> PResult<StmtKind> {
        let kw = self.bump();
        if self.nest > 0 {
            self.note(kw, "`import` is only allowed at the top level");
        }
        let path = self.dotted()?;
        let alias = if self.eat(&Tok::As) { Some(self.ident("an alias name")?) } else { None };
        Ok(StmtKind::Import { path, alias })
    }

    fn import_from_stmt(&mut self) -> PResult<StmtKind> {
        let kw = self.bump();
        if self.nest > 0 {
            self.note(kw, "`from ... import` is only allowed at the top level");
        }
        let path = self.dotted()?;
        self.expect(&Tok::Import)?;
        let mut items = Vec::new();
        loop {
            let name = self.ident("a name to import")?;
            let alias = if self.eat(&Tok::As) { Some(self.ident("an alias name")?) } else { None };
            items.push(ImportItem { name, alias });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        Ok(StmtKind::FromImport { path, items })
    }

    fn expr_or_assign(&mut self) -> PResult<StmtKind> {
        let e = self.expr()?;
        if let Some(op) = assign_op(self.peek()) {
            self.bump();
            let value = self.expr()?;
            return match &e.kind {
                ExprKind::Name(_) | ExprKind::Index(..) | ExprKind::Attr(..) => Ok(StmtKind::Assign { target: e, op, value }),
                _ => self.error_at(e.span, "invalid assignment target"),
            };
        }
        Ok(StmtKind::Expr(e))
    }

    fn suite(&mut self) -> PResult<Block> {
        if self.at(&Tok::Newline) {
            self.bump();
            if !self.at(&Tok::Indent) {
                let sp = self.span();
                self.note(sp, "expected an indented block");
                return Ok(Block { stmts: Vec::new(), span: sp });
            }
            let first = self.bump();
            self.enter()?;
            self.nest += 1;
            let mut stmts = Vec::new();
            loop {
                match self.peek() {
                    Tok::Dedent => {
                        self.bump();
                        break;
                    }
                    Tok::Eof => break,
                    Tok::Newline => {
                        self.bump();
                    }
                    Tok::Indent => {
                        let sp = self.span();
                        self.note(sp, "unexpected indent");
                        self.skip_block();
                    }
                    _ => self.stmt_into(&mut stmts),
                }
            }
            self.nest -= 1;
            self.leave();
            let span = stmts.first().zip(stmts.last()).map(|(a, b)| a.span.join(b.span)).unwrap_or(first);
            Ok(Block { stmts, span })
        } else {
            self.nest += 1;
            let s = self.simple_stmt();
            self.nest -= 1;
            let s = s?;
            self.end_of_line()?;
            Ok(Block { span: s.span, stmts: vec![s] })
        }
    }

    fn colon_suite(&mut self) -> PResult<Block> {
        self.expect(&Tok::Colon)?;
        self.suite()
    }

    fn func_stmt(&mut self) -> PResult<Option<Stmt>> {
        let kw = self.bump();
        let nested = self.nest > 0;
        if nested {
            let msg = if self.func_depth > 0 {
                "closures are not supported yet (functions cannot be nested)"
            } else {
                "`func` is only allowed at the top level"
            };
            self.note(kw, msg);
        }
        let name = self.ident("a function name")?;
        self.expect(&Tok::LParen)?;
        let mut params = Vec::new();
        while !self.at(&Tok::RParen) {
            let pname = self.ident("a parameter name")?;
            let ty = if self.eat(&Tok::Colon) { Some(self.type_expr()?) } else { None };
            let default = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
            params.push(Param { name: pname, ty, default });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        let ret = if self.eat(&Tok::Arrow) { Some(self.type_expr()?) } else { None };
        self.expect(&Tok::Colon)?;
        self.func_depth += 1;
        let body = self.suite();
        self.func_depth -= 1;
        let body = body?;
        if nested {
            return Ok(None);
        }
        let span = kw.join(self.prev_span());
        Ok(Some(Stmt { span, kind: StmtKind::Func(FuncDecl { decorators: Vec::new(), name, params, ret, body }) }))
    }

    /// `@name` lines followed by a `class` or `func`.
    fn decorated_stmt(&mut self) -> PResult<Option<Stmt>> {
        let mut decorators = Vec::new();
        while self.at(&Tok::At) {
            self.bump();
            let name = self.ident("a decorator name")?;
            let span = name.span;
            let args = if self.at(&Tok::LParen) {
                self.bump();
                Some(self.call_args()?.0)
            } else {
                None
            };
            decorators.push(Decorator { name, args, span });
            match self.peek() {
                Tok::Newline => {
                    self.bump();
                }
                _ => return self.unexpected("end of line after the decorator"),
            }
        }
        match self.peek() {
            Tok::Class => self.class_stmt(decorators),
            Tok::Func => {
                let st = self.func_stmt()?;
                Ok(st.map(|mut s| {
                    if let StmtKind::Func(f) = &mut s.kind {
                        f.decorators = decorators;
                    }
                    s
                }))
            }
            _ => self.unexpected("`class` or `func` after the decorator"),
        }
    }

    /// `class Name:` with fields, methods and a docstring.
    fn class_stmt(&mut self, decorators: Vec<Decorator>) -> PResult<Option<Stmt>> {
        let kw = self.bump();
        if self.nest > 0 {
            self.note(kw, "`class` is only allowed at the top level");
        }
        let name = self.ident("a class name")?;
        if self.at(&Tok::LParen) {
            let sp = self.span();
            return self.error_at(sp, "class inheritance is not supported yet");
        }
        self.expect(&Tok::Colon)?;
        let mut decl = ClassDecl { name, decorators, doc: None, fields: Vec::new(), methods: Vec::new(), span: kw };
        if !self.at(&Tok::Newline) {
            let sp = self.span();
            return self.error_at(sp, "expected an indented class body");
        }
        self.bump();
        if !self.at(&Tok::Indent) {
            let sp = self.span();
            self.note(sp, "expected an indented block");
            return Ok(None);
        }
        self.bump();
        self.enter()?;
        let outer_nest = self.nest;
        loop {
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                Tok::Newline => {
                    self.bump();
                }
                Tok::Indent => {
                    let sp = self.span();
                    self.note(sp, "unexpected indent");
                    self.skip_block();
                }
                _ => {
                    let start = self.pos;
                    if self.class_member(&mut decl).is_err() {
                        self.sync();
                    }
                    if self.pos == start && !self.at(&Tok::Eof) {
                        self.bump();
                    }
                }
            }
        }
        self.nest = outer_nest;
        self.leave();
        decl.span = kw.join(self.prev_span());
        let span = decl.span;
        Ok(Some(Stmt { span, kind: StmtKind::Class(decl) }))
    }

    fn class_member(&mut self, decl: &mut ClassDecl) -> PResult<()> {
        let start = self.span();
        match self.peek().clone() {
            Tok::Func => {
                // a method: parsed as a top-level function (the class body is not a block of
                // statements), with the implicit `self` added by the lowering
                let saved = self.nest;
                self.nest = 0;
                let r = self.func_stmt();
                self.nest = saved;
                if let Some(Stmt { kind: StmtKind::Func(f), .. }) = r? {
                    decl.methods.push(f);
                }
                Ok(())
            }
            Tok::At => {
                self.note(start, "decorators on methods are not supported");
                self.skip_line();
                Ok(())
            }
            Tok::Var => {
                self.bump();
                let name = self.ident("a field name")?;
                let (ty, init, infer) = if self.eat(&Tok::ColonEq) {
                    (None, Some(self.expr()?), true)
                } else {
                    let ty = if self.eat(&Tok::Colon) { Some(self.type_expr()?) } else { None };
                    let init = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
                    (ty, init, false)
                };
                self.end_of_line()?;
                decl.fields.push(ClassField { name, ty, init, infer, has_var: true, span: start.join(self.prev_span()) });
                Ok(())
            }
            Tok::Pass => {
                self.bump();
                self.end_of_line()
            }
            Tok::Str(s) => {
                self.bump();
                self.end_of_line()?;
                if decl.doc.is_none() && decl.fields.is_empty() && decl.methods.is_empty() {
                    decl.doc = Some(s);
                } else {
                    self.note(start, "a docstring must come first in the class body");
                }
                Ok(())
            }
            Tok::Ident(_) => {
                let name = self.ident("a field name")?;
                if !self.at(&Tok::Colon) {
                    return self.unexpected("`:` and a type in a field declaration");
                }
                self.bump();
                let ty = Some(self.type_expr()?);
                let init = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
                self.end_of_line()?;
                decl.fields.push(ClassField { name, ty, init, infer: false, has_var: false, span: start.join(self.prev_span()) });
                Ok(())
            }
            _ => self.unexpected("a field, a method or `pass` in a class body"),
        }
    }

    fn if_stmt(&mut self) -> PResult<Stmt> {
        let kw = self.bump();
        let mut arms = Vec::new();
        let cond = self.expr()?;
        let body = self.colon_suite()?;
        arms.push((cond, body));
        let mut else_body = None;
        loop {
            if self.at(&Tok::Elif) {
                self.bump();
                let cond = self.expr()?;
                let body = self.colon_suite()?;
                arms.push((cond, body));
            } else if self.at(&Tok::Else) {
                self.bump();
                else_body = Some(self.colon_suite()?);
                break;
            } else {
                break;
            }
        }
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::If { arms, else_body } })
    }

    fn while_stmt(&mut self) -> PResult<Stmt> {
        let kw = self.bump();
        let cond = self.expr()?;
        let body = self.colon_suite()?;
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::While { cond, body } })
    }

    fn for_stmt(&mut self) -> PResult<Stmt> {
        let kw = self.bump();
        let var = self.ident("a loop variable name")?;
        let var2 = if self.eat(&Tok::Comma) { Some(self.ident("a loop variable name")?) } else { None };
        self.expect(&Tok::In)?;
        let first = self.expr()?;
        if var2.is_none() && self.eat(&Tok::DotDot) {
            let end = self.expr()?;
            let body = self.colon_suite()?;
            return Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::ForRange { var, start: first, end, body } });
        }
        let body = self.colon_suite()?;
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::ForIn { var, var2, iter: first, body } })
    }

    fn match_stmt(&mut self) -> PResult<Stmt> {
        let kw = self.bump();
        let scrutinee = self.expr()?;
        self.expect(&Tok::Colon)?;
        self.expect(&Tok::Newline)?;
        if !self.at(&Tok::Indent) {
            let sp = self.span();
            self.note(sp, "expected an indented block of match arms");
            return Ok(Stmt { span: kw, kind: StmtKind::Match { scrutinee, arms: Vec::new() } });
        }
        self.bump();
        self.nest += 1;
        let mut arms = Vec::new();
        loop {
            match self.peek() {
                Tok::Dedent => {
                    self.bump();
                    break;
                }
                Tok::Eof => break,
                Tok::Newline => {
                    self.bump();
                }
                _ => {
                    let start = self.pos;
                    match self.match_arm() {
                        Ok(a) => arms.push(a),
                        Err(()) => self.sync(),
                    }
                    if self.pos == start && !self.at(&Tok::Eof) {
                        self.bump();
                    }
                }
            }
        }
        self.nest -= 1;
        if arms.is_empty() {
            self.note(kw, "a `match` needs at least one arm");
        }
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::Match { scrutinee, arms } })
    }

    fn match_arm(&mut self) -> PResult<MatchArm> {
        let start = self.span();
        let mut patterns = vec![self.pattern()?];
        while self.eat(&Tok::Comma) {
            patterns.push(self.pattern()?);
        }
        let body = self.colon_suite()?;
        Ok(MatchArm { patterns, body, span: start.join(self.prev_span()) })
    }

    fn pattern(&mut self) -> PResult<Pattern> {
        let start = self.span();
        let kind = match self.peek().clone() {
            Tok::Int(v) => {
                self.bump();
                PatKind::Int(v)
            }
            Tok::Float(v) => {
                self.bump();
                PatKind::Float(v)
            }
            Tok::Str(s) => {
                self.bump();
                PatKind::Str(s)
            }
            Tok::True => {
                self.bump();
                PatKind::Bool(true)
            }
            Tok::False => {
                self.bump();
                PatKind::Bool(false)
            }
            Tok::Null => {
                self.bump();
                PatKind::Null
            }
            Tok::Minus => {
                self.bump();
                match self.peek().clone() {
                    Tok::Int(v) => {
                        self.bump();
                        PatKind::Int(v.wrapping_neg())
                    }
                    Tok::Float(v) => {
                        self.bump();
                        PatKind::Float(-v)
                    }
                    _ => return self.unexpected("a number after `-` in a pattern"),
                }
            }
            Tok::Ident(n) if n == "_" => {
                self.bump();
                PatKind::Wildcard
            }
            _ => return self.unexpected("a pattern (a literal or `_`)"),
        };
        Ok(Pattern { kind, span: start.join(self.prev_span()) })
    }

    // ---- types ------------------------------------------------------------------------

    fn type_expr(&mut self) -> PResult<TypeExpr> {
        let Tok::Ident(name) = self.peek().clone() else {
            return self.unexpected("a type name");
        };
        let start = self.bump();
        let kind = match name.as_str() {
            "int" => TypeKind::Int,
            "float" => TypeKind::Float,
            "bool" => TypeKind::Bool,
            "str" => TypeKind::Str,
            "Entity" => TypeKind::Entity,
            "Vec2" => TypeKind::Vec2,
            "Vec3" => TypeKind::Vec3,
            "Vec4" => TypeKind::Vec4,
            "Any" => TypeKind::Any,
            "List" => {
                if self.eat(&Tok::LBracket) {
                    let inner = self.type_expr()?;
                    self.expect(&Tok::RBracket)?;
                    TypeKind::List(Some(Box::new(inner)))
                } else {
                    TypeKind::List(None)
                }
            }
            "Dict" => {
                if self.eat(&Tok::LBracket) {
                    let k = self.type_expr()?;
                    self.expect(&Tok::Comma)?;
                    let v = self.type_expr()?;
                    self.expect(&Tok::RBracket)?;
                    TypeKind::Dict(Some(Box::new((k, v))))
                } else {
                    TypeKind::Dict(None)
                }
            }
            other => TypeKind::Named(other.to_string()),
        };
        Ok(TypeExpr { kind, span: start.join(self.prev_span()) })
    }

    // ---- expressions ------------------------------------------------------------------

    fn mk(&mut self, span: Span, kind: ExprKind) -> Expr {
        let id = self.id();
        Expr { id, span, kind }
    }

    /// A full expression.
    fn expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let r = self.or_expr();
        self.leave();
        r
    }

    fn binary(&mut self, op: BinOp, l: Expr, r: Expr) -> Expr {
        let span = l.span.join(r.span);
        self.mk(span, ExprKind::Binary(op, Box::new(l), Box::new(r)))
    }

    fn or_expr(&mut self) -> PResult<Expr> {
        let mut l = self.and_expr()?;
        while self.at(&Tok::Or) {
            self.bump();
            let r = self.and_expr()?;
            l = self.binary(BinOp::Or, l, r);
        }
        Ok(l)
    }

    fn and_expr(&mut self) -> PResult<Expr> {
        let mut l = self.not_expr()?;
        while self.at(&Tok::And) {
            self.bump();
            let r = self.not_expr()?;
            l = self.binary(BinOp::And, l, r);
        }
        Ok(l)
    }

    fn not_expr(&mut self) -> PResult<Expr> {
        if self.at(&Tok::Not) {
            let kw = self.bump();
            self.enter()?;
            let e = self.not_expr();
            self.leave();
            let e = e?;
            let span = kw.join(e.span);
            return Ok(self.mk(span, ExprKind::Unary(UnOp::Not, Box::new(e))));
        }
        self.cmp_expr()
    }

    fn cmp_op(&self) -> Option<(BinOp, usize)> {
        Some(match self.peek() {
            Tok::EqEq => (BinOp::Eq, 1),
            Tok::NotEq => (BinOp::Ne, 1),
            Tok::Lt => (BinOp::Lt, 1),
            Tok::Le => (BinOp::Le, 1),
            Tok::Gt => (BinOp::Gt, 1),
            Tok::Ge => (BinOp::Ge, 1),
            Tok::In => (BinOp::In, 1),
            Tok::Not if matches!(self.tok_at(1), Tok::In) => (BinOp::NotIn, 2),
            Tok::Is if matches!(self.tok_at(1), Tok::Not) => (BinOp::IsNot, 2),
            Tok::Is => (BinOp::Is, 1),
            _ => return None,
        })
    }

    fn cmp_expr(&mut self) -> PResult<Expr> {
        let mut l = self.add_expr()?;
        let mut seen = false;
        while let Some((op, n)) = self.cmp_op() {
            let op_span = self.span();
            for _ in 0..n {
                self.bump();
            }
            if seen {
                self.note(op_span, "comparisons cannot be chained; combine them with `and`");
            }
            seen = true;
            let r = self.add_expr()?;
            l = self.binary(op, l, r);
        }
        Ok(l)
    }

    fn add_expr(&mut self) -> PResult<Expr> {
        let mut l = self.mul_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Plus => BinOp::Add,
                Tok::Minus => BinOp::Sub,
                _ => break,
            };
            self.bump();
            let r = self.mul_expr()?;
            l = self.binary(op, l, r);
        }
        Ok(l)
    }

    fn mul_expr(&mut self) -> PResult<Expr> {
        let mut l = self.unary_expr()?;
        loop {
            let op = match self.peek() {
                Tok::Star => BinOp::Mul,
                Tok::Slash => BinOp::Div,
                Tok::SlashSlash => BinOp::FloorDiv,
                Tok::Percent => BinOp::Mod,
                _ => break,
            };
            self.bump();
            let r = self.unary_expr()?;
            l = self.binary(op, l, r);
        }
        Ok(l)
    }

    fn unary_expr(&mut self) -> PResult<Expr> {
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Plus => UnOp::Pos,
            _ => return self.pow_expr(),
        };
        let kw = self.bump();
        self.enter()?;
        let e = self.unary_expr();
        self.leave();
        let e = e?;
        let span = kw.join(e.span);
        Ok(self.mk(span, ExprKind::Unary(op, Box::new(e))))
    }

    fn pow_expr(&mut self) -> PResult<Expr> {
        let base = self.postfix_expr()?;
        if self.at(&Tok::StarStar) {
            self.bump();
            // Right associative, and the exponent may carry a sign: `2 ** -1`.
            let exp = self.unary_expr()?;
            return Ok(self.binary(BinOp::Pow, base, exp));
        }
        Ok(base)
    }

    /// The arguments after a consumed `(`, through the `)`; also returns the span of the `)`.
    fn call_args(&mut self) -> PResult<(Vec<Arg>, Span)> {
        let mut args = Vec::new();
        while !self.at(&Tok::RParen) {
            let name = if matches!(self.peek(), Tok::Ident(_)) && matches!(self.tok_at(1), Tok::Assign) {
                let n = self.ident("an argument name")?;
                self.bump();
                Some(n)
            } else {
                None
            };
            let value = self.expr()?;
            args.push(Arg { name, value });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let close = self.expect(&Tok::RParen)?;
        Ok((args, close))
    }

    fn postfix_expr(&mut self) -> PResult<Expr> {
        let mut e = self.atom()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    self.bump();
                    let (args, close) = self.call_args()?;
                    let span = e.span.join(close);
                    e = self.mk(span, ExprKind::Call { callee: Box::new(e), args });
                }
                Tok::LBracket => {
                    self.bump();
                    let idx = self.expr()?;
                    let close = self.expect(&Tok::RBracket)?;
                    let span = e.span.join(close);
                    e = self.mk(span, ExprKind::Index(Box::new(e), Box::new(idx)));
                }
                Tok::Dot => {
                    self.bump();
                    let name = self.ident("an attribute name after `.`")?;
                    let span = e.span.join(name.span);
                    e = self.mk(span, ExprKind::Attr(Box::new(e), name));
                }
                _ => break,
            }
        }
        Ok(e)
    }

    fn atom(&mut self) -> PResult<Expr> {
        let sp = self.span();
        let kind = match self.peek().clone() {
            Tok::Int(v) => ExprKind::Int(v),
            Tok::Float(v) => ExprKind::Float(v),
            Tok::Str(s) => ExprKind::Str(s),
            Tok::True => ExprKind::Bool(true),
            Tok::False => ExprKind::Bool(false),
            Tok::Null => ExprKind::Null,
            Tok::Ident(n) => ExprKind::Name(n),
            Tok::Error => ExprKind::Error,
            Tok::LParen => {
                self.bump();
                let e = self.expr()?;
                self.expect(&Tok::RParen)?;
                return Ok(e);
            }
            Tok::LBracket => {
                self.bump();
                let mut items = Vec::new();
                while !self.at(&Tok::RBracket) {
                    items.push(self.expr()?);
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                let close = self.expect(&Tok::RBracket)?;
                return Ok(self.mk(sp.join(close), ExprKind::List(items)));
            }
            Tok::LBrace => {
                self.bump();
                let mut pairs = Vec::new();
                while !self.at(&Tok::RBrace) {
                    let k = self.expr()?;
                    self.expect(&Tok::Colon)?;
                    let v = self.expr()?;
                    pairs.push((k, v));
                    if !self.eat(&Tok::Comma) {
                        break;
                    }
                }
                let close = self.expect(&Tok::RBrace)?;
                return Ok(self.mk(sp.join(close), ExprKind::Dict(pairs)));
            }
            _ => return self.unexpected("an expression"),
        };
        self.bump();
        Ok(self.mk(sp, kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn ok(src: &str) -> Program {
        let p = parse(src);
        assert!(p.diagnostics.is_empty(), "unexpected diagnostics for {src:?}: {:?}", p.diagnostics);
        p.program
    }

    fn msgs(src: &str) -> Vec<(u32, u32, String)> {
        parse(src).diagnostics.into_iter().map(|d| (d.span.line, d.span.col, d.message)).collect()
    }

    fn expr_of(src: &str) -> Expr {
        let p = ok(src);
        match p.stmts.into_iter().next().unwrap().kind {
            StmtKind::Expr(e) => e,
            other => panic!("not an expression statement: {other:?}"),
        }
    }

    /// An s-expression rendering for precedence tests.
    fn sx(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(v) => v.to_string(),
            ExprKind::Float(v) => v.to_string(),
            ExprKind::Str(s) => format!("{s:?}"),
            ExprKind::Bool(b) => b.to_string(),
            ExprKind::Null => "null".into(),
            ExprKind::Name(n) => n.clone(),
            ExprKind::List(v) => format!("[{}]", v.iter().map(sx).collect::<Vec<_>>().join(" ")),
            ExprKind::Dict(v) => format!("{{{}}}", v.iter().map(|(k, v)| format!("{}:{}", sx(k), sx(v))).collect::<Vec<_>>().join(" ")),
            ExprKind::Unary(op, x) => format!("({op:?} {})", sx(x)),
            ExprKind::Binary(op, l, r) => format!("({} {} {})", op.symbol(), sx(l), sx(r)),
            ExprKind::Call { callee, args } => {
                format!("(call {} {})", sx(callee), args.iter().map(|a| sx(&a.value)).collect::<Vec<_>>().join(" "))
            }
            ExprKind::Index(a, b) => format!("(idx {} {})", sx(a), sx(b)),
            ExprKind::Attr(a, n) => format!("(. {} {})", sx(a), n.name),
            ExprKind::Error => "<error>".into(),
        }
    }

    fn s(src: &str) -> String {
        sx(&expr_of(src))
    }

    #[test]
    fn precedence_arithmetic() {
        assert_eq!(s("1 + 2 * 3"), "(+ 1 (* 2 3))");
        assert_eq!(s("1 * 2 + 3"), "(+ (* 1 2) 3)");
        assert_eq!(s("1 - 2 - 3"), "(- (- 1 2) 3)");
        assert_eq!(s("(1 + 2) * 3"), "(* (+ 1 2) 3)");
        assert_eq!(s("a // b % c"), "(% (// a b) c)");
    }

    #[test]
    fn power_is_right_associative_and_binds_tighter_than_unary() {
        assert_eq!(s("2 ** 3 ** 2"), "(** 2 (** 3 2))");
        assert_eq!(s("-2 ** 2"), "(Neg (** 2 2))");
        assert_eq!(s("2 ** -1"), "(** 2 (Neg 1))");
        assert_eq!(s("a[0] ** 2"), "(** (idx a 0) 2)");
    }

    #[test]
    fn precedence_logic_and_comparison() {
        assert_eq!(s("a or b and c"), "(or a (and b c))");
        assert_eq!(s("not a and b"), "(and (Not a) b)");
        assert_eq!(s("not a == b"), "(Not (== a b))");
        assert_eq!(s("a + 1 < b * 2"), "(< (+ a 1) (* b 2))");
        assert_eq!(s("x in y"), "(in x y)");
        assert_eq!(s("x not in y"), "(not in x y)");
        assert_eq!(s("x is null"), "(is x null)");
        assert_eq!(s("x is not null"), "(is not x null)");
    }

    #[test]
    fn postfix_chains() {
        assert_eq!(s("a.b.c(1, 2)[3]"), "(idx (call (. (. a b) c) 1 2) 3)");
        assert_eq!(s("f()()"), "(call (call f ) )");
        assert_eq!(s("v.length()"), "(call (. v length) )");
    }

    #[test]
    fn literals() {
        assert_eq!(s("[1, 2.5, \"a\", true, null]"), "[1 2.5 \"a\" true null]");
        assert_eq!(s("{\"a\": 1, 2: [3],}"), "{\"a\":1 2:[3]}");
        assert_eq!(s("[]"), "[]");
        assert_eq!(s("{}"), "{}");
        assert_eq!(s("Vec2(1.0, 2.0)"), "(call Vec2 1 2)");
    }

    #[test]
    fn keyword_arguments() {
        let e = expr_of("f(1, b=2, c=x+1)");
        let ExprKind::Call { args, .. } = e.kind else { panic!() };
        assert_eq!(args.len(), 3);
        assert!(args[0].name.is_none());
        assert_eq!(args[1].name.as_ref().unwrap().name, "b");
        assert_eq!(args[2].name.as_ref().unwrap().name, "c");
    }

    #[test]
    fn multiline_expressions_in_brackets() {
        assert_eq!(s("f(\n  1,\n  2,\n)"), "(call f 1 2)");
        assert_eq!(s("[\n1,\n2\n]"), "[1 2]");
    }

    #[test]
    fn var_forms() {
        let p = ok("var a\nvar b = 1\nvar c: int\nvar d: float = 2.0\nvar e := 1 + 2\n");
        let kinds: Vec<_> = p
            .stmts
            .iter()
            .map(|s| match &s.kind {
                StmtKind::Var { ty, init, infer, .. } => (ty.is_some(), init.is_some(), *infer),
                _ => panic!(),
            })
            .collect();
        assert_eq!(
            kinds,
            vec![(false, false, false), (false, true, false), (true, false, false), (true, true, false), (false, true, true)]
        );
    }

    #[test]
    fn const_forms() {
        let p = ok("const A = 1\nconst B: float = 2.0\nconst C := 3\n");
        assert!(matches!(&p.stmts[0].kind, StmtKind::Const { ty: None, infer: false, .. }));
        assert!(matches!(&p.stmts[1].kind, StmtKind::Const { ty: Some(_), infer: false, .. }));
        assert!(matches!(&p.stmts[2].kind, StmtKind::Const { infer: true, .. }));
        assert!(!msgs("const A\n").is_empty());
    }

    #[test]
    fn types() {
        let p = ok(
            "var a: List[int]\nvar b: Dict[str, List[float]]\nvar c: Entity\nvar d: Vec2\nvar e: Any\nvar f: List\nvar g: Dict\nvar h: bool\nvar i: str\n",
        );
        assert_eq!(p.stmts.len(), 9);
        let StmtKind::Var { ty: Some(t), .. } = &p.stmts[1].kind else { panic!() };
        let TypeKind::Dict(Some(kv)) = &t.kind else { panic!() };
        assert_eq!(kv.0.kind, TypeKind::Str);
        assert!(matches!(&kv.1.kind, TypeKind::List(Some(_))));
        assert!(msgs("var a: Foo\n").is_empty());
    }

    #[test]
    fn assignments() {
        let p = ok("a = 1\na += 1\na -= 1\na *= 2\na /= 2\na //= 2\na %= 2\nl[0] = 1\nl[i + 1] += 2\n");
        let ops: Vec<_> = p
            .stmts
            .iter()
            .map(|s| match &s.kind {
                StmtKind::Assign { op, .. } => *op,
                _ => panic!(),
            })
            .collect();
        assert_eq!(
            ops,
            vec![
                AssignOp::Set,
                AssignOp::Add,
                AssignOp::Sub,
                AssignOp::Mul,
                AssignOp::Div,
                AssignOp::FloorDiv,
                AssignOp::Mod,
                AssignOp::Set,
                AssignOp::Add
            ]
        );
    }

    #[test]
    fn bad_assignment_targets() {
        assert_eq!(msgs("1 = 2\n")[0].2, "invalid assignment target");
        assert_eq!(msgs("f() = 2\n")[0].2, "invalid assignment target");
    }

    #[test]
    fn simple_keywords() {
        let p = ok("pass\nbreak\ncontinue\nreturn\nreturn 1\n");
        assert!(matches!(p.stmts[0].kind, StmtKind::Pass));
        assert!(matches!(p.stmts[1].kind, StmtKind::Break));
        assert!(matches!(p.stmts[2].kind, StmtKind::Continue));
        assert!(matches!(p.stmts[3].kind, StmtKind::Return(None)));
        assert!(matches!(p.stmts[4].kind, StmtKind::Return(Some(_))));
    }

    #[test]
    fn imports() {
        let p = ok("import engine.world\nimport engine.log as l\nfrom engine import log, world as w\nfrom engine.log import info\n");
        let StmtKind::Import { path, alias } = &p.stmts[0].kind else { panic!() };
        assert_eq!(path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["engine", "world"]);
        assert!(alias.is_none());
        let StmtKind::Import { alias, .. } = &p.stmts[1].kind else { panic!() };
        assert_eq!(alias.as_ref().unwrap().name, "l");
        let StmtKind::FromImport { items, .. } = &p.stmts[2].kind else { panic!() };
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].alias.as_ref().unwrap().name, "w");
    }

    #[test]
    fn func_forms() {
        let p = ok("func a():\n    pass\nfunc b(x, y: int, z: float = 1.5) -> float:\n    return z\nfunc c(): return 1\n");
        let StmtKind::Func(b) = &p.stmts[1].kind else { panic!() };
        assert_eq!(b.params.len(), 3);
        assert!(b.params[0].ty.is_none());
        assert!(b.params[2].default.is_some());
        assert!(b.ret.is_some());
        let StmtKind::Func(c) = &p.stmts[2].kind else { panic!() };
        assert_eq!(c.body.stmts.len(), 1);
    }

    #[test]
    fn if_elif_else() {
        let p = ok("if a:\n    x\nelif b:\n    y\nelif c:\n    z\nelse:\n    w\n");
        let StmtKind::If { arms, else_body } = &p.stmts[0].kind else { panic!() };
        assert_eq!(arms.len(), 3);
        assert!(else_body.is_some());
        let p = ok("if a: x\nelse: y\n");
        let StmtKind::If { arms, else_body } = &p.stmts[0].kind else { panic!() };
        assert_eq!((arms.len(), else_body.is_some()), (1, true));
    }

    #[test]
    fn loops() {
        let p = ok("while a:\n    pass\nfor i in 0..10:\n    pass\nfor x in xs:\n    pass\nfor j in a+1..b*2: pass\n");
        assert!(matches!(p.stmts[0].kind, StmtKind::While { .. }));
        assert!(matches!(p.stmts[1].kind, StmtKind::ForRange { .. }));
        assert!(matches!(p.stmts[2].kind, StmtKind::ForIn { .. }));
        let StmtKind::ForRange { start, end, .. } = &p.stmts[3].kind else { panic!() };
        assert_eq!(sx(start), "(+ a 1)");
        assert_eq!(sx(end), "(* b 2)");
    }

    #[test]
    fn match_statement() {
        let p = ok("match x:\n    0:\n        a\n    1, 2:\n        b\n    -3, \"s\", null, true, 2.5:\n        c\n    _:\n        d\n");
        let StmtKind::Match { arms, .. } = &p.stmts[0].kind else { panic!() };
        assert_eq!(arms.len(), 4);
        assert_eq!(arms[1].patterns.len(), 2);
        assert_eq!(arms[2].patterns[0].kind, PatKind::Int(-3));
        assert_eq!(arms[3].patterns[0].kind, PatKind::Wildcard);
        assert!(!msgs("match x:\n    foo:\n        a\n").is_empty());
    }

    #[test]
    fn nested_blocks() {
        let p = ok("func f():\n    while a:\n        if b:\n            c\n        d\n    e\n");
        let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
        assert_eq!(f.body.stmts.len(), 2);
    }

    #[test]
    fn ids_are_dense_and_unique() {
        let p = ok("func f(a, b = 1):\n    var c := a + b\n    return c[0].x\n");
        assert!(p.node_count >= 8);
        // Collect every id through a walk of the interesting nodes.
        let mut ids = Vec::new();
        fn walk(e: &Expr, ids: &mut Vec<u32>) {
            ids.push(e.id.0);
            match &e.kind {
                ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => {
                    walk(a, ids);
                    walk(b, ids);
                }
                ExprKind::Attr(a, n) => {
                    walk(a, ids);
                    ids.push(n.id.0);
                }
                _ => {}
            }
        }
        let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
        for pr in &f.params {
            ids.push(pr.name.id.0);
            if let Some(d) = &pr.default {
                walk(d, &mut ids);
            }
        }
        ids.push(f.name.id.0);
        for st in &f.body.stmts {
            match &st.kind {
                StmtKind::Var { name, init, .. } => {
                    ids.push(name.id.0);
                    walk(init.as_ref().unwrap(), &mut ids);
                }
                StmtKind::Return(Some(e)) => walk(e, &mut ids),
                _ => {}
            }
        }
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
        assert_eq!(*ids.last().unwrap() + 1, p.node_count);
    }

    #[test]
    fn spans_cover_expressions() {
        let e = expr_of("foo(1, 2) + bar");
        assert_eq!((e.span.line, e.span.col, e.span.len), (1, 1, 15));
        let ExprKind::Binary(_, l, r) = &e.kind else { panic!() };
        assert_eq!((l.span.col, l.span.len), (1, 9));
        assert_eq!((r.span.col, r.span.len), (13, 3));
    }

    // ---- errors and recovery ----------------------------------------------------------

    #[test]
    fn expected_expression() {
        assert_eq!(msgs("var x = \n"), vec![(1, 9, "expected an expression, found end of line".to_string())]);
        assert_eq!(msgs("x = *\n")[0].2, "expected an expression, found `*`");
    }

    #[test]
    fn three_independent_errors_give_three_diagnostics() {
        let src = "\
func a():
    var x =
    return 1

func b():
    var y = 1 +
    return 2

func c(a b):
    pass

func good(n: int) -> int:
    return n + 1

var z = 3
";
        let p = parse(src);
        let lines: Vec<u32> = p.diagnostics.iter().map(|d| d.span.line).collect();
        assert_eq!(p.diagnostics.len(), 3, "{:?}", p.diagnostics);
        assert_eq!(lines[0], 2);
        // The `good` function and the global after the broken ones still parse.
        let names: Vec<String> = p
            .program
            .stmts
            .iter()
            .filter_map(|s| match &s.kind {
                StmtKind::Func(f) => Some(f.name.name.clone()),
                _ => None,
            })
            .collect();
        assert!(names.iter().any(|i| i == "good"), "{names:?}");
        assert!(p.program.stmts.iter().any(|s| matches!(s.kind, StmtKind::Var { .. })));
    }

    #[test]
    fn errors_inside_a_body_keep_the_function() {
        let p = parse("func f():\n    var a = 1\n    var b = \n    return a\n");
        assert_eq!(p.diagnostics.len(), 1);
        let StmtKind::Func(f) = &p.program.stmts[0].kind else { panic!() };
        // `var a` and `return a` survive; the broken `var b` is dropped.
        assert_eq!(f.body.stmts.len(), 2);
    }

    #[test]
    fn header_error_skips_its_block() {
        let p = parse("if x +:\n    a\n    b\nvar ok = 1\n");
        assert_eq!(p.diagnostics.len(), 1);
        assert!(matches!(p.program.stmts.last().unwrap().kind, StmtKind::Var { .. }));
    }

    #[test]
    fn missing_block_and_unexpected_indent() {
        assert_eq!(msgs("if x:\npass\n")[0].2, "expected an indented block");
        assert_eq!(msgs("a\n    b\n")[0].2, "unexpected indent");
    }

    #[test]
    fn stray_else_and_elif() {
        assert_eq!(msgs("else:\n    a\n")[0].2, "`else` without a matching `if`");
        assert!(msgs("elif x:\n    a\n")[0].2.contains("`elif`"));
    }

    #[test]
    fn unsupported_constructs() {
        assert!(msgs("@component\nfunc f():\n    pass\n").is_empty());
        assert!(msgs("class A(B):\n    var x\n")[0].2.contains("inheritance"));
        assert!(msgs("if x:\n    class A:\n        pass\n")[0].2.contains("only allowed at the top level"));
        let m = msgs("func f():\n    func g():\n        pass\n    return 1\n");
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!((m[0].0, m[0].1), (2, 5));
        assert!(m[0].2.contains("closures"));
        assert!(msgs("if x:\n    func g():\n        pass\n")[0].2.contains("only allowed at the top level"));
        assert!(msgs("if x:\n    import engine\n")[0].2.contains("top level"));
    }

    #[test]
    fn class_declarations() {
        let p = ok(
            "@script\n@component\nclass A:\n    \"doc\"\n    var x: int = 1\n    var y := 2.0\n    z: float\n    w: str = \"a\"\n    func ready(e: Entity):\n        self.x = 2\n\n    func update(e: Entity, dt: float):\n        pass\nvar after = 1\n",
        );
        assert_eq!(p.stmts.len(), 2);
        let StmtKind::Class(c) = &p.stmts[0].kind else { panic!() };
        assert_eq!(c.name.name, "A");
        assert_eq!(c.decorators.iter().map(|d| d.name.name.as_str()).collect::<Vec<_>>(), vec!["script", "component"]);
        assert_eq!(c.doc.as_deref(), Some("doc"));
        assert_eq!(c.fields.len(), 4);
        assert!(c.fields[0].has_var && c.fields[1].infer && !c.fields[2].has_var && c.fields[2].init.is_none());
        assert_eq!(c.methods.len(), 2);
        assert_eq!(c.methods[0].name.name, "ready");
        assert!(msgs("class A:\n    x = 1\n")[0].2.contains("`:`"));
        let p = ok("@provide\nfunc f():\n    pass\n");
        let StmtKind::Func(f) = &p.stmts[0].kind else { panic!() };
        assert_eq!(f.decorators[0].name.name, "provide");
    }

    #[test]
    fn comparison_chaining_is_rejected() {
        let m = msgs("a < b < c\n");
        assert_eq!(m, vec![(1, 7, "comparisons cannot be chained; combine them with `and`".to_string())]);
        assert!(msgs("(a < b) < c\n").is_empty());
    }

    #[test]
    fn lexer_errors_are_not_doubled() {
        // The unterminated string yields one diagnostic only.
        let m = msgs("var x = \"abc\nvar y = 2\n");
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!(m[0].2, "unterminated string literal");
    }

    #[test]
    fn deep_nesting_is_an_error_not_a_crash() {
        let src = format!("x = {}1{}\n", "(".repeat(5000), ")".repeat(5000));
        let m = msgs(&src);
        assert!(m.iter().any(|d| d.2.contains("nested too deeply")), "{m:?}");
        let src = format!("x = {}1\n", "-".repeat(5000));
        assert!(msgs(&src).iter().any(|d| d.2.contains("nested too deeply")));
        let mut src = String::new();
        for i in 0..300 {
            src.push_str(&" ".repeat(i));
            src.push_str("if a:\n");
        }
        src.push_str(&" ".repeat(300));
        src.push_str("pass\n");
        let m = msgs(&src);
        assert!(m.iter().any(|d| d.2.contains("nested too deeply")), "{:?}", &m[..m.len().min(3)]);
    }

    #[test]
    fn never_panics_on_garbage() {
        for src in [
            "",
            ":",
            "var",
            "func",
            "func f(",
            "func f(a,",
            "for",
            "for x in",
            "match",
            "match x:",
            "match x:\n",
            "if",
            "x[",
            "x(",
            "{",
            "{1:",
            "[1,",
            "a.",
            "a..b",
            "import",
            "from x",
            "from x import",
            "return return",
            "var x: List[",
            "var x: Dict[int",
            "-",
            "not",
            "@",
            "0x",
            "\"",
        ] {
            let _ = parse(src);
            let _ = parse(&format!("{src}\n"));
            let _ = parse(&format!("func f():\n    {src}\n"));
        }
    }
}
