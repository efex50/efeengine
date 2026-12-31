//! Declarations and statements.

use super::*;

impl Checker<'_> {
    /// Binds the `@component` and `@event` class names as struct types.
    pub(super) fn declare_own_types(&mut self, program: &Program) {
        for r in program.components.iter().map(|c| &c.record).chain(&program.events) {
            let name = Ident { id: ExprId(0), name: r.name.clone(), span: r.span };
            let kind = BKind::StructType(r.struct_name.clone());
            self.define_module(&name, Binding { kind, ty: Type::Any, mutable: false, declared: true, span: r.span });
            self.own_types.insert(r.name.clone(), r.struct_name.clone());
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn run(&mut self, program: &Program) {
        self.declare_own_types(program);
        self.collect_class_hierarchy(program);
        self.collect_script_classes(program);
        // Pass 1: functions and module variables are visible everywhere.
        for (i, s) in program.stmts.iter().enumerate() {
            match &s.kind {
                StmtKind::Func(d) => self.register_func(i, s.span, d),
                StmtKind::Var { name, .. } => self.predeclare_var(i, name, true),
                StmtKind::Const { name, .. } => self.predeclare_var(i, name, false),
                _ => {}
            }
        }
        self.report_unresolved_bases();
        self.flatten_classes(program);
        // Pass 2a: top-level code in order.
        for (i, s) in program.stmts.iter().enumerate() {
            if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
                self.top_stmt(i, s);
            }
        }
        self.check_class_bodies(program);
        // Pass 2b: function bodies.
        let mut next_func = 0usize;
        for s in &program.stmts {
            if let StmtKind::Func(d) = &s.kind {
                self.check_func(next_func, d);
                next_func = next_func.saturating_add(1);
            }
        }
        self.check_pending_prelude();
        self.check_effects(program);
    }

    pub(super) fn register_func(&mut self, stmt: usize, span: Span, d: &FuncDecl) {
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
        let idx = crate::num::u32_of(self.funcs.len());
        let min = params.iter().filter(|p| p.default.is_none()).count();
        let max = params.len();
        self.funcs.push(FuncInfo {
            name: d.name.name.clone(),
            decl: d.name.id,
            span,
            stmt,
            params,
            ret,
            ret_declared,
            locals: Vec::new(),
            is_prelude: false,
        });
        self.set_sym(d.name.id, Symbol::Func(idx));
        let b = Binding { kind: BKind::Func(idx), ty: Type::Any, mutable: false, declared: true, span: d.name.span };
        if self.define_module(&d.name, b) && self.is_session {
            self.session_defs.retain(|x| x.name != d.name.name);
            self.session_defs.push(SessionDef { name: d.name.name.clone(), kind: SessionDefKind::Func { min_args: min, max_args: max } });
        }
    }

    pub(super) fn check_default(&mut self, e: &Expr, ty: &Type) -> Option<ConstValue> {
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

    pub(super) fn predeclare_var(&mut self, stmt: usize, name: &Ident, is_var: bool) {
        let b = if self.is_session {
            Binding { kind: BKind::SessionVar, ty: Type::Any, mutable: true, declared: false, span: name.span }
        } else if is_var {
            let idx = crate::num::u32_of(self.globals.len());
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn top_stmt(&mut self, idx: usize, s: &Stmt) {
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
    pub(super) fn finish_global(&mut self, name: &Ident, ty: Type, mutable: bool) {
        self.set_ty(name.id, ty.clone());
        let Some(b) = self.module.get_mut(&name.name) else { return };
        // In session mode every session name is a dynamic `Any`.
        if !self.is_session {
            b.ty = ty.clone();
        }
        b.declared = true;
        b.mutable = mutable;
        if let BKind::Global(g) = b.kind
            && let Some(gi) = self.globals.get_mut(crate::num::usize_of(g))
        {
            gi.ty = ty;
            gi.mutable = mutable;
        }
    }

    pub(super) fn set_sym_for_top(&mut self, name: &Ident) {
        let Some(b) = self.module.get(&name.name) else { return };
        let kind = b.kind.clone();
        if let Some(sym) = self.binding_symbol(&name.name, &kind) {
            self.set_sym(name.id, sym);
        }
    }

    /// The declared or inferred type of a variable, checking the initialiser.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn var_type(&mut self, _name: &Ident, ty: Option<&TypeExpr>, init: Option<&Expr>, infer: bool, _global: bool) -> Type {
        let declared = ty.map(|t| self.resolve_type(t, TyCtx::Var));
        match (declared, init) {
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
        }
    }

    pub(super) fn const_stmt(&mut self, name: &Ident, ty: Option<&TypeExpr>, init: &Expr, infer: bool, global: bool) {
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
            let stmt = self.module.get(&name.name).map_or(0, |_| 0usize);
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
                    let g = crate::num::u32_of(self.globals.len());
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

    #[expect(
        clippy::indexing_slicing,
        reason = "function indices are handed out by the checker for this list; the parameter count was checked, or the position comes from the same list"
    )]
    pub(super) fn check_func(&mut self, idx: usize, d: &FuncDecl) {
        let (ret, ret_declared, params) = {
            let f = &self.funcs[idx];
            (f.ret.clone(), f.ret_declared, f.params.clone())
        };
        let saved = std::mem::replace(
            &mut self.ctx,
            Ctx {
                locals: Vec::new(),
                ret: ret.clone(),
                ret_declared,
                in_func: true,
                loops: 0,
                current_class: None,
                owner: TraceOwner::Func(crate::num::u32_of(idx)),
            },
        );
        let saved_scopes = std::mem::take(&mut self.scopes);
        let saved_narrow = std::mem::take(&mut self.narrowed);
        let saved_frames = std::mem::take(&mut self.frames);
        self.frames.push(Frame::new(FrameKind::Func, 0));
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
        if !self.is_session && !self.checking_prelude {
            let side_dec = d.decorators.iter().find_map(|dec| CompiledSide::from_decorator(&dec.name.name));
            if d.name.name == "init" {
                if !d.params.is_empty() {
                    self.error(d.name.span, "`init` must take no parameters");
                }
            } else if let Some(side) = side_dec {
                let dec = side.decorator_name();
                let ok = d.params.len() == 1 && matches!(params[0].ty, Type::Float | Type::Any);
                if !ok {
                    self.error(d.name.span, format!("`@{dec}` function `{}` must take exactly one parameter, `dt: float`", d.name.name));
                }
                if let Some(rt) = &d.ret {
                    self.error(rt.span, format!("`@{dec}` function `{}` must return no value", d.name.name));
                } else if let Some(sp) = crate::ast::value_return(&d.body) {
                    self.error(sp, format!("`@{dec}` function `{}` must return no value", d.name.name));
                }
            } else if d.name.name == "frame" {
                let ok = d.params.len() == 1 && matches!(params[0].ty, Type::Float | Type::Any);
                if !ok {
                    self.error(d.name.span, "`frame` must take exactly one parameter, `dt: float`");
                }
            }
        }
        self.frames = saved_frames;
        let done = std::mem::replace(&mut self.ctx, saved);
        self.narrowed = saved_narrow;
        self.scopes = saved_scopes;
        self.funcs[idx].locals = done.locals;
    }

    // ---- statements ---------------------------------------------------------------------

    pub(super) fn block(&mut self, b: &Block) {
        self.push_scope();
        for s in &b.stmts {
            self.stmt(s);
        }
        self.pop_scope();
    }

    pub(super) fn cond(&mut self, e: &Expr) {
        let t = self.value_with(e, None);
        if t == Type::Vec2 {
            self.error(e.span, "a Vec2 cannot be used as a condition");
        } else if t.is_value() {
            self.error(e.span, format!("a {t} cannot be used as a condition (compare it with `null`)"));
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn stmt(&mut self, s: &Stmt) {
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
            StmtKind::Await(e) => self.check_await(s.span, e),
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
            StmtKind::Func(d) => {
                if self.ctx.in_func || !self.scopes.is_empty() {
                    self.check_local_func(s.span, d);
                }
            }
            StmtKind::Class(_) => {}
            StmtKind::If { arms, else_body } => {
                let saved = self.narrowed.clone();
                for (c, b) in arms {
                    self.cond(c);
                    let mut arm_narrow = Vec::new();
                    self.extract_narrowing(c, true, &mut arm_narrow);
                    let before_arm = self.narrowed.clone();
                    if let Some(trace) = self.trace.as_mut() {
                        let owner = self.ctx.owner;
                        for (slot, ty) in &arm_narrow {
                            trace.narrowings.push(TraceNarrowing { owner, span: b.span, slot: *slot, ty: ty.clone() });
                        }
                    }
                    for (slot, ty) in arm_narrow {
                        self.narrowed.insert(slot, ty);
                    }
                    self.block(b);
                    self.narrowed = before_arm;
                    self.strip_closure_mutated_narrowing();
                }
                if let Some(b) = else_body {
                    if arms.len() == 1
                        && let Some((c, _)) = arms.first()
                    {
                        let mut else_narrow = Vec::new();
                        self.extract_narrowing(c, false, &mut else_narrow);
                        if let Some(trace) = self.trace.as_mut() {
                            let owner = self.ctx.owner;
                            for (slot, ty) in &else_narrow {
                                trace.narrowings.push(TraceNarrowing { owner, span: b.span, slot: *slot, ty: ty.clone() });
                            }
                        }
                        for (slot, ty) in else_narrow {
                            self.narrowed.insert(slot, ty);
                        }
                    }
                    self.block(b);
                }
                self.narrowed = saved;
                self.strip_closure_mutated_narrowing();
                for (_, b) in arms {
                    self.invalidate_mutated_locals(b);
                }
                if let Some(b) = else_body {
                    self.invalidate_mutated_locals(b);
                }
            }
            StmtKind::While { cond, body } => {
                self.invalidate_mutated_locals(body);
                self.cond(cond);
                self.ctx.loops = self.ctx.loops.saturating_add(1);
                self.block(body);
                self.ctx.loops = self.ctx.loops.saturating_sub(1);
            }
            StmtKind::ForRange { var, start, end, body } => {
                for e in [start, end] {
                    let t = self.value_with(e, None);
                    self.coerce(e, &t, &Type::Int);
                    if t == Type::Float {
                        // `coerce` accepted nothing here: float is not an int.
                    }
                }
                self.invalidate_mutated_locals(body);
                self.push_scope();
                let vslot = self.declare_local(var, Type::Int, true, false);
                if let Some(l) = self.ctx.locals.get_mut(crate::num::usize_of(vslot)) {
                    l.is_loop_var = true;
                }
                self.ctx.loops = self.ctx.loops.saturating_add(1);
                self.block(body);
                self.ctx.loops = self.ctx.loops.saturating_sub(1);
                self.pop_scope();
            }
            StmtKind::ForIn { var, var2, iter, body } => {
                if let Some(payload) = self.events_read_loop(iter) {
                    if let Some(v2) = var2 {
                        self.error(v2.span, "`for ev in events.read(T)` has a single loop variable");
                    }
                    self.invalidate_mutated_locals(body);
                    self.push_scope();
                    let ty = payload.map_or(Type::Any, Type::Struct);
                    let vslot = self.declare_local(var, ty, true, false);
                    if let Some(l) = self.ctx.locals.get_mut(crate::num::usize_of(vslot)) {
                        l.is_loop_var = true;
                    }
                    self.ctx.loops = self.ctx.loops.saturating_add(1);
                    self.block(body);
                    self.ctx.loops = self.ctx.loops.saturating_sub(1);
                    self.pop_scope();
                    return;
                }
                let it = self.value_with(iter, None);
                let (elem, val) = match &it {
                    Type::List(t) => ((**t).clone(), Type::Any),
                    Type::Dict(k, v) => ((**k).clone(), (**v).clone()),
                    Type::Str => (Type::Str, Type::Any),
                    Type::Bytes => (Type::Int, Type::Any),
                    Type::Any => (Type::Any, Type::Any),
                    Type::Class(cid) if self.classes.is_script(*cid) => (Type::Any, Type::Any),
                    other => {
                        self.error(iter.span, format!("`{other}` is not iterable (expected a List, Dict, str or bytes)"));
                        (Type::Any, Type::Any)
                    }
                };
                if var2.is_some() && !matches!(it, Type::Dict(..) | Type::Any) {
                    self.error(iter.span, format!("`for k, v in` needs a Dict, found `{it}`"));
                }
                self.invalidate_mutated_locals(body);
                self.push_scope();
                let vslot = self.declare_local(var, elem, true, false);
                if let Some(l) = self.ctx.locals.get_mut(crate::num::usize_of(vslot)) {
                    l.is_loop_var = true;
                }
                if let Some(v2) = var2 {
                    let val_slot = self.declare_local(v2, val, true, false);
                    if let Some(l) = self.ctx.locals.get_mut(crate::num::usize_of(val_slot)) {
                        l.is_loop_var = true;
                    }
                }
                self.ctx.loops = self.ctx.loops.saturating_add(1);
                self.block(body);
                self.ctx.loops = self.ctx.loops.saturating_sub(1);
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

    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn check_pattern(&mut self, p: &Pattern, scrut: &Type) {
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

    pub(super) fn return_stmt(&mut self, s: &Stmt, e: Option<&Expr>) {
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

    pub(super) fn import(&mut self, path: &[Ident], alias: Option<&Ident>) {
        let Some(last) = path.last() else { return };
        let full = path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".");
        let span = path.first().map_or(last.span, |f| f.span.join(last.span));
        if full == "buke" || full.starts_with("buke.") {
            self.error(span, "the internal `buke` namespace cannot be imported directly");
            return;
        }
        if !self.ns_exists(&full) {
            self.error(span, format!("unknown namespace `{full}`"));
            return;
        }
        let bind = alias.unwrap_or(last);
        let b = Binding { kind: BKind::Namespace(full.clone()), ty: Type::Any, mutable: false, declared: true, span: bind.span };
        self.set_sym(bind.id, Symbol::Namespace(full));
        self.define_module(bind, b);
    }

    pub(super) fn import_from(&mut self, path: &[Ident], items: &[ImportItem]) {
        let Some(last) = path.last() else { return };
        let base = path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".");
        let span = path.first().map_or(last.span, |f| f.span.join(last.span));
        if base == "buke" || base.starts_with("buke.") {
            self.error(span, "the internal `buke` namespace cannot be imported directly");
            return;
        }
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
    pub(super) fn mod_component(&self, id: &str, name: &str) -> Option<String> {
        let full = format!("mod:{id}/{name}");
        self.api.struct_type(&full).is_some().then_some(full)
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr) {
        let mut invalidate_slot: Option<u32> = None;
        let target_ty = match &target.kind {
            ExprKind::Name(n) => match self.lookup_with_frame(n) {
                None => {
                    self.error(target.span, format!("unknown name `{n}`"));
                    Type::Any
                }
                Some((b, owner_frame)) => match &b.kind {
                    BKind::Local(slot) => {
                        if !b.declared {
                            self.error(target.span, format!("`{n}` is used before its declaration"));
                        }
                        if !b.mutable {
                            self.error(target.span, format!("cannot assign to the constant `{n}`"));
                        }
                        if owner_frame < self.current_frame() {
                            if let Some((cid, idx, by_cell)) = self.capture_local(owner_frame, *slot, false) {
                                self.record_capture_sym(target.id, cid, idx, by_cell);
                            }
                            if b.mutable {
                                self.mark_closure_mutation(owner_frame, *slot);
                            }
                        } else {
                            invalidate_slot = Some(*slot);
                            self.set_sym(target.id, Symbol::Local(*slot));
                        }
                        b.ty.clone()
                    }
                    BKind::Global(_) | BKind::SessionVar | BKind::Const(_) | BKind::PendingConst => {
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
                    BKind::Func(_)
                    | BKind::Namespace(_)
                    | BKind::EngineFn(..)
                    | BKind::StructType(_)
                    | BKind::Class(_)
                    | BKind::SessionFunc(..)
                    | BKind::Builtin(_) => {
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
                if matches!(obj.kind, ExprKind::Super) {
                    self.error(target.span, "cannot assign to `super`");
                    Type::Any
                } else if self.try_path(target).is_some() {
                    self.attr_expr(target, obj, field)
                } else {
                    let ot = self.value_with(obj, None);
                    if let Type::Class(cid) = ot {
                        // Class instances are mutable references, so field writes bypass `check_place`.
                        self.class_field_type(target, cid, field, true)
                    } else {
                        let t = self.field_type(&ot, field);
                        self.check_place(target);
                        // Writing a field of a captured outer local (e.g. `v.x = 1` on `v: Any`)
                        // may alter its value through the shared cell, so invalidate narrowing.
                        let mut root = target;
                        while let ExprKind::Attr(o, _) = &root.kind {
                            root = o;
                        }
                        if let ExprKind::Name(rn) = &root.kind
                            && let Some((rb, owner_frame)) = self.lookup_with_frame(rn)
                            && let BKind::Local(slot) = rb.kind
                        {
                            if owner_frame < self.current_frame() && rb.mutable {
                                self.mark_closure_mutation(owner_frame, slot);
                            } else {
                                invalidate_slot = Some(slot);
                            }
                        }
                        t
                    }
                }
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
        if let Some(slot) = invalidate_slot {
            self.narrowed.remove(&slot);
        }
    }

    // ---- expressions --------------------------------------------------------------------
}
