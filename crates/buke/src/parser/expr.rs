//! Expressions, by precedence.

use super::*;

impl Parser {
    pub(super) fn mk(&mut self, span: Span, kind: ExprKind) -> Expr {
        let id = self.id();
        Expr { id, span, kind }
    }

    /// A full expression.
    pub(super) fn expr(&mut self) -> PResult<Expr> {
        self.enter()?;
        let r = self.or_expr();
        self.leave();
        r
    }

    pub(super) fn binary(&mut self, op: BinOp, l: Expr, r: Expr) -> Expr {
        let span = l.span.join(r.span);
        self.mk(span, ExprKind::Binary(op, Box::new(l), Box::new(r)))
    }

    pub(super) fn or_expr(&mut self) -> PResult<Expr> {
        let mut l = self.and_expr()?;
        while self.at(&Tok::Or) {
            self.bump();
            let r = self.and_expr()?;
            l = self.binary(BinOp::Or, l, r);
        }
        Ok(l)
    }

    pub(super) fn and_expr(&mut self) -> PResult<Expr> {
        let mut l = self.not_expr()?;
        while self.at(&Tok::And) {
            self.bump();
            let r = self.not_expr()?;
            l = self.binary(BinOp::And, l, r);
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
            return Ok(self.mk(span, ExprKind::Unary(UnOp::Not, Box::new(e))));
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

    pub(super) fn cmp_expr(&mut self) -> PResult<Expr> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn add_expr(&mut self) -> PResult<Expr> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn mul_expr(&mut self) -> PResult<Expr> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn unary_expr(&mut self) -> PResult<Expr> {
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

    pub(super) fn pow_expr(&mut self) -> PResult<Expr> {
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn atom(&mut self) -> PResult<Expr> {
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
