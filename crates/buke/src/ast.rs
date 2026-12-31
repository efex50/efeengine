//! The syntax tree. Every node has a [`Span`]; every expression and every identifier (declared
//! names, attribute names, keyword-argument names) carries an [`ExprId`] from one dense
//! counter (`0..Program::node_count`), so later passes keep their results in `Vec`s indexed by
//! id (see `check::Checked`).

use crate::diag::Span;
use efevm::Prim;

/// Dense node id. Index side tables with [`ExprId::idx`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub u32);

impl ExprId {
    pub fn idx(self) -> usize {
        crate::num::usize_of(self.0)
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
    /// `@script` classes found by [`crate::class::lower`] (empty until it ran).
    pub scripts: Vec<ScriptInfo>,
    /// `@component` classes found by [`crate::class::lower`]. They generate no code.
    pub components: Vec<ComponentInfo>,
    /// `@event` classes found by [`crate::class::lower`]. They generate no code.
    pub events: Vec<RecordInfo>,
    /// `@provide` functions found by [`crate::class::lower`] (mods only).
    pub provides: Vec<ProvideInfo>,
    /// Systems tagged by `@server_system`, `@client_system` or `@hybrid_system` in declaration
    /// order (found by [`crate::class::lower`]).
    pub systems: Vec<SystemInfo>,
}

/// Which runtime side executes a declared system (mirrors `efemod::systems::Side`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CompiledSide {
    /// Runs on server engines and on engines with no role.
    Server,
    /// Runs on client engines and on engines with no role.
    Client,
    /// Runs on every engine regardless of role.
    Hybrid,
}

impl CompiledSide {
    /// Parses a side decorator name without `@`.
    pub(crate) fn from_decorator(name: &str) -> Option<Self> {
        match name {
            "server_system" => Some(CompiledSide::Server),
            "client_system" => Some(CompiledSide::Client),
            "hybrid_system" => Some(CompiledSide::Hybrid),
            _ => None,
        }
    }

    /// Returns the source decorator name without `@`.
    pub const fn decorator_name(self) -> &'static str {
        match self {
            CompiledSide::Server => "server_system",
            CompiledSide::Client => "client_system",
            CompiledSide::Hybrid => "hybrid_system",
        }
    }
}

/// The scheduling kind of a declared system (mirrors `efemod::systems::SystemKind`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum CompiledSystemKind {
    /// A decorated free function exported with signature `(f32) -> ()`.
    Frame,
    /// A decorated `@script` class exported with signature `(i64, f32, i64) -> i64`.
    Entity,
}

/// A system declared by `@server_system`, `@client_system` or `@hybrid_system`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemInfo {
    /// Name of the exported wrapper function (same as the source function or `@script` class).
    pub export: String,
    pub kind: CompiledSystemKind,
    pub side: CompiledSide,
    /// Span of the side decorator.
    pub decorator_span: Span,
    /// Span of the function or class name.
    pub span: Span,
}

/// The first `return <value>` directly inside `b` (does not descend into nested functions).
#[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
pub(crate) fn value_return(b: &Block) -> Option<Span> {
    b.stmts.iter().find_map(|s| match &s.kind {
        StmtKind::Return(Some(e)) => Some(e.span),
        StmtKind::If { arms, else_body } => {
            arms.iter().find_map(|(_, b)| value_return(b)).or_else(|| else_body.as_ref().and_then(value_return))
        }
        StmtKind::While { body, .. } | StmtKind::ForRange { body, .. } | StmtKind::ForIn { body, .. } => value_return(body),
        StmtKind::Match { arms, .. } => arms.iter().find_map(|a| value_return(&a.body)),
        _ => None,
    })
}

/// A type that can cross modules in the signature of a `@provide` function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AbiTy {
    I64,
    I32,
    /// Lowered like `i32`; the value is zero-extended.
    U32,
    F64,
    F32,
    Bool,
    Entity,
    /// `(ptr, len)` UTF-8 string.
    Str,
    /// `(ptr, len)` mutable byte buffer.
    Bytes,
    /// Named struct (`&Name`).
    Struct(String),
    /// Vector (`2..=4`) carried on the wire as `BukeVec2`/`BukeVec3`/`BukeVec4`.
    Vec(u8),
}

impl AbiTy {
    /// Reserved prefix for generated output-buffer parameters.
    pub const OUT_PREFIX: &'static str = "__buke_out_";
    /// Generated hidden parameter carrying a `str` result buffer (`bytes -> i64`).
    pub const OUT_STR: &'static str = "__buke_out_str";
    /// Generated hidden parameter carrying a `bytes` result buffer (`bytes -> i64`).
    pub const OUT_BYTES: &'static str = "__buke_out_bytes";
    /// Generated hidden parameter carrying a struct or wire-vector result buffer (`&T -> ()`).
    pub const OUT_STRUCT: &'static str = "__buke_out_struct";

    /// The type as efevm's interface spells it (`u32` crosses as `i32`).
    pub fn api(&self) -> efevm::ApiType {
        use efevm::ApiType;
        match self {
            AbiTy::I64 => ApiType::I64,
            AbiTy::I32 | AbiTy::U32 => ApiType::I32,
            AbiTy::F64 => ApiType::F64,
            AbiTy::F32 => ApiType::F32,
            AbiTy::Bool => ApiType::Bool,
            AbiTy::Entity => ApiType::Entity,
            AbiTy::Str => ApiType::Str,
            AbiTy::Bytes => ApiType::Bytes,
            AbiTy::Struct(name) => ApiType::Struct(name.clone()),
            AbiTy::Vec(n) => ApiType::Struct(format!("BukeVec{n}")),
        }
    }

    /// True if returning this type uses a generated trailing `__buke_out_*` parameter.
    pub fn is_out_ret(&self) -> bool {
        matches!(self, AbiTy::Str | AbiTy::Bytes | AbiTy::Struct(_) | AbiTy::Vec(_))
    }

    /// Physical trailing output parameter `(name, type)` when `self.is_out_ret()`.
    pub fn out_param(&self) -> Option<efevm::Param> {
        match self {
            AbiTy::Str => Some(efevm::Param::new(Self::OUT_STR, efevm::ApiType::Bytes)),
            AbiTy::Bytes => Some(efevm::Param::new(Self::OUT_BYTES, efevm::ApiType::Bytes)),
            AbiTy::Struct(_) | AbiTy::Vec(_) => Some(efevm::Param::new(Self::OUT_STRUCT, self.api())),
            AbiTy::I64 | AbiTy::I32 | AbiTy::U32 | AbiTy::F64 | AbiTy::F32 | AbiTy::Bool | AbiTy::Entity => None,
        }
    }
}

/// A `@provide` function. The function itself stays an ordinary function of the same name; the
/// code generator adds the wrapper with the typed signature.
#[derive(Clone, Debug, PartialEq)]
pub struct ProvideInfo {
    pub name: String,
    pub params: Vec<(String, AbiTy)>,
    /// `None`: no result.
    pub ret: Option<AbiTy>,
    /// The docstring, or a generated one; never blank.
    pub doc: String,
    /// The span of the function name.
    pub span: Span,
}

/// The data of a `@component` or `@event` class: a name and typed fields.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordInfo {
    /// The class name.
    pub name: String,
    /// The struct the name stands for in code: `mod:<id>/<Name>` for a component, `<Name>`
    /// for an event.
    pub struct_name: String,
    pub doc: Option<String>,
    pub fields: Vec<RecordField>,
    /// The span of the class name.
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecordField {
    pub name: String,
    pub prim: Prim,
    /// 1, or 2..=4 for `Vec2`/`Vec3`/`Vec4`.
    pub count: u32,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentInfo {
    pub record: RecordInfo,
    pub tracked: bool,
}

/// A lowered `@script` class: the names of the generated functions (see `class.rs`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScriptInfo {
    /// The class name; also the name of the exported entry function.
    pub class: String,
    /// `Class$$new() -> List`: creates the instance (field initializers).
    pub new_fn: String,
    /// `Class$ready(self, entity)`, if the class defines `ready`.
    pub ready_fn: Option<String>,
    /// `Class$update(self, entity, dt)`, if the class defines `update`.
    pub update_fn: Option<String>,
    pub span: Span,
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
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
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
            AssignOp::BitAnd => Some(BinOp::BitAnd),
            AssignOp::BitOr => Some(BinOp::BitOr),
            AssignOp::BitXor => Some(BinOp::BitXor),
            AssignOp::Shl => Some(BinOp::Shl),
            AssignOp::Shr => Some(BinOp::Shr),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StmtKind {
    /// `var x`, `var x: T`, `var x = e`, `var x: T = e`, `var x := e` (`infer`).
    Var {
        name: Ident,
        ty: Option<TypeExpr>,
        init: Option<Expr>,
        infer: bool,
    },
    /// `const X = e`, `const X: T = e`, `const X := e`.
    Const {
        name: Ident,
        ty: Option<TypeExpr>,
        init: Expr,
        infer: bool,
    },
    /// `target = e` / `target op= e`. The target is a `Name` or an `Index` expression.
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
    },
    Return(Option<Expr>),
    /// `await time.sleep(seconds)`, `await next_frame()` or `await time.next_frame()`.
    Await(Expr),
    Break,
    Continue,
    Pass,
    Expr(Expr),
    /// `import a.b.c [as x]`.
    Import {
        path: Vec<Ident>,
        alias: Option<Ident>,
    },
    /// `from a.b import x [as y], ...`.
    FromImport {
        path: Vec<Ident>,
        items: Vec<ImportItem>,
    },
    Func(FuncDecl),
    /// `[@decorator]* class Name:` (removed by [`crate::class::lower`] before checking).
    Class(ClassDecl),
    /// `if`/`elif` arms in order, then the optional `else`.
    If {
        arms: Vec<(Expr, Block)>,
        else_body: Option<Block>,
    },
    While {
        cond: Expr,
        body: Block,
    },
    /// `for v in start..end:` (integer range, end exclusive).
    ForRange {
        var: Ident,
        start: Expr,
        end: Expr,
        body: Block,
    },
    /// `for v in iterable:` (list elements, dict keys, string characters), or
    /// `for k, v in dict:` (`var2` is the value variable).
    ForIn {
        var: Ident,
        var2: Option<Ident>,
        iter: Expr,
        body: Block,
    },
    Match {
        scrutinee: Expr,
        arms: Vec<MatchArm>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImportItem {
    pub name: Ident,
    pub alias: Option<Ident>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FuncDecl {
    /// `@name` lines above the `func` (`@provide`, `@server_system`, `@client_system`, `@hybrid_system`).
    pub decorators: Vec<Decorator>,
    pub name: Ident,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
}

/// `@name` or `@name(args)`.
#[derive(Clone, Debug, PartialEq)]
pub struct Decorator {
    pub name: Ident,
    /// `None` without parentheses.
    pub args: Option<Vec<Arg>>,
    /// The span of the name.
    pub span: Span,
}

/// `@script class Player:` and friends, and plain `class A:` / `class A(B):`.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassDecl {
    pub name: Ident,
    /// Optional base class in `class A(B):`.
    pub base: Option<Ident>,
    /// The decorators in source order (`script`, `component`, `event`, `provide`, `server_system`, `client_system`, `hybrid_system`).
    pub decorators: Vec<Decorator>,
    /// The docstring (a string literal statement first in the body).
    pub doc: Option<String>,
    pub fields: Vec<ClassField>,
    /// Methods have an implicit `self` (it is not in `params`).
    pub methods: Vec<FuncDecl>,
    pub span: Span,
}

/// `var name[: T][ := / = init]` or `name: T [= init]` in a class body.
#[derive(Clone, Debug, PartialEq)]
pub struct ClassField {
    pub name: Ident,
    pub ty: Option<TypeExpr>,
    pub init: Option<Expr>,
    /// `var x := e`.
    pub infer: bool,
    /// Declared with the `var` keyword.
    pub has_var: bool,
    pub span: Span,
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
    Bytes,
    Entity,
    Vec2,
    Vec3,
    Vec4,
    Any,
    /// An engine struct or component by name (`Transform`); the checker resolves it.
    Named(String),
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
    BitNot,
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
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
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
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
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

/// Conversion applied to an f-string expression before formatting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FStrConv {
    None,
    /// `!r`: convert via `repr`.
    Repr,
}

/// One piece of an f-string literal.
#[derive(Clone, Debug, PartialEq)]
pub enum FStrPart {
    Lit(String),
    Expr { expr: Expr, conv: FStrConv, spec: Option<String>, spec_span: Span },
}

/// An anonymous closure expression: `fn(params) [-> T]: expr | stmt | suite`.
#[derive(Clone, Debug, PartialEq)]
pub struct FnExpr {
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Block,
    /// True when the inline body is an expression (`fn(x): x + 1`), returning its value implicitly.
    pub expr_body: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    FStr(Vec<FStrPart>),
    Bool(bool),
    Null,
    Name(String),
    List(Vec<Expr>),
    Dict(Vec<(Expr, Expr)>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Arg>,
    },
    Index(Box<Expr>, Box<Expr>),
    Attr(Box<Expr>, Ident),
    /// `super`, only valid as the receiver of `super.method(...)` inside a class method.
    Super,
    /// `fn(params) [-> T]: expr | stmt | suite`.
    Fn(Box<FnExpr>),
    /// `value is T` / `value is not T` (`is null` stays `Binary(BinOp::Is | IsNot, .., Null)`).
    TypeTest {
        value: Box<Expr>,
        target: TypeExpr,
        negated: bool,
    },
    /// A construct the parser already reported (an invalid token, a missing operand).
    Error,
}
