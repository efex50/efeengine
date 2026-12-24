//! Function bodies, statements and types.

use super::*;

impl Parser<'_> {
    /// Parses statements up to the closing `}`; returns them with the span of the brace.
    pub(super) fn body(&mut self, func: &Ident) -> (Vec<Stmt>, Span) {
        let saved = self.in_body;
        self.in_body = true;
        let r = self.body_inner(func);
        self.in_body = saved;
        r
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn body_inner(&mut self, func: &Ident) -> (Vec<Stmt>, Span) {
        let mut body = Vec::new();
        loop {
            let tok = self.tok();
            match &tok.kind {
                TokenKind::Newline => {
                    self.bump();
                    continue;
                }
                TokenKind::Eof => {
                    self.missing_brace(func, "end of file", tok.span);
                    return (body, tok.span);
                }
                TokenKind::RBrace => {
                    let end = self.bump();
                    if self.at_eol() {
                        self.eat_newline();
                    } else {
                        let _ = self.expected("end of line after `}`");
                        self.skip_line();
                    }
                    return (body, end);
                }
                TokenKind::Name(n) if ITEM_KEYWORDS.contains(&n.as_str()) && !matches!(self.tok_at(1).kind, TokenKind::Colon) => {
                    self.missing_brace(func, &format!("`{n}`"), tok.span);
                    return (body, tok.span);
                }
                _ => {}
            }
            let start = self.pos;
            if self.stmt(&mut body).is_err() {
                self.recover_stmt();
            }
            if self.pos == start {
                self.bump();
            }
        }
    }

    pub(super) fn missing_brace(&mut self, func: &Ident, found: &str, span: Span) {
        let msg = format!("expected `}}` to close function `{}`, found {}", func.name, found);
        let note = format!("the function starts at line {}", func.span.line);
        self.push_diag(span, msg, Some(note));
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    /// One statement line: labels, then optionally `reg`, `nregs` or an instruction.
    pub(super) fn stmt(&mut self, body: &mut Vec<Stmt>) -> PResult<()> {
        loop {
            let tok = self.tok();
            if let TokenKind::Name(n) = &tok.kind {
                if matches!(self.tok_at(1).kind, TokenKind::Colon) {
                    self.bump();
                    let colon = self.bump();
                    let id = Ident { name: n.clone(), span: tok.span };
                    body.push(Stmt { span: tok.span.join(colon), kind: StmtKind::Label(id) });
                    continue;
                }
            }
            break;
        }
        if self.at_eol() {
            self.eat_newline();
            return Ok(());
        }
        let tok = self.tok();
        let word = match &tok.kind {
            TokenKind::Name(n) => n.as_str(),
            TokenKind::RBrace => {
                // The brace still closes the function (the body loop sees it next).
                self.push_diag(tok.span, "`}` must stand alone on its line".to_string(), None);
                return Ok(());
            }
            _ => return Err(self.expected("an instruction")),
        };
        match word {
            "reg" => {
                self.bump();
                let mut names = Vec::new();
                loop {
                    names.push(self.ident("a register name")?);
                    if matches!(self.kind(), TokenKind::Comma) {
                        self.bump();
                        continue;
                    }
                    break;
                }
                let span = tok.span.join(self.prev);
                self.finish_line("the register name (separate names with `,`)")?;
                body.push(Stmt { span, kind: StmtKind::Reg(names) });
            }
            "nregs" => {
                self.bump();
                let value = self.parse_operand()?;
                let span = tok.span.join(self.prev);
                self.finish_line("the `nregs` value")?;
                body.push(Stmt { span, kind: StmtKind::Nregs(value) });
            }
            _ => {
                let mnemonic = self.ident("an instruction")?;
                let const_at = const_operand_index(&mnemonic.name);
                let operands =
                    if self.at_eol() || self.brace_ends_stmt() { Vec::new() } else { self.operands_to_eol(|k| Some(k) == const_at)? };
                let span = mnemonic.span.join(self.prev);
                self.eat_newline();
                let inst = Inst { span, mnemonic: mnemonic.name, mnemonic_span: mnemonic.span, operands };
                body.push(Stmt { span, kind: StmtKind::Inst(inst) });
            }
        }
        Ok(())
    }

    // ---- types --------------------------------------------------------------------------

    pub(super) fn parse_type(&mut self) -> PResult<TypeRef> {
        if let TokenKind::Name(n) = self.kind() {
            if let Some(ty) = Ty::from_name(n) {
                let span = self.bump();
                return Ok(TypeRef { ty, span });
            }
        }
        Err(self.expected("a type (`i32`, `i64`, `f32` or `f64`)"))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    /// `(` [type { `,` type }] `)`.
    pub(super) fn type_list_paren(&mut self, what: &str) -> PResult<Vec<TypeRef>> {
        self.expect_tok(TokenKind::LParen, what)?;
        let mut types = Vec::new();
        if matches!(self.kind(), TokenKind::RParen) {
            self.bump();
            return Ok(types);
        }
        loop {
            types.push(self.parse_type()?);
            match self.kind() {
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::RParen => {
                    self.bump();
                    return Ok(types);
                }
                _ => return Err(self.expected("`,` or `)` after the type")),
            }
        }
    }

    /// `[ -> type ]` or `[ -> ( type { , type } ) ]` of a function or import header.
    pub(super) fn opt_results(&mut self) -> PResult<Vec<TypeRef>> {
        if !matches!(self.kind(), TokenKind::Arrow) {
            return Ok(Vec::new());
        }
        self.bump();
        if matches!(self.kind(), TokenKind::LParen) {
            let open = self.tok().span;
            let list = self.type_list_paren("`(`")?;
            if list.is_empty() {
                self.push_diag(
                    open.join(self.prev),
                    "`-> ()` is not allowed; leave out the arrow when there are no results".to_string(),
                    None,
                );
            }
            Ok(list)
        } else {
            Ok(vec![self.parse_type()?])
        }
    }

    // ---- operands -----------------------------------------------------------------------
}
