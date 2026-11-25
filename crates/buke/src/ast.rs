//! The syntax tree. Every node has a [`Span`]; every expression and every identifier (declared
//! names, attribute names, keyword-argument names) carries an [`ExprId`] from one dense
//! counter (`0..Program::node_count`), so later passes keep their results in `Vec`s indexed by
//! id (see `check::Checked`).

use crate::diag::Span;

/// Dense node id. Index side tables with [`ExprId::idx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub u32);

impl ExprId {
    pub fn idx(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub id: ExprId,
    pub name: String,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub stmts: Vec<Stmt>,
    /// Ids are `0..node_count`.
    pub node_count: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stmt {
    pub span: Span,
    pub kind: StmtKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
}

impl AssignOp {
    /// The binary operator of a compound assignment (`None` for plain `=`).
    pub fn binop(self) -> Option<BinOp> {
        match self {
            AssignOp::Set => None,
            AssignOp::Add => Some(BinOp::Add),
            AssignOp::Sub => Some(BinOp::Sub),
            AssignOp::Mul => Some(BinOp::Mul),
            AssignOp::Div => Some(BinOp::Div),
            AssignOp::FloorDiv => Some(BinOp::FloorDiv),
            AssignOp::Mod => Some(BinOp::Mod),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// `var x`, `var x: T`, `var x = e`, `var x: T = e`, `var x := e` (`infer`).
    Var { name: Ident, ty: Option<TypeExpr>, init: Option<Expr>, infer: bool },
    /// `const X = e`, `const X: T = e`, `const X := e`.
    Const { name: Ident, ty: Option<TypeExpr>, init: Expr, infer: bool },
    /// `target = e` / `target op= e`. The target is a `Name` or an `Index` expression.
    Assign { target: Expr, op: AssignOp, value: Expr },
    Return(Option<Expr>),
    Break,
    Continue,
    Pass,
    Expr(Expr),
    /// `import a.b.c [as x]`.
    Import { path: Vec<Ident>, alias: Option<Ident> },
    /// `from a.b import x [as y], ...`.
    FromImport { path: Vec<Ident>, items: Vec<ImportItem> },
    Func(FuncDecl),
    /// `if`/`elif` arms in order, then the optional `else`.
    If { arms: Vec<(Expr, Block)>, else_body: Option<Block> },
    While { cond: Expr, body: Block },
    /// `for v in start..end:` (integer range, end exclusive).
    ForRange { var: Ident, start: Expr, end: Expr, body: Block },
    /// `for v in iterable:` (list elements, dict keys, string characters), or
    /// `for k, v in dict:` (`var2` is the value variable).
    ForIn { var: Ident, var2: Option<Ident>, iter: Expr, body: Block },
    Match { scrutinee: Expr, arms: Vec<MatchArm> },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportItem {
    pub name: Ident,
    pub alias: Option<Ident>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FuncDecl {
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub default: Option<Expr>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MatchArm {
    pub patterns: Vec<Pattern>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pattern {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PatKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    /// `_`
    Wildcard,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeKind {
    Int,
    Float,
    Bool,
    Str,
    Entity,
    Vec2,
    Any,
    /// `List` (None) or `List[T]`.
    List(Option<Box<TypeExpr>>),
    /// `Dict` (None) or `Dict[K, V]`.
    Dict(Option<Box<(TypeExpr, TypeExpr)>>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Pos,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    FloorDiv,
    Mod,
    Pow,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    NotIn,
    Is,
    IsNot,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::FloorDiv => "//",
            BinOp::Mod => "%",
            BinOp::Pow => "**",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::In => "in",
            BinOp::NotIn => "not in",
            BinOp::Is => "is",
            BinOp::IsNot => "is not",
            BinOp::And => "and",
            BinOp::Or => "or",
        }
    }

    pub fn is_comparison(self) -> bool {
        matches!(self, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Arg {
    /// `name=value` keyword argument.
    pub name: Option<Ident>,
    pub value: Expr,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,
    Name(String),
    List(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call { callee: Box<Expr>, args: Vec<Arg> },
    Index(Box<Expr>, Box<Expr>),
    Attr(Box<Expr>, Ident),
    /// A construct the parser already reported (an invalid token, a missing operand).
    Error,
}
