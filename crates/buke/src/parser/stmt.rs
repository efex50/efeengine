//! Statements, declarations, patterns and types.

use super::*;

impl Parser {
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn program(&mut self) -> Program {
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
        Program {
            stmts,
            node_count: self.next_id,
            scripts: Vec::new(),
            components: Vec::new(),
            events: Vec::new(),
            provides: Vec::new(),
            systems: Vec::new(),
        }
    }

    pub(super) fn stmt_into(&mut self, out: &mut Vec<Stmt>) {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn statement(&mut self) -> PResult<Option<Stmt>> {
        self.ended_suite = false;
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
                // An inline `var f = fn():\n    ...` already consumed its suite's closing `Dedent`.
                if !std::mem::take(&mut self.ended_suite) {
                    self.end_of_line()?;
                }
                Ok(Some(s))
            }
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn end_of_line(&mut self) -> PResult<()> {
        match self.peek() {
            Tok::Newline => {
                self.bump();
                Ok(())
            }
            Tok::Eof | Tok::Dedent => Ok(()),
            _ => self.unexpected("end of line"),
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn simple_stmt(&mut self) -> PResult<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Var => self.var_stmt()?,
            Tok::Const => self.const_stmt()?,
            Tok::Return => {
                self.bump();
                if matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Dedent | Tok::Comma | Tok::RParen | Tok::RBracket | Tok::RBrace) {
                    StmtKind::Return(None)
                } else {
                    StmtKind::Return(Some(self.expr()?))
                }
            }
            Tok::Await => {
                self.bump();
                if matches!(self.peek(), Tok::Newline | Tok::Eof | Tok::Dedent) {
                    let sp = self.span();
                    return self.error_at(sp, "`await` must be followed by `time.sleep(seconds)`, `next_frame()` or `time.next_frame()`");
                }
                StmtKind::Await(self.expr()?)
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

    pub(super) fn var_stmt(&mut self) -> PResult<StmtKind> {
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

    pub(super) fn const_stmt(&mut self) -> PResult<StmtKind> {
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

    pub(super) fn dotted(&mut self) -> PResult<Vec<Ident>> {
        let mut path = vec![self.ident("a module name")?];
        while self.eat(&Tok::Dot) {
            path.push(self.ident("a name after `.`")?);
        }
        Ok(path)
    }

    pub(super) fn import_stmt(&mut self) -> PResult<StmtKind> {
        let kw = self.bump();
        if self.nest > 0 {
            self.note(kw, "`import` is only allowed at the top level");
        }
        let path = self.dotted()?;
        let alias = if self.eat(&Tok::As) { Some(self.ident("an alias name")?) } else { None };
        Ok(StmtKind::Import { path, alias })
    }

    pub(super) fn import_from_stmt(&mut self) -> PResult<StmtKind> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn expr_or_assign(&mut self) -> PResult<StmtKind> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn indented_block(&mut self) -> PResult<Block> {
        let first = self.bump();
        self.enter()?;
        self.nest = self.nest.saturating_add(1);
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
        self.nest = self.nest.saturating_sub(1);
        self.leave();
        let span = stmts.first().zip(stmts.last()).map_or(first, |(a, b)| a.span.join(b.span));
        Ok(Block { stmts, span })
    }

    pub(super) fn suite(&mut self) -> PResult<Block> {
        if self.at(&Tok::Newline) {
            self.bump();
            if !self.at(&Tok::Indent) {
                let sp = self.span();
                self.note(sp, "expected an indented block");
                return Ok(Block { stmts: Vec::new(), span: sp });
            }
            self.indented_block()
        } else {
            self.nest = self.nest.saturating_add(1);
            let s = self.simple_stmt();
            self.nest = self.nest.saturating_sub(1);
            let s = s?;
            if !std::mem::take(&mut self.ended_suite) {
                self.end_of_line()?;
            }
            Ok(Block { span: s.span, stmts: vec![s] })
        }
    }

    pub(super) fn colon_suite(&mut self) -> PResult<Block> {
        self.expect(&Tok::Colon)?;
        self.suite()
    }

    /// Parses `(params) [-> T]` after an already-consumed `(` (shared by `func` and `fn`).
    pub(super) fn func_params_and_ret(&mut self) -> PResult<(Vec<Param>, Option<TypeExpr>)> {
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
        Ok((params, ret))
    }

    pub(super) fn func_stmt(&mut self) -> PResult<Option<Stmt>> {
        let kw = self.bump();
        let name = self.ident("a function name")?;
        self.expect(&Tok::LParen)?;
        let (params, ret) = self.func_params_and_ret()?;
        self.expect(&Tok::Colon)?;
        let body = self.suite()?;
        let span = kw.join(self.prev_span());
        Ok(Some(Stmt { span, kind: StmtKind::Func(FuncDecl { decorators: Vec::new(), name, params, ret, body }) }))
    }

    /// `@name` lines followed by a `class` or `func`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn decorated_stmt(&mut self) -> PResult<Option<Stmt>> {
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
                if self.nest > 0 {
                    for d in &decorators {
                        self.note(d.span, "decorators are not supported on nested functions");
                    }
                }
                let st = self.func_stmt()?;
                Ok(st.map(|mut s| {
                    if let StmtKind::Func(f) = &mut s.kind
                        && self.nest == 0
                    {
                        f.decorators = decorators;
                    }
                    s
                }))
            }
            _ => self.unexpected("`class` or `func` after the decorator"),
        }
    }

    /// `class Name:` with fields, methods and a docstring.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn class_stmt(&mut self, decorators: Vec<Decorator>) -> PResult<Option<Stmt>> {
        let kw = self.bump();
        if self.nest > 0 {
            self.note(kw, "`class` is only allowed at the top level");
        }
        let name = self.ident("a class name")?;
        let base = if self.eat(&Tok::LParen) {
            let parent = self.ident("a base class name")?;
            if self.eat(&Tok::Comma) {
                let sp = self.span();
                return self.error_at(sp, "multiple inheritance is not supported");
            }
            self.expect(&Tok::RParen)?;
            Some(parent)
        } else {
            None
        };
        self.expect(&Tok::Colon)?;
        let mut decl = ClassDecl { name, base, decorators, doc: None, fields: Vec::new(), methods: Vec::new(), span: kw };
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn class_member(&mut self, decl: &mut ClassDecl) -> PResult<()> {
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
                self.ended_suite = false;
                let (ty, init, infer) = if self.eat(&Tok::ColonEq) {
                    (None, Some(self.expr()?), true)
                } else {
                    let ty = if self.eat(&Tok::Colon) { Some(self.type_expr()?) } else { None };
                    let init = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
                    (ty, init, false)
                };
                if !std::mem::take(&mut self.ended_suite) {
                    self.end_of_line()?;
                }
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
                self.ended_suite = false;
                let ty = Some(self.type_expr()?);
                let init = if self.eat(&Tok::Assign) { Some(self.expr()?) } else { None };
                if !std::mem::take(&mut self.ended_suite) {
                    self.end_of_line()?;
                }
                decl.fields.push(ClassField { name, ty, init, infer: false, has_var: false, span: start.join(self.prev_span()) });
                Ok(())
            }
            _ => self.unexpected("a field, a method or `pass` in a class body"),
        }
    }

    pub(super) fn if_stmt(&mut self) -> PResult<Stmt> {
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

    pub(super) fn while_stmt(&mut self) -> PResult<Stmt> {
        let kw = self.bump();
        let cond = self.expr()?;
        let body = self.colon_suite()?;
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::While { cond, body } })
    }

    pub(super) fn for_stmt(&mut self) -> PResult<Stmt> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn match_stmt(&mut self) -> PResult<Stmt> {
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
        self.nest = self.nest.saturating_add(1);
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
        self.nest = self.nest.saturating_sub(1);
        if arms.is_empty() {
            self.note(kw, "a `match` needs at least one arm");
        }
        Ok(Stmt { span: kw.join(self.prev_span()), kind: StmtKind::Match { scrutinee, arms } })
    }

    pub(super) fn match_arm(&mut self) -> PResult<MatchArm> {
        let start = self.span();
        let mut patterns = vec![self.pattern()?];
        while self.eat(&Tok::Comma) {
            patterns.push(self.pattern()?);
        }
        let body = self.colon_suite()?;
        Ok(MatchArm { patterns, body, span: start.join(self.prev_span()) })
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn pattern(&mut self) -> PResult<Pattern> {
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

    pub(super) fn type_expr(&mut self) -> PResult<TypeExpr> {
        self.enter()?;
        let t = self.type_inner();
        self.leave();
        t
    }

    fn type_inner(&mut self) -> PResult<TypeExpr> {
        let Tok::Ident(name) = self.peek().clone() else {
            return self.unexpected("a type name");
        };
        let start = self.bump();
        let kind = match name.as_str() {
            "int" => TypeKind::Int,
            "float" => TypeKind::Float,
            "bool" => TypeKind::Bool,
            "str" => TypeKind::Str,
            "bytes" => TypeKind::Bytes,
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
}
