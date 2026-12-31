//! Expressions, by precedence.

use super::*;

impl Parser {
    pub(super) fn mk(&mut self, span: Span, kind: ExprKind) -> PResult<Expr> {
        let tallest = |it: &mut dyn Iterator<Item = &Expr>| {
            it.map(|e| self.heights.get(e.id.idx().saturating_sub(crate::num::usize_of(self.height_base))).copied().unwrap_or(0))
                .max()
                .unwrap_or(0)
        };
        let below = match &kind {
            ExprKind::Unary(_, a) | ExprKind::Attr(a, _) | ExprKind::TypeTest { value: a, .. } => tallest(&mut std::iter::once(&**a)),
            ExprKind::Binary(_, a, b) | ExprKind::Index(a, b) => tallest(&mut [&**a, &**b].into_iter()),
            ExprKind::Call { callee, args } => tallest(&mut std::iter::once(&**callee).chain(args.iter().map(|a| &a.value))),
            ExprKind::List(items) => tallest(&mut items.iter()),
            ExprKind::Dict(pairs) => tallest(&mut pairs.iter().flat_map(|(k, v)| [k, v])),
            ExprKind::FStr(parts) => tallest(&mut parts.iter().filter_map(|p| match p {
                FStrPart::Lit(_) => None,
                FStrPart::Expr { expr, .. } => Some(expr),
            })),
            ExprKind::Fn(f) => tallest(&mut f.params.iter().filter_map(|p| p.default.as_ref())),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Name(_)
            | ExprKind::Super
            | ExprKind::Error => 0,
        };
        let height = below.saturating_add(1);
        if height > MAX_HEIGHT {
            return self.error_at(span, "this expression is nested too deeply (split it into several statements)");
        }
        let id = self.id();
        let hidx = id.idx().saturating_sub(crate::num::usize_of(self.height_base));
        self.heights.resize(hidx, 0);
        self.heights.push(height);
        Ok(Expr { id, span, kind })
    }

    /// A full expression.
    pub(super) fn expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let r = self.or_expr();
        self.leave();
        r
    }

    pub(super) fn binary(&mut self, op: BinOp, l: Expr, r: Expr) -> PResult<Expr> {
        let span = l.span.join(r.span);
        self.mk(span, ExprKind::Binary(op, Box::new(l), Box::new(r)))
    }

    pub(super) fn or_expr(&mut self) -> PResult<Expr> {
        let mut l = self.and_expr()?;
        while self.at(&Tok::Or) {
            self.bump();
            let r = self.and_expr()?;
            l = self.binary(BinOp::Or, l, r)?;
        }
        Ok(l)
    }

    pub(super) fn and_expr(&mut self) -> PResult<Expr> {
        let mut l = self.not_expr()?;
        while self.at(&Tok::And) {
            self.bump();
            let r = self.not_expr()?;
            l = self.binary(BinOp::And, l, r)?;
        }
        Ok(l)
    }

    pub(super) fn not_expr(&mut self) -> PResult<Expr> {
        if self.at(&Tok::Not) {
            let kw = self.bump();
            self.enter()?;
            let e = self.not_expr();
            self.leave();
            let e = e?;
            let span = kw.join(e.span);
            return self.mk(span, ExprKind::Unary(UnOp::Not, Box::new(e)));
        }
        self.cmp_expr()
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn cmp_op(&self) -> Option<(BinOp, usize)> {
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

    /// Whether the token stream after `is` / `is not` starts a type operand rather than a value
    /// expression. `List[T]` and `Dict[K, V]` are included so the checker can report erased types;
    /// expressions like `a + b`, `a.b`, `f()` and `a[0]` stay `Binary` so the checker rejects them.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token ends the type name")]
    fn at_type_operand(&self) -> bool {
        let Tok::Ident(name) = self.peek() else {
            return false;
        };
        match self.tok_at(1) {
            Tok::LBracket => matches!(name.as_str(), "List" | "Dict"),
            Tok::Plus
            | Tok::Minus
            | Tok::Star
            | Tok::Slash
            | Tok::SlashSlash
            | Tok::Percent
            | Tok::StarStar
            | Tok::Amp
            | Tok::Pipe
            | Tok::Caret
            | Tok::Shl
            | Tok::Shr
            | Tok::LParen
            | Tok::Dot => false,
            _ => true,
        }
    }

    pub(super) fn cmp_expr(&mut self) -> PResult<Expr> {
        let mut l = self.bin_expr()?;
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
            if matches!(op, BinOp::Is | BinOp::IsNot) && !self.at(&Tok::Null) && self.at_type_operand() {
                let target = self.type_expr()?;
                let span = l.span.join(target.span);
                l = self.mk(span, ExprKind::TypeTest { value: Box::new(l), target, negated: op == BinOp::IsNot })?;
            } else {
                let r = self.bin_expr()?;
                l = self.binary(op, l, r)?;
            }
        }
        Ok(l)
    }

    /// Left-associative binary operators between comparisons and unary operators, flattened with
    /// an explicit stack so adding precedence levels never grows the parser's Rust call stack.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    fn bin_op_prec(tok: &Tok) -> Option<(BinOp, u8)> {
        Some(match tok {
            Tok::Pipe => (BinOp::BitOr, 1),
            Tok::Caret => (BinOp::BitXor, 2),
            Tok::Amp => (BinOp::BitAnd, 3),
            Tok::Shl => (BinOp::Shl, 4),
            Tok::Shr => (BinOp::Shr, 4),
            Tok::Plus => (BinOp::Add, 5),
            Tok::Minus => (BinOp::Sub, 5),
            Tok::Star => (BinOp::Mul, 6),
            Tok::Slash => (BinOp::Div, 6),
            Tok::SlashSlash => (BinOp::FloorDiv, 6),
            Tok::Percent => (BinOp::Mod, 6),
            _ => return None,
        })
    }

    pub(super) fn bin_expr(&mut self) -> PResult<Expr> {
        let mut vals = vec![self.unary_expr()?];
        let mut ops: Vec<(BinOp, u8)> = Vec::new();
        while let Some((op, prec)) = Self::bin_op_prec(self.peek()) {
            self.bump();
            while let Some(&(_, top_prec)) = ops.last() {
                if top_prec < prec {
                    break;
                }
                let Some((top_op, _)) = ops.pop() else { break };
                let (Some(r), Some(l)) = (vals.pop(), vals.pop()) else {
                    return self.error_at(self.span(), "missing operand");
                };
                vals.push(self.binary(top_op, l, r)?);
            }
            ops.push((op, prec));
            vals.push(self.unary_expr()?);
        }
        while let Some((top_op, _)) = ops.pop() {
            let (Some(r), Some(l)) = (vals.pop(), vals.pop()) else {
                return self.error_at(self.span(), "missing operand");
            };
            vals.push(self.binary(top_op, l, r)?);
        }
        vals.pop().ok_or(())
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn unary_expr(&mut self) -> PResult<Expr> {
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Plus => UnOp::Pos,
            Tok::Tilde => UnOp::BitNot,
            _ => return self.pow_expr(),
        };
        let kw = self.bump();
        self.enter()?;
        let e = self.unary_expr();
        self.leave();
        let e = e?;
        let span = kw.join(e.span);
        self.mk(span, ExprKind::Unary(op, Box::new(e)))
    }

    pub(super) fn pow_expr(&mut self) -> PResult<Expr> {
        let base = self.postfix_expr()?;
        if self.at(&Tok::StarStar) {
            self.bump();
            // Right associative, and the exponent may carry a sign: `2 ** -1`.
            self.enter()?;
            let exp = self.unary_expr();
            self.leave();
            let exp = exp?;
            return self.binary(BinOp::Pow, base, exp);
        }
        Ok(base)
    }

    /// The arguments after a consumed `(`, through the `)`; also returns the span of the `)`.
    pub(super) fn call_args(&mut self) -> PResult<(Vec<Arg>, Span)> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn postfix_expr(&mut self) -> PResult<Expr> {
        let mut e = self.atom()?;
        loop {
            match self.peek() {
                Tok::LParen => {
                    self.bump();
                    let (args, close) = self.call_args()?;
                    let span = e.span.join(close);
                    e = self.mk(span, ExprKind::Call { callee: Box::new(e), args })?;
                }
                Tok::LBracket => {
                    self.bump();
                    let idx = self.expr()?;
                    let close = self.expect(&Tok::RBracket)?;
                    let span = e.span.join(close);
                    e = self.mk(span, ExprKind::Index(Box::new(e), Box::new(idx)))?;
                }
                Tok::Dot => {
                    self.bump();
                    let name = self.ident("an attribute name after `.`")?;
                    let span = e.span.join(name.span);
                    e = self.mk(span, ExprKind::Attr(Box::new(e), name))?;
                }
                _ => break,
            }
        }
        Ok(e)
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn atom(&mut self) -> PResult<Expr> {
        let sp = self.span();
        let kind = match self.peek().clone() {
            Tok::Int(v) => ExprKind::Int(v),
            Tok::Float(v) => ExprKind::Float(v),
            Tok::Str(s) => ExprKind::Str(s),
            Tok::FStrStart => {
                self.bump();
                return self.parse_fstr(sp);
            }
            Tok::True => ExprKind::Bool(true),
            Tok::False => ExprKind::Bool(false),
            Tok::Null => ExprKind::Null,
            Tok::Ident(n) => ExprKind::Name(n),
            Tok::Super => ExprKind::Super,
            Tok::Fn => return self.fn_expr(),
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
                return self.mk(sp.join(close), ExprKind::List(items));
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
                return self.mk(sp.join(close), ExprKind::Dict(pairs));
            }
            _ => return self.unexpected("an expression"),
        };
        self.bump();
        self.mk(sp, kind)
    }

    /// Parses `fn(params) [-> T]: expr | simple_stmt | indented suite`.
    fn fn_expr(&mut self) -> PResult<Expr> {
        let kw = self.bump();
        self.enter()?;
        let r = self.fn_expr_inner(kw);
        self.leave();
        r
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "only suite delimiters and compound starters need custom closure messages")]
    fn fn_expr_inner(&mut self, kw: Span) -> PResult<Expr> {
        if !self.eat(&Tok::LParen) {
            let found = self.peek().describe();
            let sp = self.span();
            return self.error_at(sp, format!("expected `(` after `fn` to start parameter list, found {found}"));
        }
        let (params, ret) = self.func_params_and_ret()?;
        let colon = self.span();
        if !self.eat(&Tok::Colon) {
            let found = self.peek().describe();
            let sp = self.span();
            return self.error_at(sp, format!("expected `:` after `fn` signature, found {found}"));
        }
        let (body, expr_body) = match self.peek() {
            Tok::Newline => {
                self.bump();
                if !self.at(&Tok::Indent) {
                    let sp = self.span();
                    let msg = if self.at(&Tok::Eof) || self.at(&Tok::Dedent) {
                        "expected a body (expression, statement or indented block) after `:` in `fn`"
                    } else {
                        "expected an indented block for `fn` body"
                    };
                    return self.error_at(sp, msg);
                }
                let block = self.indented_block()?;
                self.ended_suite = true;
                (block, false)
            }
            Tok::Eof | Tok::Dedent | Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::Comma => {
                let sp = self.span();
                return self.error_at(sp, "expected a body (expression, statement or indented block) after `:` in `fn`");
            }
            Tok::If | Tok::While | Tok::For | Tok::Match | Tok::Func | Tok::Class => {
                let sp = self.span();
                return self.error_at(sp, "compound statements in `fn` require an indented block after `:`");
            }
            _ => {
                self.nest = self.nest.saturating_add(1);
                let s = self.simple_stmt();
                self.nest = self.nest.saturating_sub(1);
                let s = s?;
                // Brackets suppress newlines, so an indented body arrives as loose tokens.
                let more = !matches!(self.peek(), Tok::Comma | Tok::RParen | Tok::RBracket | Tok::RBrace | Tok::Newline | Tok::Eof);
                if more && s.span.line > colon.line {
                    return self.error_at(
                        s.span,
                        "a `fn` body of several lines cannot be written inside brackets; assign the `fn` to a variable first",
                    );
                }
                let expr_body = matches!(s.kind, StmtKind::Expr(_));
                (Block { span: s.span, stmts: vec![s] }, expr_body)
            }
        };
        let span = kw.join(self.prev_span());
        self.mk(span, ExprKind::Fn(Box::new(FnExpr { params, ret, body, expr_body })))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the f-string")]
    fn parse_fstr(&mut self, open: Span) -> PResult<Expr> {
        let mut parts = Vec::new();
        let mut end = open;
        loop {
            match self.peek().clone() {
                Tok::FStrText(s) => {
                    end = self.bump();
                    parts.push(FStrPart::Lit(s));
                }
                Tok::FStrExprStart => {
                    let lb = self.bump();
                    if self.at(&Tok::FStrExprEnd) {
                        let rb = self.bump();
                        end = rb;
                        self.note(lb.join(rb), "empty expression `{}` in f-string");
                        continue;
                    }
                    if matches!(self.peek(), Tok::FStrConv(_) | Tok::FStrSpec(_)) {
                        self.note(lb, "empty expression in f-string");
                        self.skip_fstr_expr_tail();
                        if self.at(&Tok::FStrExprEnd) {
                            end = self.bump();
                        }
                        continue;
                    }
                    let Ok(expr) = self.expr() else {
                        self.skip_fstr_expr_tail();
                        if self.at(&Tok::FStrExprEnd) {
                            end = self.bump();
                        }
                        let sp = lb.join(end);
                        let err_e = self.mk(sp, ExprKind::Error)?;
                        parts.push(FStrPart::Expr { expr: err_e, conv: FStrConv::None, spec: None, spec_span: Span::default() });
                        continue;
                    };
                    let mut conv = FStrConv::None;
                    match self.peek().clone() {
                        Tok::FStrConv('r') => {
                            self.bump();
                            conv = FStrConv::Repr;
                        }
                        Tok::FStrConv(other) => {
                            let sp = self.bump();
                            self.note(sp, format!("unsupported f-string conversion `!{other}`"));
                        }
                        Tok::Error => {
                            self.bump();
                        }
                        _ => {}
                    }
                    let (spec, spec_span) = if let Tok::FStrSpec(s) = self.peek().clone() {
                        let sp = self.bump();
                        (Some(s), sp)
                    } else {
                        (None, Span::default())
                    };
                    if self.at(&Tok::FStrExprEnd) {
                        end = self.bump();
                    } else {
                        let _ = self.unexpected::<()>("`}` in f-string");
                        self.skip_fstr_expr_tail();
                        if self.at(&Tok::FStrExprEnd) {
                            end = self.bump();
                        }
                    }
                    parts.push(FStrPart::Expr { expr, conv, spec, spec_span });
                }
                Tok::FStrEnd => {
                    end = self.bump();
                    break;
                }
                Tok::Error => {
                    end = self.bump();
                }
                Tok::Eof => break,
                _ => {
                    let _ = self.unexpected::<()>("f-string text or closing quote");
                    self.bump();
                }
            }
        }
        self.mk(open.join(end), ExprKind::FStr(parts))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "skip tokens until the enclosing f-string expression ends")]
    fn skip_fstr_expr_tail(&mut self) {
        let mut depth = 0u32;
        loop {
            match self.peek() {
                Tok::FStrExprStart => {
                    depth = depth.saturating_add(1);
                    self.bump();
                }
                Tok::FStrExprEnd => {
                    if depth == 0 {
                        return;
                    }
                    depth = depth.saturating_sub(1);
                    self.bump();
                }
                Tok::FStrEnd if depth == 0 => return,
                Tok::Eof => return,
                _ => {
                    self.bump();
                }
            }
        }
    }
}
