//! Shared AST formatting helpers, prelude indexing, engine-alias collection and syntax-only
//! fallback index construction (used when parsing or class lowering reports errors).

use super::*;
use crate::ast::{Block, ClassDecl, CompiledSide, Expr, ExprKind, FuncDecl, Ident, Program, Stmt, StmtKind, TypeExpr, TypeKind};
use crate::check::Type;
use crate::diag::Span;
use crate::parser;
use std::collections::{HashMap, HashSet};

pub(super) const MAX_WALK_DEPTH: usize = 128;

pub(super) fn line_starts(src: &str) -> Vec<usize> {
    let mut out = vec![0usize];
    for (i, b) in src.bytes().enumerate() {
        if b == b'\n' {
            out.push(i.saturating_add(1));
        }
    }
    out
}

pub(super) fn line_of_byte(starts: &[usize], byte: usize) -> u32 {
    let idx = starts.partition_point(|&s| s <= byte);
    crate::num::u32_of(idx.max(1))
}

pub(super) fn span_end_line(starts: &[usize], span: Span, fallback: u32) -> u32 {
    if span.line == 0 {
        return fallback;
    }
    let hi = crate::num::usize_of(span.hi);
    line_of_byte(starts, hi.saturating_sub(1).max(crate::num::usize_of(span.lo))).max(span.line).max(fallback)
}

pub(super) fn type_expr_text(t: &TypeExpr) -> String {
    match &t.kind {
        TypeKind::Int => "int".into(),
        TypeKind::Float => "float".into(),
        TypeKind::Bool => "bool".into(),
        TypeKind::Str => "str".into(),
        TypeKind::Bytes => "bytes".into(),
        TypeKind::Entity => "Entity".into(),
        TypeKind::Vec2 => "Vec2".into(),
        TypeKind::Vec3 => "Vec3".into(),
        TypeKind::Vec4 => "Vec4".into(),
        TypeKind::Any => "Any".into(),
        TypeKind::Named(n) => n.clone(),
        TypeKind::List(None) => "List".into(),
        TypeKind::List(Some(e)) => format!("List[{}]", type_expr_text(e)),
        TypeKind::Dict(None) => "Dict".into(),
        TypeKind::Dict(Some(kv)) => format!("Dict[{}, {}]", type_expr_text(&kv.0), type_expr_text(&kv.1)),
    }
}

pub(super) fn format_const(v: &ConstValue) -> String {
    match v {
        ConstValue::Null => "null".into(),
        ConstValue::Bool(true) => "true".into(),
        ConstValue::Bool(false) => "false".into(),
        ConstValue::Int(i) => i.to_string(),
        ConstValue::Float(f) => format!("{f}"),
        ConstValue::Str(s) => format!("{s:?}"),
    }
}

pub(super) fn default_expr_text(src: &str, e: &Expr) -> String {
    let lo = crate::num::usize_of(e.span.lo);
    let hi = crate::num::usize_of(e.span.hi);
    if lo < hi
        && let Some(slice) = src.get(lo..hi)
    {
        return slice.trim().to_string();
    }
    match &e.kind {
        ExprKind::Int(i) => i.to_string(),
        ExprKind::Float(f) => format!("{f}"),
        ExprKind::Str(s) => format!("{s:?}"),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Null => "null".into(),
        ExprKind::FStr(_)
        | ExprKind::Name(_)
        | ExprKind::List(_)
        | ExprKind::Dict(_)
        | ExprKind::Unary(..)
        | ExprKind::Binary(..)
        | ExprKind::Call { .. }
        | ExprKind::Index(..)
        | ExprKind::Attr(..)
        | ExprKind::Super
        | ExprKind::Fn(_)
        | ExprKind::TypeTest { .. }
        | ExprKind::Error => "...".into(),
    }
}

pub(super) fn docstring_of(b: &Block) -> String {
    match b.stmts.first().map(|s| &s.kind) {
        Some(StmtKind::Expr(Expr { kind: ExprKind::Str(s), .. })) => s.trim().to_string(),
        _ => String::new(),
    }
}

pub(super) fn join_path(path: &[Ident]) -> String {
    path.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(".")
}

pub(super) fn sig_from_ast(src: &str, params: &[crate::ast::Param], ret: Option<&TypeExpr>, is_method: bool) -> CallableSig {
    let ps = params
        .iter()
        .map(|p| ParamSig {
            name: p.name.name.clone(),
            ty: Type::Any,
            ty_text: p.ty.as_ref().map_or_else(String::new, type_expr_text),
            default: p.default.as_ref().map(|d| default_expr_text(src, d)),
            span: p.name.span,
        })
        .collect();
    let ret_text = ret.map_or_else(String::new, type_expr_text);
    CallableSig { params: ps, ret: Type::Any, ret_text, ret_declared: ret.is_some(), is_ctor: false, is_method, is_provide: false }
}

/// Collects local binding names imported from `engine` or `engine.*`.
pub(super) fn collect_engine_aliases(program: &Program) -> HashSet<String> {
    let mut out = HashSet::new();
    for s in &program.stmts {
        match &s.kind {
            StmtKind::Import { path, alias } => {
                if path.first().is_some_and(|p| p.name == "engine")
                    && let Some(bound) = alias.as_ref().or_else(|| path.last())
                {
                    out.insert(bound.name.clone());
                }
            }
            StmtKind::FromImport { path, items } => {
                if path.first().is_some_and(|p| p.name == "engine") {
                    for it in items {
                        let bound = it.alias.as_ref().unwrap_or(&it.name);
                        out.insert(bound.name.clone());
                    }
                }
            }
            StmtKind::Var { .. }
            | StmtKind::Const { .. }
            | StmtKind::Assign { .. }
            | StmtKind::Return(_)
            | StmtKind::Await(_)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::Expr(_)
            | StmtKind::Func(_)
            | StmtKind::Class(_)
            | StmtKind::If { .. }
            | StmtKind::While { .. }
            | StmtKind::ForRange { .. }
            | StmtKind::ForIn { .. }
            | StmtKind::Match { .. } => {}
        }
    }
    out
}

pub(super) fn push_decl(index: &mut SemanticIndex, mut d: Decl) -> DeclId {
    let id = DeclId(crate::num::u32_of(index.decls.len()));
    d.id = id;
    if let Some(aid) = d.ast_id
        && aid.0 != u32::MAX
    {
        index.decl_by_ast.insert(aid, id);
    }
    index.decls.push(d);
    id
}

pub(super) fn blank_decl(name: String, kind: DeclKind, span: Span, full_span: Span) -> Decl {
    Decl {
        id: DeclId(0),
        ast_id: None,
        name,
        kind,
        span,
        full_span,
        scope: None,
        class: None,
        func_owner: None,
        ty: Type::Any,
        written_ty: None,
        signature: None,
        provide_sig: None,
        side: None,
        const_value: None,
        doc: String::new(),
        import_path: None,
        import_target: None,
        declaring_class: None,
        declaring_class_name: None,
        overrides: None,
        capture_state: None,
        effect: None,
        is_prelude: false,
        is_mutable: false,
        is_synthetic: false,
    }
}

/// Parses embedded `prelude.buke` and populates public prelude declarations and spans.
pub(super) fn populate_prelude(index: &mut SemanticIndex) -> HashMap<String, DeclId> {
    let mut by_name = HashMap::new();
    let parsed = parser::parse(PRELUDE_SOURCE);
    for s in &parsed.program.stmts {
        let StmtKind::Func(f) = &s.kind else { continue };
        if !crate::prelude::is_public(&f.name.name) {
            continue;
        }
        let mut d = blank_decl(f.name.name.clone(), DeclKind::PreludeFunc, f.name.span, s.span.join(f.body.span));
        d.signature = Some(sig_from_ast(PRELUDE_SOURCE, &f.params, f.ret.as_ref(), false));
        d.ty = Type::Callable;
        d.doc = match f.name.name.as_str() {
            "map" => "Applies `f` to every element of a snapshot of `items` and returns a new list.".into(),
            "filter" => "Returns elements of a snapshot of `items` for which `f(item)` is truthy.".into(),
            "sorted" => "Returns a stably sorted copy of `items`, optionally ordered by `key(item)`.".into(),
            _ => String::new(),
        };
        d.is_prelude = true;
        let name = d.name.clone();
        let did = push_decl(index, d);
        index.prelude_decls.push(did);
        by_name.insert(name, did);
    }
    by_name
}

/// Best-effort index built from a parsed (possibly recovered or pre-lower) AST without checker facts.
pub(super) fn build_syntax_only(src: &str, program: &Program, engine_aliases: HashSet<String>) -> SemanticIndex {
    let starts = line_starts(src);
    let mut index = SemanticIndex { engine_aliases, ..SemanticIndex::default() };
    populate_prelude(&mut index);
    let mut w = SyntaxWalker { src, starts: &starts, index: &mut index, scopes: Vec::new(), depth: 0, class_id: None, func_owner: None };
    for s in &program.stmts {
        w.stmt(s, true);
    }
    // Also surface records already populated if called post-lower.
    for c in &program.components {
        w.record_sym(&c.record, DocSymbolKind::Component);
    }
    for e in &program.events {
        w.record_sym(e, DocSymbolKind::Event);
    }
    index
}

struct SyntaxWalker<'a> {
    src: &'a str,
    starts: &'a [usize],
    index: &'a mut SemanticIndex,
    scopes: Vec<ScopeId>,
    depth: usize,
    class_id: Option<ClassId>,
    func_owner: Option<DeclId>,
}

impl SyntaxWalker<'_> {
    fn cur_scope(&self) -> Option<ScopeId> {
        self.scopes.last().copied()
    }

    fn push_scope(&mut self, span: Span, owner: Option<DeclId>, is_closure: bool) -> ScopeId {
        let id = ScopeId(crate::num::u32_of(self.index.scopes.len()));
        let end_line = span_end_line(self.starts, span, span.line);
        let parent = self.cur_scope();
        self.index.scopes.push(Scope {
            id,
            parent,
            span,
            end_line,
            owner,
            class: self.class_id,
            decls: Vec::new(),
            narrowings: Vec::new(),
            is_closure,
            closure_id: None,
        });
        self.scopes.push(id);
        id
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn add_decl(&mut self, d: Decl, top_level: bool) -> DeclId {
        let id = push_decl(self.index, d);
        if top_level {
            self.index.module_decls.push(id);
        } else if let Some(sid) = self.cur_scope()
            && let Some(s) = self.index.scopes.get_mut(sid.idx())
        {
            s.decls.push(id);
        }
        id
    }

    fn stmt(&mut self, s: &Stmt, top_level: bool) -> Option<DocSymbol> {
        if self.depth >= MAX_WALK_DEPTH {
            return None;
        }
        self.depth = self.depth.saturating_add(1);
        let out = self.stmt_inner(s, top_level);
        self.depth = self.depth.saturating_sub(1);
        out
    }

    fn stmt_inner(&mut self, s: &Stmt, top_level: bool) -> Option<DocSymbol> {
        match &s.kind {
            StmtKind::Var { name, ty, .. } => {
                let mut d = blank_decl(name.name.clone(), DeclKind::Var, name.span, s.span);
                d.ast_id = Some(name.id);
                d.scope = if top_level { None } else { self.cur_scope() };
                d.class = self.class_id;
                d.func_owner = self.func_owner;
                d.written_ty = ty.as_ref().map(type_expr_text);
                d.is_mutable = true;
                let detail = self.index.format_decl_header(&d);
                let id = self.add_decl(d, top_level);
                if top_level {
                    let sym = DocSymbol {
                        decl: Some(id),
                        name: name.name.clone(),
                        detail,
                        kind: DocSymbolKind::Var,
                        span: name.span,
                        full_span: s.span,
                        children: Vec::new(),
                    };
                    self.index.doc_symbols.push(sym.clone());
                    return Some(sym);
                }
            }
            StmtKind::Const { name, ty, .. } => {
                let mut d = blank_decl(name.name.clone(), DeclKind::Const, name.span, s.span);
                d.ast_id = Some(name.id);
                d.scope = if top_level { None } else { self.cur_scope() };
                d.class = self.class_id;
                d.func_owner = self.func_owner;
                d.written_ty = ty.as_ref().map(type_expr_text);
                let detail = self.index.format_decl_header(&d);
                let id = self.add_decl(d, top_level);
                if top_level {
                    let sym = DocSymbol {
                        decl: Some(id),
                        name: name.name.clone(),
                        detail,
                        kind: DocSymbolKind::Const,
                        span: name.span,
                        full_span: s.span,
                        children: Vec::new(),
                    };
                    self.index.doc_symbols.push(sym.clone());
                    return Some(sym);
                }
            }
            StmtKind::Import { path, alias } => {
                if let Some(last) = alias.as_ref().or_else(|| path.last()) {
                    let mut d = blank_decl(last.name.clone(), DeclKind::Import, last.span, s.span);
                    d.ast_id = Some(last.id);
                    d.import_path = Some(join_path(path));
                    self.add_decl(d, true);
                }
            }
            StmtKind::FromImport { path, items } => {
                let base = join_path(path);
                for it in items {
                    let bind = it.alias.as_ref().unwrap_or(&it.name);
                    let mut d = blank_decl(bind.name.clone(), DeclKind::Import, bind.span, s.span);
                    d.ast_id = Some(bind.id);
                    d.import_path = Some(format!("{base}.{}", it.name.name));
                    self.add_decl(d, true);
                }
            }
            StmtKind::Func(f) => {
                let sym = self.func_decl(s.span, f, top_level, false);
                if top_level {
                    self.index.doc_symbols.push(sym.clone());
                }
                return Some(sym);
            }
            StmtKind::Class(c) => {
                let sym = self.class_decl(c);
                self.index.doc_symbols.push(sym.clone());
                return Some(sym);
            }
            StmtKind::If { arms, else_body } => {
                for (_, b) in arms {
                    self.block(b);
                }
                if let Some(b) = else_body {
                    self.block(b);
                }
            }
            StmtKind::While { body, .. } => {
                let _ = self.block(body);
            }
            StmtKind::ForRange { var, body, .. } => {
                let sp = s.span.join(body.span);
                self.push_scope(sp, self.func_owner, false);
                let mut d = blank_decl(var.name.clone(), DeclKind::Var, var.span, var.span);
                d.ast_id = Some(var.id);
                d.scope = self.cur_scope();
                d.class = self.class_id;
                d.func_owner = self.func_owner;
                self.add_decl(d, false);
                for st in &body.stmts {
                    let _ = self.stmt(st, false);
                }
                self.pop_scope();
            }
            StmtKind::ForIn { var, var2, body, .. } => {
                let sp = s.span.join(body.span);
                self.push_scope(sp, self.func_owner, false);
                for v in [Some(var), var2.as_ref()].into_iter().flatten() {
                    let mut d = blank_decl(v.name.clone(), DeclKind::Var, v.span, v.span);
                    d.ast_id = Some(v.id);
                    d.scope = self.cur_scope();
                    d.class = self.class_id;
                    d.func_owner = self.func_owner;
                    self.add_decl(d, false);
                }
                for st in &body.stmts {
                    let _ = self.stmt(st, false);
                }
                self.pop_scope();
            }
            StmtKind::Match { arms, .. } => {
                for a in arms {
                    let _ = self.block(&a.body);
                }
            }
            StmtKind::Assign { .. }
            | StmtKind::Return(_)
            | StmtKind::Await(_)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::Expr(_) => {}
        }
        None
    }

    fn block(&mut self, b: &Block) -> Vec<DocSymbol> {
        self.push_scope(b.span, self.func_owner, false);
        let mut nested = Vec::new();
        for s in &b.stmts {
            if let Some(sym) = self.stmt(s, false) {
                nested.push(sym);
            }
        }
        self.pop_scope();
        nested
    }

    fn func_decl(&mut self, stmt_span: Span, f: &FuncDecl, top_level: bool, is_method: bool) -> DocSymbol {
        let is_provide = f.decorators.iter().any(|d| d.name.name == "provide");
        let kind = if is_method {
            DeclKind::Method
        } else if is_provide {
            DeclKind::Provide
        } else if top_level {
            DeclKind::Func
        } else {
            DeclKind::LocalFunc
        };
        let full = stmt_span.join(f.body.span);
        let mut d = blank_decl(f.name.name.clone(), kind, f.name.span, full);
        d.ast_id = Some(f.name.id);
        d.scope = if top_level || is_method { None } else { self.cur_scope() };
        d.class = self.class_id;
        d.func_owner = self.func_owner;
        d.signature = Some(sig_from_ast(self.src, &f.params, f.ret.as_ref(), is_method));
        d.side =
            if top_level && !is_method { f.decorators.iter().find_map(|dec| CompiledSide::from_decorator(&dec.name.name)) } else { None };
        d.doc = docstring_of(&f.body);
        d.ty = Type::Callable;
        let detail = self.index.format_decl_header(&d);
        let did = self.add_decl(d, top_level && !is_method);

        let prev_owner = self.func_owner.replace(did);
        self.push_scope(full, Some(did), !top_level && !is_method);
        for p in &f.params {
            let mut pd = blank_decl(p.name.name.clone(), DeclKind::Param, p.name.span, p.name.span);
            pd.ast_id = Some(p.name.id);
            pd.scope = self.cur_scope();
            pd.class = self.class_id;
            pd.func_owner = Some(did);
            pd.written_ty = p.ty.as_ref().map(type_expr_text);
            pd.is_mutable = true;
            self.add_decl(pd, false);
        }
        let mut children = Vec::new();
        for s in &f.body.stmts {
            if let Some(child) = self.stmt(s, false) {
                children.push(child);
            }
        }
        self.pop_scope();
        self.func_owner = prev_owner;
        let skind = match kind {
            DeclKind::Method => DocSymbolKind::Method,
            DeclKind::Provide => DocSymbolKind::Provide,
            DeclKind::LocalFunc => DocSymbolKind::LocalFunc,
            DeclKind::Func
            | DeclKind::Lambda
            | DeclKind::Var
            | DeclKind::Const
            | DeclKind::Param
            | DeclKind::SelfParam
            | DeclKind::Class
            | DeclKind::ScriptClass
            | DeclKind::Component
            | DeclKind::Event
            | DeclKind::Field
            | DeclKind::RecordField
            | DeclKind::Import
            | DeclKind::PreludeFunc => DocSymbolKind::Func,
        };
        DocSymbol { decl: Some(did), name: f.name.name.clone(), detail, kind: skind, span: f.name.span, full_span: full, children }
    }

    fn class_decl(&mut self, c: &ClassDecl) -> DocSymbol {
        let is_script = c.decorators.iter().any(|d| d.name.name == "script");
        let is_comp = c.decorators.iter().any(|d| d.name.name == "component");
        let is_event = c.decorators.iter().any(|d| d.name.name == "event");
        let kind = if is_comp {
            DeclKind::Component
        } else if is_event {
            DeclKind::Event
        } else if is_script {
            DeclKind::ScriptClass
        } else {
            DeclKind::Class
        };
        let mut d = blank_decl(c.name.name.clone(), kind, c.name.span, c.span);
        d.ast_id = Some(c.name.id);
        d.side = if is_script { c.decorators.iter().find_map(|dec| CompiledSide::from_decorator(&dec.name.name)) } else { None };
        d.doc = c.doc.clone().unwrap_or_default();
        let detail = self.index.format_decl_header(&d);
        let did = self.add_decl(d, true);
        let mut children = Vec::new();
        for f in &c.fields {
            let fk = if is_comp || is_event { DeclKind::RecordField } else { DeclKind::Field };
            let mut fd = blank_decl(f.name.name.clone(), fk, f.name.span, f.span);
            fd.ast_id = Some(f.name.id);
            fd.written_ty = f.ty.as_ref().map(type_expr_text);
            let fdetail = self.index.format_decl_header(&fd);
            let fid = push_decl(self.index, fd);
            children.push(DocSymbol {
                decl: Some(fid),
                name: f.name.name.clone(),
                detail: fdetail,
                kind: DocSymbolKind::Field,
                span: f.name.span,
                full_span: f.span,
                children: Vec::new(),
            });
        }
        for m in &c.methods {
            children.push(self.func_decl(m.name.span, m, false, true));
        }
        let skind = match kind {
            DeclKind::Component => DocSymbolKind::Component,
            DeclKind::Event => DocSymbolKind::Event,
            DeclKind::ScriptClass => DocSymbolKind::ScriptClass,
            DeclKind::Func
            | DeclKind::LocalFunc
            | DeclKind::Lambda
            | DeclKind::Var
            | DeclKind::Const
            | DeclKind::Param
            | DeclKind::SelfParam
            | DeclKind::Class
            | DeclKind::Provide
            | DeclKind::Field
            | DeclKind::RecordField
            | DeclKind::Method
            | DeclKind::Import
            | DeclKind::PreludeFunc => DocSymbolKind::Class,
        };
        DocSymbol { decl: Some(did), name: c.name.name.clone(), detail, kind: skind, span: c.name.span, full_span: c.span, children }
    }

    fn record_sym(&mut self, r: &crate::ast::RecordInfo, skind: DocSymbolKind) {
        let dkind = if skind == DocSymbolKind::Component { DeclKind::Component } else { DeclKind::Event };
        let mut d = blank_decl(r.name.clone(), dkind, r.span, r.span);
        d.doc = r.doc.clone().unwrap_or_default();
        let detail = self.index.format_decl_header(&d);
        let did = self.add_decl(d, true);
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
