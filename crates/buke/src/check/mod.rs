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
//! checked unbox; assigning any value (including vectors, structs and optional structs) to `Any`
//! boxes it. `int` converts to `float` implicitly (also in arguments, returns and initialisers);
//! nothing else converts. `List[T]` and `Dict[K, V]` are invariant in their element types, except
//! that `Any` elements match anything.
//!
//! Two documented B1 simplifications: `int ** int` is `int` only when the exponent is a
//! non-negative constant (a negative constant gives `float`, a non-constant exponent gives
//! `Any`), and `and`/`or` yield `bool` for two `bool`s and `Any` otherwise.

use crate::ast::*;
use crate::diag::{Diagnostic, Span};
use crate::structs::{self, FieldKind, PRELUDE_NAMESPACES};
use efevm::{ApiIndex, ApiType};
use std::collections::{HashMap, HashSet};

/// Most bytes of folded string constants of one program: `const b = a + a` doubles each time.
const MAX_CONST_BYTES: usize = 8 << 20;

mod call;
mod capture;
mod class_table;
mod classes;
mod effects;
mod expr;
mod fold;
mod stmt;
mod trace;
mod type_test;
mod types;

pub use capture::*;
pub use class_table::*;
pub use effects::AwaitKind;
use fold::*;
pub use trace::*;
pub use types::*;

/// Checks a parsed program. Always returns a (best effort) `Checked`; the program is fine to
/// compile only if no returned diagnostic is an error. With `session` the program is a REPL
/// input: top-level `var`/`const`/`func` define late-bound session names.
pub fn check_program(program: Program, api: &ApiIndex, session: Option<&SessionEnv>) -> (Checked, Vec<Diagnostic>) {
    let (checked, diags, _) = check_program_inner(program, api, session, false);
    (checked, diags)
}

/// Checks a parsed program and also returns extra semantic facts (effects and branch narrowing)
/// used by [`crate::analysis`].
pub fn check_program_with_trace(program: Program, api: &ApiIndex, session: Option<&SessionEnv>) -> (Checked, Vec<Diagnostic>, CheckTrace) {
    let (checked, diags, trace) = check_program_inner(program, api, session, true);
    (checked, diags, trace.unwrap_or_default())
}

fn check_program_inner(
    program: Program,
    api: &ApiIndex,
    session: Option<&SessionEnv>,
    record_trace: bool,
) -> (Checked, Vec<Diagnostic>, Option<CheckTrace>) {
    let n = crate::num::usize_of(program.node_count);
    let seeded_classes = session.map_or_else(ClassTable::default, |s| s.classes.clone());
    let class_base = crate::num::u32_of(seeded_classes.classes.len());
    let class_ok = vec![true; seeded_classes.classes.len()];
    let mut ck = Checker {
        api,
        env: session,
        is_session: session.is_some(),
        diags: Vec::new(),
        types: vec![Type::Any; n],
        symbols: vec![None; n],
        consts: vec![None; n],
        const_bytes: 0,
        calls: HashMap::new(),
        ctors: HashMap::new(),
        funcs: Vec::new(),
        globals: Vec::new(),
        module: HashMap::new(),
        scopes: Vec::new(),
        ctx: Ctx::top(),
        session_defs: Vec::new(),
        own_types: HashMap::new(),
        classes: seeded_classes,
        class_base,
        class_ok,
        class_unresolved: Vec::new(),
        script_names: HashSet::new(),
        super_calls: HashMap::new(),
        type_tests: HashMap::new(),
        value_funcs: Vec::new(),
        value_func_set: HashSet::new(),
        narrowed: HashMap::new(),
        frames: vec![Frame::new(FrameKind::Top, 0)],
        closures: Vec::new(),
        local_func_calls: HashMap::new(),
        closure_mutated: HashSet::new(),
        prelude_parsed: None,
        prelude_next_id: program.node_count,
        prelude_decls: Vec::new(),
        prelude_map: HashMap::new(),
        pending_prelude: Vec::new(),
        prelude_sort_func: None,
        uses_prelude: false,
        checking_prelude: false,
        uses_tasks: false,
        awaits: HashMap::new(),
        trace: record_trace.then(CheckTrace::default),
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
        classes: ck.classes,
        super_calls: ck.super_calls,
        type_tests: ck.type_tests,
        value_funcs: ck.value_funcs,
        closures: ck.closures,
        local_func_calls: ck.local_func_calls,
        prelude_decls: ck.prelude_decls,
        prelude_sort_func: ck.prelude_sort_func,
        uses_prelude: ck.uses_prelude,
        uses_tasks: ck.uses_tasks,
        awaits: ck.awaits,
        session_defs: ck.session_defs,
        session: ck.is_session,
    };
    (checked, diags, ck.trace)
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
    Class(crate::metadata::ClassId),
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
    current_class: Option<crate::metadata::ClassId>,
    owner: TraceOwner,
}

impl Ctx {
    fn top() -> Ctx {
        Ctx {
            locals: Vec::new(),
            ret: Type::Any,
            ret_declared: false,
            in_func: false,
            loops: 0,
            current_class: None,
            owner: TraceOwner::TopLevel,
        }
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

#[expect(clippy::struct_excessive_bools, reason = "independent checker mode flags")]
struct Checker<'a> {
    api: &'a ApiIndex,
    env: Option<&'a SessionEnv>,
    is_session: bool,
    diags: Vec<Diagnostic>,
    types: Vec<Type>,
    symbols: Vec<Option<Symbol>>,
    consts: Vec<Option<ConstValue>>,
    /// Bytes of string constants recorded so far (each use of a constant holds a copy).
    const_bytes: usize,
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
    classes: ClassTable,
    class_base: u32,
    class_ok: Vec<bool>,
    class_unresolved: Vec<Ident>,
    script_names: HashSet<String>,
    super_calls: HashMap<ExprId, SuperTarget>,
    type_tests: HashMap<ExprId, TypeTestTarget>,
    value_funcs: Vec<u32>,
    value_func_set: HashSet<u32>,
    /// Flow-sensitive narrowing of local variable slots inside `if x is T` / `else` branches.
    narrowed: HashMap<u32, Type>,
    /// Active activation stack (frame 0 is top-level `init` / `$repl_eval`).
    frames: Vec<Frame>,
    /// All nested named `func` declarations and `fn` expressions checked so far.
    closures: Vec<ClosureInfo>,
    /// Direct calls to immutable nested named `func` bindings.
    local_func_calls: HashMap<ExprId, ClosureId>,
    /// `(origin_frame, origin_slot)` locals that a closure may assign (prevents narrowing survival).
    closure_mutated: HashSet<(u32, u32)>,
    /// Lazily parsed `prelude.buke` declarations (file mode only).
    prelude_parsed: Option<Vec<FuncDecl>>,
    prelude_next_id: u32,
    prelude_decls: Vec<FuncDecl>,
    prelude_map: HashMap<String, u32>,
    pending_prelude: Vec<u32>,
    prelude_sort_func: Option<u32>,
    uses_prelude: bool,
    checking_prelude: bool,
    uses_tasks: bool,
    awaits: HashMap<ExprId, AwaitKind>,
    trace: Option<CheckTrace>,
}

impl Checker<'_> {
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

    fn account_const_bytes(&mut self, bytes: usize, span: Span) -> bool {
        let before = self.const_bytes;
        self.const_bytes = before.saturating_add(bytes);
        if self.const_bytes > MAX_CONST_BYTES {
            if before <= MAX_CONST_BYTES {
                self.error(span, format!("string constants of this program take more than {} MiB", MAX_CONST_BYTES >> 20));
            }
            return false;
        }
        true
    }

    fn set_const(&mut self, id: ExprId, mut v: Option<ConstValue>) {
        if let Some(ConstValue::Str(s)) = &v
            && !self.account_const_bytes(s.len(), Span::default())
        {
            v = None;
        }
        if let Some(s) = self.consts.get_mut(id.idx()) {
            *s = v;
        }
    }

    fn const_of(&self, id: ExprId) -> Option<ConstValue> {
        self.consts.get(id.idx()).and_then(std::clone::Clone::clone)
    }

    fn ns_exists(&self, path: &str) -> bool {
        if path == "buke" || path.starts_with("buke.") {
            return false;
        }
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
            BKind::Class(id) => Symbol::Class(*id),
            BKind::SessionVar | BKind::SessionFunc(..) => Symbol::Session(name.to_string()),
            BKind::Builtin(b) => Symbol::Builtin(*b),
        })
    }

    fn lookup(&self, name: &str) -> Option<Binding> {
        self.lookup_with_frame(name).map(|(b, _)| b)
    }

    fn lookup_with_frame(&self, name: &str) -> Option<(Binding, u32)> {
        for (si, s) in self.scopes.iter().enumerate().rev() {
            if let Some(b) = s.get(name) {
                return Some((b.clone(), self.frame_for_scope(si)));
            }
        }
        if self.checking_prelude {
            if let Some(&fidx) = self.prelude_map.get(name) {
                return Some((
                    Binding { kind: BKind::Func(fidx), ty: Type::Any, mutable: false, declared: true, span: Span::default() },
                    0,
                ));
            }
            if let Some(b) = Builtin::by_name(name) {
                return Some((
                    Binding { kind: BKind::Builtin(b), ty: Type::Any, mutable: false, declared: true, span: Span::default() },
                    0,
                ));
            }
            return None;
        }
        if let Some(b) = self.module.get(name) {
            return Some((b.clone(), 0));
        }
        if self.is_session
            && let Some(&cid) = self.classes.by_name.get(name)
            && !self.env.is_some_and(|e| e.vars.contains(name) || e.funcs.contains_key(name))
        {
            return Some((Binding { kind: BKind::Class(cid), ty: Type::Any, mutable: false, declared: true, span: Span::default() }, 0));
        }
        if let Some(env) = self.env {
            if env.vars.contains(name) {
                return Some((Binding { kind: BKind::SessionVar, ty: Type::Any, mutable: true, declared: true, span: Span::default() }, 0));
            }
            if let Some(f) = env.funcs.get(name) {
                return Some((
                    Binding {
                        kind: BKind::SessionFunc(f.min_args, f.max_args),
                        ty: Type::Any,
                        mutable: false,
                        declared: true,
                        span: Span::default(),
                    },
                    0,
                ));
            }
        }
        if let Some(b) = Builtin::by_name(name) {
            return Some((Binding { kind: BKind::Builtin(b), ty: Type::Any, mutable: false, declared: true, span: Span::default() }, 0));
        }
        if name == "engine" && self.ns_exists("engine") {
            return Some((
                Binding { kind: BKind::Namespace("engine".into()), ty: Type::Any, mutable: false, declared: true, span: Span::default() },
                0,
            ));
        }
        if self.is_session {
            // the console needs no imports: `world`, `events`, ... and every engine struct are in scope
            let full = format!("engine.{name}");
            if PRELUDE_NAMESPACES.contains(&name) && self.ns_exists(&full) {
                return Some((
                    Binding { kind: BKind::Namespace(full), ty: Type::Any, mutable: false, declared: true, span: Span::default() },
                    0,
                ));
            }
            if self.api.struct_type(name).is_some() {
                return Some((
                    Binding {
                        kind: BKind::StructType(name.to_string()),
                        ty: Type::Any,
                        mutable: false,
                        declared: true,
                        span: Span::default(),
                    },
                    0,
                ));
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
        let slot = crate::num::u32_of(self.ctx.locals.len());
        self.ctx.locals.push(LocalInfo {
            name: name.name.clone(),
            ty: ty.clone(),
            span: name.span,
            is_param,
            mutable,
            in_cell: false,
            captured_by_closure: false,
            is_loop_var: false,
            local_func: None,
        });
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
            TypeKind::Bytes => Type::Bytes,
            TypeKind::Entity => Type::Entity,
            TypeKind::Any => Type::Any,
            TypeKind::Vec2 => Type::Vec2,
            TypeKind::Vec3 => Type::VecN(3),
            TypeKind::Vec4 => Type::VecN(4),
            TypeKind::Named(n) => {
                if n == "Callable" {
                    Type::Callable
                } else if let Some(own) = self.own_types.get(n) {
                    Type::Struct(own.clone())
                } else if let Some(cid) = self.classes.id_of(n) {
                    Type::Class(cid)
                } else if self.api.struct_type(n).is_some() {
                    Type::Struct(n.clone())
                } else if self.script_names.contains(n) {
                    self.error(t.span, format!("`@script` class `{n}` cannot be used as a type"));
                    return Type::Any;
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
                if k.is_value() {
                    self.error(kv.0.span, format!("`{k}` cannot be used as a dict key (unhashable)"));
                }
                let v = self.resolve_type(&kv.1, TyCtx::Element);
                Type::Dict(Box::new(k), Box::new(v))
            }
        };
        let _ = cx;
        ty
    }

    /// Whether a value of type `from` may be used where `to` is expected.
    fn is_assignable(&self, from: &Type, to: &Type) -> bool {
        match (from, to) {
            (Type::Void, _) => false,
            (Type::Null, Type::OptStruct(_) | Type::Class(_) | Type::Callable) => true,
            (Type::Struct(a), Type::OptStruct(b)) => a == b,
            (Type::Class(sub), Type::Class(sup)) => self.classes.is_subclass(*sub, *sup),
            (Type::Class(cid), Type::List(inner)) if self.classes.is_script(*cid) && **inner == Type::Any => true,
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
        if self.is_assignable(from, to) {
            return true;
        }
        let msg = match (from, to) {
            (Type::OptStruct(n), Type::Struct(m)) if n == m => {
                format!("`{from}` may be absent; compare it with `null` first, or use `:=` to keep it optional")
            }
            _ => format!("mismatched types: expected `{}`, found `{}`", self.fmt_type(to), self.fmt_type(from)),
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

#[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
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
#[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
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
