//! Operands and constant expressions.

use super::*;

impl Parser<'_> {
    /// One or more operands separated by commas, up to the end of the line (not consumed).
    /// `is_const(k)` says that operand `k` (0-based) is a constant-expression position.
    pub(super) fn operands_to_eol(&mut self, is_const: impl Fn(usize) -> bool) -> PResult<Vec<Operand>> {
        let mut ops = Vec::new();
        loop {
            let op = if is_const(ops.len()) { self.const_operand()? } else { self.parse_operand()? };
            ops.push(op);
            if matches!(self.kind(), TokenKind::Comma) {
                self.bump();
                continue;
            }
            if self.at_eol() || self.brace_ends_stmt() {
                return Ok(ops);
            }
            return Err(self.expected("`,` or end of line after operand"));
        }
    }

    /// An operand in a constant-expression position (efa-syntax 18): a literal or name as
    /// usual, or an expression with `+ - * / % << >> & | ^ ~` and parentheses, parsed by
    /// `calc`. The expression ends at the first token that cannot continue it (`,`, end of
    /// line, `]`, an operand that follows an operand).
    pub(super) fn const_operand(&mut self) -> PResult<Operand> {
        let first = self.kind();
        let starts = matches!(
            first,
            TokenKind::Name(_)
                | TokenKind::Int(_)
                | TokenKind::Float(_)
                | TokenKind::Char(_)
                | TokenKind::LParen
                | TokenKind::Minus
                | TokenKind::Plus
                | TokenKind::Tilde
        );
        let single = matches!(first, TokenKind::Name(_) | TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::Char(_));
        if !starts || (single && !continues_expr(&self.tok_at(1).kind)) {
            return self.parse_operand();
        }
        self.expression()
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn expression(&mut self) -> PResult<Operand> {
        use calc::TokenKind as C;
        let start = self.pos;
        let mut toks: Vec<calc::Token> = Vec::new();
        let mut spans: Vec<Span> = Vec::new();
        // The efa token index each calc token came from.
        let mut origin: Vec<usize> = Vec::new();
        let mut depth = 0usize;
        let mut after_operand = false;
        let mut i = start;
        while let Some(t) = self.toks.get(i) {
            let span = t.span;
            // A literal with a leading `-` right after an operand is a subtraction.
            let split = |span: Span| {
                (
                    Span::new(span.line, span.column, 1),
                    Span::new(span.line, span.column.saturating_add(1), span.len.saturating_sub(1).max(1)),
                )
            };
            let mut kinds: Vec<(C, Span)> = Vec::new();
            match &t.kind {
                TokenKind::Name(n) => kinds.push((C::Ident(n.clone()), span)),
                TokenKind::Int(v) => match v.checked_neg().filter(|_| *v < 0 && after_operand) {
                    Some(pos) => {
                        let (m, n) = split(span);
                        kinds.push((C::Minus, m));
                        kinds.push((C::Int(pos), n));
                    }
                    None => kinds.push((C::Int(*v), span)),
                },
                TokenKind::Char(c) => kinds.push((C::Int(i128::from(u32::from(*c))), span)),
                TokenKind::Float(text) => {
                    let (neg, body) = match text.strip_prefix('-') {
                        Some(b) => (true, b),
                        None => (false, text.as_str()),
                    };
                    let x = if body == "inf" {
                        f64::INFINITY
                    } else if body == "nan" {
                        f64::NAN
                    } else if body.starts_with("nan:") {
                        return Err(self.error(span, "`nan:0x...` (a NaN with a payload) cannot be part of a constant expression"));
                    } else {
                        match body.parse::<f64>() {
                            Ok(x) => x,
                            Err(_) => return Err(self.error(span, format!("invalid float literal `{text}`"))),
                        }
                    };
                    if neg && after_operand {
                        let (m, n) = split(span);
                        kinds.push((C::Minus, m));
                        kinds.push((C::Float(x), n));
                    } else {
                        kinds.push((C::Float(if neg { -x } else { x }), span));
                    }
                }
                TokenKind::LParen => {
                    depth = depth.saturating_add(1);
                    kinds.push((C::LParen, span));
                }
                TokenKind::RParen => {
                    if depth == 0 {
                        break;
                    }
                    depth = depth.saturating_sub(1);
                    kinds.push((C::RParen, span));
                }
                TokenKind::Plus => kinds.push((C::Plus, span)),
                TokenKind::Minus => kinds.push((C::Minus, span)),
                TokenKind::Star => kinds.push((C::Star, span)),
                TokenKind::Slash => kinds.push((C::Slash, span)),
                TokenKind::Percent => kinds.push((C::Percent, span)),
                TokenKind::Amp => kinds.push((C::Amp, span)),
                TokenKind::Pipe => kinds.push((C::Pipe, span)),
                TokenKind::Caret => kinds.push((C::Caret, span)),
                TokenKind::Tilde => kinds.push((C::Tilde, span)),
                TokenKind::Shl => kinds.push((C::Shl, span)),
                TokenKind::Shr => kinds.push((C::Shr, span)),
                _ => break,
            }
            after_operand =
                matches!(t.kind, TokenKind::Name(_) | TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::Char(_) | TokenKind::RParen);
            for (k, sp) in kinds {
                let at = toks.len();
                toks.push(calc::Token::new(k, at, at.saturating_add(1)));
                spans.push(sp);
                origin.push(i);
            }
            i = i.saturating_add(1);
        }
        let total = toks.len();
        if total > MAX_EXPR_TOKENS {
            let span = spans.get(MAX_EXPR_TOKENS).copied().unwrap_or_else(|| self.tok().span);
            return Err(self.error(span, format!("the constant expression is too long (at most {MAX_EXPR_TOKENS} tokens)")));
        }
        let mut src = calc::TokenIter(toks.into_iter());
        let mut p = calc::Parser::new(&mut src);
        let parsed = p.parse_expr().and_then(|e| {
            let used = p.peek()?.map_or(total, |t| t.span.start);
            Ok((e, used))
        });
        let (expr, used) = match parsed {
            Ok(x) => x,
            Err(e) => {
                let at = |k: usize| spans.get(k).copied().unwrap_or_else(|| self.tok().span);
                let span = match e.kind {
                    calc::CalcErrorKind::UnexpectedEnd => at(total.saturating_sub(1)),
                    _ => at(e.span.start).join(at(e.span.end.saturating_sub(1).max(e.span.start))),
                };
                let what = match e.kind {
                    calc::CalcErrorKind::UnexpectedEnd => "the constant expression is incomplete".to_string(),
                    calc::CalcErrorKind::UnclosedBracket => "unclosed `(` in a constant expression".to_string(),
                    k @ (calc::CalcErrorKind::UnexpectedToken(_)
                    | calc::CalcErrorKind::InvalidNumber(_)
                    | calc::CalcErrorKind::UnknownVariable(_)
                    | calc::CalcErrorKind::UnknownFunction(_)
                    | calc::CalcErrorKind::DivisionByZero
                    | calc::CalcErrorKind::Overflow
                    | calc::CalcErrorKind::TypeMismatch(_)
                    | calc::CalcErrorKind::TooDeep) => format!("invalid constant expression: {k}"),
                };
                return Err(self.error(span, what));
            }
        };
        // Resume after the last token the expression used.
        self.pos = origin.get(used).copied().unwrap_or(i);
        let last = spans.get(used.saturating_sub(1)).copied().unwrap_or_else(Span::none);
        self.prev = last;
        let span = spans.first().copied().unwrap_or(last).join(last);
        Ok(Operand::Expr(Box::new(ConstExpr { span, expr, spans })))
    }

    pub(super) fn parse_operand(&mut self) -> PResult<Operand> {
        if self.depth >= MAX_DEPTH {
            let span = self.tok().span;
            return Err(self.error(span, "operand is nested too deeply"));
        }
        self.depth = self.depth.saturating_add(1);
        let r = self.operand_inner();
        self.depth = self.depth.saturating_sub(1);
        r
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn operand_inner(&mut self) -> PResult<Operand> {
        let tok = self.tok();
        let callable = matches!(self.tok_at(1).kind, TokenKind::LParen);
        match &tok.kind {
            TokenKind::Name(n) => {
                self.bump();
                let op = Operand::Name(Ident { name: n.clone(), span: tok.span });
                if callable {
                    self.call_sugar(op)
                } else {
                    Ok(op)
                }
            }
            TokenKind::Int(v) => {
                self.bump();
                let op = Operand::Int(*v, tok.span);
                if callable {
                    self.call_sugar(op)
                } else {
                    Ok(op)
                }
            }
            TokenKind::Char(c) => {
                self.bump();
                let op = Operand::Char(*c, tok.span);
                if callable {
                    self.call_sugar(op)
                } else {
                    Ok(op)
                }
            }
            TokenKind::Float(s) => {
                self.bump();
                Ok(Operand::Float(s.clone(), tok.span))
            }
            TokenKind::Str(b) => {
                self.bump();
                Ok(Operand::Str(b.clone(), tok.span))
            }
            TokenKind::LBracket => self.label_list(),
            TokenKind::LParen => {
                if self.group_is_signature() {
                    self.signature()
                } else {
                    self.tuple()
                }
            }
            _ => Err(self.expected("an operand")),
        }
    }

    /// At a `(`: is the matching `)` followed by `->`? (Stops at the end of the line.)
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn group_is_signature(&self) -> bool {
        let mut depth = 0usize;
        let mut i = 0usize;
        loop {
            match &self.tok_at(i).kind {
                TokenKind::LParen => depth = depth.saturating_add(1),
                TokenKind::RParen => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(self.tok_at(i.saturating_add(1)).kind, TokenKind::Arrow);
                    }
                }
                TokenKind::Newline | TokenKind::Eof => return false,
                _ => {}
            }
            i = i.saturating_add(1);
            if self.pos.saturating_add(i) >= self.toks.len() {
                return false;
            }
        }
    }

    /// After a consumed `(`: operands up to and including the `)`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn operands_after_lparen(&mut self, what: &str) -> PResult<Vec<Operand>> {
        let mut ops = Vec::new();
        if matches!(self.kind(), TokenKind::RParen) {
            self.bump();
            return Ok(ops);
        }
        loop {
            ops.push(self.parse_operand()?);
            match self.kind() {
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::RParen => {
                    self.bump();
                    return Ok(ops);
                }
                _ => return Err(self.expected(&format!("`,` or `)` after {what}"))),
            }
        }
    }

    /// At the `(` after the callee: `(args) [-> result | -> (results)]`.
    pub(super) fn call_sugar(&mut self, callee: Operand) -> PResult<Operand> {
        let start = callee.span();
        self.bump(); // `(`
        let args = self.operands_after_lparen("the argument")?;
        let mut results = Vec::new();
        if matches!(self.kind(), TokenKind::Arrow) {
            self.bump();
            if matches!(self.kind(), TokenKind::LParen) {
                self.bump();
                results = self.operands_after_lparen("the result")?;
            } else {
                results.push(self.parse_operand()?);
            }
        }
        let span = start.join(self.prev);
        Ok(Operand::Call(Box::new(CallSugar { span, callee, args, results })))
    }

    pub(super) fn tuple(&mut self) -> PResult<Operand> {
        let start = self.bump(); // `(`
        let items = self.operands_after_lparen("the tuple element")?;
        Ok(Operand::Tuple(items, start.join(self.prev)))
    }

    pub(super) fn signature(&mut self) -> PResult<Operand> {
        let start = self.tok().span;
        let params = self.type_list_paren("`(`")?;
        self.expect_tok(TokenKind::Arrow, "`->` after the signature parameters")?;
        let results = if matches!(self.kind(), TokenKind::LParen) { self.type_list_paren("`(`")? } else { vec![self.parse_type()?] };
        Ok(Operand::Signature(Signature { span: start.join(self.prev), params, results }))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn label_list(&mut self) -> PResult<Operand> {
        let start = self.bump(); // `[`
        let mut labels = Vec::new();
        if matches!(self.kind(), TokenKind::RBracket) {
            self.bump();
            return Ok(Operand::Labels(labels, start.join(self.prev)));
        }
        loop {
            labels.push(self.ident("a label name")?);
            match self.kind() {
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::RBracket => {
                    self.bump();
                    return Ok(Operand::Labels(labels, start.join(self.prev)));
                }
                _ => return Err(self.expected("`,` or `]` after the label")),
            }
        }
    }
}
