//! Document symbol tree construction from the checked program and semantic index.

use super::build_syntax::MAX_WALK_DEPTH;
use super::*;
use crate::ast::{Block, StmtKind};
use crate::metadata::ClassKind;
use std::collections::HashMap;

use super::build::Builder;

impl Builder<'_> {
    pub(super) fn build_doc_symbols(&mut self) {
        // Keep records populated earlier, then emit module declarations in source order.
        let mut records: HashMap<String, DocSymbol> = HashMap::new();
        for sym in self.index.doc_symbols.drain(..) {
            records.insert(sym.name.clone(), sym);
        }
        let mut out = Vec::new();
        for s in &self.ck.program.stmts {
            match &s.kind {
                StmtKind::Var { name, .. } | StmtKind::Const { name, .. } => {
                    if let Some(d) = self.index.module_decl(&name.name) {
                        let kind = if d.kind == DeclKind::Const { DocSymbolKind::Const } else { DocSymbolKind::Var };
                        out.push(DocSymbol {
                            decl: Some(d.id),
                            name: d.name.clone(),
                            detail: self.index.format_decl_header(d),
                            kind,
                            span: d.span,
                            full_span: d.full_span,
                            children: Vec::new(),
                        });
                    }
                }
                StmtKind::Func(f) => {
                    if let Some(d) = self.index.module_decl(&f.name.name) {
                        let kind = if d.kind == DeclKind::Provide { DocSymbolKind::Provide } else { DocSymbolKind::Func };
                        let children = self.collect_nested_doc_symbols(&f.body, 0);
                        out.push(DocSymbol {
                            decl: Some(d.id),
                            name: d.name.clone(),
                            detail: self.index.format_decl_header(d),
                            kind,
                            span: d.span,
                            full_span: d.full_span,
                            children,
                        });
                    }
                }
                StmtKind::Class(c) => {
                    if let Some(ci) = self.index.any_class_by_name(&c.name.name) {
                        let mut children = Vec::new();
                        for f in &c.fields {
                            if let Some(m) = ci.fields.iter().find(|x| x.name == f.name.name && x.declaring_class == ci.id)
                                && let Some(fd) = self.index.decl(m.decl)
                            {
                                children.push(DocSymbol {
                                    decl: Some(fd.id),
                                    name: fd.name.clone(),
                                    detail: self.index.format_decl_header(fd),
                                    kind: DocSymbolKind::Field,
                                    span: fd.span,
                                    full_span: fd.full_span,
                                    children: Vec::new(),
                                });
                            }
                        }
                        for m_ast in &c.methods {
                            let md_id = if m_ast.name.name == "init" {
                                ci.init.as_ref().filter(|i| i.declaring_class == ci.id).map(|i| i.decl)
                            } else {
                                ci.methods.iter().find(|x| x.name == m_ast.name.name && x.declaring_class == ci.id).map(|x| x.decl)
                            };
                            if let Some(md_id) = md_id
                                && let Some(md) = self.index.decl(md_id)
                            {
                                let nested = self.collect_nested_doc_symbols(&m_ast.body, 0);
                                children.push(DocSymbol {
                                    decl: Some(md.id),
                                    name: md.name.clone(),
                                    detail: self.index.format_decl_header(md),
                                    kind: DocSymbolKind::Method,
                                    span: md.span,
                                    full_span: md.full_span,
                                    children: nested,
                                });
                            }
                        }
                        let kind = if ci.kind == ClassKind::Script { DocSymbolKind::ScriptClass } else { DocSymbolKind::Class };
                        let cd = self.index.decl(ci.decl);
                        out.push(DocSymbol {
                            decl: Some(ci.decl),
                            name: ci.name.clone(),
                            detail: cd.map_or_else(|| ci.name.clone(), |d| self.index.format_decl_header(d)),
                            kind,
                            span: ci.name_span,
                            full_span: ci.span,
                            children,
                        });
                    }
                }
                StmtKind::Assign { .. }
                | StmtKind::Return(_)
                | StmtKind::Await(_)
                | StmtKind::Break
                | StmtKind::Continue
                | StmtKind::Pass
                | StmtKind::Expr(_)
                | StmtKind::Import { .. }
                | StmtKind::FromImport { .. }
                | StmtKind::If { .. }
                | StmtKind::While { .. }
                | StmtKind::ForRange { .. }
                | StmtKind::ForIn { .. }
                | StmtKind::Match { .. } => {}
            }
        }
        // Append mod records (`@component`, `@event`) sorted by declaration line.
        let mut recs: Vec<DocSymbol> = records.into_values().collect();
        recs.sort_by_key(|r| (r.span.line, r.span.col));
        out.extend(recs);
        out.sort_by_key(|r| (r.span.line, r.span.col));
        self.index.doc_symbols = out;
    }

    fn collect_nested_doc_symbols(&self, b: &Block, depth: usize) -> Vec<DocSymbol> {
        if depth >= MAX_WALK_DEPTH {
            return Vec::new();
        }
        let mut out = Vec::new();
        for s in &b.stmts {
            match &s.kind {
                StmtKind::Func(f) => {
                    if let Some(&did) = self.index.decl_by_ast.get(&f.name.id)
                        && let Some(d) = self.index.decl(did)
                    {
                        out.push(DocSymbol {
                            decl: Some(did),
                            name: d.name.clone(),
                            detail: self.index.format_decl_header(d),
                            kind: DocSymbolKind::LocalFunc,
                            span: d.span,
                            full_span: d.full_span,
                            children: self.collect_nested_doc_symbols(&f.body, depth.saturating_add(1)),
                        });
                    }
                }
                StmtKind::If { arms, else_body } => {
                    for (_, body) in arms {
                        out.extend(self.collect_nested_doc_symbols(body, depth.saturating_add(1)));
                    }
                    if let Some(body) = else_body {
                        out.extend(self.collect_nested_doc_symbols(body, depth.saturating_add(1)));
                    }
                }
                StmtKind::While { body, .. } | StmtKind::ForRange { body, .. } | StmtKind::ForIn { body, .. } => {
                    out.extend(self.collect_nested_doc_symbols(body, depth.saturating_add(1)));
                }
                StmtKind::Match { arms, .. } => {
                    for a in arms {
                        out.extend(self.collect_nested_doc_symbols(&a.body, depth.saturating_add(1)));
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
                | StmtKind::Import { .. }
                | StmtKind::FromImport { .. }
                | StmtKind::Class(_) => {}
            }
        }
        out
    }
}
