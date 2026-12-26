//! Types, symbols and the tables of a checked program.

use crate::ast::*;
use crate::diag::Span;
use crate::metadata::{ClassId, SymbolId, TargetId};
use std::collections::{HashMap, HashSet};
use std::fmt;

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
    Bytes,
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
    /// A plain class instance (heap handle, reference semantics).
    Class(ClassId),
    /// A dynamic callable value (function reference, closure or bound method).
    Callable,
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

    /// Strings, bytes, lists, dicts and class instances: an `Any`-class register holding a heap handle.
    pub fn is_handle(&self) -> bool {
        matches!(self, Type::Str | Type::Bytes | Type::List(_) | Type::Dict(..) | Type::Class(_) | Type::Callable)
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
            Type::Bytes => f.write_str("bytes"),
            Type::Entity => f.write_str("Entity"),
            Type::Vec2 => f.write_str("Vec2"),
            Type::VecN(n) => write!(f, "Vec{n}"),
            Type::Struct(n) => f.write_str(n),
            Type::OptStruct(n) => write!(f, "{n}?"),
            Type::List(t) if **t == Type::Any => f.write_str("List"),
            Type::List(t) => write!(f, "List[{t}]"),
            Type::Dict(k, v) if **k == Type::Any && **v == Type::Any => f.write_str("Dict"),
            Type::Dict(k, v) => write!(f, "Dict[{k}, {v}]"),
            Type::Class(id) => write!(f, "class#{}", id.0),
            Type::Callable => f.write_str("Callable"),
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
    Bytes,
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
    /// `spawn_task(callable, ...args)`: queues a cooperative task and returns `null`.
    SpawnTask,
}

impl Builtin {
    pub fn name(self) -> &'static str {
        match self {
            Builtin::Print => "print",
            Builtin::Repr => "repr",
            Builtin::Str => "str",
            Builtin::Bytes => "bytes",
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
            Builtin::SpawnTask => "spawn_task",
        }
    }

    pub(super) fn by_name(n: &str) -> Option<Builtin> {
        Some(match n {
            "print" => Builtin::Print,
            "repr" => Builtin::Repr,
            "str" => Builtin::Str,
            "bytes" => Builtin::Bytes,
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
            "spawn_task" => Builtin::SpawnTask,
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
    /// `sort(key = null)`: stable in-place merge sort returning `null`.
    ListSort,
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
    /// A plain class name: a constructor when called, a type in annotations and `is T`.
    Class(ClassId),
    /// A resolved field access or declaration on a plain class instance.
    ClassField {
        class: ClassId,
        slot: u32,
    },
    /// A resolved virtual method call on a plain class instance.
    ClassMethod {
        class: ClassId,
        slot: u32,
        target: TargetId,
        declaring_class: ClassId,
    },
    /// A bound method value `obj.method` (without calling it).
    BoundMethod {
        class: ClassId,
        slot: u32,
        target: TargetId,
        symbol: SymbolId,
    },
    /// A method call on a dynamic (`Any`) receiver, resolved at runtime between built-in
    /// list/dict/str methods and user methods via `resolve_attr_call`.
    DynMethod {
        builtin: Option<Method>,
    },
    /// A binding captured from an enclosing activation (`Checked::closures[closure].captures[index]`).
    Capture {
        closure: super::ClosureId,
        index: u32,
        by_cell: bool,
    },
    /// A closure expression (`ExprKind::Fn`) referencing `Checked::closures[id]`.
    Closure(super::ClosureId),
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
#[expect(clippy::struct_excessive_bools, reason = "independent local storage and capture flags")]
pub struct LocalInfo {
    pub name: String,
    pub ty: Type,
    pub span: Span,
    pub is_param: bool,
    pub mutable: bool,
    /// True when promoted to a `HeapObj::Cell` (mutable local/param captured by a closure, or a
    /// recursive local `func`).
    pub in_cell: bool,
    /// True when a closure may assign to this local (disables flow-sensitive narrowing survival).
    pub captured_by_closure: bool,
    /// True when this local is a loop iteration variable (fresh cell allocated each iteration).
    pub is_loop_var: bool,
    /// For a nested named `func` declaration: its entry in [`Checked::closures`].
    pub local_func: Option<super::ClosureId>,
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
    /// Index into `Checked::program.stmts` (or `Checked::prelude_decls` when `is_prelude`).
    pub stmt: usize,
    pub params: Vec<ParamInfo>,
    /// The declared return type, `Any` when none is declared (the function may then return any
    /// value or fall off the end, which returns null).
    pub ret: Type,
    pub ret_declared: bool,
    pub locals: Vec<LocalInfo>,
    /// True when linked from `prelude.buke` (marked synthetic in debug metadata).
    pub is_prelude: bool,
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
    /// Append-only classes defined by earlier REPL inputs (`by_name` tracks the latest binding).
    pub classes: super::ClassTable,
    /// Prelude function names still unshadowed in this session (e.g. allows `sorted(..., key = ...)`).
    pub prelude_funcs: HashSet<String>,
}

impl SessionEnv {
    pub fn new() -> SessionEnv {
        SessionEnv::default()
    }

    /// Records the names a checked input defined (a later definition replaces an earlier one,
    /// also across kinds).
    pub fn apply(&mut self, defs: &[SessionDef]) {
        for d in defs {
            self.prelude_funcs.remove(&d.name);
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
    /// Resolved plain classes, flattened layouts, IDs and reserved targets for P7 lowering.
    pub classes: super::ClassTable,
    /// Resolved lexical targets of `super.method(...)` and `super.init(...)` calls.
    pub super_calls: HashMap<ExprId, super::SuperTarget>,
    /// Resolved targets of `x is T` / `x is not T` type tests.
    pub type_tests: HashMap<ExprId, super::TypeTestTarget>,
    /// Capture-free top-level function indices used as values (file mode only).
    pub value_funcs: Vec<u32>,
    /// Nested named `func` declarations and `fn` expressions.
    pub closures: Vec<super::ClosureInfo>,
    /// Direct calls to immutable nested named `func` bindings (supporting defaults and keywords).
    pub local_func_calls: HashMap<ExprId, super::ClosureId>,
    /// Reachable prelude `FuncDecl`s linked in file mode (empty when prelude is unused).
    pub prelude_decls: Vec<FuncDecl>,
    /// Function index of `__buke_list_sort` in `funcs`, if linked.
    pub prelude_sort_func: Option<u32>,
    /// True when any prelude function was linked into this module.
    pub uses_prelude: bool,
    /// True when the program uses `await` or `spawn_task` (emits `$task` and runtime perm guards).
    pub uses_tasks: bool,
    /// Resolved `await` intrinsics keyed by the awaited call expression's `ExprId`.
    pub awaits: HashMap<ExprId, super::AwaitKind>,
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
        self.funcs.iter().position(|f| !f.is_prelude && f.name == name)
    }

    /// The syntax of user or prelude function `idx`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub fn func_decl(&self, idx: usize) -> Option<&FuncDecl> {
        let f = self.funcs.get(idx)?;
        if f.is_prelude {
            return self.prelude_decls.get(f.stmt);
        }
        match &self.program.stmts.get(f.stmt)?.kind {
            StmtKind::Func(d) => Some(d),
            _ => None,
        }
    }
}

// =========================================================================================
// The checker
// =========================================================================================
