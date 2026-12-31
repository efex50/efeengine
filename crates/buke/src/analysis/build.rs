//! Builds a [`SemanticIndex`] from a checked program and its optional [`CheckTrace`].

use super::build_syntax::{
    blank_decl, default_expr_text, docstring_of, format_const, line_starts, populate_prelude, push_decl, span_end_line, type_expr_text,
};
use super::*;
use crate::ast::{ClassDecl, CompiledSide, Param, Program, RecordInfo, StmtKind};
use crate::check::{CheckTrace, Checked, ClosureId, ParamInfo, TraceEffectInfo, TraceEffectKey, TraceOwner, Type};
use crate::diag::Span;
use crate::metadata::{ClassId, ClassKind};
use efevm::ApiIndex;
use std::collections::{HashMap, HashSet};

pub(super) fn effect_from_trace(trace: &CheckTrace, key: TraceEffectKey) -> Option<EffectInfo> {
    let info: &TraceEffectInfo = trace.effects.get(&key)?;
    Some(EffectInfo {
        direct_suspend: info.direct_suspend,
        direct_spawn: info.direct_spawn,
        may_suspend: info.may_suspend,
        may_spawn: info.may_spawn,
        suspend_chain: info.suspend_chain.clone(),
        spawn_chain: info.spawn_chain.clone(),
    })
}

#[expect(clippy::too_many_arguments, reason = "explicit signature metadata avoids intermediate struct churn")]
pub(super) fn callable_sig_of(
    src: &str,
    idx: &SemanticIndex,
    params: &[ParamInfo],
    ast_params: Option<&[Param]>,
    ret: &Type,
    ret_declared: bool,
    is_ctor: bool,
    is_method: bool,
) -> CallableSig {
    let ps = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let ap = ast_params.and_then(|v| v.get(i));
            let ty_text = if p.ty == Type::Any {
                ap.and_then(|a| a.ty.as_ref()).map_or_else(String::new, type_expr_text)
            } else {
                format_type_in(idx, &p.ty)
            };
            let default =
                p.default.as_ref().map(format_const).or_else(|| ap.and_then(|a| a.default.as_ref()).map(|d| default_expr_text(src, d)));
            ParamSig { name: p.name.clone(), ty: p.ty.clone(), ty_text, default, span: p.span }
        })
        .collect();
    let ret_text = if ret_declared || is_ctor { format_type_in(idx, ret) } else { String::new() };
    CallableSig { params: ps, ret: ret.clone(), ret_text, ret_declared, is_ctor, is_method, is_provide: false }
}

pub(super) fn class_decl_at(program: &Program, stmt_idx: usize) -> Option<&ClassDecl> {
    match &program.stmts.get(stmt_idx)?.kind {
        StmtKind::Class(c) => Some(c),
        StmtKind::Var { .. }
        | StmtKind::Const { .. }
        | StmtKind::Assign { .. }
        | StmtKind::Return(_)
        | StmtKind::Await(_)
        | StmtKind::Break
        | StmtKind::Continue
        | StmtKind::Pass
        | StmtKind::Expr(_)
        | StmtKind::Import { .. }
        | StmtKind::FromImport { .. }
        | StmtKind::Func(_)
        | StmtKind::If { .. }
        | StmtKind::While { .. }
        | StmtKind::ForRange { .. }
        | StmtKind::ForIn { .. }
        | StmtKind::Match { .. } => None,
    }
}

pub(super) fn build_checked(src: &str, ck: &Checked, trace: &CheckTrace, api: &ApiIndex, engine_aliases: HashSet<String>) -> SemanticIndex {
    let starts = line_starts(src);
    let expr_spans = vec![Span::default(); ck.types.len()];
    let mut index = SemanticIndex {
        checked: true,
        uses_tasks: ck.uses_tasks,
        uses_prelude: ck.uses_prelude,
        expr_types: ck.types.clone(),
        expr_spans,
        top_effect: effect_from_trace(trace, TraceEffectKey::TopLevel),
        engine_aliases,
        ..SemanticIndex::default()
    };
    let prelude_by_name = populate_prelude(&mut index);

    // Record logical `@provide` signatures before lowering rewrote AST parameter/return types.
    for p in &ck.program.provides {
        index
            .provides
            .insert(p.name.clone(), ProvideSig { name: p.name.clone(), params: p.params.clone(), ret: p.ret.clone(), doc: p.doc.clone() });
    }

    let _ = api;
    let mut builder = Builder {
        src,
        starts: &starts,
        ck,
        trace,
        index: &mut index,
        prelude_by_name,
        func_decl_ids: Vec::with_capacity(ck.funcs.len()),
        global_decl_ids: vec![None; ck.globals.len()],
        class_decl_ids: HashMap::new(),
        class_field_decls: HashMap::new(),
        class_method_decls: HashMap::new(),
        class_init_decls: HashMap::new(),
        class_method_overrides: HashMap::new(),
        frame_slots: Vec::new(),
        scope_stack: Vec::new(),
        owner_stack: vec![TraceOwner::TopLevel],
        func_owner_stack: vec![None],
        class_stack: vec![None],
        depth: 0,
    };
    builder.populate_classes();
    builder.populate_funcs();
    builder.populate_records();
    builder.walk_program();
    builder.build_doc_symbols();
    index
}

pub(super) struct Builder<'a> {
    pub(super) src: &'a str,
    pub(super) starts: &'a [usize],
    pub(super) ck: &'a Checked,
    pub(super) trace: &'a CheckTrace,
    pub(super) index: &'a mut SemanticIndex,
    pub(super) prelude_by_name: HashMap<String, DeclId>,
    pub(super) func_decl_ids: Vec<Option<DeclId>>,
    pub(super) global_decl_ids: Vec<Option<DeclId>>,
    pub(super) class_decl_ids: HashMap<ClassId, DeclId>,
    pub(super) class_field_decls: HashMap<(ClassId, u32), DeclId>,
    pub(super) class_method_decls: HashMap<(ClassId, u32), DeclId>,
    pub(super) class_init_decls: HashMap<ClassId, DeclId>,
    pub(super) class_method_overrides: HashMap<(ClassId, u32), OverrideInfo>,
    pub(super) frame_slots: Vec<HashMap<u32, DeclId>>,
    pub(super) scope_stack: Vec<ScopeId>,
    pub(super) owner_stack: Vec<TraceOwner>,
    pub(super) func_owner_stack: Vec<Option<DeclId>>,
    pub(super) class_stack: Vec<Option<ClassId>>,
    pub(super) depth: usize,
}

impl Builder<'_> {
    pub(super) fn cur_scope(&self) -> Option<ScopeId> {
        self.scope_stack.last().copied()
    }

    pub(super) fn cur_owner(&self) -> TraceOwner {
        self.owner_stack.last().copied().unwrap_or(TraceOwner::TopLevel)
    }

    pub(super) fn cur_class(&self) -> Option<ClassId> {
        self.class_stack.last().copied().flatten()
    }

    pub(super) fn cur_func_owner(&self) -> Option<DeclId> {
        self.func_owner_stack.last().copied().flatten()
    }

    pub(super) fn push_scope(&mut self, span: Span, owner: Option<DeclId>, is_closure: bool, closure_id: Option<ClosureId>) -> ScopeId {
        let id = ScopeId(crate::num::u32_of(self.index.scopes.len()));
        let end_line = span_end_line(self.starts, span, span.line);
        let parent = self.cur_scope();
        self.index.scopes.push(Scope {
            id,
            parent,
            span,
            end_line,
            owner,
            class: self.cur_class(),
            decls: Vec::new(),
            narrowings: Vec::new(),
            is_closure,
            closure_id,
        });
        self.scope_stack.push(id);
        id
    }

    pub(super) fn pop_scope(&mut self) {
        self.scope_stack.pop();
    }

    pub(super) fn apply_narrowings(&mut self, scope_id: ScopeId, block_span: Span) {
        let owner = self.cur_owner();
        let mut found = Vec::new();
        for n in &self.trace.narrowings {
            if n.owner == owner && n.span == block_span {
                let did = self.frame_slots.last().and_then(|m| m.get(&n.slot).copied());
                if let Some(decl) = did {
                    found.push(Narrowing { decl, ty: n.ty.clone(), span: n.span });
                }
            }
        }
        if !found.is_empty()
            && let Some(s) = self.index.scopes.get_mut(scope_id.idx())
        {
            s.narrowings.extend(found);
        }
    }

    fn populate_classes(&mut self) {
        let classes = &self.ck.classes.classes;
        self.index.classes.reserve(classes.len());
        // Pass 1: register class names/ids so `format_type_in` can name every class.
        for cls in classes {
            let kind = if cls.kind == ClassKind::Script { DeclKind::ScriptClass } else { DeclKind::Class };
            let mut d = blank_decl(cls.name.clone(), kind, cls.name_span, cls.span);
            d.class = Some(cls.id);
            d.declaring_class = Some(cls.id);
            d.declaring_class_name = Some(cls.name.clone());
            d.doc = class_decl_at(&self.ck.program, cls.stmt).and_then(|c| c.doc.clone()).unwrap_or_default();
            d.side = if cls.kind == ClassKind::Script {
                class_decl_at(&self.ck.program, cls.stmt)
                    .and_then(|c| c.decorators.iter().find_map(|dec| CompiledSide::from_decorator(&dec.name.name)))
            } else {
                None
            };
            d.ty = Type::Class(cls.id);
            d.effect = effect_from_trace(self.trace, TraceEffectKey::ClassCtor(cls.id));
            let did = push_decl(self.index, d);
            if cls.kind == ClassKind::Plain {
                self.index.module_decls.push(did);
                self.index.class_by_name.insert(cls.name.clone(), cls.id);
            } else {
                self.index.script_by_name.insert(cls.name.clone(), cls.id);
            }
            self.class_decl_ids.insert(cls.id, did);
            let empty_sig = CallableSig {
                params: Vec::new(),
                ret: Type::Class(cls.id),
                ret_text: cls.name.clone(),
                ret_declared: true,
                is_ctor: true,
                is_method: false,
                is_provide: false,
            };
            self.index.classes.push(ClassInfo {
                id: cls.id,
                decl: did,
                name: cls.name.clone(),
                kind: cls.kind,
                parent: cls.parent,
                ancestors: Vec::new(),
                span: cls.span,
                name_span: cls.name_span,
                doc: class_decl_at(&self.ck.program, cls.stmt).and_then(|c| c.doc.clone()).unwrap_or_default(),
                ctor_sig: empty_sig,
                ctor_decl: did,
                ctor_effect: effect_from_trace(self.trace, TraceEffectKey::ClassCtor(cls.id)),
                fields: Vec::new(),
                methods: Vec::new(),
                init: None,
            });
        }

        // Pass 2: declare each class's own fields, own `init`, and own methods.
        for cls in classes {
            let decl_ast = class_decl_at(&self.ck.program, cls.stmt);
            for f in &cls.fields {
                if f.declaring_class != cls.id {
                    continue;
                }
                let df = decl_ast.and_then(|c| c.fields.get(f.decl_index));
                let mut d = blank_decl(f.name.clone(), DeclKind::Field, f.span, df.map_or(f.span, |x| x.span));
                d.ast_id = df.map(|x| x.name.id);
                d.class = Some(cls.id);
                d.declaring_class = Some(cls.id);
                d.declaring_class_name = Some(cls.name.clone());
                d.ty = f.ty.clone();
                d.written_ty = df.and_then(|x| x.ty.as_ref()).map(type_expr_text);
                d.effect = effect_from_trace(self.trace, TraceEffectKey::ClassField(cls.id, f.slot));
                d.is_mutable = true;
                let did = push_decl(self.index, d);
                self.class_field_decls.insert((cls.id, f.slot), did);
            }
            if let Some(init) = &cls.init
                && init.has_own_init
            {
                let dm = decl_ast.and_then(|c| c.methods.get(init.method_index));
                let full = dm.map_or(init.span, |m| init.span.join(m.body.span));
                let mut d = blank_decl("init".into(), DeclKind::Method, init.span, full);
                d.ast_id = dm.map(|m| m.name.id);
                d.class = Some(cls.id);
                d.declaring_class = Some(cls.id);
                d.declaring_class_name = Some(cls.name.clone());
                d.doc = dm.map(|m| docstring_of(&m.body)).unwrap_or_default();
                let sig = callable_sig_of(
                    self.src,
                    self.index,
                    &init.params,
                    dm.map(|m| m.params.as_slice()),
                    &Type::Class(cls.id),
                    false,
                    true,
                    true,
                );
                d.signature = Some(sig);
                d.effect = effect_from_trace(self.trace, TraceEffectKey::ClassInit(cls.id));
                let did = push_decl(self.index, d);
                self.class_init_decls.insert(cls.id, did);
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                let dm = decl_ast.and_then(|c| c.methods.get(rm.method_index));
                let full = dm.map_or(rm.span, |m| rm.span.join(m.body.span));
                let mut d = blank_decl(rm.name.clone(), DeclKind::Method, rm.span, full);
                d.ast_id = dm.map(|m| m.name.id);
                d.class = Some(cls.id);
                d.declaring_class = Some(cls.id);
                d.declaring_class_name = Some(cls.name.clone());
                d.doc = dm.map(|m| docstring_of(&m.body)).unwrap_or_default();
                let sig = callable_sig_of(
                    self.src,
                    self.index,
                    &rm.params,
                    dm.map(|m| m.params.as_slice()),
                    &rm.ret,
                    rm.ret_declared,
                    false,
                    true,
                );
                d.signature = Some(sig);
                d.effect = effect_from_trace(self.trace, TraceEffectKey::ClassMethod(cls.id, rm.slot));
                d.ty = Type::Callable;
                let did = push_decl(self.index, d);
                self.class_method_decls.insert((cls.id, rm.slot), did);
            }
        }

        // Pass 3: compute ancestors, override links and flattened MemberInfo tables.
        let mut order: Vec<ClassId> = self.ck.classes.topo_order.clone();
        for cls in classes {
            if !order.contains(&cls.id) {
                order.push(cls.id);
            }
        }
        for cid in order {
            let Some(cls) = self.ck.classes.get(cid) else { continue };
            let mut ancestors = Vec::new();
            let mut cur = cls.parent;
            let mut steps = 0usize;
            while let Some(pid) = cur {
                ancestors.push(pid);
                steps = steps.saturating_add(1);
                if steps > crate::class::plain::MAX_INHERITANCE_DEPTH.saturating_add(1) {
                    break;
                }
                cur = self.ck.classes.get(pid).and_then(|p| p.parent);
            }
            let parent_methods = cls.parent.and_then(|pid| self.ck.classes.get(pid)).map(|p| p.methods.clone()).unwrap_or_default();
            let mut fields = Vec::new();
            for f in &cls.fields {
                let owner_name = self.ck.classes.get(f.declaring_class).map_or_else(String::new, |c| c.name.clone());
                let decl = self.class_field_decls.get(&(f.declaring_class, f.slot)).copied().unwrap_or(DeclId(0));
                fields.push(MemberInfo {
                    name: f.name.clone(),
                    kind: MemberKind::Field,
                    slot: f.slot,
                    decl,
                    declaring_class: f.declaring_class,
                    declaring_class_name: owner_name.clone(),
                    inherited_from: (f.declaring_class != cls.id).then_some(owner_name),
                    overrides: None,
                    ty: f.ty.clone(),
                    sig: None,
                    effect: effect_from_trace(self.trace, TraceEffectKey::ClassField(f.declaring_class, f.slot)),
                    doc: String::new(),
                    span: f.span,
                });
            }
            let mut methods = Vec::new();
            for rm in &cls.methods {
                let owner_name = self.ck.classes.get(rm.declaring_class).map_or_else(String::new, |c| c.name.clone());
                let decl = self.class_method_decls.get(&(rm.declaring_class, rm.slot)).copied().unwrap_or(DeclId(0));
                let overrides = if rm.declaring_class == cls.id {
                    parent_methods.iter().find(|pm| pm.slot == rm.slot).and_then(|pm| {
                        let base_decl = self.class_method_decls.get(&(pm.declaring_class, pm.slot)).copied()?;
                        let base_class_name = self.ck.classes.get(pm.declaring_class).map_or_else(String::new, |c| c.name.clone());
                        Some(OverrideInfo { base_class: pm.declaring_class, base_class_name, base_decl, base_span: pm.span, slot: rm.slot })
                    })
                } else {
                    self.class_method_overrides.get(&(rm.declaring_class, rm.slot)).cloned()
                };
                if rm.declaring_class == cls.id
                    && let Some(ov) = &overrides
                {
                    self.class_method_overrides.insert((cls.id, rm.slot), ov.clone());
                    if let Some(d) = self.index.decls.get_mut(decl.idx()) {
                        d.overrides = Some(ov.clone());
                    }
                }
                let sig = self.index.decl(decl).and_then(|d| d.signature.clone());
                let doc = self.index.decl(decl).map(|d| d.doc.clone()).unwrap_or_default();
                methods.push(MemberInfo {
                    name: rm.name.clone(),
                    kind: MemberKind::Method,
                    slot: rm.slot,
                    decl,
                    declaring_class: rm.declaring_class,
                    declaring_class_name: owner_name.clone(),
                    inherited_from: (rm.declaring_class != cls.id).then_some(owner_name),
                    overrides,
                    ty: Type::Callable,
                    sig,
                    effect: effect_from_trace(self.trace, TraceEffectKey::ClassMethod(rm.declaring_class, rm.slot)),
                    doc,
                    span: rm.span,
                });
            }
            let init_member = cls.init.as_ref().map(|init| {
                let owner_name = self.ck.classes.get(init.declaring_class).map_or_else(String::new, |c| c.name.clone());
                let decl = self.class_init_decls.get(&init.declaring_class).copied().unwrap_or(DeclId(0));
                let sig = self.index.decl(decl).and_then(|d| d.signature.clone());
                let doc = self.index.decl(decl).map(|d| d.doc.clone()).unwrap_or_default();
                MemberInfo {
                    name: "init".into(),
                    kind: MemberKind::Init,
                    slot: 0,
                    decl,
                    declaring_class: init.declaring_class,
                    declaring_class_name: owner_name.clone(),
                    inherited_from: (init.declaring_class != cls.id).then_some(owner_name),
                    overrides: None,
                    ty: Type::Void,
                    sig,
                    effect: effect_from_trace(self.trace, TraceEffectKey::ClassInit(init.declaring_class)),
                    doc,
                    span: init.span,
                }
            });
            let class_decl_id = self.class_decl_ids.get(&cid).copied().unwrap_or(DeclId(0));
            let ctor_decl = init_member.as_ref().map_or(class_decl_id, |i| i.decl);
            let ctor_sig = init_member.as_ref().and_then(|i| i.sig.clone()).map_or_else(
                || CallableSig {
                    params: Vec::new(),
                    ret: Type::Class(cid),
                    ret_text: cls.name.clone(),
                    ret_declared: true,
                    is_ctor: true,
                    is_method: false,
                    is_provide: false,
                },
                |mut s| {
                    s.ret = Type::Class(cid);
                    s.ret_text.clone_from(&cls.name);
                    s.ret_declared = true;
                    s.is_ctor = true;
                    s.is_method = false;
                    s
                },
            );
            if let Some(d) = self.index.decls.get_mut(class_decl_id.idx()) {
                d.signature = Some(ctor_sig.clone());
            }
            if let Some(ci) = self.index.classes.get_mut(crate::num::usize_of(cid.0)) {
                ci.ancestors = ancestors;
                ci.fields = fields;
                ci.methods = methods;
                ci.ctor_decl = ctor_decl;
                ci.ctor_sig = ctor_sig;
                ci.init = init_member;
            }
        }
    }

    fn populate_funcs(&mut self) {
        for (i, f) in self.ck.funcs.iter().enumerate() {
            if f.is_prelude {
                self.func_decl_ids.push(self.prelude_by_name.get(&f.name).copied());
                continue;
            }
            let ast = self.ck.func_decl(i);
            let stmt_span = self.ck.program.stmts.get(f.stmt).map_or(f.span, |s| s.span);
            let full = ast.map_or(stmt_span, |d| stmt_span.join(d.body.span));
            let provide = self.index.provides.get(&f.name).cloned();
            let kind = if provide.is_some() { DeclKind::Provide } else { DeclKind::Func };
            let mut d = blank_decl(f.name.clone(), kind, ast.map_or(f.span, |a| a.name.span), full);
            d.ast_id = Some(f.decl);
            d.ty = Type::Callable;
            d.doc = provide.as_ref().map_or_else(|| ast.map(|a| docstring_of(&a.body)).unwrap_or_default(), |p| p.doc.clone());
            let mut sig =
                callable_sig_of(self.src, self.index, &f.params, ast.map(|a| a.params.as_slice()), &f.ret, f.ret_declared, false, false);
            if let Some(ps) = &provide {
                sig.is_provide = true;
                for (param, (_, abi_ty)) in sig.params.iter_mut().zip(&ps.params) {
                    param.ty_text = format_abi_ty(abi_ty);
                }
                sig.ret_text = ps.ret.as_ref().map_or_else(String::new, format_abi_ty);
                sig.ret_declared = ps.ret.is_some();
            }
            d.signature = Some(sig);
            d.provide_sig = provide;
            d.side = ast.and_then(|a| a.decorators.iter().find_map(|dec| CompiledSide::from_decorator(&dec.name.name)));
            d.effect = effect_from_trace(self.trace, TraceEffectKey::Func(crate::num::u32_of(i)));
            let did = push_decl(self.index, d);
            self.index.module_decls.push(did);
            self.func_decl_ids.push(Some(did));
        }
    }

    fn populate_records(&mut self) {
        for c in &self.ck.program.components {
            self.add_record(&c.record, DeclKind::Component, DocSymbolKind::Component);
        }
        for e in &self.ck.program.events {
            self.add_record(e, DeclKind::Event, DocSymbolKind::Event);
        }
    }

    fn add_record(&mut self, r: &RecordInfo, dkind: DeclKind, skind: DocSymbolKind) {
        let mut d = blank_decl(r.name.clone(), dkind, r.span, r.span);
        d.doc = r.doc.clone().unwrap_or_default();
        let detail = self.index.format_decl_header(&d);
        let did = push_decl(self.index, d);
        self.index.module_decls.push(did);
        let mut children = Vec::new();
        for f in &r.fields {
            let mut fd = blank_decl(f.name.clone(), DeclKind::RecordField, f.span, f.span);
            fd.written_ty = Some(if f.count > 1 { format!("Vec{}", f.count) } else { f.prim.name().to_string() });
            let fdetail = self.index.format_decl_header(&fd);
            let fid = push_decl(self.index, fd);
            children.push(DocSymbol {
                decl: Some(fid),
                name: f.name.clone(),
                detail: fdetail,
                kind: DocSymbolKind::Field,
                span: f.span,
                full_span: f.span,
                children: Vec::new(),
            });
        }
        self.index.doc_symbols.push(DocSymbol {
            decl: Some(did),
            name: r.name.clone(),
            detail,
            kind: skind,
            span: r.span,
            full_span: r.span,
            children,
        });
    }
}
