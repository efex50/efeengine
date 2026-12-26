//! Lexical capture analysis, nested `func` / `fn` checking and cell promotion (§5.1).
//!
//! Mutable captured locals and parameters (plus recursive named local functions) are promoted to
//! `HeapObj::Cell` once in their declaring frame so every read and write in every function shares
//! one cell. Immutable constants (including `self`) capture their value. Captures propagate
//! transitively across intermediate frames and are sorted by `(origin_frame, origin_slot)` when
//! each closure finishes so the layout is deterministic and independent of use order.

use super::*;
use crate::metadata::ClassId;

/// Dense index of a nested named `func` or `fn` expression in [`Checked::closures`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClosureId(pub u32);

impl ClosureId {
    pub fn idx(self) -> usize {
        crate::num::usize_of(self.0)
    }
}

/// One captured outer local binding held inside a closure environment.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureSpec {
    /// Lexical frame depth of the declaring activation (0 = top-level `init`/`$repl_eval`).
    pub origin_frame: u32,
    /// Slot index in the declaring activation's `locals` vector.
    pub origin_slot: u32,
    /// Source name (used by debugging metadata).
    pub name: String,
    /// Inner static type of the binding (not wrapped in a cell type).
    pub ty: Type,
    /// True when stored as a `HeapObj::Cell`; false when an immutable value is copied directly.
    pub by_cell: bool,
    /// `None` when read directly from the immediate parent's `homes[origin_slot]`; `Some(i)`
    /// when forwarded from capture slot `i` of the immediate parent closure.
    pub parent_capture: Option<u32>,
    /// True when this capture holds the enclosing method's implicit `self`.
    pub is_self: bool,
}

/// Checked metadata and body for a nested named `func` or `fn` expression.
#[derive(Clone, Debug)]
#[expect(clippy::struct_excessive_bools, reason = "independent checked closure flags")]
pub struct ClosureInfo {
    pub id: ClosureId,
    /// Source name for a nested `func`, or synthesized `<fn:line:col>` for an anonymous `fn`.
    pub name: String,
    /// Declaring identifier id (`FuncDecl::name.id`) or `ExprKind::Fn` node id.
    pub node_id: ExprId,
    pub span: Span,
    pub params: Vec<ParamInfo>,
    pub ret: Type,
    pub ret_declared: bool,
    /// True when written as `fn(...) -> T: expr`, returning `expr` implicitly (`null` if `Void`).
    pub expr_body: bool,
    /// Locals owned by this closure (parameters are `0..params.len()`; hidden `$env` is excluded).
    pub locals: Vec<LocalInfo>,
    /// Captures ordered by `(origin_frame, origin_slot)`.
    pub captures: Vec<CaptureSpec>,
    /// Body AST cloned during checking so codegen never searches enclosing trees.
    pub body: Block,
    /// Enclosing class id for lexical `super.method(...)` resolution inside closures.
    pub current_class: Option<ClassId>,
    /// Capture slot holding the enclosing method's `self` when `super` is used in this closure.
    pub super_self_capture: Option<u32>,
    /// True for nested named `func` declarations.
    pub is_named: bool,
    /// True when a named local function references itself (directly or transitively).
    pub is_recursive: bool,
    /// True when emitted from `prelude.buke` (marked synthetic in debug metadata).
    pub is_prelude: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameKind {
    /// Top-level `init` / `$repl_eval` (frame 0).
    Top,
    /// Top-level user function or class method/init.
    Func,
    /// Class field initializer (isolated from outer locals).
    FieldInit,
    /// Nested named `func` or `fn` expression.
    Closure(ClosureId),
}

/// Active activation frame tracked while checking statements and nested closures.
pub(super) struct Frame {
    pub kind: FrameKind,
    /// Index into `Checker::scopes` where this frame's own scopes start.
    pub scope_base: usize,
    /// Saved `Checker::ctx` while a child closure or isolated frame is being checked.
    pub saved_ctx: Option<Ctx>,
    /// Saved `Checker::narrowed` while a child closure is being checked.
    pub saved_narrow: Option<HashMap<u32, Type>>,
    /// Captures accumulated for `FrameKind::Closure`.
    pub captures: Vec<CaptureSpec>,
    /// `ExprId`s whose `Symbol::Capture` refers to this closure (remapped when sorting captures).
    pub capture_exprs: Vec<ExprId>,
    /// Direct child closures checked inside this frame (for remapping `parent_capture`).
    pub child_closures: Vec<ClosureId>,
    /// Capture slot holding enclosing `self` if `super` was used inside this closure.
    pub super_self_capture: Option<u32>,
}

impl Frame {
    pub(super) fn new(kind: FrameKind, scope_base: usize) -> Self {
        Frame {
            kind,
            scope_base,
            saved_ctx: None,
            saved_narrow: None,
            captures: Vec::new(),
            capture_exprs: Vec::new(),
            child_closures: Vec::new(),
            super_self_capture: None,
        }
    }
}

impl Checker<'_> {
    /// Returns the index of the active frame in `self.frames`.
    pub(super) fn current_frame(&self) -> u32 {
        crate::num::u32_of(self.frames.len().saturating_sub(1))
    }

    /// Returns the `ClosureId` of the current frame if inside a closure.
    pub(super) fn current_closure(&self) -> Option<ClosureId> {
        match self.frames.last().map(|f| f.kind) {
            Some(FrameKind::Closure(cid)) => Some(cid),
            _ => None,
        }
    }

    /// Finds the frame that owns `scope_idx`.
    pub(super) fn frame_for_scope(&self, scope_idx: usize) -> u32 {
        let mut owner = 0usize;
        for (i, f) in self.frames.iter().enumerate() {
            if f.scope_base <= scope_idx {
                owner = i;
            }
        }
        crate::num::u32_of(owner)
    }

    /// Reads a local's `LocalInfo` from the active `ctx` or an enclosing frame's saved `ctx`.
    pub(super) fn local_info_in(&self, frame: u32, slot: u32) -> Option<&LocalInfo> {
        let fi = crate::num::usize_of(frame);
        let cur = self.frames.len().saturating_sub(1);
        let locals = if fi == cur { &self.ctx.locals } else { &self.frames.get(fi)?.saved_ctx.as_ref()?.locals };
        locals.get(crate::num::usize_of(slot))
    }

    /// Mutably accesses a local's `LocalInfo` in the active `ctx` or an enclosing frame's saved `ctx`.
    fn local_info_in_mut(&mut self, frame: u32, slot: u32) -> Option<&mut LocalInfo> {
        let fi = crate::num::usize_of(frame);
        let cur = self.frames.len().saturating_sub(1);
        let locals = if fi == cur { &mut self.ctx.locals } else { &mut self.frames.get_mut(fi)?.saved_ctx.as_mut()?.locals };
        locals.get_mut(crate::num::usize_of(slot))
    }

    /// Captures `(origin_frame, origin_slot)` from an enclosing frame into the current closure,
    /// propagating transitively through every intermediate closure frame.
    ///
    /// Returns `(closure_id, capture_index, by_cell)`.
    pub(super) fn capture_local(&mut self, origin_frame: u32, origin_slot: u32, is_self: bool) -> Option<(ClosureId, u32, bool)> {
        let cur_frame = self.current_frame();
        if origin_frame >= cur_frame {
            return None;
        }
        let cur_cid = self.current_closure()?;

        let (name, ty, mutable, local_func) = {
            let local = self.local_info_in(origin_frame, origin_slot)?;
            (local.name.clone(), local.ty.clone(), local.mutable, local.local_func)
        };
        let by_cell = mutable || local_func.is_some();
        if by_cell && let Some(local) = self.local_info_in_mut(origin_frame, origin_slot) {
            local.in_cell = true;
        }
        // Mark a named local function recursive when captured inside itself (directly or nested).
        if let Some(target_cid) = local_func {
            let inside_self = self
                .frames
                .iter()
                .skip(crate::num::usize_of(origin_frame).saturating_add(1))
                .any(|f| f.kind == FrameKind::Closure(target_cid));
            if inside_self && let Some(info) = self.closures.get_mut(target_cid.idx()) {
                info.is_recursive = true;
            }
        }

        let start = crate::num::usize_of(origin_frame).saturating_add(1);
        let end = crate::num::usize_of(cur_frame);
        let mut prev_cap: Option<u32> = None;
        let mut final_idx = 0u32;
        for fi in start..=end {
            let frame = self.frames.get_mut(fi)?;
            let idx = if let Some(pos) = frame.captures.iter().position(|c| c.origin_frame == origin_frame && c.origin_slot == origin_slot)
            {
                crate::num::u32_of(pos)
            } else {
                let pos = crate::num::u32_of(frame.captures.len());
                frame.captures.push(CaptureSpec {
                    origin_frame,
                    origin_slot,
                    name: name.clone(),
                    ty: ty.clone(),
                    by_cell,
                    parent_capture: if fi == start { None } else { prev_cap },
                    is_self,
                });
                pos
            };
            prev_cap = Some(idx);
            if fi == end {
                final_idx = idx;
            }
        }
        Some((cur_cid, final_idx, by_cell))
    }

    /// Records `expr_id` as referencing `Symbol::Capture { closure, index, by_cell }` so sorting
    /// the closure's capture list can remap the index cleanly.
    pub(super) fn record_capture_sym(&mut self, expr_id: ExprId, closure: ClosureId, index: u32, by_cell: bool) {
        self.set_sym(expr_id, Symbol::Capture { closure, index, by_cell });
        if let Some(frame) = self.frames.last_mut()
            && frame.kind == FrameKind::Closure(closure)
        {
            frame.capture_exprs.push(expr_id);
        }
    }

    /// Marks `(origin_frame, origin_slot)` as potentially assigned by a closure so local type
    /// narrowing cannot survive for it in its declaring activation.
    pub(super) fn mark_closure_mutation(&mut self, origin_frame: u32, origin_slot: u32) {
        self.closure_mutated.insert((origin_frame, origin_slot));
        if let Some(local) = self.local_info_in_mut(origin_frame, origin_slot) {
            local.captured_by_closure = true;
        }
        let fi = crate::num::usize_of(origin_frame);
        let cur = self.frames.len().saturating_sub(1);
        if fi == cur {
            self.narrowed.remove(&origin_slot);
        } else if let Some(saved) = self.frames.get_mut(fi).and_then(|f| f.saved_narrow.as_mut()) {
            saved.remove(&origin_slot);
        }
    }

    /// Strips any narrowing entry for locals in the current frame that a closure may assign.
    pub(super) fn strip_closure_mutated_narrowing(&mut self) {
        if self.narrowed.is_empty() || self.closure_mutated.is_empty() {
            return;
        }
        let cur = self.current_frame();
        self.narrowed.retain(|slot, _| !self.closure_mutated.contains(&(cur, *slot)));
    }

    /// If `name` resolves to an enclosing frame's local, captures it (for `super` inside closures
    /// or `local_func` direct calls from nested closures).
    pub(super) fn capture_enclosing_self(&mut self) -> Option<u32> {
        let cur_frame = self.current_frame();
        let cur_cid = self.current_closure()?;
        let (b, owner_frame) = self.lookup_with_frame("self")?;
        let BKind::Local(slot) = b.kind else { return None };
        if owner_frame >= cur_frame {
            return None;
        }
        let (cid, idx, _) = self.capture_local(owner_frame, slot, true)?;
        if cid == cur_cid
            && let Some(frame) = self.frames.last_mut()
        {
            frame.super_self_capture = Some(idx);
        }
        Some(idx)
    }

    /// Resolves and checks a parameter list + return type for closures and nested `func`s.
    fn resolve_closure_sig(&mut self, params: &[Param], ret: Option<&TypeExpr>) -> (Vec<ParamInfo>, Type, bool) {
        let mut out = Vec::with_capacity(params.len());
        let mut seen_default = false;
        for p in params {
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
            out.push(ParamInfo { name: p.name.name.clone(), ty, default, span: p.name.span });
        }
        let (ret_ty, ret_declared) = match ret {
            Some(t) => (self.resolve_type(t, TyCtx::Ret), true),
            None => (Type::Any, false),
        };
        (out, ret_ty, ret_declared)
    }

    /// Checks a nested named `func` statement inside a function, method, closure or block.
    pub(super) fn check_local_func(&mut self, span: Span, d: &FuncDecl) {
        let (params, ret, ret_declared) = self.resolve_closure_sig(&d.params, d.ret.as_ref());
        let cid = self.alloc_closure_slot(
            d.name.name.clone(),
            d.name.id,
            span,
            params.clone(),
            ret.clone(),
            ret_declared,
            false,
            d.body.clone(),
            true,
        );
        let slot = self.declare_local(&d.name, Type::Callable, false, false);
        if let Some(local) = self.ctx.locals.get_mut(crate::num::usize_of(slot)) {
            local.local_func = Some(cid);
        }
        self.check_closure_body(cid, &d.params, &params, &d.body, &ret, ret_declared, false, Some(&d.name.name), span);
    }

    /// Checks an expression-position `fn(params) [-> T]: expr | stmt | suite`.
    pub(super) fn check_fn_expr(&mut self, e: &Expr, f: &FnExpr) -> Type {
        let (params, ret, ret_declared) = self.resolve_closure_sig(&f.params, f.ret.as_ref());
        let synth_name = format!("<fn:{}:{}>", e.span.line, e.span.col);
        let cid = self.alloc_closure_slot(
            synth_name,
            e.id,
            e.span,
            params.clone(),
            ret.clone(),
            ret_declared,
            f.expr_body,
            f.body.clone(),
            false,
        );
        self.check_closure_body(cid, &f.params, &params, &f.body, &ret, ret_declared, f.expr_body, None, e.span);
        self.set_sym(e.id, Symbol::Closure(cid));
        Type::Callable
    }

    #[expect(clippy::too_many_arguments, reason = "constructor mirrors ClosureInfo fields directly")]
    fn alloc_closure_slot(
        &mut self,
        name: String,
        node_id: ExprId,
        span: Span,
        params: Vec<ParamInfo>,
        ret: Type,
        ret_declared: bool,
        expr_body: bool,
        body: Block,
        is_named: bool,
    ) -> ClosureId {
        let cid = ClosureId(crate::num::u32_of(self.closures.len()));
        self.closures.push(ClosureInfo {
            id: cid,
            name,
            node_id,
            span,
            params,
            ret,
            ret_declared,
            expr_body,
            locals: Vec::new(),
            captures: Vec::new(),
            body,
            current_class: self.ctx.current_class,
            super_self_capture: None,
            is_named,
            is_recursive: false,
            is_prelude: self.checking_prelude,
        });
        cid
    }

    #[expect(clippy::too_many_arguments, reason = "shared body checker for nested func and fn expressions")]
    fn check_closure_body(
        &mut self,
        cid: ClosureId,
        raw_params: &[Param],
        params: &[ParamInfo],
        body: &Block,
        ret: &Type,
        ret_declared: bool,
        expr_body: bool,
        func_name: Option<&str>,
        span: Span,
    ) {
        let current_class = self.ctx.current_class;
        let saved_ctx = std::mem::replace(
            &mut self.ctx,
            Ctx {
                locals: Vec::new(),
                ret: ret.clone(),
                ret_declared,
                in_func: true,
                loops: 0,
                current_class,
                owner: TraceOwner::Closure(cid),
            },
        );
        let saved_narrow = std::mem::take(&mut self.narrowed);
        let scope_base = self.scopes.len();
        if let Some(parent) = self.frames.last_mut() {
            parent.saved_ctx = Some(saved_ctx);
            parent.saved_narrow = Some(saved_narrow);
            parent.child_closures.push(cid);
        }
        self.frames.push(Frame::new(FrameKind::Closure(cid), scope_base));
        self.push_scope();
        for (p, info) in raw_params.iter().zip(params) {
            self.declare_local(&p.name, info.ty.clone(), true, true);
        }

        if expr_body {
            if let Some(Stmt { kind: StmtKind::Expr(expr), .. }) = body.stmts.first() {
                if ret_declared && *ret != Type::Any {
                    let t = self.value_with(expr, Some(ret));
                    self.coerce(expr, &t, ret);
                } else {
                    self.expr_with(expr, None);
                }
            }
        } else {
            for s in &body.stmts {
                self.stmt(s);
            }
            if ret_declared && *ret != Type::Any && !block_returns(body) {
                let msg = match func_name {
                    Some(n) => format!("function `{n}` may reach its end without returning a `{}`", self.fmt_type(ret)),
                    None => format!("this `fn` may reach its end without returning a `{}`", self.fmt_type(ret)),
                };
                self.error(span, msg);
            }
        }

        self.pop_scope();
        let Some(mut frame) = self.frames.pop() else { return };
        let parent_saved = self.frames.last_mut().map(|parent| (parent.saved_ctx.take(), parent.saved_narrow.take()));
        let done_ctx = match parent_saved {
            Some((Some(old_ctx), Some(old_narrow))) => {
                let done = std::mem::replace(&mut self.ctx, old_ctx);
                self.narrowed = old_narrow;
                done
            }
            _ => std::mem::replace(&mut self.ctx, Ctx::top()),
        };
        // Strip narrowing entries invalidated by any closure mutation recorded while checking this body.
        self.strip_closure_mutated_narrowing();

        // Sort captures deterministically by lexical declaration identity `(origin_frame, origin_slot)`
        // and remap `Symbol::Capture`, `super_self_capture` and direct children's `parent_capture`.
        let n = frame.captures.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| frame.captures.get(i).map_or((u32::MAX, u32::MAX), |c| (c.origin_frame, c.origin_slot)));
        let is_identity = order.iter().enumerate().all(|(new_i, &old_i)| new_i == old_i);
        if !is_identity {
            let mut inv = vec![0u32; n];
            let mut sorted = Vec::with_capacity(n);
            for (new_i, &old_i) in order.iter().enumerate() {
                if let Some(slot) = inv.get_mut(old_i) {
                    *slot = crate::num::u32_of(new_i);
                }
                if let Some(cap) = frame.captures.get(old_i) {
                    sorted.push(cap.clone());
                }
            }
            frame.captures = sorted;
            for eid in &frame.capture_exprs {
                if let Some(Some(Symbol::Capture { closure, index, .. })) = self.symbols.get_mut(eid.idx())
                    && *closure == cid
                    && let Some(&new_idx) = inv.get(crate::num::usize_of(*index))
                {
                    *index = new_idx;
                }
            }
            if let Some(self_idx) = frame.super_self_capture.as_mut()
                && let Some(&new_idx) = inv.get(crate::num::usize_of(*self_idx))
            {
                *self_idx = new_idx;
            }
            for &child_cid in &frame.child_closures {
                if let Some(child) = self.closures.get_mut(child_cid.idx()) {
                    for cap in &mut child.captures {
                        if let Some(old_p) = cap.parent_capture
                            && let Some(&new_p) = inv.get(crate::num::usize_of(old_p))
                        {
                            cap.parent_capture = Some(new_p);
                        }
                    }
                }
            }
        }

        if let Some(info) = self.closures.get_mut(cid.idx()) {
            info.locals = done_ctx.locals;
            info.captures = frame.captures;
            info.super_self_capture = frame.super_self_capture;
        }
    }

    /// Lazily loads `prelude.buke` AST and ensures `name` (and its transitive dependencies) are
    /// registered in `self.funcs` (file mode only). Returns the `FuncInfo` index of `name`.
    pub(super) fn ensure_prelude_func(&mut self, name: &str) -> Option<u32> {
        if self.is_session || self.checking_prelude {
            return None;
        }
        if let Some(&idx) = self.prelude_map.get(name) {
            return Some(idx);
        }
        if self.prelude_parsed.is_none() {
            match crate::prelude::parse_decls(self.prelude_next_id) {
                Ok((decls, next_id)) => {
                    let extra = crate::num::usize_of(next_id).saturating_sub(self.types.len());
                    if extra > 0 {
                        self.types.resize(self.types.len().saturating_add(extra), Type::Any);
                        self.symbols.resize(self.symbols.len().saturating_add(extra), None);
                        self.consts.resize(self.consts.len().saturating_add(extra), None);
                    }
                    self.prelude_next_id = next_id;
                    self.prelude_parsed = Some(decls);
                }
                Err(d) => {
                    self.diags.push(d);
                    return None;
                }
            }
        }
        let mut queue = vec![name.to_string()];
        while let Some(cur) = queue.pop() {
            if self.prelude_map.contains_key(&cur) {
                continue;
            }
            let decl = self.prelude_parsed.as_ref().and_then(|ds| ds.iter().find(|d| d.name.name == cur).cloned());
            let Some(decl) = decl else { continue };
            let decl_idx = self.prelude_decls.len();
            self.prelude_decls.push(decl.clone());
            let fidx = self.register_prelude_func(decl_idx, decl.name.span, &decl);
            self.prelude_map.insert(cur.clone(), fidx);
            self.pending_prelude.push(fidx);
            self.uses_prelude = true;
            if cur == crate::prelude::PRELUDE_SORT_HELPER {
                self.prelude_sort_func = Some(fidx);
            }
            for &dep in crate::prelude::deps_of(&cur) {
                if !self.prelude_map.contains_key(dep) {
                    queue.push(dep.to_string());
                }
            }
        }
        self.prelude_map.get(name).copied()
    }

    fn register_prelude_func(&mut self, decl_idx: usize, span: Span, d: &FuncDecl) -> u32 {
        let mut params = Vec::new();
        for p in &d.params {
            let ty = match &p.ty {
                Some(t) => self.resolve_type(t, TyCtx::Param),
                None => Type::Any,
            };
            self.set_ty(p.name.id, ty.clone());
            let default = p.default.as_ref().and_then(|e| self.check_default(e, &ty));
            params.push(ParamInfo { name: p.name.name.clone(), ty, default, span: p.name.span });
        }
        let (ret, ret_declared) = match &d.ret {
            Some(t) => (self.resolve_type(t, TyCtx::Ret), true),
            None => (Type::Any, false),
        };
        let idx = crate::num::u32_of(self.funcs.len());
        self.funcs.push(FuncInfo {
            name: d.name.name.clone(),
            decl: d.name.id,
            span,
            stmt: decl_idx,
            params,
            ret,
            ret_declared,
            locals: Vec::new(),
            is_prelude: true,
        });
        self.set_sym(d.name.id, Symbol::Func(idx));
        idx
    }

    /// Checks every reachable prelude function in an isolated scope so user names cannot hijack
    /// prelude internal helpers.
    pub(super) fn check_pending_prelude(&mut self) {
        let mut i = 0usize;
        while i < self.pending_prelude.len() {
            let Some(&fidx) = self.pending_prelude.get(i) else { break };
            i = i.saturating_add(1);
            let Some(decl_idx) = self.funcs.get(crate::num::usize_of(fidx)).map(|f| f.stmt) else { continue };
            let Some(decl) = self.prelude_decls.get(decl_idx).cloned() else { continue };
            let prev = self.checking_prelude;
            self.checking_prelude = true;
            self.check_func(crate::num::usize_of(fidx), &decl);
            self.checking_prelude = prev;
        }
    }
}
