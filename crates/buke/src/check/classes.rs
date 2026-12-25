//! Plain class resolution, flattening, override verification, `super` calls and `is T` tests
//! (design §4.1–§4.2, §4.4).
//!
//! Produces a [`ClassTable`] stored on [`Checked`] with deterministic [`ClassId`], [`SymbolId`]
//! and [`TargetId`] assignments that P7 will lower into bytecode and `RuntimeMeta`.

use super::*;
use crate::class::plain::{MAX_CLASS_FIELDS, MAX_CLASS_METHODS, ParentRes, mangle_ctor, mangle_method, resolve_hierarchy};
use crate::metadata::{ClassId, ClassKind, SymbolId, TargetId};
use std::collections::HashSet;

/// Reserved type names that cannot be shadowed by a plain class declaration.
const BUILTIN_TYPE_NAMES: &[&str] = &["int", "float", "bool", "str", "bytes", "Entity", "Vec2", "Vec3", "Vec4", "Any", "List", "Dict"];

/// Resolved table of all plain classes in a program, ready for P7 lowering.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClassTable {
    pub symbols: Vec<String>,
    pub classes: Vec<ResolvedClass>,
    pub by_name: HashMap<String, ClassId>,
    /// Valid classes ordered with every parent strictly before its children.
    pub topo_order: Vec<ClassId>,
    /// Reserved `TargetId`s in allocation order (constructors, own `init`, declared/overriding methods).
    pub targets: Vec<ClassTarget>,
    symbol_map: HashMap<String, SymbolId>,
}

impl ClassTable {
    pub fn is_empty(&self) -> bool {
        self.classes.is_empty()
    }

    pub fn get(&self, id: ClassId) -> Option<&ResolvedClass> {
        self.classes.get(crate::num::usize_of(id.0))
    }

    pub fn id_of(&self, name: &str) -> Option<ClassId> {
        self.by_name.get(name).copied()
    }

    pub fn symbol_id(&self, name: &str) -> Option<SymbolId> {
        self.symbol_map.get(name).copied()
    }

    pub fn symbol_name(&self, id: SymbolId) -> Option<&str> {
        self.symbols.get(crate::num::usize_of(id.0)).map(String::as_str)
    }

    /// Interns `name` in the table's deterministic symbol pool.
    pub fn intern(&mut self, name: &str) -> SymbolId {
        if let Some(&id) = self.symbol_map.get(name) {
            return id;
        }
        let id = SymbolId(crate::num::u32_of(self.symbols.len()));
        self.symbols.push(name.to_string());
        self.symbol_map.insert(name.to_string(), id);
        id
    }

    pub fn field(&self, cid: ClassId, name: &str) -> Option<&ResolvedField> {
        self.get(cid)?.fields.iter().find(|f| f.name == name)
    }

    pub fn method(&self, cid: ClassId, name: &str) -> Option<&ResolvedMethod> {
        self.get(cid)?.methods.iter().find(|m| m.name == name)
    }

    /// True iff `sub == sup` or `sup` is an ancestor of `sub`. Bounded iteratively so a malformed
    /// table can never loop forever.
    pub fn is_subclass(&self, sub: ClassId, sup: ClassId) -> bool {
        let mut cur = Some(sub);
        let mut steps = 0usize;
        while let Some(cid) = cur {
            if cid == sup {
                return true;
            }
            steps = steps.saturating_add(1);
            if steps > crate::class::plain::MAX_INHERITANCE_DEPTH.saturating_add(1) {
                return false;
            }
            cur = self.get(cid).and_then(|c| c.parent);
        }
        false
    }

    fn alloc_target(&mut self, target: ClassTarget) -> TargetId {
        let id = TargetId(crate::num::u32_of(self.targets.len()));
        self.targets.push(target);
        id
    }
}

/// One reserved callable target belonging to a plain class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClassTarget {
    Ctor { class: ClassId, mangled: String },
    Init { class: ClassId, mangled: String },
    Method { class: ClassId, method: String, mangled: String, slot: u32 },
}

/// Flattened descriptor of one plain class.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedClass {
    pub id: ClassId,
    pub kind: ClassKind,
    pub name: String,
    pub name_id: SymbolId,
    pub parent: Option<ClassId>,
    pub depth: usize,
    /// Index into `Checked::program.stmts`.
    pub stmt: usize,
    pub span: Span,
    pub name_span: Span,
    pub constructor: TargetId,
    pub constructor_name: String,
    /// Effective initializer (own or inherited), if any class in the hierarchy defines `init`.
    pub init: Option<ResolvedInit>,
    /// Flattened fields in slot order (`fields[i].slot == i as u32`).
    pub fields: Vec<ResolvedField>,
    /// Flattened virtual methods in slot order (`methods[i].slot == i as u32`).
    pub methods: Vec<ResolvedMethod>,
}

/// Effective `init` entry for a plain class.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedInit {
    pub declaring_class: ClassId,
    pub has_own_init: bool,
    /// Index into `declaring_class`'s `ClassDecl::methods`.
    pub method_index: usize,
    pub target: TargetId,
    pub mangled: String,
    pub params: Vec<ParamInfo>,
    pub span: Span,
    pub calls_super_init: bool,
}

/// One flattened field entry of a [`ResolvedClass`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedField {
    pub name: String,
    pub name_id: SymbolId,
    pub slot: u32,
    pub declaring_class: ClassId,
    /// Index into `declaring_class`'s `ClassDecl::fields`.
    pub decl_index: usize,
    pub ty: Type,
    pub has_init: bool,
    pub infer: bool,
    pub span: Span,
}

/// One flattened virtual method entry of a [`ResolvedClass`].
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedMethod {
    pub name: String,
    pub name_id: SymbolId,
    pub slot: u32,
    pub declaring_class: ClassId,
    /// Index into `declaring_class`'s `ClassDecl::methods`.
    pub method_index: usize,
    pub target: TargetId,
    pub mangled: String,
    pub params: Vec<ParamInfo>,
    pub ret: Type,
    pub ret_declared: bool,
    pub span: Span,
}

/// Resolved lexical target of a `super.method(...)` or `super.init(...)` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuperTarget {
    pub caller_class: ClassId,
    pub parent_class: ClassId,
    pub declaring_class: ClassId,
    /// `None` for `super.init(...)`; `Some(slot)` for virtual methods.
    pub slot: Option<u32>,
    pub target: TargetId,
    pub mangled: String,
}

/// Resolved operand type of an `x is T` / `x is not T` type test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypeTestTarget {
    Any,
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    Entity,
    Vec2,
    VecN(u8),
    List,
    Dict,
    Struct(String),
    Class(ClassId),
}

#[expect(clippy::wildcard_enum_match_arm, reason = "only class declarations match")]
fn class_decl(program: &Program, stmt_idx: usize) -> Option<&ClassDecl> {
    match &program.stmts.get(stmt_idx)?.kind {
        StmtKind::Class(c) => Some(c),
        _ => None,
    }
}

/// Returns the `Call` expression if `stmt` is a bare `super.init(...)` expression statement.
fn super_init_call(stmt: &Stmt) -> Option<(&Expr, &[Arg])> {
    let StmtKind::Expr(e) = &stmt.kind else { return None };
    let ExprKind::Call { callee, args } = &e.kind else { return None };
    let ExprKind::Attr(obj, name) = &callee.kind else { return None };
    if matches!(obj.kind, ExprKind::Super) && name.name == "init" { Some((e, args)) } else { None }
}

fn same_const(a: &ConstValue, b: &ConstValue) -> bool {
    match (a, b) {
        (ConstValue::Float(x), ConstValue::Float(y)) => x.to_bits() == y.to_bits(),
        (ConstValue::Null, ConstValue::Null) => true,
        (ConstValue::Bool(x), ConstValue::Bool(y)) => x == y,
        (ConstValue::Int(x), ConstValue::Int(y)) => x == y,
        (ConstValue::Str(x), ConstValue::Str(y)) => x == y,
        _ => false,
    }
}

fn same_default(a: Option<&ConstValue>, b: Option<&ConstValue>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => same_const(x, y),
        (None, Some(_)) | (Some(_), None) => false,
    }
}

impl Checker<'_> {
    /// Pass 1 & 2 for plain classes: collect declarations, validate hierarchy/cycles/depth,
    /// allocate `ClassId`/`SymbolId`/constructor `TargetId` and bind class names in module scope.
    pub(super) fn collect_class_hierarchy(&mut self, program: &Program) {
        for s in &program.scripts {
            self.script_names.insert(s.class.clone());
        }
        let graph = resolve_hierarchy(program, &mut self.diags);
        self.class_ok = graph.classes.iter().map(|c| c.hierarchy_ok).collect();
        self.class_unresolved =
            graph.classes.iter().filter_map(|c| if c.parent == ParentRes::Unresolved { c.base.clone() } else { None }).collect();
        self.classes.topo_order = graph.topo_order;

        for rc in graph.classes {
            let name_id = self.classes.intern(&rc.name);
            let constructor_name = mangle_ctor(&rc.name);
            let constructor = self.classes.alloc_target(ClassTarget::Ctor { class: rc.id, mangled: constructor_name.clone() });
            let parent = match rc.parent {
                ParentRes::Class(pid) if rc.hierarchy_ok => Some(pid),
                ParentRes::None | ParentRes::Class(_) | ParentRes::Invalid | ParentRes::Unresolved => None,
            };
            self.classes.by_name.insert(rc.name.clone(), rc.id);
            self.classes.classes.push(ResolvedClass {
                id: rc.id,
                kind: ClassKind::Plain,
                name: rc.name.clone(),
                name_id,
                parent,
                depth: rc.depth,
                stmt: rc.stmt,
                span: rc.span,
                name_span: rc.name_span,
                constructor,
                constructor_name,
                init: None,
                fields: Vec::new(),
                methods: Vec::new(),
            });

            if BUILTIN_TYPE_NAMES.contains(&rc.name.as_str()) {
                self.error(rc.name_span, format!("`{}` is a built-in type and cannot name a class", rc.name));
                continue;
            }
            if Builtin::by_name(&rc.name).is_some() {
                self.error(rc.name_span, format!("`{}` is a built-in name and cannot name a class", rc.name));
                continue;
            }
            let ident = Ident { id: ExprId(0), name: rc.name, span: rc.name_span };
            self.define_module(
                &ident,
                Binding { kind: BKind::Class(rc.id), ty: Type::Any, mutable: false, declared: true, span: rc.name_span },
            );
        }
    }

    /// Emits diagnostics for base class names that were not plain, `@script`, `@component` or
    /// `@event` classes (runs after top-level declarations so non-class names are in scope).
    pub(super) fn report_unresolved_bases(&mut self) {
        let pending = std::mem::take(&mut self.class_unresolved);
        for base in pending {
            let msg = if self.own_types.contains_key(&base.name) || self.api.struct_type(&base.name).is_some() {
                format!("cannot inherit from struct `{}`", base.name)
            } else if self.lookup(&base.name).is_some() {
                format!("`{}` is not a class", base.name)
            } else {
                format!("unknown base class `{}`", base.name)
            };
            self.error(base.span, msg);
        }
    }

    /// Formats a static type with real class names from `self.classes`.
    #[expect(clippy::wildcard_enum_match_arm, reason = "other types reuse Display")]
    pub(super) fn fmt_type(&self, t: &Type) -> String {
        match t {
            Type::Class(id) => self.classes.get(*id).map_or_else(|| t.to_string(), |c| c.name.clone()),
            Type::List(inner) if **inner != Type::Any => format!("List[{}]", self.fmt_type(inner)),
            Type::Dict(k, v) if **k != Type::Any || **v != Type::Any => format!("Dict[{}, {}]", self.fmt_type(k), self.fmt_type(v)),
            _ => t.to_string(),
        }
    }

    /// Pass 3a: flatten fields and virtual methods with stable parent slots, check duplicates,
    /// shadowing, collisions, override signatures, `super.init` requirement and §4.2 limits.
    pub(super) fn flatten_classes(&mut self, program: &Program) {
        if self.classes.is_empty() {
            return;
        }
        // Visit valid classes in base-before-derived order, then invalid-hierarchy classes so
        // independent member errors are still reported without following broken parent links.
        let mut order: Vec<ClassId> = self.classes.topo_order.clone();
        for i in 0..self.classes.classes.len() {
            let cid = ClassId(crate::num::u32_of(i));
            if !self.class_ok.get(i).copied().unwrap_or(false) {
                order.push(cid);
            }
        }
        for cid in order {
            self.flatten_one_class(program, cid);
        }
        self.infer_class_fields(program);
    }

    fn flatten_one_class(&mut self, program: &Program, cid: ClassId) {
        let Some((cls_name, stmt_idx, parent_id)) = self.classes.get(cid).map(|c| (c.name.clone(), c.stmt, c.parent)) else {
            return;
        };
        let Some(decl) = class_decl(program, stmt_idx) else { return };
        let hierarchy_ok = self.class_ok.get(crate::num::usize_of(cid.0)).copied().unwrap_or(false);
        let (mut fields, mut methods, parent_init) = match parent_id {
            Some(pid) if hierarchy_ok => match self.classes.get(pid) {
                Some(p) => (p.fields.clone(), p.methods.clone(), p.init.clone()),
                None => (Vec::new(), Vec::new(), None),
            },
            _ => (Vec::new(), Vec::new(), None),
        };
        let inherited_fields = fields.len();
        let inherited_methods = methods.len();
        let parent_init_owner = parent_init.as_ref().and_then(|pi| self.classes.get(pi.declaring_class).map(|c| c.name.clone()));

        let own_method_names: HashSet<&str> = decl.methods.iter().map(|m| m.name.name.as_str()).collect();
        let mut own_field_names: HashSet<String> = HashSet::new();
        let mut field_limit_reported = false;

        for (fi, f) in decl.fields.iter().enumerate() {
            let fname = &f.name.name;
            if !own_field_names.insert(fname.clone()) {
                self.error(f.name.span, format!("field `{fname}` is declared twice in class `{cls_name}`"));
                continue;
            }
            if own_method_names.contains(fname.as_str()) {
                self.error(f.name.span, format!("`{fname}` is declared as both a field and a method in class `{cls_name}`"));
                continue;
            }
            if let Some(prev) = fields.iter().take(inherited_fields).find(|pf| pf.name == *fname) {
                let owner = self.classes.get(prev.declaring_class).map_or("base", |c| c.name.as_str());
                self.error(f.name.span, format!("field `{fname}` in class `{cls_name}` shadows field inherited from `{owner}`"));
                continue;
            }
            if let Some(pm) = methods.iter().take(inherited_methods).find(|pm| pm.name == *fname) {
                let owner = self.classes.get(pm.declaring_class).map_or("base", |c| c.name.as_str());
                self.error(f.name.span, format!("field `{fname}` in class `{cls_name}` collides with inherited method from `{owner}`"));
                continue;
            }
            if fname == "init"
                && let Some(owner) = &parent_init_owner
            {
                self.error(f.name.span, format!("field `init` in class `{cls_name}` collides with inherited method from `{owner}`"));
                continue;
            }
            if fields.len() >= MAX_CLASS_FIELDS {
                if !field_limit_reported {
                    self.error(f.name.span, format!("class `{cls_name}` exceeds maximum of {MAX_CLASS_FIELDS} fields"));
                    field_limit_reported = true;
                }
                continue;
            }
            let ty = match &f.ty {
                Some(t) => self.resolve_type(t, TyCtx::Var),
                None => Type::Any,
            };
            let name_id = self.classes.intern(fname);
            let slot = crate::num::u32_of(fields.len());
            fields.push(ResolvedField {
                name: fname.clone(),
                name_id,
                slot,
                declaring_class: cid,
                decl_index: fi,
                ty,
                has_init: f.init.is_some(),
                infer: f.infer,
                span: f.name.span,
            });
        }

        let mut own_methods_seen: HashSet<String> = HashSet::new();
        let mut own_init: Option<ResolvedInit> = None;
        let mut method_limit_reported = false;

        for (mi, m) in decl.methods.iter().enumerate() {
            let mname = &m.name.name;
            for d in &m.decorators {
                self.error(d.span, format!("`@{}` is not supported on methods", d.name.name));
            }
            if let Some(p) = m.params.iter().find(|p| p.name.name == "self") {
                self.error(p.name.span, "`self` is implicit; do not declare it as a parameter");
            }
            if !own_methods_seen.insert(mname.clone()) {
                self.error(m.name.span, format!("method `{mname}` is defined twice in class `{cls_name}`"));
                continue;
            }
            if own_field_names.contains(mname) {
                continue;
            }
            if let Some(pf) = fields.iter().take(inherited_fields).find(|pf| pf.name == *mname) {
                let owner = self.classes.get(pf.declaring_class).map_or("base", |c| c.name.as_str());
                self.error(m.name.span, format!("method `{mname}` in class `{cls_name}` collides with inherited field from `{owner}`"));
                continue;
            }
            let params = self.resolve_params(&m.params);
            if mname == "init" {
                if let Some(rt) = &m.ret {
                    self.error(rt.span, "`init` cannot declare a return type");
                }
                let calls_super_init = m.body.stmts.first().is_some_and(|st| super_init_call(st).is_some());
                if hierarchy_ok && parent_init.is_some() && !calls_super_init {
                    self.error(
                        m.name.span,
                        format!("derived `init` in class `{cls_name}` must call `super.init(...)` as its first statement"),
                    );
                }
                let mangled = mangle_method(&cls_name, "init");
                let target = self.classes.alloc_target(ClassTarget::Init { class: cid, mangled: mangled.clone() });
                own_init = Some(ResolvedInit {
                    declaring_class: cid,
                    has_own_init: true,
                    method_index: mi,
                    target,
                    mangled,
                    params,
                    span: m.name.span,
                    calls_super_init,
                });
                continue;
            }
            let (ret, ret_declared) = match &m.ret {
                Some(t) => (self.resolve_type(t, TyCtx::Ret), true),
                None => (Type::Any, false),
            };
            if let Some(pos) = methods.iter().position(|pm| pm.name == *mname) {
                let ok =
                    if let Some(parent_m) = methods.get(pos) { self.check_override(&cls_name, m, parent_m, &params, &ret) } else { false };
                if let Some(existing) = methods.get_mut(pos) {
                    let mangled = mangle_method(&cls_name, mname);
                    let target = self.classes.alloc_target(ClassTarget::Method {
                        class: cid,
                        method: mname.clone(),
                        mangled: mangled.clone(),
                        slot: existing.slot,
                    });
                    existing.declaring_class = cid;
                    existing.method_index = mi;
                    existing.target = target;
                    existing.mangled = mangled;
                    existing.span = m.name.span;
                    if ok {
                        existing.params = params;
                        existing.ret = ret;
                        existing.ret_declared = ret_declared;
                    }
                }
            } else {
                if methods.len() >= MAX_CLASS_METHODS {
                    if !method_limit_reported {
                        self.error(m.name.span, format!("class `{cls_name}` exceeds maximum of {MAX_CLASS_METHODS} virtual methods"));
                        method_limit_reported = true;
                    }
                    continue;
                }
                let slot = crate::num::u32_of(methods.len());
                let name_id = self.classes.intern(mname);
                let mangled = mangle_method(&cls_name, mname);
                let target =
                    self.classes.alloc_target(ClassTarget::Method { class: cid, method: mname.clone(), mangled: mangled.clone(), slot });
                methods.push(ResolvedMethod {
                    name: mname.clone(),
                    name_id,
                    slot,
                    declaring_class: cid,
                    method_index: mi,
                    target,
                    mangled,
                    params,
                    ret,
                    ret_declared,
                    span: m.name.span,
                });
            }
        }

        let effective_init = own_init.or_else(|| {
            parent_init.map(|mut pi| {
                pi.has_own_init = false;
                pi.calls_super_init = false;
                pi
            })
        });

        if let Some(cls) = self.classes.classes.get_mut(crate::num::usize_of(cid.0)) {
            cls.fields = fields;
            cls.methods = methods;
            cls.init = effective_init;
        }
    }

    fn resolve_params(&mut self, decl_params: &[Param]) -> Vec<ParamInfo> {
        let mut params = Vec::with_capacity(decl_params.len());
        let mut seen_default = false;
        for p in decl_params {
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
        params
    }

    /// Enforces exact override compatibility (§4.2): parameter count, names, types, defaults and
    /// return type must match the parent method identically.
    fn check_override(&mut self, cls_name: &str, m: &FuncDecl, parent: &ResolvedMethod, params: &[ParamInfo], ret: &Type) -> bool {
        let mname = &m.name.name;
        let mut ok = true;
        if params.len() == parent.params.len() {
            for (i, (cp, pp)) in params.iter().zip(&parent.params).enumerate() {
                if cp.name != pp.name {
                    self.error(
                        cp.span,
                        format!("override `{cls_name}.{mname}` parameter {i} is named `{}`, expected `{}`", cp.name, pp.name),
                    );
                    ok = false;
                }
                if cp.ty != pp.ty {
                    self.error(
                        cp.span,
                        format!(
                            "override `{cls_name}.{mname}` parameter `{}` has type `{}`, expected `{}`",
                            cp.name,
                            self.fmt_type(&cp.ty),
                            self.fmt_type(&pp.ty)
                        ),
                    );
                    ok = false;
                }
                if !same_default(cp.default.as_ref(), pp.default.as_ref()) {
                    self.error(
                        cp.span,
                        format!("override `{cls_name}.{mname}` parameter `{}` default does not match base method", cp.name),
                    );
                    ok = false;
                }
            }
        } else {
            self.error(
                m.name.span,
                format!(
                    "override `{cls_name}.{mname}` has {} parameter(s), expected {} to match base method",
                    params.len(),
                    parent.params.len()
                ),
            );
            ok = false;
        }
        if *ret != parent.ret {
            self.error(
                m.ret.as_ref().map_or(m.name.span, |t| t.span),
                format!("override `{cls_name}.{mname}` returns `{}`, expected `{}`", self.fmt_type(ret), self.fmt_type(&parent.ret)),
            );
            ok = false;
        }
        ok
    }

    /// Pass 3b: infer `:=` fields once every class signature is registered, then propagate those
    /// inferred types to subclasses in topological order.
    fn infer_class_fields(&mut self, program: &Program) {
        let mut order: Vec<ClassId> = self.classes.topo_order.clone();
        for i in 0..self.classes.classes.len() {
            if !self.class_ok.get(i).copied().unwrap_or(false) {
                order.push(ClassId(crate::num::u32_of(i)));
            }
        }
        for cid in order {
            let Some((stmt_idx, parent_id, field_meta)) = self.classes.get(cid).map(|c| {
                let meta: Vec<(usize, ClassId, usize, bool)> =
                    c.fields.iter().enumerate().map(|(fi, f)| (fi, f.declaring_class, f.decl_index, f.infer)).collect();
                (c.stmt, c.parent, meta)
            }) else {
                continue;
            };
            let Some(decl) = class_decl(program, stmt_idx) else { continue };
            for (fi, decl_cls, decl_index, infer) in field_meta {
                if !infer {
                    continue;
                }
                let ty = if decl_cls == cid {
                    let Some(df) = decl.fields.get(decl_index) else { continue };
                    let Some(init) = &df.init else { continue };
                    let it = self.value_with(init, None);
                    let inferred = if it == Type::Null { Type::Any } else { it };
                    self.set_ty(df.name.id, inferred.clone());
                    inferred
                } else if let Some(pid) = parent_id
                    && let Some(pf) = self.classes.get(pid).and_then(|p| p.fields.get(fi))
                {
                    pf.ty.clone()
                } else {
                    continue;
                };
                if let Some(cf) = self.classes.classes.get_mut(crate::num::usize_of(cid.0)).and_then(|c| c.fields.get_mut(fi)) {
                    cf.ty = ty;
                }
            }
        }
    }

    /// Pass 3c: check non-inferred field initializers and all method / `init` bodies.
    pub(super) fn check_class_bodies(&mut self, program: &Program) {
        let count = self.classes.classes.len();
        for idx in 0..count {
            let cid = ClassId(crate::num::u32_of(idx));
            let Some((stmt_idx, parent_id, fields, init_info, methods)) =
                self.classes.get(cid).map(|c| (c.stmt, c.parent, c.fields.clone(), c.init.clone(), c.methods.clone()))
            else {
                continue;
            };
            let Some(decl) = class_decl(program, stmt_idx) else { continue };

            for f in &fields {
                if f.declaring_class != cid {
                    continue;
                }
                let Some(df) = decl.fields.get(f.decl_index) else { continue };
                self.set_ty(df.name.id, f.ty.clone());
                self.set_sym(df.name.id, Symbol::ClassField { class: cid, slot: f.slot });
                if !f.infer
                    && let Some(init) = &df.init
                {
                    let it = self.value_with(init, Some(&f.ty));
                    self.coerce(init, &it, &f.ty);
                }
            }

            if let Some(init) = init_info
                && init.has_own_init
                && let Some(m) = decl.methods.get(init.method_index)
            {
                self.check_method_body(cid, parent_id, m, &init.params, &Type::Any, false, true);
            }
            for rm in &methods {
                if rm.declaring_class != cid {
                    continue;
                }
                let Some(m) = decl.methods.get(rm.method_index) else { continue };
                self.check_method_body(cid, parent_id, m, &rm.params, &rm.ret, rm.ret_declared, false);
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "explicit method-body context keeps Checker fields minimal")]
    fn check_method_body(
        &mut self,
        cid: ClassId,
        parent_id: Option<ClassId>,
        m: &FuncDecl,
        params: &[ParamInfo],
        ret: &Type,
        ret_declared: bool,
        is_init: bool,
    ) {
        let prev = std::mem::replace(
            &mut self.ctx,
            Ctx { locals: Vec::new(), ret: ret.clone(), ret_declared, in_func: true, loops: 0, current_class: Some(cid) },
        );
        self.push_scope();
        // Use an out-of-range id so declaring implicit `self` never overwrites AST node 0's side tables.
        let self_ident = Ident { id: ExprId(u32::MAX), name: "self".into(), span: m.name.span };
        // `self` is immutable as a binding so `self = other` is rejected while `self.f = v` works.
        self.declare_local(&self_ident, Type::Class(cid), false, true);
        for (p, pi) in m.params.iter().zip(params) {
            self.declare_local(&p.name, pi.ty.clone(), true, true);
        }

        let mut start = 0usize;
        if is_init
            && let Some(first) = m.body.stmts.first()
            && let Some((call_expr, args)) = super_init_call(first)
        {
            self.check_super_init_call(cid, parent_id, call_expr, args);
            start = 1;
        }
        for s in m.body.stmts.iter().skip(start) {
            self.stmt(s);
        }
        if !is_init && ret_declared && *ret != Type::Any && !block_returns(&m.body) {
            self.error(m.name.span, format!("method `{}` may fall off the end without returning a `{}`", m.name.name, self.fmt_type(ret)));
        }
        self.pop_scope();
        self.ctx = prev;
    }

    fn check_super_init_call(&mut self, cid: ClassId, parent_id: Option<ClassId>, call_expr: &Expr, args: &[Arg]) {
        let Some(pid) = parent_id else {
            let cname = self.classes.get(cid).map_or("class", |c| c.name.as_str());
            self.error(call_expr.span, format!("class `{cname}` has no base class"));
            self.check_args_loosely(args);
            return;
        };
        let Some((pname, pinit)) = self.classes.get(pid).map(|p| (p.name.clone(), p.init.clone())) else {
            self.check_args_loosely(args);
            return;
        };
        let Some(pi) = pinit else {
            self.error(call_expr.span, format!("base class `{pname}` does not define `init`"));
            self.check_args_loosely(args);
            return;
        };
        self.check_param_list(call_expr, &format!("{pname}.init"), &pi.params, args);
        self.set_ty(call_expr.id, Type::Void);
        self.super_calls.insert(
            call_expr.id,
            SuperTarget {
                caller_class: cid,
                parent_class: pid,
                declaring_class: pi.declaring_class,
                slot: None,
                target: pi.target,
                mangled: pi.mangled,
            },
        );
    }

    /// Checks a `ClassName(args)` constructor call.
    pub(super) fn call_class_ctor(&mut self, e: &Expr, cid: ClassId, args: &[Arg]) -> Type {
        let Some((cname, init)) = self.classes.get(cid).map(|c| (c.name.clone(), c.init.clone())) else {
            self.check_args_loosely(args);
            return Type::Class(cid);
        };
        let params = init.map_or_else(Vec::new, |i| i.params);
        self.check_param_list(e, &cname, &params, args);
        Type::Class(cid)
    }

    /// Checks `super.method(args)` using the lexical parent of the declaring class (§4.3).
    pub(super) fn call_super_method(&mut self, e: &Expr, method: &Ident, args: &[Arg]) -> Type {
        if method.name == "init" {
            self.error(e.span, "`super.init(...)` can only be called as the first statement of `init`");
            self.check_args_loosely(args);
            return Type::Void;
        }
        let Some(cid) = self.ctx.current_class else {
            self.error(e.span, "`super` can only be used inside a class method");
            self.check_args_loosely(args);
            return Type::Any;
        };
        let Some((cname, parent_id)) = self.classes.get(cid).map(|c| (c.name.clone(), c.parent)) else {
            self.check_args_loosely(args);
            return Type::Any;
        };
        let Some(pid) = parent_id else {
            self.error(e.span, format!("class `{cname}` has no base class"));
            self.check_args_loosely(args);
            return Type::Any;
        };
        let Some((pname, pm)) = self.classes.get(pid).map(|p| (p.name.clone(), p.methods.iter().find(|m| m.name == method.name).cloned()))
        else {
            self.check_args_loosely(args);
            return Type::Any;
        };
        let Some(pm) = pm else {
            self.error(method.span, format!("base class `{pname}` has no method `{}`", method.name));
            self.check_args_loosely(args);
            return Type::Any;
        };
        self.check_param_list(e, &format!("{pname}.{}", method.name), &pm.params, args);
        self.super_calls.insert(
            e.id,
            SuperTarget {
                caller_class: cid,
                parent_class: pid,
                declaring_class: pm.declaring_class,
                slot: Some(pm.slot),
                target: pm.target,
                mangled: pm.mangled,
            },
        );
        pm.ret
    }

    /// Checks `obj.method(args)` when `obj` has static type `Type::Class(cid)`.
    pub(super) fn call_class_method(&mut self, e: &Expr, callee: &Expr, cid: ClassId, field: &Ident, args: &[Arg]) -> Type {
        let Some((cname, method, is_field)) = self.classes.get(cid).map(|c| {
            let m = c.methods.iter().find(|m| m.name == field.name).cloned();
            let f = c.fields.iter().any(|f| f.name == field.name);
            (c.name.clone(), m, f)
        }) else {
            self.check_args_loosely(args);
            return Type::Any;
        };
        let Some(rm) = method else {
            let msg = if field.name == "init" {
                "`init` cannot be called directly on an instance".to_string()
            } else if is_field {
                format!("`{}` is a field of class `{cname}`, not a method", field.name)
            } else {
                format!("class `{cname}` has no method `{}`", field.name)
            };
            self.error(field.span, msg);
            self.check_args_loosely(args);
            return Type::Any;
        };
        self.set_sym(callee.id, Symbol::ClassMethod { class: cid, slot: rm.slot, target: rm.target, declaring_class: rm.declaring_class });
        self.set_ty(callee.id, Type::Class(cid));
        self.check_param_list(e, &format!("{cname}.{}", field.name), &rm.params, args);
        rm.ret
    }

    /// Checks `obj.field` when `obj` has static type `Type::Class(cid)`.
    pub(super) fn class_field_type(&mut self, e: &Expr, cid: ClassId, field: &Ident, for_assign: bool) -> Type {
        let Some((cname, rf, is_method)) = self.classes.get(cid).map(|c| {
            let f = c.fields.iter().find(|f| f.name == field.name).cloned();
            let m = c.methods.iter().any(|m| m.name == field.name) || field.name == "init";
            (c.name.clone(), f, m)
        }) else {
            return Type::Any;
        };
        match rf {
            Some(rf) => {
                self.set_sym(e.id, Symbol::ClassField { class: cid, slot: rf.slot });
                rf.ty
            }
            None if is_method && for_assign => {
                self.error(field.span, format!("cannot assign to method `{}` of class `{cname}`", field.name));
                Type::Any
            }
            None if is_method => {
                self.error(field.span, format!("method `{}` must be called (bound methods are not supported yet)", field.name));
                Type::Any
            }
            None => {
                self.error(field.span, format!("class `{cname}` has no field `{}`", field.name));
                Type::Any
            }
        }
    }

    /// Shared positional/keyword/default checking for constructors, methods and `super` calls.
    fn check_param_list(&mut self, e: &Expr, name: &str, params: &[ParamInfo], args: &[Arg]) {
        let n = params.len();
        let min = params.iter().filter(|p| p.default.is_none()).count();
        let mut slots: Vec<Option<usize>> = vec![None; n];
        let mut ok = true;
        let mut positional = 0usize;
        for (i, a) in args.iter().enumerate() {
            match &a.name {
                None => {
                    if let Some(slot) = slots.get_mut(positional) {
                        if slot.is_none() {
                            *slot = Some(i);
                        } else {
                            let pname = params.get(positional).map_or("", |p| p.name.as_str());
                            self.error(a.value.span, format!("`{pname}` was given twice"));
                            ok = false;
                        }
                    } else {
                        self.error(a.value.span, format!("too many arguments: `{name}` takes {}", arity_text(min, n)));
                        ok = false;
                    }
                    positional = positional.saturating_add(1);
                }
                Some(kw) => match params.iter().position(|p| p.name == kw.name) {
                    None => {
                        self.error(kw.span, format!("`{name}` has no parameter `{}`", kw.name));
                        ok = false;
                    }
                    Some(pi) if slots.get(pi).is_some_and(Option::is_some) => {
                        self.error(kw.span, format!("`{}` was given twice", kw.name));
                        ok = false;
                    }
                    Some(pi) => {
                        if let Some(slot) = slots.get_mut(pi) {
                            *slot = Some(i);
                        }
                    }
                },
            }
        }
        let mut sources = Vec::with_capacity(n);
        for (pi, p) in params.iter().enumerate() {
            match (slots.get(pi).and_then(|s| *s), &p.default) {
                (Some(ai), _) => sources.push(ArgSource::Arg(ai)),
                (None, Some(d)) => sources.push(ArgSource::Default(d.clone())),
                (None, None) => {
                    if ok {
                        self.arity_error(e, name, min, n, args.len());
                    }
                    ok = false;
                    break;
                }
            }
        }
        for (i, a) in args.iter().enumerate() {
            let pty = slots.iter().position(|s| *s == Some(i)).and_then(|pi| params.get(pi)).map(|p| p.ty.clone());
            let t = self.value_with(&a.value, pty.as_ref());
            if let Some(pt) = pty {
                self.coerce(&a.value, &t, &pt);
            }
        }
        if ok {
            self.calls.insert(e.id, sources);
        }
    }

    /// Checks `value is T` / `value is not T` (design §4.4).
    pub(super) fn check_type_test(&mut self, e: &Expr, value: &Expr, target: &TypeExpr) -> Type {
        self.value_with(value, None);
        let resolved = match &target.kind {
            TypeKind::Int => Some(TypeTestTarget::Int),
            TypeKind::Float => Some(TypeTestTarget::Float),
            TypeKind::Bool => Some(TypeTestTarget::Bool),
            TypeKind::Str => Some(TypeTestTarget::Str),
            TypeKind::Bytes => Some(TypeTestTarget::Bytes),
            TypeKind::Entity => Some(TypeTestTarget::Entity),
            TypeKind::Vec2 => Some(TypeTestTarget::Vec2),
            TypeKind::Vec3 => Some(TypeTestTarget::VecN(3)),
            TypeKind::Vec4 => Some(TypeTestTarget::VecN(4)),
            TypeKind::Any => Some(TypeTestTarget::Any),
            TypeKind::List(None) => Some(TypeTestTarget::List),
            TypeKind::Dict(None) => Some(TypeTestTarget::Dict),
            TypeKind::List(Some(_)) => {
                self.error(target.span, "cannot test against parameterized `List[...]` (element types are erased at runtime)");
                None
            }
            TypeKind::Dict(Some(_)) => {
                self.error(target.span, "cannot test against parameterized `Dict[...]` (element types are erased at runtime)");
                None
            }
            TypeKind::Named(n) => {
                if let Some(cid) = self.classes.id_of(n) {
                    Some(TypeTestTarget::Class(cid))
                } else if let Some(own) = self.own_types.get(n) {
                    Some(TypeTestTarget::Struct(own.clone()))
                } else if self.api.struct_type(n).is_some() {
                    Some(TypeTestTarget::Struct(n.clone()))
                } else if self.script_names.contains(n) {
                    self.error(target.span, format!("`@script` class `{n}` cannot be used in a type test"));
                    None
                } else if self.lookup(n).is_some() {
                    self.error(target.span, format!("`{n}` is not a type"));
                    None
                } else {
                    self.error(target.span, format!("unknown type `{n}`"));
                    None
                }
            }
        };
        if let Some(t) = resolved {
            self.type_tests.insert(e.id, t);
        }
        Type::Bool
    }
}
