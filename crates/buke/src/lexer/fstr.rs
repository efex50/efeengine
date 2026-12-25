//! F-string lexer state and segment/conversion/format-spec scanning.

use super::{EscapeRes, Lexer, Tok};
use crate::diag::Span;

/// Maximum nesting of f-strings (`parser::MAX_DEPTH`).
pub(super) const MAX_FSTR_DEPTH: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FStrMode {
    Text,
    Expr,
}

pub(super) struct FStrFrame {
    pub(super) quote: char,
    pub(super) triple: bool,
    pub(super) open_span: Span,
    pub(super) base_brackets: usize,
    pub(super) mode: FStrMode,
}

impl Lexer {
    pub(super) fn in_fstr_text(&self) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Text)
    }

    pub(super) fn at_fstr_expr_top(&self) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Expr && self.brackets.len() == f.base_brackets)
    }

    /// True when reusing the immediately enclosing f-string's delimiter inside `{...}`.
    pub(super) fn same_fstr_quote(&self, q: char, is_triple: bool) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Expr && q == f.quote && (!f.triple || is_triple))
    }

    pub(super) fn quote_delim(q: char, triple: bool) -> &'static str {
        match (q, triple) {
            ('"', true) => "\"\"\"",
            ('"', false) => "\"",
            (_, true) => "'''",
            (_, false) => "'",
        }
    }

    pub(super) fn close_unterminated_fstr(&mut self) {
        let Some(frame) = self.fstr.pop() else { return };
        while self.brackets.len() > frame.base_brackets {
            if let Some((c, sp)) = self.brackets.pop() {
                self.error(sp, format!("unclosed `{c}`"));
            }
        }
        self.error(frame.open_span, "unterminated f-string literal");
        let here = self.span(self.i, self.i);
        if frame.mode == FStrMode::Expr {
            self.push(Tok::FStrExprEnd, here);
        }
        self.push(Tok::FStrEnd, here);
    }

    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    pub(super) fn lex_fstr_text(&mut self) {
        let Some((quote, triple)) = self.fstr.last().map(|f| (f.quote, f.triple)) else { return };
        let seg_start = self.i;
        let seg_open = self.span(seg_start, seg_start);
        let mut buf = String::new();
        let emit_buf = |lx: &mut Lexer, buf: String| {
            if !buf.is_empty() {
                let end = lx.i.min(lx.chars.len());
                let len = if lx.line == seg_open.line { crate::num::u32_of(end.saturating_sub(seg_start)) } else { 1 };
                let sp = Span { len, hi: lx.offs[end], ..seg_open };
                lx.push(Tok::FStrText(buf), sp);
            }
        };
        loop {
            match self.peek() {
                None => {
                    emit_buf(self, buf);
                    self.close_unterminated_fstr();
                    return;
                }
                Some('\r') if triple && self.peek_at(1) == Some('\n') => self.i = self.i.saturating_add(1),
                Some('\n') if triple => {
                    buf.push('\n');
                    self.i = self.i.saturating_add(1);
                    self.line = self.line.saturating_add(1);
                    self.line_start = self.i;
                }
                Some('\n') => {
                    emit_buf(self, buf);
                    self.close_unterminated_fstr();
                    return;
                }
                Some('\r') if self.peek_at(1) == Some('\n') => {
                    emit_buf(self, buf);
                    self.close_unterminated_fstr();
                    return;
                }
                Some(c) if c == quote && (!triple || (self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote))) => {
                    emit_buf(self, buf);
                    let qlen = if triple { 3 } else { 1 };
                    let sp = self.span(self.i, self.i.saturating_add(qlen));
                    self.i = self.i.saturating_add(qlen);
                    self.push(Tok::FStrEnd, sp);
                    self.fstr.pop();
                    return;
                }
                Some('{') => {
                    if self.peek_at(1) == Some('{') {
                        buf.push('{');
                        self.i = self.i.saturating_add(2);
                    } else {
                        emit_buf(self, buf);
                        let sp = self.span(self.i, self.i.saturating_add(1));
                        self.i = self.i.saturating_add(1);
                        self.push(Tok::FStrExprStart, sp);
                        let base = self.brackets.len();
                        if let Some(frame) = self.fstr.last_mut() {
                            frame.base_brackets = base;
                            frame.mode = FStrMode::Expr;
                        }
                        return;
                    }
                }
                Some('}') => {
                    if self.peek_at(1) == Some('}') {
                        buf.push('}');
                        self.i = self.i.saturating_add(2);
                    } else {
                        let sp = self.span(self.i, self.i.saturating_add(1));
                        self.error(sp, "single `}` is not allowed in f-string (escape it as `}}`)");
                        self.i = self.i.saturating_add(1);
                    }
                }
                Some('\\') => {
                    if matches!(self.decode_escape(self.i, &mut buf, false), EscapeRes::Eof) {
                        emit_buf(self, buf);
                        self.close_unterminated_fstr();
                        return;
                    }
                }
                Some(c) => {
                    buf.push(c);
                    self.i = self.i.saturating_add(1);
                }
            }
        }
    }

    pub(super) fn lex_fstr_conv(&mut self) {
        let bang = self.i;
        let triple = self.fstr.last().is_some_and(|f| f.triple);
        self.i = self.i.saturating_add(1);
        match self.peek() {
            Some('r') => {
                self.i = self.i.saturating_add(1);
                let sp = self.span(bang, self.i);
                self.push(Tok::FStrConv('r'), sp);
            }
            Some(c) if c.is_alphabetic() => {
                self.i = self.i.saturating_add(1);
                let sp = self.span(bang, self.i);
                self.error(sp, format!("unsupported f-string conversion `!{c}` (only `!r` is supported)"));
                self.push(Tok::Error, sp);
            }
            _ => {
                let sp = self.span(bang, self.i);
                self.error(sp, "expected `r` after `!` in f-string conversion");
                self.push(Tok::Error, sp);
            }
        }
        match self.peek() {
            Some(':') => self.lex_fstr_spec_after_colon(),
            Some('}') => {
                let sp = self.span(self.i, self.i.saturating_add(1));
                self.i = self.i.saturating_add(1);
                self.push(Tok::FStrExprEnd, sp);
                if let Some(frame) = self.fstr.last_mut() {
                    frame.mode = FStrMode::Text;
                }
            }
            None => self.close_unterminated_fstr(),
            Some('\n') if !triple => self.close_unterminated_fstr(),
            Some('\r') if !triple && self.peek_at(1) == Some('\n') => self.close_unterminated_fstr(),
            Some(_) => {
                let sp = self.span(self.i, self.i.saturating_add(1));
                self.error(sp, "expected `:` or `}` after f-string conversion");
                loop {
                    match self.peek() {
                        None => {
                            self.close_unterminated_fstr();
                            return;
                        }
                        Some('\n') if !triple => {
                            self.close_unterminated_fstr();
                            return;
                        }
                        Some('\r') if !triple && self.peek_at(1) == Some('\n') => {
                            self.close_unterminated_fstr();
                            return;
                        }
                        Some('\n') => {
                            self.i = self.i.saturating_add(1);
                            self.line = self.line.saturating_add(1);
                            self.line_start = self.i;
                        }
                        Some('}') => {
                            let rb = self.span(self.i, self.i.saturating_add(1));
                            self.i = self.i.saturating_add(1);
                            self.push(Tok::FStrExprEnd, rb);
                            if let Some(frame) = self.fstr.last_mut() {
                                frame.mode = FStrMode::Text;
                            }
                            return;
                        }
                        Some(_) => self.i = self.i.saturating_add(1),
                    }
                }
            }
        }
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "`colon <= spec_start <= spec_end <= chars.len()` and `offs` has one more entry than `chars`"
    )]
    pub(super) fn lex_fstr_spec_after_colon(&mut self) {
        let colon = self.i;
        let triple = self.fstr.last().is_some_and(|f| f.triple);
        self.i = self.i.saturating_add(1);
        let spec_start = self.i;
        let spec_open = self.span(spec_start, spec_start);
        loop {
            match self.peek() {
                None => {
                    self.close_unterminated_fstr();
                    return;
                }
                Some('\r') if !triple && self.peek_at(1) == Some('\n') => {
                    self.close_unterminated_fstr();
                    return;
                }
                Some('\n') if !triple => {
                    self.close_unterminated_fstr();
                    return;
                }
                Some('\n') => {
                    self.i = self.i.saturating_add(1);
                    self.line = self.line.saturating_add(1);
                    self.line_start = self.i;
                }
                Some('}') => {
                    let spec_end = self.i;
                    let spec: String = self.chars[spec_start..spec_end].iter().collect();
                    let len = crate::num::u32_of(spec_end.saturating_sub(spec_start));
                    let sp = if spec.is_empty() {
                        Span {
                            line: spec_open.line,
                            col: spec_open.col.saturating_sub(1).max(1),
                            len: 1,
                            lo: self.offs[colon],
                            hi: self.offs[spec_start],
                        }
                    } else {
                        Span {
                            line: spec_open.line,
                            col: spec_open.col,
                            len: if self.line == spec_open.line { len } else { 1 },
                            lo: self.offs[spec_start],
                            hi: self.offs[spec_end],
                        }
                    };
                    self.push(Tok::FStrSpec(spec), sp);
                    let rb = self.span(self.i, self.i.saturating_add(1));
                    self.i = self.i.saturating_add(1);
                    self.push(Tok::FStrExprEnd, rb);
                    if let Some(frame) = self.fstr.last_mut() {
                        frame.mode = FStrMode::Text;
                    }
                    return;
                }
                Some(_) => self.i = self.i.saturating_add(1),
            }
        }
    }
}
