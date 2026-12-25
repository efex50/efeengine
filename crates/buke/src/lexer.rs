//! The indentation-aware lexer.
//!
//! Output is a token stream with `Newline`, `Indent` and `Dedent` like Python's tokenizer:
//! blank and comment-only lines produce nothing, newlines and indentation inside `()`, `[]`
//! and `{}` are ignored, and the stream always ends with `Eof` (preceded by a `Newline` if the
//! last line had tokens, and the `Dedent`s that close open blocks). Indentation is spaces; a
//! tab is an error ("tabs are not allowed for indentation") and counts as 4 columns so that
//! lexing continues. The lexer never panics: every problem becomes a diagnostic and (where a
//! token is needed) a [`Tok::Error`] token.

use crate::diag::{Diagnostic, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(i64),
    Float(f64),
    Str(String),
    FStrStart,
    FStrText(String),
    FStrExprStart,
    FStrConv(char),
    FStrSpec(String),
    FStrExprEnd,
    FStrEnd,
    // keywords
    Var,
    Const,
    Func,
    Class,
    Return,
    If,
    Elif,
    Else,
    While,
    For,
    In,
    Match,
    Break,
    Continue,
    Pass,
    And,
    Or,
    Not,
    Is,
    True,
    False,
    Null,
    Import,
    From,
    As,
    // operators and punctuation
    Plus,
    Minus,
    Star,
    Slash,
    SlashSlash,
    Percent,
    StarStar,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Assign,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    SlashSlashEq,
    PercentEq,
    ColonEq,
    Arrow,
    Dot,
    DotDot,
    Comma,
    Colon,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LBrace,
    RBrace,
    At,
    // structure
    Newline,
    Indent,
    Dedent,
    Eof,
    /// A token the lexer already reported a diagnostic for.
    Error,
}

impl Tok {
    /// Source text of keywords and punctuation (`None` for tokens with a payload or structure).
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub fn text(&self) -> Option<&'static str> {
        Some(match self {
            Tok::Var => "var",
            Tok::Const => "const",
            Tok::Func => "func",
            Tok::Class => "class",
            Tok::Return => "return",
            Tok::If => "if",
            Tok::Elif => "elif",
            Tok::Else => "else",
            Tok::While => "while",
            Tok::For => "for",
            Tok::In => "in",
            Tok::Match => "match",
            Tok::Break => "break",
            Tok::Continue => "continue",
            Tok::Pass => "pass",
            Tok::And => "and",
            Tok::Or => "or",
            Tok::Not => "not",
            Tok::Is => "is",
            Tok::True => "true",
            Tok::False => "false",
            Tok::Null => "null",
            Tok::Import => "import",
            Tok::From => "from",
            Tok::As => "as",
            Tok::Plus => "+",
            Tok::Minus => "-",
            Tok::Star => "*",
            Tok::Slash => "/",
            Tok::SlashSlash => "//",
            Tok::Percent => "%",
            Tok::StarStar => "**",
            Tok::EqEq => "==",
            Tok::NotEq => "!=",
            Tok::Lt => "<",
            Tok::Le => "<=",
            Tok::Gt => ">",
            Tok::Ge => ">=",
            Tok::Assign => "=",
            Tok::PlusEq => "+=",
            Tok::MinusEq => "-=",
            Tok::StarEq => "*=",
            Tok::SlashEq => "/=",
            Tok::SlashSlashEq => "//=",
            Tok::PercentEq => "%=",
            Tok::ColonEq => ":=",
            Tok::Arrow => "->",
            Tok::Dot => ".",
            Tok::DotDot => "..",
            Tok::Comma => ",",
            Tok::Colon => ":",
            Tok::LParen => "(",
            Tok::RParen => ")",
            Tok::LBracket => "[",
            Tok::RBracket => "]",
            Tok::LBrace => "{",
            Tok::RBrace => "}",
            Tok::At => "@",
            _ => return None,
        })
    }

    /// A human description for "expected X, found Y" messages.
    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error or ends the construct")]
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(n) => format!("identifier `{n}`"),
            Tok::Int(_) => "an integer literal".into(),
            Tok::Float(_) => "a float literal".into(),
            Tok::Str(_) => "a string literal".into(),
            Tok::FStrStart => "an f-string".into(),
            Tok::FStrText(_) => "f-string text".into(),
            Tok::FStrExprStart => "`{`".into(),
            Tok::FStrConv(_) => "an f-string conversion".into(),
            Tok::FStrSpec(_) => "a format specifier".into(),
            Tok::FStrExprEnd => "`}`".into(),
            Tok::FStrEnd => "end of f-string".into(),
            Tok::Newline => "end of line".into(),
            Tok::Indent => "an indent".into(),
            Tok::Dedent => "a dedent".into(),
            Tok::Eof => "end of file".into(),
            Tok::Error => "an invalid token".into(),
            other => format!("`{}`", other.text().unwrap_or("?")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct Lexed {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Words that are reserved for later steps; using one is an error.
const RESERVED: &[&str] = &["fn", "await", "super", "yield", "lambda"];

fn keyword(s: &str) -> Option<Tok> {
    Some(match s {
        "var" => Tok::Var,
        "const" => Tok::Const,
        "func" => Tok::Func,
        "class" => Tok::Class,
        "return" => Tok::Return,
        "if" => Tok::If,
        "elif" => Tok::Elif,
        "else" => Tok::Else,
        "while" => Tok::While,
        "for" => Tok::For,
        "in" => Tok::In,
        "match" => Tok::Match,
        "break" => Tok::Break,
        "continue" => Tok::Continue,
        "pass" => Tok::Pass,
        "and" => Tok::And,
        "or" => Tok::Or,
        "not" => Tok::Not,
        "is" => Tok::Is,
        "true" => Tok::True,
        "false" => Tok::False,
        "null" => Tok::Null,
        "import" => Tok::Import,
        "from" => Tok::From,
        "as" => Tok::As,
        _ => return None,
    })
}

/// Tokenizes `src`. Never panics.
pub fn lex(src: &str) -> Lexed {
    let mut lx = Lexer::new(src);
    lx.run();
    Lexed { tokens: lx.toks, diagnostics: lx.diags }
}

/// Maximum nesting of f-strings (`parser::MAX_DEPTH`).
const MAX_FSTR_DEPTH: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FStrMode {
    Text,
    Expr,
}

struct FStrFrame {
    quote: char,
    triple: bool,
    open_span: Span,
    base_brackets: usize,
    mode: FStrMode,
}

enum EscapeRes {
    Ok,
    Bad,
    Eof,
}

struct Lexer {
    chars: Vec<char>,
    /// Byte offset of every char index (one extra entry at the end).
    offs: Vec<u32>,
    i: usize,
    line: u32,
    line_start: usize,
    toks: Vec<Token>,
    diags: Vec<Diagnostic>,
    brackets: Vec<(char, Span)>,
    fstr: Vec<FStrFrame>,
    indents: Vec<usize>,
    at_line_start: bool,
    line_has_tokens: bool,
}

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

impl Lexer {
    fn new(src: &str) -> Lexer {
        let mut chars = Vec::with_capacity(src.len());
        let mut offs = Vec::with_capacity(src.len().saturating_add(1));
        for (b, c) in src.char_indices() {
            chars.push(c);
            offs.push(crate::num::u32_of(b));
        }
        offs.push(crate::num::u32_of(src.len()));
        Lexer {
            chars,
            offs,
            i: 0,
            line: 1,
            line_start: 0,
            toks: Vec::new(),
            diags: Vec::new(),
            brackets: Vec::new(),
            fstr: Vec::new(),
            indents: vec![0],
            at_line_start: true,
            line_has_tokens: false,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.i).copied()
    }

    fn peek_at(&self, n: usize) -> Option<char> {
        self.chars.get(self.i.saturating_add(n)).copied()
    }

    /// Span of the chars `start..end` on the current line.
    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    fn span(&self, start: usize, end: usize) -> Span {
        let end = end.min(self.chars.len());
        let start = start.min(end);
        Span {
            line: self.line,
            col: crate::num::u32_of(start.saturating_sub(self.line_start).saturating_add(1)),
            len: crate::num::u32_of(end.saturating_sub(start)),
            lo: self.offs[start],
            hi: self.offs[end],
        }
    }

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::error(span, msg));
    }

    fn push(&mut self, tok: Tok, span: Span) {
        self.toks.push(Token { tok, span });
        self.line_has_tokens = true;
    }

    fn in_fstr_text(&self) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Text)
    }

    fn at_fstr_expr_top(&self) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Expr && self.brackets.len() == f.base_brackets)
    }

    /// True when reusing the immediately enclosing f-string's delimiter inside `{...}`.
    fn same_fstr_quote(&self, q: char, is_triple: bool) -> bool {
        self.fstr.last().is_some_and(|f| f.mode == FStrMode::Expr && q == f.quote && (!f.triple || is_triple))
    }

    fn quote_delim(q: char, triple: bool) -> &'static str {
        match (q, triple) {
            ('"', true) => "\"\"\"",
            ('"', false) => "\"",
            (_, true) => "'''",
            (_, false) => "'",
        }
    }

    fn close_unterminated_fstr(&mut self) {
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
    fn run(&mut self) {
        while self.i < self.chars.len() {
            if self.in_fstr_text() {
                self.lex_fstr_text();
                continue;
            }
            if self.at_line_start && self.brackets.is_empty() && self.fstr.is_empty() {
                self.handle_indent();
                continue;
            }
            let c = self.chars[self.i];
            match c {
                '\n' => {
                    if let Some(frame) = self.fstr.last() {
                        if !frame.triple {
                            self.close_unterminated_fstr();
                            continue;
                        }
                        self.i = self.i.saturating_add(1);
                        self.line = self.line.saturating_add(1);
                        self.line_start = self.i;
                        continue;
                    }
                    self.i = self.i.saturating_add(1);
                    if self.brackets.is_empty() && self.line_has_tokens {
                        let sp = self.span(self.i.saturating_sub(1), self.i);
                        self.toks.push(Token { tok: Tok::Newline, span: sp });
                        self.line_has_tokens = false;
                    }
                    self.line = self.line.saturating_add(1);
                    self.line_start = self.i;
                    self.at_line_start = self.brackets.is_empty();
                }
                ' ' | '\t' | '\r' | '\u{c}' => self.i = self.i.saturating_add(1),
                '#' => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.i = self.i.saturating_add(1);
                    }
                }
                '"' | '\'' => {
                    let start = self.i;
                    let is_triple = self.peek_at(1) == Some(c) && self.peek_at(2) == Some(c);
                    let bad_quote = self.same_fstr_quote(c, is_triple);
                    if bad_quote {
                        let qsp = self.span(start, start.saturating_add(if is_triple { 3 } else { 1 }));
                        let delim = Self::quote_delim(c, is_triple);
                        self.error(
                            qsp,
                            format!("cannot reuse enclosing f-string quote `{delim}` inside `{{...}}` (use the other quote kind)"),
                        );
                    }
                    self.i = self.i.saturating_add(1);
                    // a `"""` string may end on a later line: the token's position is where it opens
                    let open = self.span(start, self.i);
                    let (tok, ok) = self.string(start, c);
                    let end = self.i.min(self.chars.len());
                    let span = Span { len: crate::num::u32_of(end.saturating_sub(start)), hi: self.offs[end], ..open };
                    self.push(if ok && !bad_quote { tok } else { Tok::Error }, span);
                }
                '!' if self.at_fstr_expr_top() && self.peek_at(1) != Some('=') => self.lex_fstr_conv(),
                ':' if self.at_fstr_expr_top() => self.lex_fstr_spec_after_colon(),
                '}' if self.at_fstr_expr_top() => {
                    let sp = self.span(self.i, self.i.saturating_add(1));
                    self.i = self.i.saturating_add(1);
                    self.push(Tok::FStrExprEnd, sp);
                    if let Some(frame) = self.fstr.last_mut() {
                        frame.mode = FStrMode::Text;
                    }
                }
                c if c.is_ascii_digit() => self.number(),
                c if is_ident_start(c) => self.ident(),
                _ => self.operator(c),
            }
        }
        // End of input.
        while !self.fstr.is_empty() {
            self.close_unterminated_fstr();
        }
        if !self.brackets.is_empty() {
            let open = std::mem::take(&mut self.brackets);
            for (c, sp) in open {
                self.error(sp, format!("unclosed `{c}`"));
            }
        }
        let end = self.span(self.chars.len(), self.chars.len());
        if self.line_has_tokens {
            self.toks.push(Token { tok: Tok::Newline, span: end });
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.toks.push(Token { tok: Tok::Dedent, span: end });
        }
        self.toks.push(Token { tok: Tok::Eof, span: end });
    }

    /// Called at the start of a physical line outside brackets: measures the indentation and
    /// emits `Indent`/`Dedent`. Blank and comment-only lines are left to the main loop.
    fn handle_indent(&mut self) {
        self.at_line_start = false;
        let start = self.i;
        let mut width = 0usize;
        let mut saw_tab = false;
        while let Some(c) = self.peek() {
            match c {
                ' ' => width = width.saturating_add(1),
                '\t' => {
                    width = width.saturating_add(4);
                    saw_tab = true;
                }
                _ => break,
            }
            self.i = self.i.saturating_add(1);
        }
        match self.peek() {
            None | Some('\n' | '\r' | '#') => return,
            _ => {}
        }
        if saw_tab {
            let sp = self.span(start, self.i);
            self.error(sp, "tabs are not allowed for indentation");
        }
        let here = self.span(self.i, self.i);
        let top = *self.indents.last().unwrap_or(&0);
        if width > top {
            self.indents.push(width);
            self.toks.push(Token { tok: Tok::Indent, span: here });
        } else if width < top {
            while self.indents.len() > 1 && *self.indents.last().unwrap_or(&0) > width {
                self.indents.pop();
                self.toks.push(Token { tok: Tok::Dedent, span: here });
            }
            if *self.indents.last().unwrap_or(&0) != width {
                let sp = self.span(start, self.i);
                self.error(sp, "unindent does not match any outer indentation level");
            }
        }
    }

    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    fn ident(&mut self) {
        let start = self.i;
        while let Some(c) = self.peek() {
            if !is_ident_char(c) {
                break;
            }
            self.i = self.i.saturating_add(1);
        }
        let text: String = self.chars[start..self.i].iter().collect();
        // f"...", f'...', f"""...""", f'''...'''
        if text == "f" && matches!(self.peek(), Some('"' | '\'')) {
            let q = self.chars[self.i];
            let triple = self.peek_at(1) == Some(q) && self.peek_at(2) == Some(q);
            let qlen = if triple { 3 } else { 1 };
            let open_span = self.span(start, self.i.saturating_add(qlen));
            if self.same_fstr_quote(q, triple) {
                let delim = Self::quote_delim(q, triple);
                self.error(
                    open_span,
                    format!("cannot reuse enclosing f-string quote `{delim}` inside `{{...}}` (use the other quote kind)"),
                );
            }
            if self.fstr.len() >= MAX_FSTR_DEPTH {
                self.error(open_span, "f-strings are nested too deeply");
                // Stop scanning so we do not emit a cascade of unmatched errors.
                self.fstr.clear();
                self.brackets.clear();
                self.i = self.chars.len();
                self.push(Tok::Error, open_span);
                return;
            }
            self.i = self.i.saturating_add(qlen);
            self.push(Tok::FStrStart, open_span);
            self.fstr.push(FStrFrame { quote: q, triple, open_span, base_brackets: self.brackets.len(), mode: FStrMode::Text });
            return;
        }
        let sp = self.span(start, self.i);
        if let Some(k) = keyword(&text) {
            self.push(k, sp);
        } else if RESERVED.contains(&text.as_str()) {
            self.error(sp, format!("`{text}` is reserved and not supported yet"));
            self.push(Tok::Error, sp);
        } else {
            self.push(Tok::Ident(text), sp);
        }
    }

    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    fn number(&mut self) {
        let start = self.i;
        let c0 = self.chars[self.i];
        let c1 = self.peek_at(1);
        let radix = match (c0, c1) {
            ('0', Some('x' | 'X')) => 16,
            ('0', Some('b' | 'B')) => 2,
            ('0', Some('o' | 'O')) => 8,
            _ => 10,
        };
        if radix != 10 {
            self.i = self.i.saturating_add(2);
            let dstart = self.i;
            while let Some(c) = self.peek() {
                if c.is_alphanumeric() || c == '_' {
                    self.i = self.i.saturating_add(1);
                } else {
                    break;
                }
            }
            let sp = self.span(start, self.i);
            let digits: String = self.chars[dstart..self.i].iter().filter(|c| **c != '_').collect();
            let name = match radix {
                16 => "hexadecimal",
                2 => "binary",
                _ => "octal",
            };
            if digits.is_empty() {
                self.error(sp, format!("expected digits in {name} literal"));
                self.push(Tok::Error, sp);
                return;
            }
            if let Some(bad) = digits.chars().find(|c| !c.is_digit(radix)) {
                self.error(sp, format!("invalid digit `{bad}` in {name} literal"));
                self.push(Tok::Error, sp);
                return;
            }
            match i64::from_str_radix(&digits, radix) {
                Ok(v) => self.push(Tok::Int(v), sp),
                Err(_) => {
                    self.error(sp, "integer literal is out of range");
                    self.push(Tok::Error, sp);
                }
            }
            return;
        }
        let mut is_float = false;
        self.eat_digits();
        // A fraction needs a digit after the dot, so `0..10` stays `0`, `..`, `10`.
        if self.peek() == Some('.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.i = self.i.saturating_add(1);
            self.eat_digits();
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            let sign = matches!(self.peek_at(1), Some('+' | '-'));
            let d = self.peek_at(if sign { 2 } else { 1 });
            if d.is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                self.i = self.i.saturating_add(if sign { 2 } else { 1 });
                self.eat_digits();
            }
        }
        // `12abc` and friends.
        if self.peek().is_some_and(is_ident_start) {
            while self.peek().is_some_and(is_ident_char) {
                self.i = self.i.saturating_add(1);
            }
            let sp = self.span(start, self.i);
            let text: String = self.chars[start..self.i].iter().collect();
            self.error(sp, format!("invalid number literal `{text}`"));
            self.push(Tok::Error, sp);
            return;
        }
        let sp = self.span(start, self.i);
        let text: String = self.chars[start..self.i].iter().filter(|c| **c != '_').collect();
        if is_float {
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => self.push(Tok::Float(v), sp),
                _ => {
                    self.error(sp, "float literal is out of range");
                    self.push(Tok::Error, sp);
                }
            }
        } else {
            match text.parse::<i64>() {
                Ok(v) => self.push(Tok::Int(v), sp),
                Err(_) => {
                    self.error(sp, "integer literal is out of range");
                    self.push(Tok::Error, sp);
                }
            }
        }
    }

    fn eat_digits(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
            self.i = self.i.saturating_add(1);
        }
    }

    /// Lexes the rest of a string whose opening quote (at `self.i - 1`) is consumed. `start` is
    /// where the token began (for error spans). Returns the token and whether it is valid.
    /// Three quotes open a string that may span lines (docstrings); its text is kept verbatim,
    /// with `\r\n` as `\n`.
    fn string(&mut self, start: usize, quote: char) -> (Tok, bool) {
        let mut out = String::new();
        let mut ok = true;
        let triple = self.peek() == Some(quote) && self.peek_at(1) == Some(quote);
        let open = self.span(start, start.saturating_add(if triple { 3 } else { 1 }));
        if triple {
            self.i = self.i.saturating_add(2);
        }
        loop {
            match self.peek() {
                None if triple => {
                    self.error(open, "unterminated string literal");
                    return (Tok::Error, false);
                }
                Some('\r') if triple && self.peek_at(1) == Some('\n') => self.i = self.i.saturating_add(1),
                Some('\n') if triple => {
                    out.push('\n');
                    self.i = self.i.saturating_add(1);
                    self.line = self.line.saturating_add(1);
                    self.line_start = self.i;
                }
                None | Some('\n') => {
                    let sp = self.span(start, self.i);
                    self.error(sp, "unterminated string literal");
                    return (Tok::Error, false);
                }
                Some('\r') if self.peek_at(1) == Some('\n') => {
                    let sp = self.span(start, self.i);
                    self.error(sp, "unterminated string literal");
                    return (Tok::Error, false);
                }
                Some(c) if c == quote && (!triple || (self.peek_at(1) == Some(quote) && self.peek_at(2) == Some(quote))) => {
                    self.i = self.i.saturating_add(if triple { 3 } else { 1 });
                    return (Tok::Str(out), ok);
                }
                Some('\\') => match self.decode_escape(start, &mut out, true) {
                    EscapeRes::Ok => {}
                    EscapeRes::Bad => ok = false,
                    EscapeRes::Eof => return (Tok::Error, false),
                },
                Some(c) => {
                    out.push(c);
                    self.i = self.i.saturating_add(1);
                }
            }
        }
    }

    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    fn decode_escape(&mut self, start: usize, out: &mut String, emit_eof: bool) -> EscapeRes {
        let esc = self.i;
        self.i = self.i.saturating_add(1);
        let Some(n) = self.peek() else {
            if emit_eof {
                let sp = self.span(start, self.i);
                self.error(sp, "unterminated string literal");
            }
            return EscapeRes::Eof;
        };
        self.i = self.i.saturating_add(1);
        match n {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            'r' => out.push('\r'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'u' => {
                if self.peek() != Some('{') {
                    let sp = self.span(esc, self.i);
                    self.error(sp, "expected `{` after `\\u`");
                    return EscapeRes::Bad;
                }
                self.i = self.i.saturating_add(1);
                let hs = self.i;
                while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                    self.i = self.i.saturating_add(1);
                }
                let hex: String = self.chars[hs..self.i].iter().collect();
                let closed = self.peek() == Some('}');
                if closed {
                    self.i = self.i.saturating_add(1);
                }
                let sp = self.span(esc, self.i);
                if !closed || hex.is_empty() || hex.len() > 6 {
                    self.error(sp, "invalid unicode escape, expected `\\u{XXXX}` with 1 to 6 hex digits");
                    return EscapeRes::Bad;
                }
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(ch) => out.push(ch),
                    None => {
                        self.error(sp, "invalid unicode scalar value in escape");
                        return EscapeRes::Bad;
                    }
                }
            }
            other => {
                let sp = self.span(esc, self.i);
                self.error(sp, format!("unknown escape sequence `\\{other}`"));
                out.push(other);
                return EscapeRes::Bad;
            }
        }
        EscapeRes::Ok
    }

    #[expect(clippy::indexing_slicing, reason = "`start <= i <= chars.len()` and `offs` has one more entry than `chars`")]
    fn lex_fstr_text(&mut self) {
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

    fn lex_fstr_conv(&mut self) {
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
    fn lex_fstr_spec_after_colon(&mut self) {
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

    fn operator(&mut self, c: char) {
        let start = self.i;
        let n1 = self.peek_at(1);
        let n2 = self.peek_at(2);
        let (tok, len) = match (c, n1, n2) {
            ('/', Some('/'), Some('=')) => (Tok::SlashSlashEq, 3),
            ('/', Some('/'), _) => (Tok::SlashSlash, 2),
            ('/', Some('='), _) => (Tok::SlashEq, 2),
            ('/', _, _) => (Tok::Slash, 1),
            ('*', Some('*'), _) => (Tok::StarStar, 2),
            ('*', Some('='), _) => (Tok::StarEq, 2),
            ('*', _, _) => (Tok::Star, 1),
            ('+', Some('='), _) => (Tok::PlusEq, 2),
            ('+', _, _) => (Tok::Plus, 1),
            ('-', Some('>'), _) => (Tok::Arrow, 2),
            ('-', Some('='), _) => (Tok::MinusEq, 2),
            ('-', _, _) => (Tok::Minus, 1),
            ('%', Some('='), _) => (Tok::PercentEq, 2),
            ('%', _, _) => (Tok::Percent, 1),
            ('=', Some('='), _) => (Tok::EqEq, 2),
            ('=', _, _) => (Tok::Assign, 1),
            ('!', Some('='), _) => (Tok::NotEq, 2),
            ('<', Some('='), _) => (Tok::Le, 2),
            ('<', _, _) => (Tok::Lt, 1),
            ('>', Some('='), _) => (Tok::Ge, 2),
            ('>', _, _) => (Tok::Gt, 1),
            (':', Some('='), _) => (Tok::ColonEq, 2),
            (':', _, _) => (Tok::Colon, 1),
            ('.', Some('.'), _) => (Tok::DotDot, 2),
            ('.', _, _) => (Tok::Dot, 1),
            (',', _, _) => (Tok::Comma, 1),
            ('@', _, _) => (Tok::At, 1),
            ('(' | '[' | '{', _, _) => {
                let tok = match c {
                    '(' => Tok::LParen,
                    '[' => Tok::LBracket,
                    _ => Tok::LBrace,
                };
                let sp = self.span(start, start.saturating_add(1));
                self.brackets.push((c, sp));
                (tok, 1)
            }
            (')' | ']' | '}', _, _) => {
                let want = match c {
                    ')' => '(',
                    ']' => '[',
                    _ => '{',
                };
                let sp = self.span(start, start.saturating_add(1));
                match self.brackets.pop() {
                    None => self.error(sp, format!("unmatched `{c}`")),
                    Some((open, _)) if open != want => {
                        self.error(sp, format!("mismatched closing `{c}`, the open bracket is `{open}`"));
                    }
                    Some(_) => {}
                }
                let tok = match c {
                    ')' => Tok::RParen,
                    ']' => Tok::RBracket,
                    _ => Tok::RBrace,
                };
                (tok, 1)
            }
            _ => {
                self.i = self.i.saturating_add(1);
                let sp = self.span(start, self.i);
                self.error(sp, format!("unexpected character `{c}`"));
                self.push(Tok::Error, sp);
                return;
            }
        };
        self.i = self.i.saturating_add(len);
        let sp = self.span(start, self.i);
        self.push(tok, sp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn kinds(src: &str) -> Vec<Tok> {
        lex(src).tokens.into_iter().map(|t| t.tok).collect()
    }

    fn errs(src: &str) -> Vec<(u32, u32, u32, String)> {
        lex(src).diagnostics.into_iter().map(|d| (d.span.line, d.span.col, d.span.len, d.message)).collect()
    }

    #[test]
    fn simple_statement() {
        assert_eq!(kinds("var x = 1"), vec![Tok::Var, Tok::Ident("x".into()), Tok::Assign, Tok::Int(1), Tok::Newline, Tok::Eof]);
    }

    #[test]
    fn indent_and_dedent() {
        let k = kinds("if x:\n    a\nb\n");
        assert_eq!(
            k,
            vec![
                Tok::If,
                Tok::Ident("x".into()),
                Tok::Colon,
                Tok::Newline,
                Tok::Indent,
                Tok::Ident("a".into()),
                Tok::Newline,
                Tok::Dedent,
                Tok::Ident("b".into()),
                Tok::Newline,
                Tok::Eof
            ]
        );
    }

    #[test]
    fn dedent_multiple_levels() {
        let k = kinds("a:\n  b:\n    c:\n      d\ne\n");
        let dedents = k.iter().filter(|t| **t == Tok::Dedent).count();
        let indents = k.iter().filter(|t| **t == Tok::Indent).count();
        assert_eq!((indents, dedents), (3, 3));
        // The three dedents come right before `e`.
        let e = k.iter().position(|t| *t == Tok::Ident("e".into())).unwrap();
        assert!(k[e - 3..e].iter().all(|t| *t == Tok::Dedent));
    }

    #[test]
    fn dedents_at_eof_without_trailing_newline() {
        let k = kinds("a:\n  b:\n    c");
        assert_eq!(&k[k.len() - 4..], &[Tok::Newline, Tok::Dedent, Tok::Dedent, Tok::Eof]);
    }

    #[test]
    fn blank_and_comment_lines_are_invisible() {
        let k = kinds("a\n\n   # note\n    \n# x\nb # tail\n");
        assert_eq!(k, vec![Tok::Ident("a".into()), Tok::Newline, Tok::Ident("b".into()), Tok::Newline, Tok::Eof]);
    }

    #[test]
    fn brackets_span_lines() {
        let k = kinds("x = [1,\n  2,\n        3]\ny");
        assert!(!k.contains(&Tok::Indent));
        assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 2);
        let k = kinds("f(\n  a,\n  b\n)\n");
        assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 1);
    }

    #[test]
    fn comment_inside_brackets() {
        let k = kinds("x = (1 + # one\n 2)\n");
        assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 1);
        assert!(lex("x = (1 + # one\n 2)\n").diagnostics.is_empty());
    }

    #[test]
    fn numbers() {
        assert_eq!(
            kinds("1_000 0xFF 0b101 3.25 1e3 2.5e-2 0")[..7].to_vec(),
            vec![Tok::Int(1000), Tok::Int(255), Tok::Int(5), Tok::Float(3.25), Tok::Float(1000.0), Tok::Float(0.025), Tok::Int(0),]
        );
    }

    #[test]
    fn range_is_not_a_float() {
        assert_eq!(kinds("0..10")[..3].to_vec(), vec![Tok::Int(0), Tok::DotDot, Tok::Int(10)]);
    }

    #[test]
    fn int_out_of_range_has_position() {
        let e = errs("x = 99999999999999999999");
        assert_eq!(e, vec![(1, 5, 20, "integer literal is out of range".to_string())]);
        assert!(errs("x = 9223372036854775807").is_empty());
    }

    #[test]
    fn bad_numbers() {
        assert_eq!(errs("12abc")[0].3, "invalid number literal `12abc`");
        assert_eq!(errs("0b102")[0].3, "invalid digit `2` in binary literal");
        assert_eq!(errs("0x")[0].3, "expected digits in hexadecimal literal");
        assert_eq!(errs("1e999")[0].3, "float literal is out of range");
    }

    #[test]
    fn string_escapes() {
        let k = kinds(r#""a\n\t\\\"\'\r\0\u{41}\u{1F600}""#);
        assert_eq!(k[0], Tok::Str("a\n\t\\\"'\r\0A\u{1F600}".into()));
        assert_eq!(kinds("'it\\'s'")[0], Tok::Str("it's".into()));
    }

    #[test]
    fn triple_quoted_strings() {
        let k = kinds("\"\"\"a \"b\" ''\r\n  c\"\"\"");
        assert_eq!(k[0], Tok::Str("a \"b\" ''\n  c".into()));
        assert_eq!(kinds("''''''")[0], Tok::Str(String::new()));
        assert_eq!(kinds("\"\"")[0], Tok::Str(String::new()));
        assert_eq!(kinds("\"\"\"never closed\n")[0], Tok::Error);
    }

    #[test]
    fn string_errors() {
        let e = errs("x = \"abc\ny = 1");
        assert_eq!(e[0], (1, 5, 4, "unterminated string literal".to_string()));
        let e = errs(r#"x = "a\qb""#);
        assert_eq!(e[0], (1, 7, 2, "unknown escape sequence `\\q`".to_string()));
        assert!(errs(r#""\u{110000}""#)[0].3.contains("invalid unicode scalar"));
        assert!(errs(r#""\u41""#)[0].3.contains("expected `{`"));
    }

    #[test]
    fn unicode_columns_count_chars() {
        // `ç` is two bytes but one column.
        let l = lex("var çok = $");
        let d = &l.diagnostics[0];
        assert_eq!((d.span.line, d.span.col), (1, 11));
        let ident = &l.tokens[1];
        assert_eq!(ident.tok, Tok::Ident("çok".into()));
        assert_eq!((ident.span.col, ident.span.len), (5, 3));
        assert_eq!(ident.span.hi - ident.span.lo, 4);
    }

    #[test]
    fn turkish_identifiers() {
        assert_eq!(kinds("ığüşöç")[0], Tok::Ident("ığüşöç".into()));
    }

    #[test]
    fn operators_longest_match() {
        let k = kinds("a //= b ** c // d := e -> f .. g != h <= i >= j");
        let ops: Vec<Tok> = k.into_iter().filter(|t| !matches!(t, Tok::Ident(_))).collect();
        assert_eq!(
            ops[..9].to_vec(),
            vec![Tok::SlashSlashEq, Tok::StarStar, Tok::SlashSlash, Tok::ColonEq, Tok::Arrow, Tok::DotDot, Tok::NotEq, Tok::Le, Tok::Ge]
        );
    }

    #[test]
    fn keywords_and_reserved() {
        assert_eq!(
            kinds("true false null and or not is in")[..8].to_vec(),
            vec![Tok::True, Tok::False, Tok::Null, Tok::And, Tok::Or, Tok::Not, Tok::Is, Tok::In]
        );
        let l = lex("class Foo:\n    pass\n");
        assert!(l.diagnostics.is_empty());
        assert_eq!(l.tokens[0].tok, Tok::Class);
        assert_eq!(kinds("self")[0], Tok::Ident("self".into()));
        for w in ["fn", "await", "super", "yield", "lambda"] {
            assert_eq!(errs(w).len(), 1, "{w}");
        }
    }

    #[test]
    fn fstring_tokens() {
        let l = lex("x = f\"a{b}\"");
        assert!(l.diagnostics.is_empty(), "{:?}", l.diagnostics);
        assert_eq!(
            l.tokens.into_iter().map(|t| t.tok).collect::<Vec<_>>(),
            vec![
                Tok::Ident("x".into()),
                Tok::Assign,
                Tok::FStrStart,
                Tok::FStrText("a".into()),
                Tok::FStrExprStart,
                Tok::Ident("b".into()),
                Tok::FStrExprEnd,
                Tok::FStrEnd,
                Tok::Newline,
                Tok::Eof,
            ]
        );
        // A plain identifier `f` is fine.
        assert!(errs("f(1)").is_empty());
    }

    #[test]
    fn tab_indentation_is_an_error_but_lexing_continues() {
        let l = lex("if x:\n\ta\nb\n");
        assert_eq!(l.diagnostics.len(), 1);
        assert_eq!(l.diagnostics[0].message, "tabs are not allowed for indentation");
        assert_eq!((l.diagnostics[0].span.line, l.diagnostics[0].span.col), (2, 1));
        assert!(l.tokens.iter().any(|t| t.tok == Tok::Indent));
        assert!(l.tokens.iter().any(|t| t.tok == Tok::Dedent));
    }

    #[test]
    fn inconsistent_dedent() {
        let e = errs("a:\n    b\n  c\n");
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].0, e[0].1), (3, 1));
        assert_eq!(e[0].3, "unindent does not match any outer indentation level");
    }

    #[test]
    fn bracket_errors() {
        assert_eq!(errs("f(1, 2"), vec![(1, 2, 1, "unclosed `(`".to_string())]);
        assert_eq!(errs("a)")[0].3, "unmatched `)`");
        assert!(errs("(]")[0].3.starts_with("mismatched closing `]`"));
    }

    #[test]
    fn unexpected_characters() {
        let e = errs("a = 1 $ 2\nb = `x`");
        assert_eq!(e[0], (1, 7, 1, "unexpected character `$`".to_string()));
        assert_eq!(e[1].0, 2);
    }

    #[test]
    fn crlf_line_endings() {
        let k = kinds("a:\r\n    b\r\nc\r\n");
        assert_eq!(k.iter().filter(|t| **t == Tok::Newline).count(), 3);
        assert!(lex("a:\r\n    b\r\nc\r\n").diagnostics.is_empty());
    }

    #[test]
    fn never_panics_on_garbage() {
        for src in ["", "\n\n", "\"", "'\\", "0x", "  ", "(((", ")))", "\u{0}\u{1}", "a\\\nb", "1.", ".5", "é\"\\u{", "if:\n\t\n  \n x"] {
            let l = lex(src);
            assert_eq!(l.tokens.last().map(|t| &t.tok), Some(&Tok::Eof), "{src:?}");
        }
    }

    #[test]
    fn spans_are_byte_accurate() {
        let src = "var α = 'β'";
        let l = lex(src);
        for t in &l.tokens {
            if matches!(t.tok, Tok::Ident(_) | Tok::Str(_)) {
                assert!(src.is_char_boundary(t.span.lo as usize) && src.is_char_boundary(t.span.hi as usize));
            }
        }
        assert_eq!(&src[l.tokens[3].span.lo as usize..l.tokens[3].span.hi as usize], "'β'");
    }
}
