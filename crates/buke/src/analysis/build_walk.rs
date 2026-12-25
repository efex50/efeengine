//! AST traversal that links scopes, locals, captures, references and callable signatures.

use super::build_syntax::{MAX_WALK_DEPTH, blank_decl, docstring_of, join_path, push_decl, type_expr_text};
use super::*;
use crate::ast::{AssignOp, Block, Expr, ExprKind, FStrPart, FuncDecl, Ident, Param, Stmt, StmtKind, TypeExpr};
use crate::check::{ClosureId, LocalInfo, Symbol, TraceEffectKey, TraceOwner, Type};
use crate::diag::Span;
use crate::metadata::ClassId;
use std::collections::HashMap;

use super::build::{Builder, callable_sig_of, class_decl_at, effect_from_trace};

impl Builder<'_> {
    pub(super) fn walk_program(&mut self) {
        // Frame 0 is top-level `init` (`Checked::top_locals`).
        self.frame_slots.push(HashMap::new());
        for (i, s) in self.ck.program.stmts.iter().enumerate() {
            if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
                self.walk_stmt(s, true, i);
            }
        }
        self.frame_slots.pop();

        // Class bodies: field initializers, own `init` and own methods.
        let classes = self.ck.classes.classes.clone();
        for cls in &classes {
            let Some(decl) = class_decl_at(&self.ck.program, cls.stmt) else { continue };
            for f in &cls.fields {
                if f.declaring_class != cls.id {
                    continue;
                }
                if let Some(init_expr) = decl.fields.get(f.decl_index).and_then(|df| df.init.as_ref()) {
                    self.frame_slots.push(HashMap::new());
                    self.class_stack.push(None);
                    self.func_owner_stack.push(None);
                    self.walk_expr(init_expr, false);
                    self.func_owner_stack.pop();
                    self.class_stack.pop();
                    self.frame_slots.pop();
                }
            }
            if let Some(init) = &cls.init
                && init.has_own_init
                && let Some(m) = decl.methods.get(init.method_index)
            {
                let did = self.class_init_decls.get(&cls.id).copied();
                self.walk_method_body(cls.id, m, &init.locals, TraceOwner::ClassInit(cls.id), did);
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                if let Some(m) = decl.methods.get(rm.method_index) {
                    let did = self.class_method_decls.get(&(cls.id, rm.slot)).copied();
                    self.walk_method_body(cls.id, m, &rm.locals, TraceOwner::ClassMethod(cls.id, rm.slot), did);
                }
            }
        }

        // Top-level user functions.
        for (i, f) in self.ck.funcs.iter().enumerate() {
            if f.is_prelude {
                continue;
            }
            let Some(ast) = self.ck.func_decl(i) else { continue };
            let did = self.func_decl_ids.get(i).copied().flatten();
            let full = self.ck.program.stmts.get(f.stmt).map_or(ast.name.span, |s| s.span.join(ast.body.span));
            self.frame_slots.push(HashMap::new());
            self.owner_stack.push(TraceOwner::Func(crate::num::u32_of(i)));
            self.func_owner_stack.push(did);
            self.class_stack.push(None);
            let sid = self.push_scope(full, did, false, None);
            for (slot, p) in ast.params.iter().enumerate() {
                self.declare_local_ident(&p.name, crate::num::u32_of(slot), DeclKind::Param, &f.locals, p.ty.as_ref(), sid, false);
            }
            for s in &ast.body.stmts {
                self.walk_stmt(s, false, usize::MAX);
            }
            self.pop_scope();
            self.class_stack.pop();
            self.func_owner_stack.pop();
            self.owner_stack.pop();
            self.frame_slots.pop();
        }
    }

    fn walk_method_body(&mut self, cid: ClassId, m: &FuncDecl, locals: &[LocalInfo], owner: TraceOwner, did: Option<DeclId>) {
        let full = m.name.span.join(m.body.span);
        self.frame_slots.push(HashMap::new());
        self.owner_stack.push(owner);
        self.func_owner_stack.push(did);
        self.class_stack.push(Some(cid));
        let sid = self.push_scope(full, did, false, None);
        // Slot 0 is implicit `self`.
        let mut self_decl = blank_decl("self".into(), DeclKind::SelfParam, m.name.span, m.name.span);
        self_decl.scope = Some(sid);
        self_decl.class = Some(cid);
        self_decl.func_owner = did;
        self_decl.ty = Type::Class(cid);
        self_decl.is_synthetic = true;
        if let Some(info) = locals.first() {
            self_decl.capture_state =
                Some(LocalCaptureState { in_cell: info.in_cell, captured_by_closure: info.captured_by_closure, is_loop_var: false });
        }
        let self_id = push_decl(self.index, self_decl);
        if let Some(m_slots) = self.frame_slots.last_mut() {
            m_slots.insert(0, self_id);
        }
        if let Some(s) = self.index.scopes.get_mut(sid.idx()) {
            s.decls.push(self_id);
        }
        for (i, p) in m.params.iter().enumerate() {
            let slot = crate::num::u32_of(i.saturating_add(1));
            self.declare_local_ident(&p.name, slot, DeclKind::Param, locals, p.ty.as_ref(), sid, false);
        }
        for s in &m.body.stmts {
            self.walk_stmt(s, false, usize::MAX);
        }
        self.pop_scope();
        self.class_stack.pop();
        self.func_owner_stack.pop();
        self.owner_stack.pop();
        self.frame_slots.pop();
    }

    fn current_locals(&self) -> &[LocalInfo] {
        match self.cur_owner() {
            TraceOwner::TopLevel => &self.ck.top_locals,
            TraceOwner::Func(i) => self.ck.funcs.get(crate::num::usize_of(i)).map_or(&[], |f| f.locals.as_slice()),
            TraceOwner::Closure(cid) => self.ck.closures.get(cid.idx()).map_or(&[], |c| c.locals.as_slice()),
            TraceOwner::ClassInit(cid) => self.ck.classes.get(cid).and_then(|c| c.init.as_ref()).map_or(&[], |i| i.locals.as_slice()),
            TraceOwner::ClassMethod(cid, slot) => {
                self.ck.classes.get(cid).and_then(|c| c.methods.get(crate::num::usize_of(slot))).map_or(&[], |m| m.locals.as_slice())
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "explicit local declaration parameters avoid extra wrapper structs")]
    fn declare_local_ident(
        &mut self,
        ident: &Ident,
        slot: u32,
        kind: DeclKind,
        locals: &[LocalInfo],
        written: Option<&TypeExpr>,
        scope_id: ScopeId,
        is_loop: bool,
    ) -> DeclId {
        let info = locals.get(crate::num::usize_of(slot));
        let mut d = blank_decl(ident.name.clone(), kind, ident.span, ident.span);
        d.ast_id = Some(ident.id);
        d.scope = Some(scope_id);
        d.class = self.cur_class();
        d.func_owner = self.cur_func_owner();
        d.ty = info.map_or_else(|| self.ck.ty(ident.id).clone(), |l| l.ty.clone());
        d.written_ty = written.map(type_expr_text);
        d.is_mutable = info.is_some_and(|l| l.mutable);
        d.capture_state = info.map(|l| LocalCaptureState {
            in_cell: l.in_cell,
            captured_by_closure: l.captured_by_closure,
            is_loop_var: is_loop || l.is_loop_var,
        });
        let did = push_decl(self.index, d);
        if let Some(map) = self.frame_slots.last_mut() {
            map.insert(slot, did);
        }
        if let Some(s) = self.index.scopes.get_mut(scope_id.idx()) {
            s.decls.push(did);
        }
        did
    }

    fn callable_sig_of_expr(&self, e: &Expr) -> Option<CallableSig> {
        match self.ck.symbol(e.id)? {
            Symbol::Closure(cid) => self.index.closures.iter().find(|c| c.id == *cid).map(|c| c.sig.clone()),
            Symbol::Func(fi) => self
                .func_decl_ids
                .get(crate::num::usize_of(*fi))
                .copied()
                .flatten()
                .and_then(|id| self.index.decl(id).and_then(|d| d.signature.clone())),
            Symbol::BoundMethod { class, slot, .. } => {
                self.index.class(*class).and_then(|c| c.methods.get(crate::num::usize_of(*slot))).and_then(|m| m.sig.clone())
            }
            Symbol::Local(slot) => {
                self.frame_slots.last().and_then(|m| m.get(slot)).and_then(|&id| self.index.decl(id).and_then(|d| d.signature.clone()))
            }
            Symbol::Global(g) => self
                .global_decl_ids
                .get(crate::num::usize_of(*g))
                .copied()
                .flatten()
                .and_then(|id| self.index.decl(id).and_then(|d| d.signature.clone())),
            Symbol::Capture { closure, index, .. } => {
                let cap = self.ck.closures.get(closure.idx())?.captures.get(crate::num::usize_of(*index))?;
                let did = self.frame_slots.get(crate::num::usize_of(cap.origin_frame))?.get(&cap.origin_slot).copied()?;
                self.index.decl(did)?.signature.clone()
            }
            Symbol::Builtin(_)
            | Symbol::EngineFn { .. }
            | Symbol::Session(_)
            | Symbol::Namespace(_)
            | Symbol::Const(_)
            | Symbol::Method(_)
            | Symbol::StructType(_)
            | Symbol::Class(_)
            | Symbol::ClassField { .. }
            | Symbol::ClassMethod { .. }
            | Symbol::DynMethod { .. } => None,
        }
    }

    fn walk_stmt(&mut self, s: &Stmt, top_level: bool, stmt_idx: usize) {
        if self.depth >= MAX_WALK_DEPTH {
            return;
        }
        self.depth = self.depth.saturating_add(1);
        self.walk_stmt_inner(s, top_level, stmt_idx);
        self.depth = self.depth.saturating_sub(1);
    }

    fn import_target_of(&self, id: ExprId) -> Option<ImportTarget> {
        self.ck.symbol(id).and_then(|sym| match sym {
            Symbol::Namespace(ns) => Some(ImportTarget::Namespace(ns.clone())),
            Symbol::EngineFn { namespace, name } => Some(ImportTarget::EngineFn { namespace: namespace.clone(), name: name.clone() }),
            Symbol::StructType(st) => Some(ImportTarget::StructType(st.clone())),
            Symbol::Local(_)
            | Symbol::Global(_)
            | Symbol::Func(_)
            | Symbol::Builtin(_)
            | Symbol::Session(_)
            | Symbol::Const(_)
            | Symbol::Method(_)
            | Symbol::Class(_)
            | Symbol::ClassField { .. }
            | Symbol::ClassMethod { .. }
            | Symbol::BoundMethod { .. }
            | Symbol::DynMethod { .. }
            | Symbol::Capture { .. }
            | Symbol::Closure(_) => None,
        })
    }

    fn walk_stmt_inner(&mut self, s: &Stmt, top_level: bool, stmt_idx: usize) {
        match &s.kind {
            StmtKind::Var { name, ty, init, .. } => {
                let mut init_sig = None;
                if let Some(e) = init {
                    self.walk_expr(e, false);
                    init_sig = self.callable_sig_of_expr(e);
                }
                match self.ck.symbol(name.id) {
                    Some(Symbol::Global(g)) => {
                        let gi = self.ck.globals.get(crate::num::usize_of(*g));
                        let mut d = blank_decl(name.name.clone(), DeclKind::Var, name.span, s.span);
                        d.ast_id = Some(name.id);
                        d.ty = gi.map_or_else(|| self.ck.ty(name.id).clone(), |x| x.ty.clone());
                        d.written_ty = ty.as_ref().map(type_expr_text);
                        d.signature = init_sig;
                        d.is_mutable = gi.is_none_or(|x| x.mutable);
                        let did = push_decl(self.index, d);
                        self.index.module_decls.push(did);
                        if let Some(slot) = self.global_decl_ids.get_mut(crate::num::usize_of(*g)) {
                            *slot = Some(did);
                        }
                    }
                    Some(Symbol::Local(slot)) => {
                        let locals = self.current_locals().to_vec();
                        if let Some(sid) = self.cur_scope() {
                            let did = self.declare_local_ident(name, *slot, DeclKind::Var, &locals, ty.as_ref(), sid, false);
                            if let Some(d) = self.index.decls.get_mut(did.idx()) {
                                d.signature = init_sig;
                                d.full_span = s.span;
                            }
                        }
                    }
                    _ => {}
                }
                let _ = stmt_idx;
            }
            StmtKind::Const { name, ty, init, .. } => {
                self.walk_expr(init, false);
                let init_sig = self.callable_sig_of_expr(init);
                let val = match self.ck.symbol(name.id) {
                    Some(Symbol::Const(v)) => Some(v.clone()),
                    _ => None,
                };
                if top_level {
                    let mut d = blank_decl(name.name.clone(), DeclKind::Const, name.span, s.span);
                    d.ast_id = Some(name.id);
                    d.ty = self.ck.ty(name.id).clone();
                    d.written_ty = ty.as_ref().map(type_expr_text);
                    d.const_value = val;
                    d.signature = init_sig;
                    let did = push_decl(self.index, d);
                    self.index.module_decls.push(did);
                    if let Some(Symbol::Global(g)) = self.ck.symbol(name.id)
                        && let Some(slot) = self.global_decl_ids.get_mut(crate::num::usize_of(*g))
                    {
                        *slot = Some(did);
                    }
                } else if let Some(Symbol::Local(slot)) = self.ck.symbol(name.id) {
                    let locals = self.current_locals().to_vec();
                    if let Some(sid) = self.cur_scope() {
                        let did = self.declare_local_ident(name, *slot, DeclKind::Const, &locals, ty.as_ref(), sid, false);
                        if let Some(d) = self.index.decls.get_mut(did.idx()) {
                            d.signature = init_sig;
                            d.full_span = s.span;
                        }
                    }
                } else if let Some(sid) = self.cur_scope() {
                    let mut d = blank_decl(name.name.clone(), DeclKind::Const, name.span, s.span);
                    d.ast_id = Some(name.id);
                    d.scope = Some(sid);
                    d.class = self.cur_class();
                    d.func_owner = self.cur_func_owner();
                    d.ty = self.ck.ty(name.id).clone();
                    d.written_ty = ty.as_ref().map(type_expr_text);
                    d.const_value = val;
                    d.signature = init_sig;
                    let did = push_decl(self.index, d);
                    if let Some(sc) = self.index.scopes.get_mut(sid.idx()) {
                        sc.decls.push(did);
                    }
                }
            }
            StmtKind::Assign { target, op, value } => {
                self.walk_expr(target, false);
                self.walk_expr(value, false);
                if *op == AssignOp::Set {
                    let rhs_sig = self.callable_sig_of_expr(value);
                    let target_decl = match self.ck.symbol(target.id) {
                        Some(Symbol::Local(slot)) => self.frame_slots.last().and_then(|m| m.get(slot).copied()),
                        Some(Symbol::Global(g)) => self.global_decl_ids.get(crate::num::usize_of(*g)).copied().flatten(),
                        _ => None,
                    };
                    if let Some(did) = target_decl
                        && let Some(d) = self.index.decls.get_mut(did.idx())
                    {
                        d.signature = rhs_sig;
                    }
                }
            }
            StmtKind::Return(opt) => {
                if let Some(e) = opt {
                    self.walk_expr(e, false);
                }
            }
            StmtKind::Await(e) => self.walk_expr(e, false),
            StmtKind::Expr(e) => self.walk_expr(e, false),
            StmtKind::Import { path, alias } => {
                if let Some(bind) = alias.as_ref().or_else(|| path.last()) {
                    let mut d = blank_decl(bind.name.clone(), DeclKind::Import, bind.span, s.span);
                    d.ast_id = Some(bind.id);
                    d.import_path = Some(join_path(path));
                    d.import_target = self.import_target_of(bind.id);
                    let did = push_decl(self.index, d);
                    self.index.module_decls.push(did);
                }
            }
            StmtKind::FromImport { path, items } => {
                let base = join_path(path);
                for it in items {
                    let bind = it.alias.as_ref().unwrap_or(&it.name);
                    let mut d = blank_decl(bind.name.clone(), DeclKind::Import, bind.span, s.span);
                    d.ast_id = Some(bind.id);
                    d.import_path = Some(format!("{base}.{}", it.name.name));
                    d.import_target = self.import_target_of(bind.id);
                    let did = push_decl(self.index, d);
                    self.index.module_decls.push(did);
                }
            }
            StmtKind::Func(d) => self.walk_local_func(s.span, d),
            StmtKind::Class(_) => {}
            StmtKind::If { arms, else_body } => {
                for (c, b) in arms {
                    self.walk_expr(c, false);
                    let sid = self.push_scope(b.span, self.cur_func_owner(), false, None);
                    self.apply_narrowings(sid, b.span);
                    for st in &b.stmts {
                        self.walk_stmt(st, false, usize::MAX);
                    }
                    self.pop_scope();
                }
                if let Some(b) = else_body {
                    let sid = self.push_scope(b.span, self.cur_func_owner(), false, None);
                    self.apply_narrowings(sid, b.span);
                    for st in &b.stmts {
                        self.walk_stmt(st, false, usize::MAX);
                    }
                    self.pop_scope();
                }
            }
            StmtKind::While { cond, body } => {
                self.walk_expr(cond, false);
                self.walk_block(body);
            }
            StmtKind::ForRange { var, start, end, body } => {
                self.walk_expr(start, false);
                self.walk_expr(end, false);
                let sid = self.push_scope(s.span.join(body.span), self.cur_func_owner(), false, None);
                if let Some(Symbol::Local(slot)) = self.ck.symbol(var.id) {
                    let locals = self.current_locals().to_vec();
                    self.declare_local_ident(var, *slot, DeclKind::Var, &locals, None, sid, true);
                }
                for st in &body.stmts {
                    self.walk_stmt(st, false, usize::MAX);
                }
                self.pop_scope();
            }
            StmtKind::ForIn { var, var2, iter, body } => {
                self.walk_expr(iter, false);
                let sid = self.push_scope(s.span.join(body.span), self.cur_func_owner(), false, None);
                let locals = self.current_locals().to_vec();
                for v in [Some(var), var2.as_ref()].into_iter().flatten() {
                    if let Some(Symbol::Local(slot)) = self.ck.symbol(v.id) {
                        self.declare_local_ident(v, *slot, DeclKind::Var, &locals, None, sid, true);
                    }
                }
                for st in &body.stmts {
                    self.walk_stmt(st, false, usize::MAX);
                }
                self.pop_scope();
            }
            StmtKind::Match { scrutinee, arms } => {
                self.walk_expr(scrutinee, false);
                for a in arms {
                    self.walk_block(&a.body);
                }
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Pass => {}
        }
    }

    fn walk_block(&mut self, b: &Block) {
        self.push_scope(b.span, self.cur_func_owner(), false, None);
        for st in &b.stmts {
            self.walk_stmt(st, false, usize::MAX);
        }
        self.pop_scope();
    }

    fn walk_local_func(&mut self, stmt_span: Span, d: &FuncDecl) {
        let Some(cid) = self.ck.closures.iter().find(|c| c.is_named && c.node_id == d.name.id).map(|c| c.id) else {
            return;
        };
        let Some(info) = self.ck.closures.get(cid.idx()).cloned() else { return };
        let full = stmt_span.join(d.body.span);
        let sig = callable_sig_of(self.src, self.index, &info.params, Some(&d.params), &info.ret, info.ret_declared, false, false);
        let mut decl = blank_decl(d.name.name.clone(), DeclKind::LocalFunc, d.name.span, full);
        decl.ast_id = Some(d.name.id);
        decl.scope = self.cur_scope();
        decl.class = self.cur_class();
        decl.func_owner = self.cur_func_owner();
        decl.ty = Type::Callable;
        decl.signature = Some(sig.clone());
        decl.doc = docstring_of(&d.body);
        decl.effect = effect_from_trace(self.trace, TraceEffectKey::Closure(cid));
        let did = push_decl(self.index, decl);
        if let Some(Symbol::Local(slot)) = self.ck.symbol(d.name.id)
            && let Some(map) = self.frame_slots.last_mut()
        {
            map.insert(*slot, did);
        }
        if let Some(sid) = self.cur_scope()
            && let Some(sc) = self.index.scopes.get_mut(sid.idx())
        {
            sc.decls.push(did);
        }
        self.push_closure_semantic(cid, did, &info.name, true, info.is_recursive, sig, &info.captures);
        self.walk_closure_body(cid, did, full, &d.params, &info.locals, &d.body);
    }

    #[expect(clippy::too_many_arguments, reason = "explicit closure metadata avoids extra wrapper structs")]
    fn push_closure_semantic(
        &mut self,
        cid: ClosureId,
        did: DeclId,
        name: &str,
        is_named: bool,
        is_recursive: bool,
        sig: CallableSig,
        captures: &[crate::check::CaptureSpec],
    ) {
        let entries = captures
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let origin_decl = self.frame_slots.get(crate::num::usize_of(c.origin_frame)).and_then(|m| m.get(&c.origin_slot).copied());
                let origin_span = origin_decl.and_then(|id| self.index.decl(id)).map_or(Span::default(), |d| d.span);
                CaptureEntry {
                    slot: crate::num::u32_of(i),
                    origin_decl,
                    origin_name: c.name.clone(),
                    origin_span,
                    ty: c.ty.clone(),
                    by_cell: c.by_cell,
                    is_self: c.is_self,
                }
            })
            .collect();
        self.index.closures.push(ClosureSemantic {
            id: cid,
            decl: did,
            name: name.to_string(),
            is_named,
            is_recursive,
            sig,
            captures: entries,
            effect: effect_from_trace(self.trace, TraceEffectKey::Closure(cid)),
        });
    }

    fn walk_closure_body(&mut self, cid: ClosureId, did: DeclId, full: Span, params: &[Param], locals: &[LocalInfo], body: &Block) {
        self.frame_slots.push(HashMap::new());
        self.owner_stack.push(TraceOwner::Closure(cid));
        self.func_owner_stack.push(Some(did));
        let sid = self.push_scope(full, Some(did), true, Some(cid));
        for (slot, p) in params.iter().enumerate() {
            self.declare_local_ident(&p.name, crate::num::u32_of(slot), DeclKind::Param, locals, p.ty.as_ref(), sid, false);
        }
        for st in &body.stmts {
            self.walk_stmt(st, false, usize::MAX);
        }
        self.pop_scope();
        self.func_owner_stack.pop();
        self.owner_stack.pop();
        self.frame_slots.pop();
    }

    fn record_ref(&mut self, expr_id: ExprId, span: Span, name: String, target: RefTarget) {
        let ty = self.ck.ty(expr_id).clone();
        let idx = self.index.references.len();
        self.index.references.push(Reference { expr_id, span, name, ty, target });
        self.index.ref_by_expr.insert(expr_id, idx);
    }

    fn walk_expr(&mut self, e: &Expr, is_callee: bool) {
        if self.depth >= MAX_WALK_DEPTH {
            return;
        }
        self.depth = self.depth.saturating_add(1);
        self.walk_expr_inner(e, is_callee);
        self.depth = self.depth.saturating_sub(1);
    }

    fn walk_expr_inner(&mut self, e: &Expr, is_callee: bool) {
        if let Some(slot) = self.index.expr_spans.get_mut(e.id.idx()) {
            *slot = e.span;
        }
        if let Some(&ak) = self.ck.awaits.get(&e.id) {
            self.record_ref(e.id, e.span, "await".into(), RefTarget::Await(ak));
        }
        match &e.kind {
            ExprKind::Super => {
                if let Some(cid) = self.cur_class() {
                    let parent = self.ck.classes.get(cid).and_then(|c| c.parent);
                    self.index.super_refs.push((e.span, cid, parent));
                }
            }
            ExprKind::Name(n) => {
                let target = self.resolve_symbol_ref(n, e.id, is_callee);
                self.record_ref(e.id, e.span, n.clone(), target);
            }
            ExprKind::Attr(obj, field) => {
                self.walk_expr(obj, false);
                if matches!(obj.kind, ExprKind::Super)
                    && let Some(cid) = self.cur_class()
                    && let Some(pid) = self.ck.classes.get(cid).and_then(|c| c.parent)
                    && let Some(parent) = self.ck.classes.get(pid)
                {
                    let (slot, decl) = if field.name == "init" {
                        (None, self.class_init_decls.get(&parent.id).copied())
                    } else if let Some(pm) = parent.methods.iter().find(|m| m.name == field.name) {
                        (Some(pm.slot), self.class_method_decls.get(&(pm.declaring_class, pm.slot)).copied())
                    } else {
                        (None, None)
                    };
                    self.record_ref(
                        field.id,
                        field.span,
                        field.name.clone(),
                        RefTarget::SuperMethod { caller_class: cid, parent_class: pid, declaring_class: pid, slot, decl },
                    );
                } else {
                    let target = self.resolve_symbol_ref(&field.name, e.id, is_callee);
                    self.record_ref(e.id, field.span, field.name.clone(), target);
                }
            }
            ExprKind::Call { callee, args } => {
                if let Some(st) = self.ck.super_calls.get(&e.id) {
                    let decl = match st.slot {
                        None => self.class_init_decls.get(&st.declaring_class).copied(),
                        Some(slot) => self.class_method_decls.get(&(st.declaring_class, slot)).copied(),
                    };
                    let (span, name) = match &callee.kind {
                        ExprKind::Attr(obj, field) => {
                            if matches!(obj.kind, ExprKind::Super)
                                && let Some(cid) = self.cur_class()
                            {
                                let parent = self.ck.classes.get(cid).and_then(|c| c.parent);
                                self.index.super_refs.push((obj.span, cid, parent));
                            }
                            (field.span, field.name.clone())
                        }
                        ExprKind::Int(_)
                        | ExprKind::Float(_)
                        | ExprKind::Str(_)
                        | ExprKind::FStr(_)
                        | ExprKind::Bool(_)
                        | ExprKind::Null
                        | ExprKind::Name(_)
                        | ExprKind::List(_)
                        | ExprKind::Dict(_)
                        | ExprKind::Unary(..)
                        | ExprKind::Binary(..)
                        | ExprKind::Call { .. }
                        | ExprKind::Index(..)
                        | ExprKind::Super
                        | ExprKind::Fn(_)
                        | ExprKind::TypeTest { .. }
                        | ExprKind::Error => (callee.span, "super".into()),
                    };
                    self.record_ref(
                        e.id,
                        span,
                        name,
                        RefTarget::SuperMethod {
                            caller_class: st.caller_class,
                            parent_class: st.parent_class,
                            declaring_class: st.declaring_class,
                            slot: st.slot,
                            decl,
                        },
                    );
                } else {
                    self.walk_expr(callee, true);
                }
                for a in args {
                    self.walk_expr(&a.value, false);
                }
            }
            ExprKind::Fn(f) => {
                if let Some(Symbol::Closure(cid_ref)) = self.ck.symbol(e.id)
                    && let Some(info) = self.ck.closures.get(cid_ref.idx()).cloned()
                {
                    let cid = *cid_ref;
                    let sig =
                        callable_sig_of(self.src, self.index, &info.params, Some(&f.params), &info.ret, info.ret_declared, false, false);
                    let mut decl = blank_decl(info.name.clone(), DeclKind::Lambda, e.span, e.span);
                    decl.ast_id = Some(e.id);
                    decl.scope = self.cur_scope();
                    decl.class = self.cur_class();
                    decl.func_owner = self.cur_func_owner();
                    decl.ty = Type::Callable;
                    decl.signature = Some(sig.clone());
                    decl.effect = effect_from_trace(self.trace, TraceEffectKey::Closure(cid));
                    decl.is_synthetic = true;
                    let did = push_decl(self.index, decl);
                    self.push_closure_semantic(cid, did, &info.name, false, false, sig, &info.captures);
                    self.record_ref(e.id, e.span, info.name.clone(), RefTarget::Closure(cid, did));
                    self.walk_closure_body(cid, did, e.span, &f.params, &info.locals, &f.body);
                } else {
                    for s in &f.body.stmts {
                        self.walk_stmt(s, false, usize::MAX);
                    }
                }
            }
            ExprKind::TypeTest { value, target, .. } => {
                self.walk_expr(value, false);
                if let Some(tt) = self.ck.type_tests.get(&e.id) {
                    self.record_ref(e.id, target.span, format_type_test_in(self.index, tt), RefTarget::TypeTest(tt.clone()));
                }
            }
            ExprKind::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr { expr, .. } = p {
                        self.walk_expr(expr, false);
                    }
                }
            }
            ExprKind::List(items) => {
                for it in items {
                    self.walk_expr(it, false);
                }
            }
            ExprKind::Dict(pairs) => {
                for (k, v) in pairs {
                    self.walk_expr(k, false);
                    self.walk_expr(v, false);
                }
            }
            ExprKind::Unary(_, x) => self.walk_expr(x, false),
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                self.walk_expr(l, false);
                self.walk_expr(r, false);
            }
            ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Str(_) | ExprKind::Bool(_) | ExprKind::Null | ExprKind::Error => {}
        }
    }

    fn resolve_symbol_ref(&self, name: &str, expr_id: ExprId, is_callee: bool) -> RefTarget {
        let Some(sym) = self.ck.symbol(expr_id) else {
            return RefTarget::Unresolved;
        };
        match sym {
            Symbol::Local(slot) => {
                self.frame_slots.last().and_then(|m| m.get(slot).copied()).map_or(RefTarget::Unresolved, RefTarget::Decl)
            }
            Symbol::Global(g) => {
                self.global_decl_ids.get(crate::num::usize_of(*g)).copied().flatten().map_or(RefTarget::Unresolved, RefTarget::Decl)
            }
            Symbol::Func(fi) => {
                let idx = crate::num::usize_of(*fi);
                if self.ck.funcs.get(idx).is_some_and(|f| f.is_prelude)
                    && let Some(did) = self.prelude_by_name.get(name).copied()
                    && let Some(d) = self.index.decl(did)
                {
                    return RefTarget::PreludeFunc { name: name.to_string(), decl: did, span: d.span };
                }
                self.func_decl_ids.get(idx).copied().flatten().map_or(RefTarget::Unresolved, RefTarget::Decl)
            }
            Symbol::Capture { closure, index, by_cell } => {
                let cap = self.ck.closures.get(closure.idx()).and_then(|c| c.captures.get(crate::num::usize_of(*index)));
                let (decl, is_self) = cap.map_or((None, false), |c| {
                    let did = self.frame_slots.get(crate::num::usize_of(c.origin_frame)).and_then(|m| m.get(&c.origin_slot).copied());
                    (did, c.is_self)
                });
                RefTarget::Capture { decl, closure: *closure, index: *index, by_cell: *by_cell, is_self }
            }
            Symbol::Class(cid) => {
                let Some(class_decl) = self.class_decl_ids.get(cid).copied() else {
                    return RefTarget::Unresolved;
                };
                if is_callee {
                    let init_decl = self.index.class(*cid).and_then(|c| c.init.as_ref()).map(|i| i.decl);
                    RefTarget::ClassCtor { class: *cid, decl: class_decl, init_decl }
                } else {
                    RefTarget::Decl(class_decl)
                }
            }
            Symbol::ClassField { class, slot } => {
                let Some(m) = self.index.class(*class).and_then(|c| c.fields.get(crate::num::usize_of(*slot))) else {
                    return RefTarget::Unresolved;
                };
                RefTarget::ClassField { class: *class, declaring_class: m.declaring_class, slot: *slot, decl: m.decl }
            }
            Symbol::ClassMethod { class, slot, declaring_class, .. } => {
                let Some(m) = self.index.class(*class).and_then(|c| c.methods.get(crate::num::usize_of(*slot))) else {
                    return RefTarget::Unresolved;
                };
                RefTarget::ClassMethod {
                    class: *class,
                    declaring_class: *declaring_class,
                    slot: *slot,
                    decl: m.decl,
                    overrides: m.overrides.clone(),
                }
            }
            Symbol::BoundMethod { class, slot, .. } => {
                let Some(m) = self.index.class(*class).and_then(|c| c.methods.get(crate::num::usize_of(*slot))) else {
                    return RefTarget::Unresolved;
                };
                RefTarget::BoundMethod {
                    class: *class,
                    declaring_class: m.declaring_class,
                    slot: *slot,
                    decl: m.decl,
                    overrides: m.overrides.clone(),
                }
            }
            Symbol::EngineFn { namespace, name } => RefTarget::EngineFn { namespace: namespace.clone(), name: name.clone() },
            Symbol::Namespace(ns) => RefTarget::Namespace(ns.clone()),
            Symbol::StructType(s) => RefTarget::StructType(s.clone()),
            Symbol::Builtin(b) => RefTarget::Builtin(*b),
            Symbol::Method(m) => RefTarget::Method(*m),
            Symbol::DynMethod { builtin } => RefTarget::DynMethod { builtin: *builtin },
            Symbol::Const(_) => self.index.resolve_name(name, self.cur_scope()).map_or(RefTarget::Unresolved, |d| RefTarget::Decl(d.id)),
            Symbol::Closure(cid) => {
                self.index.closures.iter().find(|c| c.id == *cid).map_or(RefTarget::Unresolved, |c| RefTarget::Closure(*cid, c.decl))
            }
            Symbol::Session(_) => RefTarget::Unresolved,
        }
    }
}
