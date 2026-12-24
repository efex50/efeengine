//! Name resolution and the gradual type checker.
//!
//! [`check_program`] takes a parsed [`Program`] and produces a [`Checked`]: the program plus
//! side tables a code generator can walk without re-resolving anything:
//!
//! * `types[id]`: the static [`Type`] of every expression (and of every declared identifier:
//!   the variable's type),
//! * `symbols[id]`: what a name refers to ([`Symbol`]), on `Name` expressions, assignment
//!   targets, declared identifiers and the callee of a call,
//! * `consts[id]`: the compile-time value of expressions that fold to a constant,
//! * `calls[call id]`: for calls to user functions, where each parameter's value comes from
//!   ([`ArgSource`]: an argument or a default).
//!
//! # Typing rules (gradual)
//!
//! `Any` (untyped variables and parameters, results of dynamic operations) is consistent with
//! every type: assigning `Any` to a static type is allowed and the code generator inserts a
//! checked unbox; assigning anything but a `Vec2` to `Any` boxes. `int` converts to `float`
//! implicitly (also in arguments, returns and initialisers); nothing else converts. `List[T]` and
//! `Dict[K, V]` are invariant in their element types, except that `Any` elements match anything.
//!
//! Two documented B1 simplifications: `int ** int` is `int` only when the exponent is a
//! non-negative constant (a negative constant gives `float`, a non-constant exponent gives
//! `Any`), and `and`/`or` yield `bool` for two `bool`s and `Any` otherwise.

use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use crate::structs::{self, FieldKind, PRELUDE_NAMESPACES};
use efevm::{ApiIndex, ApiType};
use std::collections::{HashMap, HashSet};
use std::fmt;

// =========================================================================================
// Public data model
// =========================================================================================

/// A static type. `Void` only appears as the type of a call that returns nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum Type {
    Any,
    Null,
    Void,
    Int,
    Float,
    Bool,
    Str,
    Entity,
    Vec2,
    /// `Vec3` (3) or `Vec4` (4): an `f32` array field of an engine struct.
    VecN(u8),
    /// An engine struct or component by name (a value type: SROA'd into raw registers).
    Struct(String),
    /// A struct that may be absent (the result of `world.get`): the registers plus a hidden
    /// "present" flag.
    OptStruct(String),
    List(Box<Type>),
    Dict(Box<Type>, Box<Type>),
}

impl Type {
    pub fn is_numeric(&self) -> bool {
        matches!(self, Type::Int | Type::Float)
    }

    /// Value types that live only in typed locals (raw registers): `Vec2`, `Vec3`/`Vec4`,
    /// structs and optional structs.
    pub fn is_value(&self) -> bool {
        matches!(self, Type::Vec2 | Type::VecN(_) | Type::Struct(_) | Type::OptStruct(_))
    }

    /// Strings, lists and dicts: an `Any`-class register holding a heap handle.
    pub fn is_handle(&self) -> bool {
        matches!(self, Type::Str | Type::List(_) | Type::Dict(..))
    }
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Type::Any => f.write_str("Any"),
            Type::Null => f.write_str("null"),
            Type::Void => f.write_str("no value"),
            Type::Int => f.write_str("int"),
            Type::Float => f.write_str("float"),
            Type::Bool => f.write_str("bool"),
            Type::Str => f.write_str("str"),
            Type::Entity => f.write_str("Entity"),
            Type::Vec2 => f.write_str("Vec2"),
            Type::VecN(n) => write!(f, "Vec{n}"),
            Type::Struct(n) => f.write_str(n),
            Type::OptStruct(n) => write!(f, "{n}?"),
            Type::List(t) if **t == Type::Any => f.write_str("List"),
            Type::List(t) => write!(f, "List[{t}]"),
            Type::Dict(k, v) if **k == Type::Any && **v == Type::Any => f.write_str("Dict"),
            Type::Dict(k, v) => write!(f, "Dict[{k}, {v}]"),
        }
    }
}

/// A compile-time value.
#[derive(Clone, Debug, PartialEq)]
pub enum ConstValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl ConstValue {
    pub fn ty(&self) -> Type {
        match self {
            ConstValue::Null => Type::Null,
            ConstValue::Bool(_) => Type::Bool,
            ConstValue::Int(_) => Type::Int,
            ConstValue::Float(_) => Type::Float,
            ConstValue::Str(_) => Type::Str,
        }
    }

    pub fn truthy(&self) -> bool {
        match self {
            ConstValue::Null => false,
            ConstValue::Bool(b) => *b,
            ConstValue::Int(i) => *i != 0,
            ConstValue::Float(f) => *f != 0.0,
            ConstValue::Str(s) => !s.is_empty(),
        }
    }
}

/// Built-in functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Builtin {
    Print,
    Repr,
    Str,
    Int,
    Float,
    Len,
    TypeOf,
    Max,
    Min,
    Abs,
    /// `gc_collect()`: asks for a garbage collection (trusted modules and the REPL only).
    GcCollect,
    /// The `Vec2(x, y)` constructor.
    Vec2,
    /// The `Vec3(x, y, z)` constructor.
    Vec3,
    /// The `Vec4(x, y, z, w)` constructor.
    Vec4,
}

impl Builtin {
    pub fn name(self) -> &'static str {
        match self {
            Builtin::Print => "print",
            Builtin::Repr => "repr",
            Builtin::Str => "str",
            Builtin::Int => "int",
            Builtin::Float => "float",
            Builtin::Len => "len",
            Builtin::TypeOf => "type_of",
            Builtin::Max => "max",
            Builtin::Min => "min",
            Builtin::Abs => "abs",
            Builtin::GcCollect => "gc_collect",
            Builtin::Vec2 => "Vec2",
            Builtin::Vec3 => "Vec3",
            Builtin::Vec4 => "Vec4",
        }
    }

    fn by_name(n: &str) -> Option<Builtin> {
        Some(match n {
            "print" => Builtin::Print,
            "repr" => Builtin::Repr,
            "str" => Builtin::Str,
            "int" => Builtin::Int,
            "float" => Builtin::Float,
            "len" => Builtin::Len,
            "type_of" | "typeof" => Builtin::TypeOf,
            "max" => Builtin::Max,
            "min" => Builtin::Min,
            "abs" => Builtin::Abs,
            "gc_collect" => Builtin::GcCollect,
            "Vec2" => Builtin::Vec2,
            "Vec3" => Builtin::Vec3,
            "Vec4" => Builtin::Vec4,
            _ => return None,
        })
    }
}

/// Built-in methods (the callee of the call is an `Attr` expression whose symbol is
/// `Symbol::Method`; the receiver is the `Attr`'s object, its static type is in `types`).
/// On an `Any` receiver the same kinds are used (`Len` for `len`), and the lowering goes
/// through the `Any`-taking `buke.*` functions, which trap on a wrong kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    ListPush,
    /// `pop()` (last element) and `pop(i)`.
    ListPop,
    /// `remove(x)`: removes the first element equal to `x` (traps if there is none).
    ListRemove,
    ListLen,
    /// `copy()`: a new list with the same elements.
    ListCopy,
    /// `is_empty()` on a list, dict or string.
    IsEmpty,
    /// `keys()`: a new list of the keys in insertion order.
    DictKeys,
    DictGet,
    DictHas,
    DictRemove,
    DictLen,
    StrLen,
    /// `len()` on an `Any` receiver.
    Len,
    Vec2Length,
    /// `normalized()`: zero-safe (the zero vector stays zero).
    Vec2Normalized,
    /// `dot(v)`.
    Vec2Dot,
}

/// What a name refers to.
#[derive(Clone, Debug, PartialEq)]
pub enum Symbol {
    /// A slot of the enclosing function's `locals` (or of `Checked::top_locals` in top-level code).
    Local(u32),
    /// Index into `Checked::globals` (file mode only).
    Global(u32),
    /// Index into `Checked::funcs`. Only on the declaring identifier in session mode and on uses in file mode.
    Func(u32),
    Builtin(Builtin),
    /// An engine function reached by `import`/`from ... import` alias or the full `engine.ns.fn` path.
    /// Set on the callee expression (the whole `Name` or `Attr` chain; do not walk into it).
    EngineFn {
        namespace: String,
        name: String,
    },
    /// A REPL session name, looked up late by name at run time (variables and functions).
    Session(String),
    /// A namespace alias; only on parts of an engine call path.
    Namespace(String),
    /// A folded constant (`const X = 1` used as `X`).
    Const(ConstValue),
    Method(Method),
    /// An engine struct type name (`Transform`): a constructor when called, a type argument of
    /// the binder calls (`world.get(e, Transform)`).
    StructType(String),
}

/// Where the value of a parameter comes from in a call to a user function.
#[derive(Clone, Debug, PartialEq)]
pub enum ArgSource {
    /// The call's `n`-th argument (index into the `args` of the call expression).
    Arg(usize),
    /// The parameter's default value.
    Default(ConstValue),
}

#[derive(Clone, Debug, PartialEq)]
pub struct LocalInfo {
    pub name: String,
    pub ty: Type,
    pub span: Span,
    pub is_param: bool,
    pub mutable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Type,
    pub default: Option<ConstValue>,
    pub span: Span,
}

/// A user function. Parameters are locals `0..params.len()` in order.
#[derive(Clone, Debug, PartialEq)]
pub struct FuncInfo {
    pub name: String,
    /// Id of the name identifier in the `FuncDecl`.
    pub decl: ExprId,
    pub span: Span,
    /// Index into `Checked::program.stmts` of the `StmtKind::Func`.
    pub stmt: usize,
    pub params: Vec<ParamInfo>,
    /// The declared return type, `Any` when none is declared (the function may then return any
    /// value or fall off the end, which returns null).
    pub ret: Type,
    pub ret_declared: bool,
    pub locals: Vec<LocalInfo>,
}

/// A module-level variable (file mode): initialised by the top-level statement `stmt` in
/// source order; a `var` without initialiser starts as the type's zero value (0, 0.0, false,
/// null for `Any`, empty string/list/dict are null handles: codegen decides).
#[derive(Clone, Debug, PartialEq)]
pub struct GlobalInfo {
    pub name: String,
    pub ty: Type,
    pub decl: ExprId,
    pub span: Span,
    pub mutable: bool,
    pub stmt: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SessionDefKind {
    Var,
    Func { min_args: usize, max_args: usize },
}

/// A name an input defined in session mode.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionDef {
    pub name: String,
    pub kind: SessionDefKind,
}

/// A user function known to the REPL session: how many arguments it takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionFunc {
    pub min_args: usize,
    pub max_args: usize,
}

/// Names defined by earlier REPL inputs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionEnv {
    pub vars: HashSet<String>,
    pub funcs: HashMap<String, SessionFunc>,
}

impl SessionEnv {
    pub fn new() -> SessionEnv {
        SessionEnv::default()
    }

    /// Records the names a checked input defined (a later definition replaces an earlier one,
    /// also across kinds).
    pub fn apply(&mut self, defs: &[SessionDef]) {
        for d in defs {
            match &d.kind {
                SessionDefKind::Var => {
                    self.funcs.remove(&d.name);
                    self.vars.insert(d.name.clone());
                }
                SessionDefKind::Func { min_args, max_args } => {
                    self.vars.remove(&d.name);
                    self.funcs.insert(d.name.clone(), SessionFunc { min_args: *min_args, max_args: *max_args });
                }
            }
        }
    }
}

/// The typed program.
#[derive(Clone, Debug)]
pub struct Checked {
    pub program: Program,
    /// User functions in definition order (`Symbol::Func(i)` indexes this).
    pub funcs: Vec<FuncInfo>,
    /// Module globals (file mode); empty in session mode.
    pub globals: Vec<GlobalInfo>,
    /// Locals of the top-level code (variables declared in top-level `if`/`for`/... blocks, loop
    /// variables): the body of the generated `init` / REPL eval function.
    pub top_locals: Vec<LocalInfo>,
    /// Static type per node id (expressions, and declared identifiers = the variable's type).
    pub types: Vec<Type>,
    /// Resolution per node id (see [`Symbol`]).
    pub symbols: Vec<Option<Symbol>>,
    /// Compile-time value per node id, for expressions that fold.
    pub consts: Vec<Option<ConstValue>>,
    /// Per call expression of a user function: one entry per parameter.
    pub calls: HashMap<ExprId, Vec<ArgSource>>,
    /// Per struct constructor call: for every field of the struct, the index of the call
    /// argument that sets it (`None` = zero).
    pub ctors: HashMap<ExprId, Vec<Option<usize>>>,
    /// Session mode: the names this input defines.
    pub session_defs: Vec<SessionDef>,
    pub session: bool,
}

impl Checked {
    pub fn ty(&self, id: ExprId) -> &Type {
        self.types.get(id.idx()).unwrap_or(&Type::Any)
    }

    pub fn symbol(&self, id: ExprId) -> Option<&Symbol> {
        self.symbols.get(id.idx()).and_then(|s| s.as_ref())
    }

    pub fn const_value(&self, id: ExprId) -> Option<&ConstValue> {
        self.consts.get(id.idx()).and_then(|c| c.as_ref())
    }

    pub fn func_by_name(&self, name: &str) -> Option<usize> {
        self.funcs.iter().position(|f| f.name == name)
    }

    /// The syntax of user function `idx`.
    pub fn func_decl(&self, idx: usize) -> Option<&FuncDecl> {
        let f = self.funcs.get(idx)?;
        match &self.program.stmts.get(f.stmt)?.kind {
            StmtKind::Func(d) => Some(d),
            _ => None,
        }
    }
}

// =========================================================================================
// The checker
// =========================================================================================

/// Checks a parsed program. Always returns a (best effort) `Checked`; the program is fine to
/// compile only if no returned diagnostic is an error. With `session` the program is a REPL
/// input: top-level `var`/`const`/`func` define late-bound session names.
pub fn check_program(program: Program, api: &ApiIndex, session: Option<&SessionEnv>) -> (Checked, Vec<Diagnostic>) {
    let n = program.node_count as usize;
    let mut ck = Checker {
        api,
        env: session,
        is_session: session.is_some(),
        diags: Vec::new(),
        types: vec![Type::Any; n],
        symbols: vec![None; n],
        consts: vec![None; n],
        calls: HashMap::new(),
        ctors: HashMap::new(),
        funcs: Vec::new(),
        globals: Vec::new(),
        module: HashMap::new(),
        scopes: Vec::new(),
        ctx: Ctx::top(),
        session_defs: Vec::new(),
        own_types: HashMap::new(),
    };
    ck.run(&program);
    let mut diags = ck.diags;
    diags.sort_by_key(|d| (d.span.line, d.span.col));
    let checked = Checked {
        program,
        funcs: ck.funcs,
        globals: ck.globals,
        top_locals: ck.ctx.locals,
        types: ck.types,
        symbols: ck.symbols,
        consts: ck.consts,
        calls: ck.calls,
        ctors: ck.ctors,
        session_defs: ck.session_defs,
        session: ck.is_session,
    };
    (checked, diags)
}

#[derive(Clone, Debug)]
enum BKind {
    Local(u32),
    Global(u32),
    Func(u32),
    Const(ConstValue),
    /// A top-level `const` not processed yet.
    PendingConst,
    Namespace(String),
    EngineFn(String, String),
    StructType(String),
    SessionVar,
    SessionFunc(usize, usize),
    Builtin(Builtin),
}

#[derive(Clone, Debug)]
struct Binding {
    kind: BKind,
    ty: Type,
    mutable: bool,
    declared: bool,
    span: Span,
}

struct Ctx {
    locals: Vec<LocalInfo>,
    ret: Type,
    ret_declared: bool,
    in_func: bool,
    loops: u32,
}

impl Ctx {
    fn top() -> Ctx {
        Ctx { locals: Vec::new(), ret: Type::Any, ret_declared: false, in_func: false, loops: 0 }
    }
}

enum PathRes {
    Namespace(String),
    Func(String, String),
    Missing(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TyCtx {
    Var,
    Param,
    Ret,
    Element,
}

struct Checker<'a> {
    api: &'a ApiIndex,
    env: Option<&'a SessionEnv>,
    is_session: bool,
    diags: Vec<Diagnostic>,
    types: Vec<Type>,
    symbols: Vec<Option<Symbol>>,
    consts: Vec<Option<ConstValue>>,
    calls: HashMap<ExprId, Vec<ArgSource>>,
    ctors: HashMap<ExprId, Vec<Option<usize>>>,
    funcs: Vec<FuncInfo>,
    globals: Vec<GlobalInfo>,
    module: HashMap<String, Binding>,
    scopes: Vec<HashMap<String, Binding>>,
    ctx: Ctx,
    session_defs: Vec<SessionDef>,
    /// The module's own `@component` / `@event` classes: source name to struct name.
    own_types: HashMap<String, String>,
}

fn is_int_like(t: &Type) -> bool {
    matches!(t, Type::Int | Type::Any)
}

fn const_to_type(v: ConstValue, ty: &Type) -> ConstValue {
    match (v, ty) {
        (ConstValue::Int(i), Type::Float) => ConstValue::Float(i as f64),
        (v, _) => v,
    }
}

fn floor_div(a: i64, b: i64) -> Option<i64> {
    let q = a.checked_div(b)?;
    if a.checked_rem(b)? != 0 && ((a < 0) != (b < 0)) { q.checked_sub(1) } else { Some(q) }
}

fn floor_mod(a: i64, b: i64) -> Option<i64> {
    let r = a.checked_rem(b)?;
    if r != 0 && ((r < 0) != (b < 0)) { r.checked_add(b) } else { Some(r) }
}

fn num(v: &ConstValue) -> Option<f64> {
    match v {
        ConstValue::Int(i) => Some(*i as f64),
        ConstValue::Float(f) => Some(*f),
        _ => None,
    }
}

/// Folds a binary operation on constants. `Err` is a definite compile-time error (division by
/// zero, overflow); `Ok(None)` means "not foldable".
fn fold_binary(op: BinOp, a: &ConstValue, b: &ConstValue) -> Result<Option<ConstValue>, String> {
    use ConstValue as C;
    let overflow = || "integer overflow in constant expression".to_string();
    let div0 = || "division by zero in constant expression".to_string();
    Ok(match op {
        BinOp::And => Some(if a.truthy() { b.clone() } else { a.clone() }),
        BinOp::Or => Some(if a.truthy() { a.clone() } else { b.clone() }),
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => match (a, b) {
            (C::Int(x), C::Int(y)) => Some(match op {
                BinOp::Add => C::Int(x.checked_add(*y).ok_or_else(overflow)?),
                BinOp::Sub => C::Int(x.checked_sub(*y).ok_or_else(overflow)?),
                BinOp::Mul => C::Int(x.checked_mul(*y).ok_or_else(overflow)?),
                BinOp::Div => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Float(*x as f64 / *y as f64)
                }
                BinOp::FloorDiv => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Int(floor_div(*x, *y).ok_or_else(overflow)?)
                }
                BinOp::Mod => {
                    if *y == 0 {
                        return Err(div0());
                    }
                    C::Int(floor_mod(*x, *y).ok_or_else(overflow)?)
                }
                _ => {
                    if *y >= 0 {
                        let e = u32::try_from(*y).map_err(|_| overflow())?;
                        C::Int(x.checked_pow(e).ok_or_else(overflow)?)
                    } else {
                        if *x == 0 {
                            return Err(div0());
                        }
                        C::Float((*x as f64).powf(*y as f64))
                    }
                }
            }),
            (C::Str(x), C::Str(y)) if op == BinOp::Add => Some(C::Str(format!("{x}{y}"))),
            _ => match (num(a), num(b)) {
                (Some(x), Some(y)) if !matches!((a, b), (C::Int(_), C::Int(_))) => {
                    let r = match op {
                        BinOp::Add => x + y,
                        BinOp::Sub => x - y,
                        BinOp::Mul => x * y,
                        BinOp::Div | BinOp::FloorDiv | BinOp::Mod if y == 0.0 => return Err(div0()),
                        BinOp::Div => x / y,
                        BinOp::FloorDiv => (x / y).floor(),
                        BinOp::Mod => x - y * (x / y).floor(),
                        _ => x.powf(y),
                    };
                    if r.is_finite() { Some(C::Float(r)) } else { return Err("floating point overflow in constant expression".into()) }
                }
                _ => None,
            },
        },
        BinOp::Eq | BinOp::Ne => {
            let eq = match (a, b) {
                (C::Null, C::Null) => Some(true),
                (C::Bool(x), C::Bool(y)) => Some(x == y),
                (C::Str(x), C::Str(y)) => Some(x == y),
                _ => match (num(a), num(b)) {
                    (Some(x), Some(y)) => Some(x == y),
                    _ => None,
                },
            };
            eq.map(|e| C::Bool(if op == BinOp::Eq { e } else { !e }))
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            let ord = match (a, b) {
                (C::Str(x), C::Str(y)) => Some(x.cmp(y)),
                _ => match (num(a), num(b)) {
                    (Some(x), Some(y)) => x.partial_cmp(&y),
                    _ => None,
                },
            };
            ord.map(|o| {
                C::Bool(match op {
                    BinOp::Lt => o.is_lt(),
                    BinOp::Le => o.is_le(),
                    BinOp::Gt => o.is_gt(),
                    _ => o.is_ge(),
                })
            })
        }
        _ => None,
    })
}

impl<'a> Checker<'a> {
    // ---- plumbing -----------------------------------------------------------------------

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::error(span, msg));
    }

    fn set_ty(&mut self, id: ExprId, ty: Type) {
        if let Some(s) = self.types.get_mut(id.idx()) {
            *s = ty;
        }
    }

    fn set_sym(&mut self, id: ExprId, sym: Symbol) {
        if let Some(s) = self.symbols.get_mut(id.idx()) {
            *s = Some(sym);
        }
    }

    fn set_const(&mut self, id: ExprId, v: Option<ConstValue>) {
        if let Some(s) = self.consts.get_mut(id.idx()) {
            *s = v;
        }
    }

    fn const_of(&self, id: ExprId) -> Option<ConstValue> {
        self.consts.get(id.idx()).and_then(|c| c.clone())
    }

    fn ns_exists(&self, path: &str) -> bool {
        let prefix = format!("{path}.");
        self.api.namespaces.iter().any(|n| n.name == path || n.name.starts_with(&prefix))
    }

    fn binding_symbol(&self, name: &str, kind: &BKind) -> Option<Symbol> {
        Some(match kind {
            BKind::Local(s) => Symbol::Local(*s),
            BKind::Global(g) => Symbol::Global(*g),
            BKind::Func(f) => {
                if self.is_session {
                    Symbol::Session(name.to_string())
                } else {
                    Symbol::Func(*f)
                }
            }
            BKind::Const(v) => Symbol::Const(v.clone()),
            BKind::PendingConst => return None,
            BKind::Namespace(p) => Symbol::Namespace(p.clone()),
            BKind::EngineFn(ns, n) => Symbol::EngineFn { namespace: ns.clone(), name: n.clone() },
            BKind::StructType(n) => Symbol::StructType(n.clone()),
            BKind::SessionVar | BKind::SessionFunc(..) => Symbol::Session(name.to_string()),
            BKind::Builtin(b) => Symbol::Builtin(*b),
        })
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        for s in self.scopes.iter().rev() {
            if let Some(b) = s.get(name) {
                return Some(b.clone());
            }
        }
        if let Some(b) = self.module.get(name) {
            return Some(b.clone());
        }
        if let Some(env) = self.env {
            if env.vars.contains(name) {
                return Some(Binding { kind: BKind::SessionVar, ty: Type::Any, mutable: true, declared: true, span: Span::default() });
            }
            if let Some(f) = env.funcs.get(name) {
                return Some(Binding {
                    kind: BKind::SessionFunc(f.min_args, f.max_args),
                    ty: Type::Any,
                    mutable: false,
                    declared: true,
                    span: Span::default(),
                });
            }
        }
        if let Some(b) = Builtin::by_name(name) {
            return Some(Binding { kind: BKind::Builtin(b), ty: Type::Any, mutable: false, declared: true, span: Span::default() });
        }
        if name == "engine" && self.ns_exists("engine") {
            return Some(Binding {
                kind: BKind::Namespace("engine".into()),
                ty: Type::Any,
                mutable: false,
                declared: true,
                span: Span::default(),
            });
        }
        if self.is_session {
            // the console needs no imports: `world`, `events`, ... and every engine struct are in scope
            let full = format!("engine.{name}");
            if PRELUDE_NAMESPACES.contains(&name) && self.ns_exists(&full) {
                return Some(Binding {
                    kind: BKind::Namespace(full),
                    ty: Type::Any,
                    mutable: false,
                    declared: true,
                    span: Span::default(),
                });
            }
            if self.api.struct_type(name).is_some() {
                return Some(Binding {
                    kind: BKind::StructType(name.to_string()),
                    ty: Type::Any,
                    mutable: false,
                    declared: true,
                    span: Span::default(),
                });
            }
        }
        None
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    /// Declares a local in the innermost scope. A slot is always allocated so parameter slots
    /// line up with parameter positions even after a duplicate-name error.
    fn declare_local(&mut self, name: &Ident, ty: Type, mutable: bool, is_param: bool) -> u32 {
        let slot = self.ctx.locals.len() as u32;
        self.ctx.locals.push(LocalInfo { name: name.name.clone(), ty: ty.clone(), span: name.span, is_param, mutable });
        self.set_ty(name.id, ty.clone());
        self.set_sym(name.id, Symbol::Local(slot));
        let dup = self.scopes.last().and_then(|s| s.get(&name.name)).map(|b| b.span);
        if let Some(prev) = dup {
            self.error(name.span, format!("`{}` is already defined in this scope (line {})", name.name, prev.line));
        } else if let Some(s) = self.scopes.last_mut() {
            s.insert(name.name.clone(), Binding { kind: BKind::Local(slot), ty, mutable, declared: true, span: name.span });
        }
        slot
    }

    /// Defines a module-level name; duplicates are errors outside session mode.
    fn define_module(&mut self, name: &Ident, b: Binding) -> bool {
        if let Some(prev) = self.module.get(&name.name)
            && !self.is_session
        {
            let line = prev.span.line;
            self.error(name.span, format!("`{}` is already defined (line {line})", name.name));
            return false;
        }
        self.module.insert(name.name.clone(), b);
        true
    }

    // ---- types --------------------------------------------------------------------------

    fn resolve_type(&mut self, t: &TypeExpr, cx: TyCtx) -> Type {
        let ty = match &t.kind {
            TypeKind::Int => Type::Int,
            TypeKind::Float => Type::Float,
            TypeKind::Bool => Type::Bool,
            TypeKind::Str => Type::Str,
            TypeKind::Entity => Type::Entity,
            TypeKind::Any => Type::Any,
            TypeKind::Vec2 => Type::Vec2,
            TypeKind::Vec3 => Type::VecN(3),
            TypeKind::Vec4 => Type::VecN(4),
            TypeKind::Named(n) => {
                if let Some(own) = self.own_types.get(n) {
                    Type::Struct(own.clone())
                } else if self.api.struct_type(n).is_some() {
                    Type::Struct(n.clone())
                } else {
                    self.error(t.span, format!("unknown type `{n}`"));
                    return Type::Any;
                }
            }
            TypeKind::List(None) => Type::List(Box::new(Type::Any)),
            TypeKind::List(Some(inner)) => Type::List(Box::new(self.resolve_type(inner, TyCtx::Element))),
            TypeKind::Dict(None) => Type::Dict(Box::new(Type::Any), Box::new(Type::Any)),
            TypeKind::Dict(Some(kv)) => {
                let k = self.resolve_type(&kv.0, TyCtx::Element);
                let v = self.resolve_type(&kv.1, TyCtx::Element);
                Type::Dict(Box::new(k), Box::new(v))
            }
        };
        if ty.is_value() {
            let n = ty.to_string();
            match cx {
                TyCtx::Param => self.error(t.span, format!("{n} is not supported as a parameter type in B1 (only in typed locals)")),
                TyCtx::Ret => self.error(t.span, format!("{n} is not supported as a return type in B1 (only in typed locals)")),
                TyCtx::Element => {
                    self.error(t.span, format!("{n} is not supported as a List/Dict element type in B1 (only in typed locals)"))
                }
                TyCtx::Var => {}
            }
            if cx != TyCtx::Var {
                return Type::Any;
            }
        }
        ty
    }

    /// Whether a value of type `from` may be used where `to` is expected.
    fn assignable(from: &Type, to: &Type) -> bool {
        match (from, to) {
            (Type::Void, _) => false,
            (Type::Null, Type::OptStruct(_)) => true,
            (Type::Struct(a), Type::OptStruct(b)) => a == b,
            (v, Type::Any) | (Type::Any, v) if v.is_value() => false,
            (_, Type::Any) | (Type::Any, _) => true,
            (Type::Int, Type::Float) => true,
            (Type::List(a), Type::List(b)) => Self::elem_consistent(a, b),
            (Type::Dict(ak, av), Type::Dict(bk, bv)) => Self::elem_consistent(ak, bk) && Self::elem_consistent(av, bv),
            (a, b) => a == b,
        }
    }

    fn elem_consistent(a: &Type, b: &Type) -> bool {
        if *a == Type::Any || *b == Type::Any {
            return true;
        }
        match (a, b) {
            (Type::List(x), Type::List(y)) => Self::elem_consistent(x, y),
            (Type::Dict(k1, v1), Type::Dict(k2, v2)) => Self::elem_consistent(k1, k2) && Self::elem_consistent(v1, v2),
            _ => a == b,
        }
    }

    /// Checks that `from` (the type of the expression `e`) can be used as `to`; reports at `e`.
    fn coerce(&mut self, e: &Expr, from: &Type, to: &Type) -> bool {
        if Self::assignable(from, to) {
            return true;
        }
        let msg = match (from, to) {
            (Type::Vec2, Type::Any) => "a Vec2 cannot be stored in a dynamic value in B1 (Vec2 only lives in typed locals)".to_string(),
            (Type::Any, Type::Vec2) => "a dynamic value cannot be converted to Vec2 in B1".to_string(),
            (v, Type::Any) if v.is_value() => {
                format!("a {v} cannot be stored in a dynamic value (structs and vectors only live in typed locals)")
            }
            (Type::Any, v) if v.is_value() => {
                format!("a dynamic value cannot be converted to {v} (structs and vectors only live in typed locals)")
            }
            (Type::OptStruct(n), Type::Struct(m)) if n == m => {
                format!("`{from}` may be absent; compare it with `null` first, or use `:=` to keep it optional")
            }
            _ => format!("mismatched types: expected `{to}`, found `{from}`"),
        };
        self.error(e.span, msg);
        false
    }

    fn join_types(ts: &[Type]) -> Type {
        match ts.first() {
            Some(first) if *first != Type::Null && ts.iter().all(|t| t == first) => first.clone(),
            _ => Type::Any,
        }
    }

    // ---- driver -------------------------------------------------------------------------

    /// Binds the `@component` and `@event` class names as struct types.
    fn declare_own_types(&mut self, program: &Program) {
        for r in program.components.iter().map(|c| &c.record).chain(&program.events) {
            let name = Ident { id: ExprId(0), name: r.name.clone(), span: r.span };
            let kind = BKind::StructType(r.struct_name.clone());
            self.define_module(&name, Binding { kind, ty: Type::Any, mutable: false, declared: true, span: r.span });
            self.own_types.insert(r.name.clone(), r.struct_name.clone());
        }
    }

    fn run(&mut self, program: &Program) {
        self.declare_own_types(program);
        // Pass 1: functions and module variables are visible everywhere.
        for (i, s) in program.stmts.iter().enumerate() {
            match &s.kind {
                StmtKind::Func(d) => self.register_func(i, s.span, d),
                StmtKind::Var { name, .. } => self.predeclare_var(i, name, true),
                StmtKind::Const { name, .. } => self.predeclare_var(i, name, false),
                _ => {}
            }
        }
        // Pass 2a: top-level code in order.
        for (i, s) in program.stmts.iter().enumerate() {
            if !matches!(s.kind, StmtKind::Func(_)) {
                self.top_stmt(i, s);
            }
        }
        // Pass 2b: function bodies.
        let mut next_func = 0usize;
        for s in &program.stmts {
            if let StmtKind::Func(d) = &s.kind {
                self.check_func(next_func, d);
                next_func += 1;
            }
        }
    }

    fn register_func(&mut self, stmt: usize, span: Span, d: &FuncDecl) {
        let mut params = Vec::new();
        let mut seen_default = false;
        for p in &d.params {
            let ty = match &p.ty {
                Some(t) => self.resolve_type(t, TyCtx::Param),
                None => Type::Any,
            };
            self.set_ty(p.name.id, ty.clone());
            let default = match &p.default {
                Some(e) => {
                    seen_default = true;
                    self.check_default(e, &ty)
                }
                None => {
                    if seen_default {
                        self.error(p.name.span, "a parameter without a default cannot follow one with a default");
                    }
                    None
                }
            };
            params.push(ParamInfo { name: p.name.name.clone(), ty, default, span: p.name.span });
        }
        let (ret, ret_declared) = match &d.ret {
            Some(t) => (self.resolve_type(t, TyCtx::Ret), true),
            None => (Type::Any, false),
        };
        let idx = self.funcs.len() as u32;
        let min = params.iter().filter(|p| p.default.is_none()).count();
        let max = params.len();
        self.funcs.push(FuncInfo { name: d.name.name.clone(), decl: d.name.id, span, stmt, params, ret, ret_declared, locals: Vec::new() });
        self.set_sym(d.name.id, Symbol::Func(idx));
        let b = Binding { kind: BKind::Func(idx), ty: Type::Any, mutable: false, declared: true, span: d.name.span };
        if self.define_module(&d.name, b) && self.is_session {
            self.session_defs.retain(|x| x.name != d.name.name);
            self.session_defs.push(SessionDef { name: d.name.name.clone(), kind: SessionDefKind::Func { min_args: min, max_args: max } });
        }
    }

    fn check_default(&mut self, e: &Expr, ty: &Type) -> Option<ConstValue> {
        let t = self.value_with(e, Some(ty));
        if !self.coerce(e, &t, ty) {
            return None;
        }
        match self.const_of(e.id) {
            Some(c) => Some(const_to_type(c, ty)),
            None => {
                self.error(e.span, "a default value must be a constant (a literal or arithmetic on literals)");
                None
            }
        }
    }

    fn predeclare_var(&mut self, stmt: usize, name: &Ident, is_var: bool) {
        let b = if self.is_session {
            Binding { kind: BKind::SessionVar, ty: Type::Any, mutable: true, declared: false, span: name.span }
        } else if is_var {
            let idx = self.globals.len() as u32;
            self.globals.push(GlobalInfo { name: name.name.clone(), ty: Type::Any, decl: name.id, span: name.span, mutable: true, stmt });
            Binding { kind: BKind::Global(idx), ty: Type::Any, mutable: true, declared: false, span: name.span }
        } else {
            Binding { kind: BKind::PendingConst, ty: Type::Any, mutable: false, declared: false, span: name.span }
        };
        if self.define_module(name, b) && self.is_session {
            self.session_defs.retain(|x| x.name != name.name);
            self.session_defs.push(SessionDef { name: name.name.clone(), kind: SessionDefKind::Var });
        }
    }

    fn top_stmt(&mut self, idx: usize, s: &Stmt) {
        match &s.kind {
            StmtKind::Var { name, ty, init, infer } => {
                let t = self.var_type(name, ty.as_ref(), init.as_ref(), *infer, true);
                self.finish_global(name, t, true);
                self.set_sym_for_top(name);
            }
            StmtKind::Const { name, ty, init, infer } => self.const_stmt(name, ty.as_ref(), init, *infer, true),
            _ => self.stmt(s),
        }
        let _ = idx;
    }

    /// Updates the module binding and the `GlobalInfo` after the type of a global is known.
    fn finish_global(&mut self, name: &Ident, ty: Type, mutable: bool) {
        self.set_ty(name.id, ty.clone());
        let Some(b) = self.module.get_mut(&name.name) else { return };
        // In session mode every session name is a dynamic `Any`.
        if !self.is_session {
            b.ty = ty.clone();
        }
        b.declared = true;
        b.mutable = mutable;
        if let BKind::Global(g) = b.kind
            && let Some(gi) = self.globals.get_mut(g as usize)
        {
            gi.ty = ty;
            gi.mutable = mutable;
        }
    }

    fn set_sym_for_top(&mut self, name: &Ident) {
        let Some(b) = self.module.get(&name.name) else { return };
        let kind = b.kind.clone();
        if let Some(sym) = self.binding_symbol(&name.name, &kind) {
            self.set_sym(name.id, sym);
        }
    }

    /// The declared or inferred type of a variable, checking the initialiser.
    fn var_type(&mut self, name: &Ident, ty: Option<&TypeExpr>, init: Option<&Expr>, infer: bool, global: bool) -> Type {
        let declared = ty.map(|t| self.resolve_type(t, TyCtx::Var));
        let result = match (declared, init) {
            (Some(t), Some(e)) => {
                let it = self.value_with(e, Some(&t));
                self.coerce(e, &it, &t);
                t
            }
            (Some(t), None) => t,
            (None, Some(e)) => {
                let it = self.value_with(e, None);
                if infer {
                    match it {
                        Type::Null => Type::Any,
                        t => t,
                    }
                } else {
                    self.coerce(e, &it, &Type::Any);
                    Type::Any
                }
            }
            (None, None) => Type::Any,
        };
        if global && result.is_value() {
            self.error(name.span, format!("{result} is not supported for module-level variables in B1 (only in typed locals)"));
            return Type::Any;
        }
        result
    }

    fn const_stmt(&mut self, name: &Ident, ty: Option<&TypeExpr>, init: &Expr, infer: bool, global: bool) {
        let declared = ty.map(|t| self.resolve_type(t, TyCtx::Var));
        let it = self.value_with(init, declared.as_ref());
        let var_ty = match declared {
            Some(t) => {
                self.coerce(init, &it, &t);
                t
            }
            None => {
                if infer || it != Type::Null {
                    it.clone()
                } else {
                    Type::Any
                }
            }
        };
        let var_ty = if var_ty == Type::Null { Type::Any } else { var_ty };
        let folded = self.const_of(init.id).map(|c| const_to_type(c, &var_ty));
        self.set_ty(name.id, var_ty.clone());
        if global {
            if self.is_session {
                // Session constants behave like session variables: they live in the session dict.
                self.finish_global(name, var_ty, false);
                self.set_sym_for_top(name);
                return;
            }
            let decl_span = name.span;
            let stmt = self.module.get(&name.name).map(|_| 0usize).unwrap_or(0);
            let _ = stmt;
            let Some(b) = self.module.get_mut(&name.name) else { return };
            b.declared = true;
            b.ty = var_ty.clone();
            match folded {
                Some(v) => {
                    b.kind = BKind::Const(v.clone());
                    self.set_sym(name.id, Symbol::Const(v));
                }
                None => {
                    let g = self.globals.len() as u32;
                    b.kind = BKind::Global(g);
                    b.mutable = false;
                    self.globals.push(GlobalInfo {
                        name: name.name.clone(),
                        ty: var_ty,
                        decl: name.id,
                        span: decl_span,
                        mutable: false,
                        stmt: usize::MAX,
                    });
                    self.set_sym(name.id, Symbol::Global(g));
                }
            }
        } else {
            match folded {
                Some(v) => {
                    self.set_sym(name.id, Symbol::Const(v.clone()));
                    let dup = self.scopes.last().and_then(|s| s.get(&name.name)).map(|b| b.span);
                    if let Some(prev) = dup {
                        self.error(name.span, format!("`{}` is already defined in this scope (line {})", name.name, prev.line));
                    } else if let Some(s) = self.scopes.last_mut() {
                        s.insert(
                            name.name.clone(),
                            Binding { kind: BKind::Const(v), ty: var_ty, mutable: false, declared: true, span: name.span },
                        );
                    }
                }
                None => {
                    self.declare_local(name, var_ty, false, false);
                }
            }
        }
    }

    // ---- functions ----------------------------------------------------------------------

    fn check_func(&mut self, idx: usize, d: &FuncDecl) {
        let (ret, ret_declared, params) = {
            let f = &self.funcs[idx];
            (f.ret.clone(), f.ret_declared, f.params.clone())
        };
        let saved = std::mem::replace(&mut self.ctx, Ctx { locals: Vec::new(), ret: ret.clone(), ret_declared, in_func: true, loops: 0 });
        let saved_scopes = std::mem::take(&mut self.scopes);
        self.push_scope();
        for (p, info) in d.params.iter().zip(&params) {
            self.declare_local(&p.name, info.ty.clone(), true, true);
        }
        for s in &d.body.stmts {
            self.stmt(s);
        }
        if ret_declared && ret != Type::Any && !block_returns(&d.body) {
            self.error(d.name.span, format!("function `{}` may reach its end without returning a `{ret}`", d.name.name));
        }
        if !self.is_session {
            match d.name.name.as_str() {
                "init" if !d.params.is_empty() => self.error(d.name.span, "`init` must take no parameters"),
                "frame" => {
                    let ok = d.params.len() == 1 && matches!(params[0].ty, Type::Float | Type::Any);
                    if !ok {
                        self.error(d.name.span, "`frame` must take exactly one parameter, `dt: float`");
                    }
                }
                _ => {}
            }
        }
        let done = std::mem::replace(&mut self.ctx, saved);
        self.scopes = saved_scopes;
        self.funcs[idx].locals = done.locals;
    }

    // ---- statements ---------------------------------------------------------------------

    fn block(&mut self, b: &Block) {
        self.push_scope();
        for s in &b.stmts {
            self.stmt(s);
        }
        self.pop_scope();
    }

    fn cond(&mut self, e: &Expr) {
        let t = self.value_with(e, None);
        if t == Type::Vec2 {
            self.error(e.span, "a Vec2 cannot be used as a condition");
        } else if t.is_value() {
            self.error(e.span, format!("a {t} cannot be used as a condition (compare it with `null`)"));
        }
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Var { name, ty, init, infer } => {
                if !self.ctx.in_func && self.scopes.is_empty() {
                    return self.top_stmt(0, s);
                }
                let t = self.var_type(name, ty.as_ref(), init.as_ref(), *infer, false);
                self.declare_local(name, t, true, false);
            }
            StmtKind::Const { name, ty, init, infer } => {
                if !self.ctx.in_func && self.scopes.is_empty() {
                    return self.top_stmt(0, s);
                }
                self.const_stmt(name, ty.as_ref(), init, *infer, false);
            }
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value),
            StmtKind::Return(e) => self.return_stmt(s, e.as_ref()),
            StmtKind::Break => {
                if self.ctx.loops == 0 {
                    self.error(s.span, "`break` outside of a loop");
                }
            }
            StmtKind::Continue => {
                if self.ctx.loops == 0 {
                    self.error(s.span, "`continue` outside of a loop");
                }
            }
            StmtKind::Pass => {}
            StmtKind::Expr(e) => {
                self.expr_with(e, None);
            }
            StmtKind::Import { path, alias } => self.import(path, alias.as_ref()),
            StmtKind::FromImport { path, items } => self.import_from(path, items),
            StmtKind::Func(_) | StmtKind::Class(_) => {}
            StmtKind::If { arms, else_body } => {
                for (c, b) in arms {
                    self.cond(c);
                    self.block(b);
                }
                if let Some(b) = else_body {
                    self.block(b);
                }
            }
            StmtKind::While { cond, body } => {
                self.cond(cond);
                self.ctx.loops += 1;
                self.block(body);
                self.ctx.loops -= 1;
            }
            StmtKind::ForRange { var, start, end, body } => {
                for e in [start, end] {
                    let t = self.value_with(e, None);
                    self.coerce(e, &t, &Type::Int);
                    if t == Type::Float {
                        // `coerce` accepted nothing here: float is not an int.
                    }
                }
                self.push_scope();
                self.declare_local(var, Type::Int, true, false);
                self.ctx.loops += 1;
                self.block(body);
                self.ctx.loops -= 1;
                self.pop_scope();
            }
            StmtKind::ForIn { var, var2, iter, body } => {
                if let Some(payload) = self.events_read_loop(iter) {
                    if let Some(v2) = var2 {
                        self.error(v2.span, "`for ev in events.read(T)` has a single loop variable");
                    }
                    self.push_scope();
                    let ty = payload.map(Type::Struct).unwrap_or(Type::Any);
                    self.declare_local(var, ty, true, false);
                    self.ctx.loops += 1;
                    self.block(body);
                    self.ctx.loops -= 1;
                    self.pop_scope();
                    return;
                }
                let it = self.value_with(iter, None);
                let (elem, val) = match &it {
                    Type::List(t) => ((**t).clone(), Type::Any),
                    Type::Dict(k, v) => ((**k).clone(), (**v).clone()),
                    Type::Str => (Type::Str, Type::Any),
                    Type::Any => (Type::Any, Type::Any),
                    other => {
                        self.error(iter.span, format!("`{other}` is not iterable (expected a List, Dict or str)"));
                        (Type::Any, Type::Any)
                    }
                };
                if var2.is_some() && !matches!(it, Type::Dict(..) | Type::Any) {
                    self.error(iter.span, format!("`for k, v in` needs a Dict, found `{it}`"));
                }
                self.push_scope();
                self.declare_local(var, elem, true, false);
                if let Some(v2) = var2 {
                    self.declare_local(v2, val, true, false);
                }
                self.ctx.loops += 1;
                self.block(body);
                self.ctx.loops -= 1;
                self.pop_scope();
            }
            StmtKind::Match { scrutinee, arms } => {
                let st = self.value_with(scrutinee, None);
                for arm in arms {
                    for p in &arm.patterns {
                        self.check_pattern(p, &st);
                    }
                    self.block(&arm.body);
                }
            }
        }
    }

    fn check_pattern(&mut self, p: &Pattern, scrut: &Type) {
        let pt = match &p.kind {
            PatKind::Int(_) => Type::Int,
            PatKind::Float(_) => Type::Float,
            PatKind::Str(_) => Type::Str,
            PatKind::Bool(_) => Type::Bool,
            PatKind::Null | PatKind::Wildcard => return,
        };
        let ok = match scrut {
            Type::Any => true,
            s if s.is_numeric() && pt.is_numeric() => true,
            s => *s == pt,
        };
        if !ok {
            self.error(p.span, format!("this pattern has type `{pt}` and can never match a value of type `{scrut}`"));
        }
    }

    fn return_stmt(&mut self, s: &Stmt, e: Option<&Expr>) {
        if !self.ctx.in_func {
            self.error(s.span, "`return` outside of a function");
        }
        let ret = self.ctx.ret.clone();
        match e {
            Some(e) => {
                let t = self.value_with(e, Some(&ret));
                if self.ctx.in_func {
                    self.coerce(e, &t, &ret);
                }
            }
            None => {
                if self.ctx.in_func && self.ctx.ret_declared && ret != Type::Any {
                    self.error(s.span, format!("this function must return a value of type `{ret}`"));
                }
            }
        }
    }

    fn import(&mut self, path: &[Ident], alias: Option<&Ident>) {
        let Some(last) = path.last() else { return };
        let full = path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".");
        let span = path.first().map(|f| f.span.join(last.span)).unwrap_or(last.span);
        if !self.ns_exists(&full) {
            self.error(span, format!("unknown namespace `{full}`"));
            return;
        }
        let bind = alias.unwrap_or(last);
        let b = Binding { kind: BKind::Namespace(full.clone()), ty: Type::Any, mutable: false, declared: true, span: bind.span };
        self.set_sym(bind.id, Symbol::Namespace(full));
        self.define_module(bind, b);
    }

    fn import_from(&mut self, path: &[Ident], items: &[ImportItem]) {
        let Some(last) = path.last() else { return };
        let base = path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".");
        let span = path.first().map(|f| f.span.join(last.span)).unwrap_or(last.span);
        // a mod that declares only components has no namespace
        if !self.ns_exists(&base) && !items.iter().all(|it| self.mod_component(&base, &it.name.name).is_some()) {
            self.error(span, format!("unknown namespace `{base}`"));
            return;
        }
        for it in items {
            let full = format!("{base}.{}", it.name.name);
            let bind = it.alias.as_ref().unwrap_or(&it.name);
            if let Some(name) = self.mod_component(&base, &it.name.name) {
                self.own_types.insert(bind.name.clone(), name.clone());
                let kind = BKind::StructType(name);
                if let Some(sym) = self.binding_symbol(&bind.name, &kind) {
                    self.set_sym(bind.id, sym);
                }
                self.define_module(bind, Binding { kind, ty: Type::Any, mutable: false, declared: true, span: bind.span });
                continue;
            }
            let kind = if self.ns_exists(&full) {
                BKind::Namespace(full)
            } else if self.api.function(&base, &it.name.name).is_some() {
                BKind::EngineFn(base.clone(), it.name.name.clone())
            } else if self.api.struct_type(&it.name.name).is_some() {
                BKind::StructType(it.name.name.clone())
            } else {
                self.error(it.name.span, format!("`{}` is neither a namespace nor a function of `{base}`", it.name.name));
                continue;
            };
            if let Some(sym) = self.binding_symbol(&bind.name, &kind) {
                self.set_sym(bind.id, sym);
            }
            self.define_module(bind, Binding { kind, ty: Type::Any, mutable: false, declared: true, span: bind.span });
        }
    }

    /// The struct name of the `@component` `name` of the mod `id`, if it is registered:
    /// `from <id> import <name>` binds it.
    fn mod_component(&self, id: &str, name: &str) -> Option<String> {
        let full = format!("mod:{id}/{name}");
        self.api.struct_type(&full).is_some().then_some(full)
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr) {
        let target_ty = match &target.kind {
            ExprKind::Name(n) => match self.lookup(n) {
                None => {
                    self.error(target.span, format!("unknown name `{n}`"));
                    Type::Any
                }
                Some(b) => match &b.kind {
                    BKind::Local(_) | BKind::Global(_) | BKind::SessionVar | BKind::Const(_) | BKind::PendingConst => {
                        if !b.declared {
                            self.error(target.span, format!("`{n}` is used before its declaration"));
                        }
                        if !b.mutable {
                            self.error(target.span, format!("cannot assign to the constant `{n}`"));
                        }
                        if let Some(sym) = self.binding_symbol(n, &b.kind) {
                            self.set_sym(target.id, sym);
                        }
                        b.ty.clone()
                    }
                    _ => {
                        self.error(target.span, format!("cannot assign to `{n}`"));
                        Type::Any
                    }
                },
            },
            ExprKind::Index(obj, idx) => {
                let ot = self.value_with(obj, None);
                let it = self.value_with(idx, None);
                if ot == Type::Str {
                    self.error(target.span, "strings are immutable; items cannot be assigned");
                    Type::Any
                } else {
                    self.index_type(&ot, idx, &it, target.span)
                }
            }
            ExprKind::Attr(obj, field) => {
                let t = self.attr_expr(target, obj, field);
                self.check_place(target);
                t
            }
            _ => {
                self.error(target.span, "invalid assignment target");
                Type::Any
            }
        };
        self.set_ty(target.id, target_ty.clone());
        match op.binop() {
            None => {
                let vt = self.value_with(value, Some(&target_ty));
                self.coerce(value, &vt, &target_ty);
            }
            Some(bop) => {
                let vt = self.value_with(value, None);
                let rc = self.const_of(value.id);
                let res = self.binop_type(bop, &target_ty, &vt, value.span, rc.as_ref());
                self.coerce(value, &res, &target_ty);
            }
        }
    }

    // ---- expressions --------------------------------------------------------------------

    /// An expression whose value is used: an expression without a value is an error.
    fn value_with(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        let t = self.expr_with(e, expect);
        if t == Type::Void {
            self.error(e.span, "this expression has no value");
            self.set_ty(e.id, Type::Any);
            return Type::Any;
        }
        t
    }

    fn expr_with(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        let t = self.expr_inner(e, expect);
        self.set_ty(e.id, t.clone());
        t
    }

    fn expr_inner(&mut self, e: &Expr, expect: Option<&Type>) -> Type {
        match &e.kind {
            ExprKind::Int(v) => {
                self.set_const(e.id, Some(ConstValue::Int(*v)));
                Type::Int
            }
            ExprKind::Float(v) => {
                self.set_const(e.id, Some(ConstValue::Float(*v)));
                Type::Float
            }
            ExprKind::Str(s) => {
                self.set_const(e.id, Some(ConstValue::Str(s.clone())));
                Type::Str
            }
            ExprKind::Bool(b) => {
                self.set_const(e.id, Some(ConstValue::Bool(*b)));
                Type::Bool
            }
            ExprKind::Null => {
                self.set_const(e.id, Some(ConstValue::Null));
                Type::Null
            }
            ExprKind::Error => Type::Any,
            ExprKind::Name(n) => self.name_expr(e, n),
            ExprKind::List(items) => self.list_literal(items, expect),
            ExprKind::Dict(pairs) => self.dict_literal(pairs, expect),
            ExprKind::Unary(op, inner) => {
                let t = self.value_with(inner, None);
                let c = self.const_of(inner.id);
                self.unary(e, *op, &t, c)
            }
            ExprKind::Binary(op, l, r) => self.binary(e, *op, l, r),
            ExprKind::Call { callee, args } => self.call_expr(e, callee, args),
            ExprKind::Index(obj, idx) => {
                let ot = self.value_with(obj, None);
                let it = self.value_with(idx, None);
                self.index_type(&ot, idx, &it, e.span)
            }
            ExprKind::Attr(obj, field) => self.attr_expr(e, obj, field),
        }
    }

    fn name_expr(&mut self, e: &Expr, name: &str) -> Type {
        let Some(b) = self.lookup(name) else {
            self.error(e.span, format!("unknown name `{name}`"));
            return Type::Any;
        };
        if !b.declared {
            self.error(e.span, format!("`{name}` is used before its declaration"));
        }
        match &b.kind {
            BKind::Local(_) | BKind::Global(_) | BKind::SessionVar => {
                if let Some(sym) = self.binding_symbol(name, &b.kind) {
                    self.set_sym(e.id, sym);
                }
                b.ty
            }
            BKind::Const(v) => {
                self.set_sym(e.id, Symbol::Const(v.clone()));
                self.set_const(e.id, Some(v.clone()));
                b.ty
            }
            BKind::PendingConst => Type::Any,
            BKind::Func(_) | BKind::SessionFunc(..) | BKind::Builtin(_) | BKind::EngineFn(..) => {
                self.error(e.span, format!("`{name}` is a function; functions cannot be used as values yet (call it with `{name}(...)`)"));
                Type::Any
            }
            BKind::Namespace(_) => {
                self.error(e.span, format!("`{name}` is a namespace, not a value"));
                Type::Any
            }
            BKind::StructType(_) => {
                self.error(e.span, format!("`{name}` is a type, not a value (construct one with `{name}(...)`)"));
                Type::Any
            }
        }
    }

    fn list_literal(&mut self, items: &[Expr], expect: Option<&Type>) -> Type {
        let want = match expect {
            Some(Type::List(t)) => Some((**t).clone()),
            _ => None,
        };
        let tys: Vec<Type> = items.iter().map(|it| self.value_with(it, want.as_ref())).collect();
        for (it, t) in items.iter().zip(&tys) {
            if t.is_value() {
                self.error(it.span, format!("a {t} cannot be stored in a dynamic value (structs and vectors only live in typed locals)"));
            }
        }
        let elem = want.unwrap_or_else(|| Self::join_types(&tys));
        for (it, t) in items.iter().zip(&tys) {
            self.coerce(it, t, &elem);
        }
        Type::List(Box::new(elem))
    }

    fn dict_literal(&mut self, pairs: &[(Expr, Expr)], expect: Option<&Type>) -> Type {
        let (wk, wv) = match expect {
            Some(Type::Dict(k, v)) => (Some((**k).clone()), Some((**v).clone())),
            _ => (None, None),
        };
        let mut kts = Vec::new();
        let mut vts = Vec::new();
        for (k, v) in pairs {
            let kt = self.value_with(k, wk.as_ref());
            if matches!(kt, Type::List(_) | Type::Dict(..)) || kt.is_value() {
                self.error(k.span, format!("`{kt}` cannot be used as a dict key (unhashable)"));
            }
            kts.push(kt);
            let vt = self.value_with(v, wv.as_ref());
            if vt.is_value() {
                self.error(v.span, format!("a {vt} cannot be stored in a dynamic value (structs and vectors only live in typed locals)"));
            }
            vts.push(vt);
        }
        let kt = wk.unwrap_or_else(|| Self::join_types(&kts));
        let vt = wv.unwrap_or_else(|| Self::join_types(&vts));
        for ((k, v), (a, b)) in pairs.iter().zip(kts.iter().zip(&vts)) {
            self.coerce(k, a, &kt);
            self.coerce(v, b, &vt);
        }
        Type::Dict(Box::new(kt), Box::new(vt))
    }

    fn unary(&mut self, e: &Expr, op: UnOp, t: &Type, c: Option<ConstValue>) -> Type {
        match op {
            UnOp::Not => {
                if t.is_value() {
                    self.error(e.span, format!("a {t} has no truth value"));
                }
                if let Some(c) = c {
                    self.set_const(e.id, Some(ConstValue::Bool(!c.truthy())));
                }
                Type::Bool
            }
            UnOp::Neg | UnOp::Pos => {
                let ok = matches!(t, Type::Int | Type::Float | Type::Any | Type::Vec2);
                if !ok {
                    let sym = if op == UnOp::Neg { "-" } else { "+" };
                    self.error(e.span, format!("unary `{sym}` is not supported for `{t}`"));
                    return Type::Any;
                }
                let folded = match (op, c) {
                    (UnOp::Neg, Some(ConstValue::Int(i))) => match i.checked_neg() {
                        Some(n) => Some(ConstValue::Int(n)),
                        None => {
                            self.error(e.span, "integer overflow in constant expression");
                            None
                        }
                    },
                    (UnOp::Neg, Some(ConstValue::Float(f))) => Some(ConstValue::Float(-f)),
                    (UnOp::Pos, Some(c @ (ConstValue::Int(_) | ConstValue::Float(_)))) => Some(c),
                    _ => None,
                };
                self.set_const(e.id, folded);
                t.clone()
            }
        }
    }

    fn binary(&mut self, e: &Expr, op: BinOp, l: &Expr, r: &Expr) -> Type {
        if matches!(op, BinOp::Is | BinOp::IsNot) {
            let lt = self.value_with(l, None);
            self.value_with(r, None);
            if lt.is_value() && !matches!(lt, Type::OptStruct(_)) {
                self.error(l.span, format!("a {lt} is never null"));
            }
            if !matches!(r.kind, ExprKind::Null) {
                self.error(r.span, "only `is null` and `is not null` are supported yet");
            }
            return Type::Bool;
        }
        let lt = self.value_with(l, None);
        let rt = self.value_with(r, None);
        let lc = self.const_of(l.id);
        let rc = self.const_of(r.id);
        let ty = self.binop_type(op, &lt, &rt, e.span, rc.as_ref());
        if let (Some(a), Some(b)) = (&lc, &rc) {
            match fold_binary(op, a, b) {
                Ok(v) => self.set_const(e.id, v),
                Err(msg) => self.error(e.span, msg),
            }
        }
        ty
    }

    /// The result type of `l op r`; reports an error at `span` for unsupported operands.
    fn binop_type(&mut self, op: BinOp, l: &Type, r: &Type, span: Span, rconst: Option<&ConstValue>) -> Type {
        match op {
            BinOp::And | BinOp::Or => {
                if let Some(v) = [l, r].into_iter().find(|t| t.is_value()) {
                    self.error(span, format!("a {v} has no truth value"));
                }
                if *l == Type::Bool && *r == Type::Bool { Type::Bool } else { Type::Any }
            }
            BinOp::Eq | BinOp::Ne => {
                let null_test = (matches!(l, Type::OptStruct(_) | Type::Struct(_)) && *r == Type::Null)
                    || (matches!(r, Type::OptStruct(_) | Type::Struct(_)) && *l == Type::Null);
                if !null_test
                    && (matches!(l, Type::Struct(_) | Type::OptStruct(_) | Type::VecN(_))
                        || matches!(r, Type::Struct(_) | Type::OptStruct(_) | Type::VecN(_)))
                {
                    self.error(
                        span,
                        format!("`{}` is not supported between `{l}` and `{r}` (compare the fields, or a struct with `null`)", op.symbol()),
                    );
                    return Type::Bool;
                }
                let ok = matches!(l, Type::Any | Type::Null)
                    || matches!(r, Type::Any | Type::Null)
                    || (l.is_numeric() && r.is_numeric())
                    || Self::elem_consistent(l, r);
                if !ok {
                    self.error(span, format!("cannot compare `{l}` with `{r}` (they are never equal)"));
                }
                Type::Bool
            }
            BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let ok = *l == Type::Any && !r.is_value()
                    || *r == Type::Any && !l.is_value()
                    || (l.is_numeric() && r.is_numeric())
                    || (*l == Type::Str && *r == Type::Str);
                if !ok {
                    self.error(span, format!("`{}` is not supported between `{l}` and `{r}`", op.symbol()));
                }
                Type::Bool
            }
            BinOp::In | BinOp::NotIn => {
                let ok = match r {
                    Type::Any | Type::List(_) | Type::Dict(..) => !l.is_value(),
                    Type::Str => matches!(l, Type::Str | Type::Any),
                    _ => false,
                };
                if !ok {
                    self.error(
                        span,
                        format!("`{}` is not supported between `{l}` and `{r}` (the right side must be a str, List or Dict)", op.symbol()),
                    );
                }
                Type::Bool
            }
            BinOp::Is | BinOp::IsNot => Type::Bool,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::FloorDiv | BinOp::Mod | BinOp::Pow => {
                self.arith_type(op, l, r, span, rconst)
            }
        }
    }

    fn arith_type(&mut self, op: BinOp, l: &Type, r: &Type, span: Span, rconst: Option<&ConstValue>) -> Type {
        if *l == Type::Any || *r == Type::Any {
            if let Some(v) = [l, r].into_iter().find(|t| t.is_value()) {
                self.error(span, format!("a {v} cannot be combined with a dynamic value in B1"));
            }
            return Type::Any;
        }
        let add_sub = matches!(op, BinOp::Add | BinOp::Sub);
        let res = match (l, r) {
            (Type::Int, Type::Int) => Some(match op {
                BinOp::Div => Type::Float,
                BinOp::Pow => match rconst {
                    Some(ConstValue::Int(n)) if *n >= 0 => Type::Int,
                    Some(ConstValue::Int(_)) => Type::Float,
                    _ => Type::Any,
                },
                _ => Type::Int,
            }),
            (a, b) if a.is_numeric() && b.is_numeric() => Some(Type::Float),
            (Type::Str, Type::Str) if op == BinOp::Add => Some(Type::Str),
            (Type::Str, Type::Int) | (Type::Int, Type::Str) if op == BinOp::Mul => Some(Type::Str),
            (Type::List(a), Type::List(b)) if op == BinOp::Add && Self::elem_consistent(a, b) => {
                Some(Type::List(Box::new(if **a == Type::Any { (**b).clone() } else { (**a).clone() })))
            }
            (Type::List(a), Type::Int) | (Type::Int, Type::List(a)) if op == BinOp::Mul => Some(Type::List(a.clone())),
            (Type::Vec2, Type::Vec2) if add_sub => Some(Type::Vec2),
            (Type::Vec2, b) | (b, Type::Vec2) if op == BinOp::Mul && b.is_numeric() => Some(Type::Vec2),
            (Type::Vec2, b) if op == BinOp::Div && b.is_numeric() => Some(Type::Vec2),
            _ => None,
        };
        match res {
            Some(t) => t,
            None => {
                self.error(span, format!("unsupported operand types for `{}`: `{l}` and `{r}`", op.symbol()));
                Type::Any
            }
        }
    }

    /// The type of `obj[idx]` (`obj_ty`, `idx_ty` already computed).
    fn index_type(&mut self, obj_ty: &Type, idx: &Expr, idx_ty: &Type, span: Span) -> Type {
        match obj_ty {
            Type::List(t) => {
                self.coerce(idx, idx_ty, &Type::Int);
                (**t).clone()
            }
            Type::Dict(k, v) => {
                self.coerce(idx, idx_ty, k);
                (**v).clone()
            }
            Type::Str => {
                self.coerce(idx, idx_ty, &Type::Int);
                Type::Str
            }
            Type::Any => {
                self.coerce(idx, idx_ty, &Type::Any);
                Type::Any
            }
            other => {
                self.error(span, format!("a value of type `{other}` cannot be indexed"));
                Type::Any
            }
        }
    }

    fn attr_expr(&mut self, e: &Expr, obj: &Expr, field: &Ident) -> Type {
        if let Some(res) = self.try_path(e) {
            match res {
                PathRes::Missing(msg) => self.error(e.span, msg),
                _ => self.error(e.span, "a namespace or engine function cannot be used as a value; call it"),
            }
            return Type::Any;
        }
        let ot = self.value_with(obj, None);
        self.field_type(&ot, field)
    }

    /// The type of `obj.field` for an `obj` of type `ot` (reports an error at the field).
    fn field_type(&mut self, ot: &Type, field: &Ident) -> Type {
        let elem = |n: &str| ["x", "y", "z", "w"].iter().position(|x| *x == n);
        match (ot, field.name.as_str()) {
            (Type::Vec2, "x" | "y") => Type::Float,
            (Type::VecN(n), f) if elem(f).is_some_and(|i| i < *n as usize) => Type::Float,
            (Type::Struct(n) | Type::OptStruct(n), f) => {
                let Some(lay) = structs::layout_of(self.api, n) else {
                    self.error(field.span, format!("unknown struct `{n}`"));
                    return Type::Any;
                };
                match lay.field(f) {
                    None => {
                        let names: Vec<&str> = lay.fields.iter().map(|x| x.name.as_str()).collect();
                        self.error(field.span, format!("struct `{n}` has no field `{f}` (fields: {})", names.join(", ")));
                        Type::Any
                    }
                    Some((_, fl)) => match Self::field_value_type(&fl.kind) {
                        Some(t) => t,
                        None => {
                            self.error(
                                field.span,
                                format!("field `{f}` of `{n}` is an array of {} {} that Buke cannot access yet", fl.count, fl.prim),
                            );
                            Type::Any
                        }
                    },
                }
            }
            (Type::Any, _) => {
                self.error(field.span, "attribute access on dynamic values is not supported yet");
                Type::Any
            }
            _ => {
                self.error(field.span, format!("type `{ot}` has no attribute `{}`", field.name));
                Type::Any
            }
        }
    }

    /// The Buke type of a struct field (`None`: opaque array).
    fn field_value_type(kind: &FieldKind) -> Option<Type> {
        match kind {
            FieldKind::Scalar(t) => Some(t.clone()),
            FieldKind::Vec(2) => Some(Type::Vec2),
            FieldKind::Vec(n) => Some(Type::VecN(*n)),
            FieldKind::Opaque => None,
        }
    }

    /// An assignment to `target` (an attribute chain): the root must be a mutable local.
    fn check_place(&mut self, target: &Expr) {
        let mut cur = target;
        while let ExprKind::Attr(o, _) = &cur.kind {
            cur = o;
        }
        match &cur.kind {
            ExprKind::Name(n) => match self.lookup(n) {
                Some(Binding { kind: BKind::Local(_), mutable: true, .. }) => {}
                Some(Binding { kind: BKind::Local(_), .. } | Binding { kind: BKind::Const(_), .. }) => {
                    self.error(target.span, format!("cannot assign to a field of the constant `{n}`"));
                }
                _ => self.error(target.span, format!("cannot assign to a field of `{n}` (only fields of local variables can be assigned)")),
            },
            _ => self.error(target.span, "cannot assign to a field of a temporary value (store it in a variable first)"),
        }
    }

    // ---- calls --------------------------------------------------------------------------

    fn try_path(&self, e: &Expr) -> Option<PathRes> {
        match &e.kind {
            ExprKind::Name(n) => match self.lookup(n)?.kind {
                BKind::Namespace(p) => Some(PathRes::Namespace(p)),
                _ => None,
            },
            ExprKind::Attr(obj, field) => match self.try_path(obj)? {
                PathRes::Namespace(p) => {
                    let full = format!("{p}.{}", field.name);
                    if self.ns_exists(&full) {
                        Some(PathRes::Namespace(full))
                    } else if self.api.function(&p, &field.name).is_some() {
                        Some(PathRes::Func(p, field.name.clone()))
                    } else {
                        Some(PathRes::Missing(format!("namespace `{p}` has no function or namespace `{}`", field.name)))
                    }
                }
                PathRes::Func(..) => Some(PathRes::Missing("an engine function has no attributes".into())),
                PathRes::Missing(m) => Some(PathRes::Missing(m)),
            },
            _ => None,
        }
    }

    fn check_args_loosely(&mut self, args: &[Arg]) {
        for a in args {
            self.value_with(&a.value, None);
        }
    }

    fn call_expr(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> Type {
        match &callee.kind {
            ExprKind::Name(n) => {
                let Some(b) = self.lookup(n) else {
                    self.error(callee.span, format!("unknown name `{n}`"));
                    self.check_args_loosely(args);
                    return Type::Any;
                };
                if let Some(sym) = self.binding_symbol(n, &b.kind) {
                    self.set_sym(callee.id, sym);
                }
                match b.kind {
                    BKind::Func(i) => self.call_user(e, i as usize, args),
                    BKind::SessionFunc(min, max) => {
                        let given = args.len();
                        if args.iter().any(|a| a.name.is_some()) {
                            self.error(e.span, format!("keyword arguments are not supported when calling the session function `{n}`"));
                        } else if given < min || given > max {
                            self.error(e.span, format!("`{n}` takes {} but {given} {} given", arity_text(min, max), was_were(given)));
                        }
                        for a in args {
                            let t = self.value_with(&a.value, None);
                            self.coerce(&a.value, &t, &Type::Any);
                        }
                        Type::Any
                    }
                    BKind::Builtin(bi) => self.call_builtin(e, bi, args),
                    BKind::EngineFn(ns, name) => self.call_engine(e, &ns, &name, args),
                    BKind::StructType(sn) => self.call_struct_ctor(e, &sn, args),
                    BKind::Namespace(_) => {
                        self.error(callee.span, format!("`{n}` is a namespace, not a function"));
                        self.check_args_loosely(args);
                        Type::Any
                    }
                    _ => {
                        self.error(callee.span, format!("`{n}` is not a function (calling values is not supported yet)"));
                        self.check_args_loosely(args);
                        Type::Any
                    }
                }
            }
            ExprKind::Attr(obj, field) => match self.try_path(callee) {
                Some(PathRes::Func(ns, name)) => {
                    self.set_sym(callee.id, Symbol::EngineFn { namespace: ns.clone(), name: name.clone() });
                    self.call_engine(e, &ns, &name, args)
                }
                Some(PathRes::Namespace(p)) => {
                    self.error(callee.span, format!("`{p}` is a namespace, not a function"));
                    self.check_args_loosely(args);
                    Type::Any
                }
                Some(PathRes::Missing(m)) => {
                    self.error(callee.span, m);
                    self.check_args_loosely(args);
                    Type::Any
                }
                None => self.call_method(e, callee, obj, field, args),
            },
            _ => {
                self.error(callee.span, "this expression is not callable");
                self.check_args_loosely(args);
                Type::Any
            }
        }
    }

    // ---- structs and the engine binder -----------------------------------------------------

    /// `Name(args)` for an engine struct: positional in field order and/or keywords.
    fn call_struct_ctor(&mut self, e: &Expr, name: &str, args: &[Arg]) -> Type {
        let ty = Type::Struct(name.to_string());
        let Some(lay) = structs::layout_of(self.api, name) else {
            self.error(e.span, format!("unknown struct `{name}`"));
            self.check_args_loosely(args);
            return Type::Any;
        };
        let nf = lay.fields.len();
        let mut slot: Vec<Option<usize>> = vec![None; nf];
        let mut ok = true;
        let mut positional = 0usize;
        for (i, a) in args.iter().enumerate() {
            let field = match &a.name {
                None => {
                    let k = positional;
                    positional += 1;
                    if k < nf {
                        Some(k)
                    } else {
                        self.error(a.value.span, format!("too many arguments: `{name}` has {nf} field{}", if nf == 1 { "" } else { "s" }));
                        None
                    }
                }
                Some(kw) => match lay.field(&kw.name) {
                    Some((k, _)) => Some(k),
                    None => {
                        let names: Vec<&str> = lay.fields.iter().map(|x| x.name.as_str()).collect();
                        self.error(kw.span, format!("struct `{name}` has no field `{}` (fields: {})", kw.name, names.join(", ")));
                        None
                    }
                },
            };
            match field {
                Some(k) if slot[k].is_some() => {
                    let at = a.name.as_ref().map(|n| n.span).unwrap_or(a.value.span);
                    self.error(at, format!("`{}` was given twice", lay.fields[k].name));
                    ok = false;
                }
                Some(k) => slot[k] = Some(i),
                None => ok = false,
            }
        }
        for (i, a) in args.iter().enumerate() {
            let fi = slot.iter().position(|s| *s == Some(i));
            let fty = fi.and_then(|k| Self::field_value_type(&lay.fields[k].kind));
            match (fi, fty) {
                (_, Some(t)) => {
                    let at = self.value_with(&a.value, Some(&t));
                    self.coerce(&a.value, &at, &t);
                }
                (Some(k), None) => {
                    self.value_with(&a.value, None);
                    let f = &lay.fields[k];
                    self.error(
                        a.value.span,
                        format!("field `{}` of `{name}` is an array of {} {} that Buke cannot set yet", f.name, f.count, f.prim),
                    );
                    ok = false;
                }
                (None, None) => {
                    self.value_with(&a.value, None);
                }
            }
        }
        if ok {
            self.ctors.insert(e.id, slot);
        }
        ty
    }

    /// The `(namespace, function)` an engine call's callee refers to.
    fn engine_callee(&self, callee: &Expr) -> Option<(String, String)> {
        match &callee.kind {
            ExprKind::Name(n) => match self.lookup(n)?.kind {
                BKind::EngineFn(a, b) => Some((a, b)),
                _ => None,
            },
            ExprKind::Attr(..) => match self.try_path(callee)? {
                PathRes::Func(a, b) => Some((a, b)),
                _ => None,
            },
            _ => None,
        }
    }

    /// A struct-type argument (`Transform` in `world.get(e, Transform)`): the struct name.
    fn type_arg(&mut self, a: &Arg, q: &str) -> Option<String> {
        if let ExprKind::Name(n) = &a.value.kind
            && let Some(Binding { kind: BKind::StructType(s), .. }) = self.lookup(n)
        {
            self.set_sym(a.value.id, Symbol::StructType(s.clone()));
            return Some(s);
        }
        self.value_with(&a.value, None);
        self.error(a.value.span, format!("`{q}` expects a struct type here (for example `Transform`), not a value"));
        None
    }

    /// `name` must be a component (it has an id) and fit the marshal scratch.
    fn check_component(&mut self, span: Span, name: &str, q: &str) -> bool {
        let Some(lay) = structs::layout_of(self.api, name) else {
            self.error(span, format!("unknown struct `{name}`"));
            return false;
        };
        if lay.component.is_none() {
            self.error(span, format!("`{name}` is not a component (it has no component id), so `{q}` cannot use it"));
            return false;
        }
        self.check_scratch(span, name)
    }

    fn check_scratch(&mut self, span: Span, name: &str) -> bool {
        match structs::layout_of(self.api, name) {
            Some(l) if l.size > structs::SCRATCH_CAP => {
                self.error(
                    span,
                    format!("struct `{name}` is {} bytes, more than the {} byte marshal scratch", l.size, structs::SCRATCH_CAP),
                );
                false
            }
            _ => true,
        }
    }

    /// The event whose payload is `name` must exist.
    fn check_event(&mut self, span: Span, name: &str) -> bool {
        if !self.check_scratch(span, name) {
            return false;
        }
        match structs::event_for_struct(self.api, name) {
            Ok(_) => true,
            Err(m) => {
                self.error(span, m);
                false
            }
        }
    }

    /// The high-level `engine.world.*` / `engine.events.*` calls (the binder): struct values
    /// and type names instead of component ids and pointers.
    fn call_binder(&mut self, e: &Expr, ns: &str, name: &str, args: &[Arg]) -> Type {
        let q = format!("{ns}.{name}");
        let fallback = match (ns, name) {
            ("engine.world", "get") => Type::Any,
            ("engine.world", "has") => Type::Bool,
            ("engine.world", "query") => Type::List(Box::new(Type::Entity)),
            ("engine.events", "send") => Type::Void,
            _ => Type::Int,
        };
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map(|n| n.span).unwrap_or(e.span);
            self.error(sp, format!("keyword arguments are not supported for engine function `{q}`"));
        }
        let want = match name {
            "get" | "set" | "insert" | "remove" | "has" => 2,
            "read" => 1,
            _ => 1,
        };
        if args.len() != want {
            let hint = if matches!(name, "get" | "set" | "insert" | "remove" | "has" | "query" | "send" | "count" | "read") {
                " (raw component ids and pointers are not supported; pass the struct type or value)"
            } else {
                ""
            };
            self.error(e.span, format!("`{q}` takes {} but {} {} given{hint}", arity_text(want, want), args.len(), was_were(args.len())));
            self.check_args_loosely(args);
            return fallback;
        }
        let entity_arg = |this: &mut Self, a: &Arg| {
            let t = this.value_with(&a.value, Some(&Type::Entity));
            this.coerce(&a.value, &t, &Type::Entity);
        };
        match (ns, name) {
            ("engine.world", "get") => {
                entity_arg(self, &args[0]);
                match self.type_arg(&args[1], &q) {
                    Some(n) if self.check_component(args[1].value.span, &n, &q) => Type::OptStruct(n),
                    _ => Type::Any,
                }
            }
            ("engine.world", "has" | "remove") => {
                entity_arg(self, &args[0]);
                if let Some(n) = self.type_arg(&args[1], &q) {
                    self.check_component(args[1].value.span, &n, &q);
                }
                if name == "has" { Type::Bool } else { Type::Int }
            }
            ("engine.world", "set" | "insert") => {
                entity_arg(self, &args[0]);
                let t = self.value_with(&args[1].value, None);
                match &t {
                    Type::Struct(n) | Type::OptStruct(n) => {
                        let n = n.clone();
                        self.check_component(args[1].value.span, &n, &q);
                    }
                    other => self.error(
                        args[1].value.span,
                        format!("`{q}` expects a component value (for example `Transform(...)`), found `{other}`"),
                    ),
                }
                Type::Int
            }
            ("engine.world", "query") => {
                if let Some(n) = self.type_arg(&args[0], &q) {
                    self.check_component(args[0].value.span, &n, &q);
                }
                Type::List(Box::new(Type::Entity))
            }
            ("engine.events", "send") => {
                let t = self.value_with(&args[0].value, None);
                match &t {
                    Type::Struct(n) => {
                        let n = n.clone();
                        self.check_event(args[0].value.span, &n);
                    }
                    other => self.error(
                        args[0].value.span,
                        format!("`{q}` expects an event value (for example `Score(points = 1)`), found `{other}`"),
                    ),
                }
                Type::Void
            }
            ("engine.events", "count") => {
                if let Some(n) = self.type_arg(&args[0], &q) {
                    self.check_event(args[0].value.span, &n);
                }
                Type::Int
            }
            _ => {
                self.check_args_loosely(args);
                self.error(e.span, "`events.read(T)` can only be used as `for ev in events.read(T):`");
                Type::Any
            }
        }
    }

    /// `for ev in events.read(T):` — returns the event payload struct.
    fn events_read_loop(&mut self, iter: &Expr) -> Option<Option<String>> {
        let ExprKind::Call { callee, args } = &iter.kind else { return None };
        let (ns, name) = self.engine_callee(callee)?;
        if (ns.as_str(), name.as_str()) != ("engine.events", "read") {
            return None;
        }
        self.set_sym(callee.id, Symbol::EngineFn { namespace: ns, name });
        if args.len() != 1 || args[0].name.is_some() {
            self.error(iter.span, "`events.read` takes exactly one argument, the event struct (for example `events.read(Score)`)");
            self.check_args_loosely(args);
            return Some(None);
        }
        let Some(n) = self.type_arg(&args[0], "engine.events.read") else { return Some(None) };
        if !self.check_event(args[0].value.span, &n) {
            return Some(None);
        }
        Some(Some(n))
    }

    fn arity_error(&mut self, e: &Expr, name: &str, min: usize, max: usize, given: usize) {
        self.error(e.span, format!("`{name}` takes {} but {given} {} given", arity_text(min, max), was_were(given)));
    }

    fn call_user(&mut self, e: &Expr, idx: usize, args: &[Arg]) -> Type {
        let (name, params, ret) = {
            let f = &self.funcs[idx];
            (f.name.clone(), f.params.clone(), f.ret.clone())
        };
        let n = params.len();
        let min = params.iter().filter(|p| p.default.is_none()).count();
        let mut slots: Vec<Option<usize>> = vec![None; n];
        let mut ok = true;
        let mut positional = 0usize;
        for (i, a) in args.iter().enumerate() {
            match &a.name {
                None => {
                    if positional < n {
                        if slots[positional].is_none() {
                            slots[positional] = Some(i);
                        } else {
                            self.error(a.value.span, format!("`{}` was given twice", params[positional].name));
                            ok = false;
                        }
                    } else {
                        self.error(a.value.span, format!("too many arguments: `{name}` takes {}", arity_text(min, n)));
                        ok = false;
                    }
                    positional += 1;
                }
                Some(kw) => match params.iter().position(|p| p.name == kw.name) {
                    None => {
                        self.error(kw.span, format!("`{name}` has no parameter `{}`", kw.name));
                        ok = false;
                    }
                    Some(pi) if slots[pi].is_some() => {
                        self.error(kw.span, format!("`{}` was given twice", kw.name));
                        ok = false;
                    }
                    Some(pi) => slots[pi] = Some(i),
                },
            }
        }
        let mut sources = Vec::with_capacity(n);
        for (pi, p) in params.iter().enumerate() {
            match (&slots[pi], &p.default) {
                (Some(ai), _) => sources.push(ArgSource::Arg(*ai)),
                (None, Some(d)) => sources.push(ArgSource::Default(d.clone())),
                (None, None) => {
                    if ok {
                        self.arity_error(e, &name, min, n, args.len());
                    }
                    ok = false;
                    break;
                }
            }
        }
        for (i, a) in args.iter().enumerate() {
            let pty = slots.iter().position(|s| *s == Some(i)).map(|pi| params[pi].ty.clone());
            let t = self.value_with(&a.value, pty.as_ref());
            if let Some(pt) = pty {
                self.coerce(&a.value, &t, &pt);
            }
        }
        if ok {
            self.calls.insert(e.id, sources);
        }
        ret
    }

    fn api_type(t: &ApiType) -> Result<Type, String> {
        Ok(match t {
            ApiType::I32 | ApiType::I64 => Type::Int,
            ApiType::F32 | ApiType::F64 => Type::Float,
            ApiType::Bool => Type::Bool,
            ApiType::Entity => Type::Entity,
            ApiType::Str => Type::Str,
            ApiType::Ptr => return Err("`ptr`".into()),
            ApiType::Bytes => return Err("`bytes`".into()),
            ApiType::Struct(s) => return Err(format!("struct `{s}`")),
        })
    }

    fn call_engine(&mut self, e: &Expr, ns: &str, name: &str, args: &[Arg]) -> Type {
        let Some(f) = self.api.function(ns, name) else {
            self.error(e.span, format!("unknown engine function `{ns}.{name}`"));
            self.check_args_loosely(args);
            return Type::Any;
        };
        if structs::is_binder(ns, name) {
            return self.call_binder(e, ns, name, args);
        }
        let params = f.params.clone();
        let results = f.results.clone();
        let q = format!("{ns}.{name}");
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map(|n| n.span).unwrap_or(e.span);
            self.error(sp, format!("keyword arguments are not supported for engine function `{q}`"));
        }
        if args.len() != params.len() {
            self.error(
                e.span,
                format!("`{q}` takes {} but {} {} given", arity_text(params.len(), params.len()), args.len(), was_were(args.len())),
            );
        }
        let mut unsupported = false;
        for (i, a) in args.iter().enumerate() {
            let pty = params.get(i).map(|p| (p, Self::api_type(&p.ty)));
            match pty {
                Some((p, Err(what))) => {
                    self.value_with(&a.value, None);
                    if !unsupported {
                        self.error(e.span, format!("parameter `{}` of `{q}` has type {what}, which is not supported in B1", p.name));
                        unsupported = true;
                    }
                }
                Some((_, Ok(t))) => {
                    let at = self.value_with(&a.value, Some(&t));
                    self.coerce(&a.value, &at, &t);
                }
                None => {
                    self.value_with(&a.value, None);
                }
            }
        }
        match results.len() {
            0 => Type::Void,
            1 => match Self::api_type(&results[0].ty) {
                Ok(t) => t,
                Err(what) => {
                    self.error(e.span, format!("`{q}` returns {what}, which is not supported in B1"));
                    Type::Any
                }
            },
            _ => {
                self.error(e.span, format!("`{q}` returns several values, which is not supported in B1"));
                Type::Any
            }
        }
    }

    fn call_builtin(&mut self, e: &Expr, b: Builtin, args: &[Arg]) -> Type {
        let name = b.name();
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map(|n| n.span).unwrap_or(e.span);
            self.error(sp, format!("`{name}` does not take keyword arguments"));
        }
        let want = match b {
            Builtin::Print => None,
            Builtin::Max | Builtin::Min | Builtin::Vec2 => Some(2),
            Builtin::Vec3 => Some(3),
            Builtin::Vec4 => Some(4),
            Builtin::GcCollect => Some(0),
            _ => Some(1),
        };
        let count_ok = match want {
            Some(n) => args.len() == n,
            None => !args.is_empty(),
        };
        let tys: Vec<Type> = args.iter().map(|a| self.value_with(&a.value, None)).collect();
        if !count_ok {
            match want {
                Some(n) => self.arity_error(e, name, n, n, args.len()),
                None => self.error(e.span, format!("`{name}` needs at least one argument")),
            }
            return match b {
                Builtin::Print | Builtin::GcCollect => Type::Void,
                Builtin::Repr | Builtin::Str => Type::Str,
                Builtin::Int | Builtin::Len | Builtin::TypeOf => Type::Int,
                Builtin::Float => Type::Float,
                Builtin::Vec2 => Type::Vec2,
                Builtin::Vec3 => Type::VecN(3),
                Builtin::Vec4 => Type::VecN(4),
                Builtin::Max | Builtin::Min | Builtin::Abs => Type::Any,
            };
        }
        let a0 = args.first().map(|a| &a.value);
        match b {
            Builtin::GcCollect => Type::Void,
            Builtin::Print => {
                for (a, t) in args.iter().zip(&tys) {
                    // value types print as their text
                    if !t.is_value() {
                        self.coerce(&a.value, t, &Type::Any);
                    }
                }
                Type::Void
            }
            Builtin::Repr | Builtin::Str | Builtin::TypeOf => {
                if let Some(a) = a0
                    && (b == Builtin::TypeOf || !tys[0].is_value())
                {
                    self.coerce(a, &tys[0], &Type::Any);
                }
                if b == Builtin::TypeOf { Type::Int } else { Type::Str }
            }
            Builtin::Int | Builtin::Float => {
                let ok = matches!(tys[0], Type::Int | Type::Float | Type::Bool | Type::Str | Type::Any);
                if !ok && let Some(a) = a0 {
                    self.error(a.span, format!("`{name}` cannot convert a value of type `{}`", tys[0]));
                }
                if b == Builtin::Int { Type::Int } else { Type::Float }
            }
            Builtin::Len => {
                if !matches!(tys[0], Type::Str | Type::List(_) | Type::Dict(..) | Type::Any)
                    && let Some(a) = a0
                {
                    self.error(a.span, format!("a value of type `{}` has no length", tys[0]));
                }
                Type::Int
            }
            Builtin::Max | Builtin::Min => {
                let (x, y) = (&tys[0], &tys[1]);
                let numeric_or_any = |t: &Type| t.is_numeric() || *t == Type::Any;
                if !numeric_or_any(x) || !numeric_or_any(y) {
                    self.error(e.span, format!("`{name}` expects two numbers, found `{x}` and `{y}`"));
                    Type::Any
                } else if *x == Type::Any || *y == Type::Any {
                    Type::Any
                } else if *x == Type::Int && *y == Type::Int {
                    Type::Int
                } else {
                    Type::Float
                }
            }
            Builtin::Abs => match &tys[0] {
                Type::Int => Type::Int,
                Type::Float => Type::Float,
                Type::Any => Type::Any,
                other => {
                    self.error(e.span, format!("`abs` expects a number, found `{other}`"));
                    Type::Any
                }
            },
            Builtin::Vec2 | Builtin::Vec3 | Builtin::Vec4 => {
                for (a, t) in args.iter().zip(&tys) {
                    self.coerce(&a.value, t, &Type::Float);
                }
                match b {
                    Builtin::Vec2 => Type::Vec2,
                    Builtin::Vec3 => Type::VecN(3),
                    _ => Type::VecN(4),
                }
            }
        }
    }

    fn call_method(&mut self, e: &Expr, callee: &Expr, obj: &Expr, field: &Ident, args: &[Arg]) -> Type {
        let ot = self.value_with(obj, None);
        let name = field.name.as_str();
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map(|n| n.span).unwrap_or(e.span);
            self.error(sp, format!("method `{name}` does not take keyword arguments"));
        }
        // (kind, parameter types, min args, result type)
        let spec: Option<(Method, Vec<Type>, usize, Type)> = match (&ot, name) {
            (Type::List(t), "push") => Some((Method::ListPush, vec![(**t).clone()], 1, Type::Void)),
            (Type::List(t), "pop") => Some((Method::ListPop, vec![Type::Int], 0, (**t).clone())),
            (Type::List(t), "remove") => Some((Method::ListRemove, vec![(**t).clone()], 1, Type::Void)),
            (Type::List(_), "len") => Some((Method::ListLen, vec![], 0, Type::Int)),
            (Type::List(_), "copy") => Some((Method::ListCopy, vec![], 0, ot.clone())),
            (Type::List(_) | Type::Dict(..) | Type::Str, "is_empty") => Some((Method::IsEmpty, vec![], 0, Type::Bool)),
            (Type::Dict(k, _), "keys") => Some((Method::DictKeys, vec![], 0, Type::List(k.clone()))),
            (Type::Dict(k, v), "get") => Some((Method::DictGet, vec![(**k).clone(), (**v).clone()], 1, (**v).clone())),
            (Type::Dict(k, _), "has") => Some((Method::DictHas, vec![(**k).clone()], 1, Type::Bool)),
            (Type::Dict(k, _), "remove") => Some((Method::DictRemove, vec![(**k).clone()], 1, Type::Bool)),
            (Type::Dict(..), "len") => Some((Method::DictLen, vec![], 0, Type::Int)),
            (Type::Str, "len") => Some((Method::StrLen, vec![], 0, Type::Int)),
            (Type::Vec2, "length") => Some((Method::Vec2Length, vec![], 0, Type::Float)),
            (Type::Vec2, "normalized") => Some((Method::Vec2Normalized, vec![], 0, Type::Vec2)),
            (Type::Vec2, "dot") => Some((Method::Vec2Dot, vec![Type::Vec2], 1, Type::Float)),
            (Type::Any, "push") => Some((Method::ListPush, vec![Type::Any], 1, Type::Void)),
            (Type::Any, "pop") => Some((Method::ListPop, vec![Type::Int], 0, Type::Any)),
            (Type::Any, "copy") => Some((Method::ListCopy, vec![], 0, Type::Any)),
            (Type::Any, "is_empty") => Some((Method::IsEmpty, vec![], 0, Type::Bool)),
            (Type::Any, "keys") => Some((Method::DictKeys, vec![], 0, Type::List(Box::new(Type::Any)))),
            (Type::Any, "len") => Some((Method::Len, vec![], 0, Type::Int)),
            (Type::Any, "get") => Some((Method::DictGet, vec![Type::Any, Type::Any], 1, Type::Any)),
            (Type::Any, "has") => Some((Method::DictHas, vec![Type::Any], 1, Type::Bool)),
            _ => None,
        };
        let Some((kind, params, min, result)) = spec else {
            let msg = if ot == Type::Any && name == "remove" {
                "`remove` on a dynamic value is ambiguous (list index or dict key); give the variable a List or Dict type".to_string()
            } else if ot == Type::Any {
                format!("unknown method `{name}` (dynamic values support push, pop, len, get, has, keys, copy and is_empty)")
            } else {
                format!("type `{ot}` has no method `{name}`")
            };
            self.error(field.span, msg);
            self.check_args_loosely(args);
            return Type::Any;
        };
        self.set_sym(callee.id, Symbol::Method(kind));
        self.set_ty(callee.id, ot);
        if args.len() < min || args.len() > params.len() {
            self.error(
                e.span,
                format!("method `{name}` takes {} but {} {} given", arity_text(min, params.len()), args.len(), was_were(args.len())),
            );
        }
        for (i, a) in args.iter().enumerate() {
            let pt = params.get(i);
            let t = self.value_with(&a.value, pt);
            match pt {
                Some(pt) => {
                    self.coerce(&a.value, &t, pt);
                }
                None => {
                    self.coerce(&a.value, &t, &Type::Any);
                }
            }
        }
        // `dict.get(k)` with the default left out may give null.
        if kind == Method::DictGet && args.len() == 1 {
            return Type::Any;
        }
        result
    }
}

fn arity_text(min: usize, max: usize) -> String {
    let plural = |n: usize| if n == 1 { "argument" } else { "arguments" };
    if min == max { format!("{min} {}", plural(min)) } else { format!("{min} to {max} arguments") }
}

fn was_were(n: usize) -> &'static str {
    if n == 1 { "was" } else { "were" }
}

/// Whether control can never fall off the end of the block.
fn block_returns(b: &Block) -> bool {
    b.stmts.iter().any(stmt_returns)
}

fn stmt_returns(s: &Stmt) -> bool {
    match &s.kind {
        StmtKind::Return(_) => true,
        StmtKind::If { arms, else_body: Some(eb) } => arms.iter().all(|(_, b)| block_returns(b)) && block_returns(eb),
        StmtKind::Match { arms, .. } => {
            let exhaustive = arms.iter().any(|a| a.patterns.iter().any(|p| p.kind == PatKind::Wildcard));
            exhaustive && arms.iter().all(|a| block_returns(&a.body))
        }
        StmtKind::While { cond, body } => matches!(cond.kind, ExprKind::Bool(true)) && !contains_break(body),
        _ => false,
    }
}

/// A `break` that belongs to the loop whose body is `b` (not to a nested loop).
fn contains_break(b: &Block) -> bool {
    b.stmts.iter().any(|s| match &s.kind {
        StmtKind::Break => true,
        StmtKind::If { arms, else_body } => arms.iter().any(|(_, b)| contains_break(b)) || else_body.as_ref().is_some_and(contains_break),
        StmtKind::Match { arms, .. } => arms.iter().any(|a| contains_break(&a.body)),
        _ => false,
    })
}

#[allow(dead_code)]
fn _unused(t: &Type) -> bool {
    is_int_like(t)
}
