use crate::ast::{BinOp, Expr, ExprKind, UNARY_PREC, UnOp};
use crate::error::{CalcError, CalcErrorKind, Span};
use crate::lexer::{Lexer, Token, TokenIter, TokenKind, TokenSource};

/// Nesting of brackets, calls, prefix operators and right operands (bounds the parser's recursion).
const MAX_DEPTH: u32 = 200;
/// Height of the tree. A chain such as `a + b + c` or `a.b.c` nests without recursion in the
/// parser, but everything that walks or drops the [`Expr`] recurses once per level.
const MAX_HEIGHT: u32 = 1000;

/// Parses a whole string (lexes with the built-in lexer, rejects trailing tokens).
pub fn parse(src: &str) -> Result<Expr, CalcError> {
    let mut lx = Lexer::new(src);
    let mut p = Parser::new(&mut lx);
    let e = p.parse_expr()?;
    p.finish()?;
    Ok(e)
}

/// Parses a whole token slice (e.g. produced by an external lexer).
pub fn parse_tokens(tokens: &[Token]) -> Result<Expr, CalcError> {
    let mut src = TokenIter(tokens.iter().cloned());
    let mut p = Parser::new(&mut src);
    let e = p.parse_expr()?;
    p.finish()?;
    Ok(e)
}

/// Pratt parser over any [`TokenSource`]. Use [`Parser::parse_expr`] to parse one expression
/// and stop at the first token that cannot continue it (see [`Parser::peek`]), or
/// [`Parser::finish`] to require end of input.
pub struct Parser<'s> {
    src: &'s mut dyn TokenSource,
    #[expect(clippy::option_option, reason = "not peeked yet, or peeked: the end of input or a token")]
    peeked: Option<Option<Token>>,
    last_end: usize,
    depth: u32,
    /// Height of the expression parsed last. Kept here and not returned beside the node, so
    /// that the frames of the recursive functions stay small.
    height: u32,
}

#[expect(clippy::wildcard_enum_match_arm, reason = "every other token ends the expression")]
fn bin_op(k: &TokenKind) -> Option<BinOp> {
    use TokenKind as T;
    Some(match k {
        T::Plus => BinOp::Add,
        T::Minus => BinOp::Sub,
        T::Star => BinOp::Mul,
        T::Slash => BinOp::Div,
        T::Percent => BinOp::Rem,
        T::Shl => BinOp::Shl,
        T::Shr => BinOp::Shr,
        T::Amp => BinOp::BitAnd,
        T::Pipe => BinOp::BitOr,
        T::Caret => BinOp::BitXor,
        T::EqEq => BinOp::Eq,
        T::NotEq => BinOp::Ne,
        T::Lt => BinOp::Lt,
        T::Le => BinOp::Le,
        T::Gt => BinOp::Gt,
        T::Ge => BinOp::Ge,
        T::AndAnd => BinOp::And,
        T::OrOr => BinOp::Or,
        _ => return None,
    })
}

// The nodes are built outside the recursive functions, which keeps their frames small: at
// `MAX_DEPTH` calls a debug build fits a 2 MiB thread.

fn binary(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    let span = lhs.span.to(rhs.span);
    Expr::new(ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)), span)
}

fn unary(op: UnOp, operand: Expr, start: Span) -> Expr {
    let span = start.to(operand.span);
    Expr::new(ExprKind::Unary(op, Box::new(operand)), span)
}

fn paren(inner: Expr, span: Span) -> Expr {
    Expr::new(ExprKind::Paren(Box::new(inner)), span)
}

fn field(base: Expr, name: String, end: Span) -> Expr {
    let span = base.span.to(end);
    Expr::new(ExprKind::Field(Box::new(base), name), span)
}

fn call(name: String, args: Vec<Expr>, span: Span) -> Expr {
    Expr::new(ExprKind::Call(name, args), span)
}

impl<'s> Parser<'s> {
    pub fn new(src: &'s mut dyn TokenSource) -> Parser<'s> {
        Parser { src, peeked: None, last_end: 0, depth: 0, height: 0 }
    }

    /// Next token without consuming it.
    pub fn peek(&mut self) -> Result<Option<Token>, CalcError> {
        let next = match self.peeked.take() {
            Some(t) => t,
            None => self.src.next_token()?,
        };
        Ok(self.peeked.insert(next).clone())
    }

    fn bump(&mut self) -> Result<Option<Token>, CalcError> {
        let t = match self.peeked.take() {
            Some(t) => t,
            None => self.src.next_token()?,
        };
        if let Some(t) = &t {
            self.last_end = t.span.end;
        }
        Ok(t)
    }

    fn end_error(&self) -> CalcError {
        CalcError::new(CalcErrorKind::UnexpectedEnd, Span::new(self.last_end, self.last_end))
    }

    fn unexpected(t: &Token) -> CalcError {
        CalcError::new(CalcErrorKind::UnexpectedToken(t.kind.describe()), t.span)
    }

    /// Errors if any token remains.
    pub fn finish(&mut self) -> Result<(), CalcError> {
        match self.peek()? {
            Some(t) => Err(Self::unexpected(&t)),
            None => Ok(()),
        }
    }

    pub fn parse_expr(&mut self) -> Result<Expr, CalcError> {
        self.expr_bp(0)
    }

    /// Records that the node being built sits above children of height `below`.
    fn set_height_above(&mut self, below: u32, span: Span) -> Result<(), CalcError> {
        self.height = below.saturating_add(1);
        if self.height > MAX_HEIGHT { Err(CalcError::new(CalcErrorKind::TooDeep, span)) } else { Ok(()) }
    }

    fn expr_bp(&mut self, min_bp: u8) -> Result<Expr, CalcError> {
        self.depth = self.depth.saturating_add(1);
        if self.depth > MAX_DEPTH {
            let span = self.peek()?.map_or(Span::new(self.last_end, self.last_end), |t| t.span);
            return Err(CalcError::new(CalcErrorKind::TooDeep, span));
        }
        let r = self.expr_bp_inner(min_bp);
        self.depth = self.depth.saturating_sub(1);
        r
    }

    fn expr_bp_inner(&mut self, min_bp: u8) -> Result<Expr, CalcError> {
        let mut lhs = self.prefix()?;
        while let Some(tok) = self.peek()? {
            let Some(op) = bin_op(&tok.kind) else { break };
            let lbp = op.precedence();
            if lbp < min_bp {
                break;
            }
            self.bump()?;
            let left = self.height;
            let rhs = self.expr_bp(lbp.saturating_add(1))?;
            self.set_height_above(left.max(self.height), tok.span)?;
            lhs = binary(op, lhs, rhs);
        }
        Ok(lhs)
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "any other token is a syntax error")]
    fn prefix(&mut self) -> Result<Expr, CalcError> {
        let Some(tok) = self.bump()? else { return Err(self.end_error()) };
        let leaf = match tok.kind {
            TokenKind::Int(n) => ExprKind::Int(n),
            TokenKind::Float(x) => ExprKind::Float(x),
            TokenKind::Ident(ref s) if s == "true" => ExprKind::Bool(true),
            TokenKind::Ident(ref s) if s == "false" => ExprKind::Bool(false),
            TokenKind::Ident(s) => ExprKind::Var(s),
            TokenKind::LParen => {
                let inner = self.expr_bp(0)?;
                let span = self.close_paren(tok.span)?;
                self.set_height_above(self.height, tok.span)?;
                return self.postfix(paren(inner, span));
            }
            TokenKind::Minus | TokenKind::Bang | TokenKind::Tilde => {
                let op = match tok.kind {
                    TokenKind::Minus => UnOp::Neg,
                    TokenKind::Bang => UnOp::Not,
                    _ => UnOp::BitNot,
                };
                let operand = self.expr_bp(UNARY_PREC)?;
                self.set_height_above(self.height, tok.span)?;
                return Ok(unary(op, operand, tok.span));
            }
            _ => return Err(Self::unexpected(&tok)),
        };
        self.height = 1;
        self.postfix(Expr::new(leaf, tok.span))
    }

    /// The `)` that matches the `(` at `open`.
    fn close_paren(&mut self, open: Span) -> Result<Span, CalcError> {
        match self.bump()? {
            Some(Token { kind: TokenKind::RParen, span }) => Ok(open.to(span)),
            None => Err(CalcError::new(CalcErrorKind::UnclosedBracket, open)),
            Some(t) => Err(Self::unexpected(&t)),
        }
    }

    /// The name after a `.`.
    fn field_name(&mut self) -> Result<(String, Span), CalcError> {
        match self.bump()? {
            Some(Token { kind: TokenKind::Ident(name), span }) => Ok((name, span)),
            Some(t) => Err(Self::unexpected(&t)),
            None => Err(self.end_error()),
        }
    }

    /// `None` after a `,`, the span of the `)` at the end of the call.
    fn after_argument(&mut self, open: Span) -> Result<Option<Span>, CalcError> {
        match self.bump()? {
            Some(Token { kind: TokenKind::Comma, .. }) => Ok(None),
            Some(Token { kind: TokenKind::RParen, span }) => Ok(Some(span)),
            None => Err(CalcError::new(CalcErrorKind::UnclosedBracket, open)),
            Some(t) => Err(Self::unexpected(&t)),
        }
    }

    /// `.field` and `name(args)` suffixes.
    fn postfix(&mut self, mut e: Expr) -> Result<Expr, CalcError> {
        loop {
            let Some(tok) = self.peek()? else { return Ok(e) };
            match (&tok.kind, &e.kind) {
                (TokenKind::Dot, _) => {
                    self.bump()?;
                    let (name, end) = self.field_name()?;
                    self.set_height_above(self.height, tok.span)?;
                    e = field(e, name, end);
                }
                (TokenKind::LParen, ExprKind::Var(name)) => {
                    let name = name.clone();
                    self.bump()?;
                    let (args, close) = self.arguments(tok.span)?;
                    self.set_height_above(self.height, tok.span)?;
                    e = call(name, args, e.span.to(close));
                }
                _ => return Ok(e),
            }
        }
    }

    /// The arguments after `(` and the span of the `)`; leaves the height of the tallest one.
    fn arguments(&mut self, open: Span) -> Result<(Vec<Expr>, Span), CalcError> {
        let mut args = Vec::new();
        let mut height = 0;
        self.height = 0;
        if let Some(Token { kind: TokenKind::RParen, span }) = self.peek()? {
            self.bump()?;
            return Ok((args, span));
        }
        loop {
            args.push(self.expr_bp(0)?);
            height = height.max(self.height);
            if let Some(close) = self.after_argument(open)? {
                self.height = height;
                return Ok((args, close));
            }
        }
    }
}
