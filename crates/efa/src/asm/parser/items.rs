//! Top-level items.

use super::*;

impl Parser<'_> {
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn module(&mut self) -> Module {
        let mut items = Vec::new();
        loop {
            match self.kind() {
                TokenKind::Newline => {
                    self.bump();
                    continue;
                }
                TokenKind::Eof => break,
                _ => {}
            }
            if self.pos >= self.toks.len() {
                break;
            }
            let start = self.pos;
            match self.item() {
                Ok(item) => items.push(item),
                Err(Abort) => self.recover_top(),
            }
            if self.pos == start {
                self.bump();
            }
        }
        Module { items }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn item(&mut self) -> PResult<Item> {
        let tok = self.tok();
        let name = match &tok.kind {
            TokenKind::Name(n) => n.as_str(),
            TokenKind::RBrace => {
                return Err(self.error(tok.span, "unexpected `}`: no function is open here"));
            }
            _ => {
                return Err(self.expected("an item (`import`, `memory`, `const`, `global`, `table`, `fn`, `export` or a data definition)"));
            }
        };
        if NEW_KEYWORDS.contains(&name) && matches!(&self.tok_at(1).kind, TokenKind::Name(k) if DataKind::from_name(k).is_some()) {
            return Err(self.error(tok.span, format!("`{name}` is a reserved word and cannot be a data name")));
        }
        match name {
            "import" => self.import(),
            "memory" => self.memory(),
            "const" => self.constant(false, tok.span),
            "global" => self.global(false, false, tok.span),
            "table" => self.table(),
            "fn" => self.func(false, false, tok.span),
            "use" => self.use_item(),
            "provide" => self.provide(),
            "struct" => self.struct_item(false, false, tok.span),
            "scratch" => self.scratch(),
            "export" => {
                self.bump();
                match self.kind() {
                    TokenKind::Name(n) if n == "fn" => self.func(true, false, tok.span),
                    TokenKind::Name(n) if n == "global" => self.global(true, false, tok.span),
                    TokenKind::Name(n) if n == "struct" => self.struct_item(false, true, tok.span),
                    // `export struct` is accepted too; the message keeps its E2 wording.
                    _ => Err(self.expected("`fn` or `global` after `export`")),
                }
            }
            "pub" => {
                self.bump();
                let next = self.tok();
                match &next.kind {
                    TokenKind::Name(n) if n == "fn" => self.func(false, true, tok.span),
                    TokenKind::Name(n) if n == "global" => self.global(false, true, tok.span),
                    TokenKind::Name(n) if n == "const" => self.constant(true, tok.span),
                    TokenKind::Name(n) if n == "struct" => self.struct_item(true, false, tok.span),
                    TokenKind::Name(n)
                        if ["import", "use", "memory", "table", "scratch", "provide", "export", "pub"].contains(&n.as_str()) =>
                    {
                        let what = n.clone();
                        Err(self.error(next.span, format!("`pub` is not allowed on `{what}`")))
                    }
                    TokenKind::Name(_) if matches!(&self.tok_at(1).kind, TokenKind::Name(k) if DataKind::from_name(k).is_some()) => {
                        self.data(true, tok.span)
                    }
                    _ => Err(self.expected("`fn`, `const`, `global`, `struct` or a data definition after `pub`")),
                }
            }
            _ => self.data(false, Span::none()),
        }
    }

    /// `( [&S] )` of an event: the payload struct, or `None` for `()`.
    pub(super) fn event_payload(&mut self) -> PResult<Option<(Ident, Span)>> {
        self.expect_tok(TokenKind::LParen, "`(` and the payload of the event: `(&Struct)` or `()`")?;
        if matches!(self.kind(), TokenKind::RParen) {
            self.bump();
            return Ok(None);
        }
        if !matches!(self.kind(), TokenKind::Amp) {
            return Err(self.expected("`&Struct` (the payload) or `)` for an event without payload"));
        }
        let amp = self.bump();
        let s = self.ident("a struct name after `&`")?;
        let span = amp.join(s.span);
        self.expect_tok(TokenKind::RParen, "`)` after the payload struct")?;
        Ok(Some((s, span)))
    }

    /// `import event NS.NAME [( [&S] )]`, after `import` was consumed and `event` is current.
    pub(super) fn event_import(&mut self, start: Span) -> PResult<Item> {
        self.bump(); // `event`
        let qualified = self.ident("a qualified event name like `game.score_changed`")?;
        if !qualified.name.contains('.') {
            self.push_diag(qualified.span, format!("event name `{}` must be qualified as `namespace.name`", qualified.name), None);
        }
        let form = if matches!(self.kind(), TokenKind::LParen) {
            match self.event_payload()? {
                Some((s, span)) => EventForm::Struct(s, span),
                None => EventForm::NoPayload,
            }
        } else {
            EventForm::FromIndex
        };
        let span = start.join(self.prev);
        self.finish_line("the event import")?;
        Ok(Item::EventImport(EventImportDecl { span, qualified, form }))
    }

    /// `provide event NAME ( [&S] ), STRING`, with `event` current.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn provide_event(&mut self, start: Span) -> PResult<Item> {
        self.bump(); // `event`
        let name = self.ident("an event name after `provide event`")?;
        let payload = self.event_payload()?;
        self.expect_tok(TokenKind::Comma, "`,` and the doc string of the event")?;
        let (doc, doc_span) = match self.kind() {
            TokenKind::Str(b) => {
                let b = b.clone();
                (b, self.bump())
            }
            _ => return Err(self.expected("the doc string of the event")),
        };
        let span = start.join(self.prev);
        self.finish_line("the doc string")?;
        Ok(Item::ProvideEvent(ProvideEventDecl { span, name, payload, doc, doc_span }))
    }

    pub(super) fn import(&mut self) -> PResult<Item> {
        let start = self.bump();
        if matches!(self.kind(), TokenKind::Name(n) if n == "event") && matches!(self.tok_at(1).kind, TokenKind::Name(_)) {
            return self.event_import(start);
        }
        let qualified = self.ident("a qualified name like `std.println` after `import`")?;
        if !qualified.name.contains('.') {
            self.push_diag(qualified.span, format!("import name `{}` must be qualified as `namespace.name`", qualified.name), None);
        }
        let has_sig = matches!(self.kind(), TokenKind::LParen);
        let (params, results) = if has_sig {
            let params = self.type_list_paren("`(` after the import name")?;
            (params, self.opt_results()?)
        } else {
            // `import ns.name`: the signature comes from the API index.
            (Vec::new(), Vec::new())
        };
        let span = start.join(self.prev);
        self.finish_line(if has_sig { "the import signature" } else { "the import name" })?;
        Ok(Item::Import(ImportDecl { span, qualified, params, results, has_sig }))
    }

    pub(super) fn memory(&mut self) -> PResult<Item> {
        let start = self.bump();
        let min = self.const_operand()?;
        let max = if self.at_eol() { None } else { Some(self.const_operand()?) };
        let span = start.join(self.prev);
        self.finish_line("the memory operands")?;
        Ok(Item::Memory(MemoryDecl { span, min, max }))
    }

    pub(super) fn constant(&mut self, public: bool, start: Span) -> PResult<Item> {
        self.bump(); // `const`
        let name = self.ident("a constant name after `const`")?;
        self.expect_tok(TokenKind::Equals, "`=` after the constant name")?;
        let value = self.const_operand()?;
        let span = start.join(self.prev);
        self.finish_line("the constant value")?;
        Ok(Item::Const(ConstDecl { span, public, name, value }))
    }

    pub(super) fn global(&mut self, exported: bool, public: bool, start: Span) -> PResult<Item> {
        self.bump(); // `global`
        let mut mutable = false;
        if matches!(self.kind(), TokenKind::Name(n) if n == "mut") && !matches!(self.tok_at(1).kind, TokenKind::Colon) {
            self.bump();
            mutable = true;
        }
        let name = self.ident("a global name")?;
        self.expect_tok(TokenKind::Colon, "`:` after the global name")?;
        let ty = self.parse_type()?;
        self.expect_tok(TokenKind::Equals, "`=` after the global type")?;
        let init = self.const_operand()?;
        let span = start.join(self.prev);
        self.finish_line("the global initialiser")?;
        Ok(Item::Global(GlobalDecl { span, exported, public, mutable, name, ty, init }))
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn table(&mut self) -> PResult<Item> {
        let start = self.bump();
        self.expect_tok(TokenKind::LBracket, "`[` after `table`")?;
        let mut entries = Vec::new();
        if matches!(self.kind(), TokenKind::RBracket) {
            self.bump();
        } else {
            loop {
                match self.kind() {
                    TokenKind::Name(n) if n == "null" => {
                        let span = self.bump();
                        entries.push(TableEntry::Null(span));
                    }
                    TokenKind::Name(_) => {
                        let id = self.ident("a function name or `null`")?;
                        entries.push(TableEntry::Func(id));
                    }
                    _ => return Err(self.expected("a function name or `null`")),
                }
                match self.kind() {
                    TokenKind::Comma => {
                        self.bump();
                    }
                    TokenKind::RBracket => {
                        self.bump();
                        break;
                    }
                    _ => return Err(self.expected("`,` or `]` after the table entry")),
                }
            }
        }
        let span = start.join(self.prev);
        self.finish_line("the table")?;
        Ok(Item::Table(TableDecl { span, entries }))
    }

    /// A data item; `start` is the span of a leading `pub` (none without it).
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn data(&mut self, public: bool, start: Span) -> PResult<Item> {
        let name = self.ident("a data name")?;
        let (kind, kind_span) = match self.kind() {
            TokenKind::Name(n) => match DataKind::from_name(n) {
                Some(k) => {
                    let s = self.bump();
                    (k, s)
                }
                None => return Err(self.data_kind_expected(&name.name)),
            },
            _ => return Err(self.data_kind_expected(&name.name)),
        };
        let values = self.operands_to_eol(|_| true)?;
        let first = if public { start } else { name.span };
        let span = first.join(self.prev);
        self.eat_newline();
        Ok(Item::Data(DataDecl { span, public, name, kind, kind_span, values }))
    }

    pub(super) fn data_kind_expected(&mut self, name: &str) -> Abort {
        self.expected(&format!("`db`, `dw`, `dd`, `dq` or `resb` after the data name `{name}`"))
    }

    // ---- functions ----------------------------------------------------------------------

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn func(&mut self, exported: bool, public: bool, start: Span) -> PResult<Item> {
        self.bump(); // `fn`
        let name = self.ident("a function name after `fn`")?;
        self.expect_tok(TokenKind::LParen, "`(` after the function name")?;
        let mut params = Vec::new();
        if matches!(self.kind(), TokenKind::RParen) {
            self.bump();
        } else {
            loop {
                let pname = self.ident("a parameter name")?;
                self.expect_tok(TokenKind::Colon, "`:` after the parameter name")?;
                let ty = self.parse_type()?;
                params.push(Param { name: pname, ty });
                match self.kind() {
                    TokenKind::Comma => {
                        self.bump();
                    }
                    TokenKind::RParen => {
                        self.bump();
                        break;
                    }
                    _ => return Err(self.expected("`,` or `)` after the parameter")),
                }
            }
        }
        let results = self.opt_results()?;
        // `{` ends the header line. A `{` alone on the next line is reported but accepted.
        if matches!(self.kind(), TokenKind::Newline) && matches!(self.tok_at(1).kind, TokenKind::LBrace) {
            self.bump();
            let brace = self.tok().span;
            self.push_diag(brace, "`{` must be on the same line as the function header".to_string(), None);
        }
        let brace = self.expect_tok(TokenKind::LBrace, "`{` to open the function body")?;
        let span = start.join(brace);
        if self.at_eol() {
            self.eat_newline();
        } else {
            let _ = self.expected("end of line after `{`");
        }
        let (body, end) = self.body(&name);
        Ok(Item::Func(FuncDecl { span, exported, public, name, params, results, body, end }))
    }

    // ---- multi-file items (efa-syntax 16) -------------------------------------------------

    /// `use STRING [as NAME]`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn use_item(&mut self) -> PResult<Item> {
        let start = self.bump(); // `use`
        let (path, path_span) = match self.kind() {
            TokenKind::Str(b) => {
                let b = b.clone();
                (b, self.bump())
            }
            _ => return Err(self.expected("a path string after `use`, like `use \"util/math.efa\"`")),
        };
        let alias = if matches!(self.kind(), TokenKind::Name(n) if n == "as") {
            self.bump();
            Some(self.ident("an alias name after `as`")?)
        } else {
            None
        };
        let span = start.join(self.prev);
        self.finish_line(if alias.is_some() { "the alias" } else { "the path" })?;
        Ok(Item::Use(UseDecl { span, path, path_span, alias }))
    }

    /// `scratch N`.
    pub(super) fn scratch(&mut self) -> PResult<Item> {
        let start = self.bump(); // `scratch`
        let size = self.const_operand()?;
        let span = start.join(self.prev);
        self.finish_line("the scratch size")?;
        Ok(Item::Scratch(ScratchDecl { span, size }))
    }

    /// `NAME: atype` with `atype` a type word or `&NAME`.
    pub(super) fn aparam(&mut self) -> PResult<AParam> {
        let name = self.ident("a parameter name")?;
        self.expect_tok(TokenKind::Colon, "`:` after the parameter name")?;
        let ty = if matches!(self.kind(), TokenKind::Amp) {
            let amp = self.bump();
            let s = self.ident("a struct name after `&`")?;
            let span = amp.join(s.span);
            AType::Ref(s, span)
        } else {
            AType::Word(self.ident("a type (`i32 i64 f32 f64 bool entity str bytes` or `&Struct`)")?)
        };
        Ok(AParam { name, ty })
    }

    /// After a consumed `(`: `aparam { , aparam }` and the `)` (an empty list is allowed).
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn aparams(&mut self) -> PResult<Vec<AParam>> {
        let mut v = Vec::new();
        if matches!(self.kind(), TokenKind::RParen) {
            self.bump();
            return Ok(v);
        }
        loop {
            v.push(self.aparam()?);
            match self.kind() {
                TokenKind::Comma => {
                    self.bump();
                }
                TokenKind::RParen => {
                    self.bump();
                    return Ok(v);
                }
                _ => return Err(self.expected("`,` or `)` after the parameter")),
            }
        }
    }

    /// `provide NAME(params) [-> (results)] [= FUNC], STRING`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn provide(&mut self) -> PResult<Item> {
        let start = self.bump(); // `provide`
        if matches!(self.kind(), TokenKind::Name(n) if n == "event") && matches!(self.tok_at(1).kind, TokenKind::Name(_)) {
            return self.provide_event(start);
        }
        let name = self.ident("a provide name after `provide`")?;
        self.expect_tok(TokenKind::LParen, "`(` after the provide name")?;
        let params = self.aparams()?;
        let mut results = Vec::new();
        if matches!(self.kind(), TokenKind::Arrow) {
            self.bump();
            self.expect_tok(TokenKind::LParen, "`(` after `->`: provide results are named, as in `-> (n: i64)`")?;
            results = self.aparams()?;
        }
        let target = if matches!(self.kind(), TokenKind::Equals) {
            self.bump();
            Some(self.ident("a function name after `=`")?)
        } else {
            None
        };
        self.expect_tok(TokenKind::Comma, "`,` and the doc string of the provide")?;
        let (doc, doc_span) = match self.kind() {
            TokenKind::Str(b) => {
                let b = b.clone();
                (b, self.bump())
            }
            _ => return Err(self.expected("the doc string of the provide")),
        };
        let span = start.join(self.prev);
        self.finish_line("the doc string")?;
        Ok(Item::Provide(ProvideDecl { span, name, params, results, target, doc, doc_span }))
    }

    /// `[pub | export] struct NAME [, STRING] {` fields `}`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn struct_item(&mut self, public: bool, exported: bool, start: Span) -> PResult<Item> {
        self.bump(); // `struct`
        let name = self.ident("a struct name after `struct`")?;
        let doc = if matches!(self.kind(), TokenKind::Comma) {
            self.bump();
            match self.kind() {
                TokenKind::Str(b) => {
                    let b = b.clone();
                    self.bump();
                    Some(b)
                }
                _ => return Err(self.expected("the doc string of the struct")),
            }
        } else {
            None
        };
        let brace = self.expect_tok(TokenKind::LBrace, "`{` to open the struct")?;
        let span = start.join(brace);
        if !self.at_eol() {
            return Err(self.expected("end of line after `{`"));
        }
        self.eat_newline();
        let mut fields = Vec::new();
        loop {
            let tok = self.tok();
            match &tok.kind {
                TokenKind::Newline => {
                    self.bump();
                    continue;
                }
                TokenKind::Eof => {
                    let msg = format!("expected `}}` to close struct `{}`, found end of file", name.name);
                    self.push_diag(tok.span, msg, Some(format!("the struct starts at line {}", name.span.line)));
                    return Ok(Item::Struct(StructDecl { span, public, exported, name, doc, fields, end: tok.span }));
                }
                TokenKind::RBrace => {
                    let end = self.bump();
                    if self.at_eol() {
                        self.eat_newline();
                    } else {
                        let _ = self.expected("end of line after `}`");
                        self.skip_line();
                    }
                    return Ok(Item::Struct(StructDecl { span, public, exported, name, doc, fields, end }));
                }
                _ => {}
            }
            let at = self.pos;
            match self.field() {
                Ok(f) => fields.push(f),
                Err(Abort) => self.recover_stmt(),
            }
            if self.pos == at {
                self.bump();
            }
        }
    }

    /// `NAME: PRIM [ "[" operand "]" ] [, STRING]`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub(super) fn field(&mut self) -> PResult<FieldDecl> {
        let name = self.ident("a field name")?;
        self.expect_tok(TokenKind::Colon, "`:` after the field name")?;
        let prim = self.ident("a field type (`u8 i8 u16 i16 u32 i32 u64 i64 f32 f64 bool entity`)")?;
        let count = if matches!(self.kind(), TokenKind::LBracket) {
            self.bump();
            let n = self.const_operand()?;
            self.expect_tok(TokenKind::RBracket, "`]` after the array length")?;
            Some(n)
        } else {
            None
        };
        let doc = if matches!(self.kind(), TokenKind::Comma) {
            self.bump();
            match self.kind() {
                TokenKind::Str(b) => {
                    let b = b.clone();
                    self.bump();
                    Some(b)
                }
                _ => return Err(self.expected("the doc string of the field")),
            }
        } else {
            None
        };
        let span = name.span.join(self.prev);
        if self.at_eol() {
            self.eat_newline();
        } else if !self.is_closing_brace(self.pos) {
            return Err(self.expected("end of line after the field"));
        }
        Ok(FieldDecl { span, name, prim, count, doc })
    }
}
