//! Structural collection and hierarchy resolution for plain classes (design §4.1–§4.2).
//!
//! This module sits below `check` so it performs only the type-independent passes:
//! 1. Collect plain `StmtKind::Class` declarations and assign `ClassId`s in declaration order.
//! 2. Resolve parent class names (forward references allowed), rejecting `@script` / `@component` /
//!    `@event` bases, cycles and chains deeper than [`MAX_INHERITANCE_DEPTH`].
//! 3. Produce a deterministic base-before-derived topological order for flattening in
//!    `check::classes`.

use crate::ast::{Ident, Program, StmtKind};
use crate::diag::{Diagnostic, Span};
use crate::metadata::ClassId;
use std::collections::{HashMap, HashSet};

/// Maximum inheritance depth (root = 0, direct child = 1). Matches `metadata::validate`.
pub const MAX_INHERITANCE_DEPTH: usize = 64;
/// Maximum flattened fields per class (inherited + own). Matches `metadata::validate`.
pub const MAX_CLASS_FIELDS: usize = 1024;
/// Maximum flattened virtual methods per class (inherited + own). Matches `metadata::validate`.
pub const MAX_CLASS_METHODS: usize = 1024;

/// Reserved `$` name for a class constructor/allocator (`Class$$new`).
pub fn mangle_ctor(class: &str) -> String {
    format!("{class}$$new")
}

/// Reserved `$` name for a class method or initializer (`Class$method`).
pub fn mangle_method(class: &str, method: &str) -> String {
    format!("{class}${method}")
}

/// Resolution state of a plain class's `base` clause.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParentRes {
    None,
    Class(ClassId),
    /// Parent was rejected here (`@script`, `@component`, `@event`).
    Invalid,
    /// Parent name was not a known class; `check::classes` emits a specific diagnostic
    /// (distinguishing structs, non-type names and unknown names).
    Unresolved,
}

/// One collected plain class before flattening and type checking.
#[derive(Clone, Debug)]
pub struct RawClass {
    pub id: ClassId,
    /// Index into `Program::stmts`.
    pub stmt: usize,
    pub name: String,
    pub name_span: Span,
    pub span: Span,
    pub base: Option<Ident>,
    pub parent: ParentRes,
    /// 0 for root classes, `parent.depth + 1` for subclasses.
    pub depth: usize,
    /// True when the full ancestor chain is resolved, acyclic and within [`MAX_INHERITANCE_DEPTH`].
    pub hierarchy_ok: bool,
}

/// Collected plain classes and their validated base-before-derived ordering.
#[derive(Clone, Debug, Default)]
pub struct ClassGraph {
    pub classes: Vec<RawClass>,
    pub by_name: HashMap<String, ClassId>,
    /// Classes with `hierarchy_ok == true`, ordered with every parent before its children.
    pub topo_order: Vec<ClassId>,
}

/// Collects every plain `class` statement in `program`, resolves parent names (allowing forward
/// references), detects cycles iteratively and enforces [`MAX_INHERITANCE_DEPTH`].
pub fn resolve_hierarchy(program: &Program, diags: &mut Vec<Diagnostic>) -> ClassGraph {
    resolve_hierarchy_in(program, 0, &HashMap::new(), &HashMap::new(), diags)
}

/// Like [`resolve_hierarchy`], assigning IDs starting at `base_id` and allowing parent references
/// to previously defined REPL classes (redeclaring a name from `existing` creates a new class ID).
pub fn resolve_hierarchy_in<S1: std::hash::BuildHasher, S2: std::hash::BuildHasher>(
    program: &Program,
    base_id: u32,
    existing: &HashMap<String, ClassId, S1>,
    existing_depths: &HashMap<ClassId, usize, S2>,
    diags: &mut Vec<Diagnostic>,
) -> ClassGraph {
    let mut classes = Vec::new();
    let mut by_name: HashMap<String, ClassId> = HashMap::new();
    for (stmt_idx, stmt) in program.stmts.iter().enumerate() {
        let StmtKind::Class(decl) = &stmt.kind else { continue };
        if !decl.decorators.is_empty() {
            continue;
        }
        if by_name.contains_key(&decl.name.name) {
            diags.push(Diagnostic::error(decl.name.span, format!("class `{}` is defined twice", decl.name.name)));
            continue;
        }
        let id = ClassId(base_id.saturating_add(crate::num::u32_of(classes.len())));
        by_name.insert(decl.name.name.clone(), id);
        classes.push(RawClass {
            id,
            stmt: stmt_idx,
            name: decl.name.name.clone(),
            name_span: decl.name.span,
            span: decl.span,
            base: decl.base.clone(),
            parent: ParentRes::None,
            depth: 0,
            hierarchy_ok: false,
        });
    }
    if classes.is_empty() {
        return ClassGraph::default();
    }

    let scripts: HashSet<&str> = program.scripts.iter().map(|s| s.class.as_str()).collect();
    let components: HashSet<&str> = program.components.iter().map(|c| c.record.name.as_str()).collect();
    let events: HashSet<&str> = program.events.iter().map(|e| e.name.as_str()).collect();

    for c in &mut classes {
        let Some(base) = &c.base else {
            c.parent = ParentRes::None;
            continue;
        };
        if let Some(&pid) = by_name.get(&base.name).or_else(|| existing.get(&base.name)) {
            c.parent = ParentRes::Class(pid);
        } else if scripts.contains(base.name.as_str()) {
            diags.push(Diagnostic::error(base.span, format!("cannot inherit from `@script` class `{}`", base.name)));
            c.parent = ParentRes::Invalid;
        } else if components.contains(base.name.as_str()) {
            diags.push(Diagnostic::error(base.span, format!("cannot inherit from `@component` class `{}`", base.name)));
            c.parent = ParentRes::Invalid;
        } else if events.contains(base.name.as_str()) {
            diags.push(Diagnostic::error(base.span, format!("cannot inherit from `@event` class `{}`", base.name)));
            c.parent = ParentRes::Invalid;
        } else {
            c.parent = ParentRes::Unresolved;
        }
    }

    // Iterative 3-color walk: 0 = unvisited, 1 = active path, 2 = finished.
    let mut state = vec![0u8; classes.len()];
    let mut topo_order = Vec::with_capacity(classes.len());
    for start in 0..classes.len() {
        if state.get(start).copied() != Some(0) {
            continue;
        }
        let mut chain: Vec<usize> = Vec::new();
        let mut cur = Some(start);
        let mut base_depth: Option<usize> = None;
        let mut stopped_at_root = false;
        while let Some(idx) = cur {
            let st = state.get(idx).copied().unwrap_or(2);
            if st == 2 {
                base_depth = classes.get(idx).filter(|c| c.hierarchy_ok).map(|c| c.depth);
                break;
            }
            if st == 1 {
                if let Some(pos) = chain.iter().position(|&x| x == idx) {
                    let cycle = chain.get(pos..).unwrap_or(&[]);
                    if let Some(first_idx) = cycle.first().copied()
                        && let Some(c) = classes.get(first_idx)
                    {
                        let msg = if cycle.len() == 1 {
                            format!("class `{}` cannot inherit from itself", c.name)
                        } else {
                            format!("inheritance cycle involving class `{}`", c.name)
                        };
                        let span = c.base.as_ref().map_or(c.name_span, |b| b.span);
                        diags.push(Diagnostic::error(span, msg));
                    }
                }
                base_depth = None;
                break;
            }
            if let Some(s) = state.get_mut(idx) {
                *s = 1;
            }
            chain.push(idx);
            cur = match classes.get(idx).map(|c| c.parent) {
                Some(ParentRes::Class(pid)) => {
                    if pid.0 < base_id {
                        base_depth = existing_depths.get(&pid).copied();
                        break;
                    }
                    Some(crate::num::usize_of(pid.0.saturating_sub(base_id)))
                }
                Some(ParentRes::None) => {
                    stopped_at_root = true;
                    base_depth = None;
                    break;
                }
                Some(ParentRes::Invalid | ParentRes::Unresolved) | None => {
                    base_depth = None;
                    break;
                }
            };
        }

        let mut parent_ok_depth = base_depth;
        for (step, idx) in chain.into_iter().rev().enumerate() {
            if let Some(s) = state.get_mut(idx) {
                *s = 2;
            }
            let computed = if stopped_at_root && step == 0 { Some(0) } else { parent_ok_depth.map(|d| d.saturating_add(1)) };
            match computed {
                Some(depth) if depth <= MAX_INHERITANCE_DEPTH => {
                    if let Some(c) = classes.get_mut(idx) {
                        c.depth = depth;
                        c.hierarchy_ok = true;
                    }
                    topo_order.push(ClassId(base_id.saturating_add(crate::num::u32_of(idx))));
                    parent_ok_depth = Some(depth);
                }
                Some(depth) => {
                    if let Some(c) = classes.get_mut(idx) {
                        c.depth = depth;
                        c.hierarchy_ok = false;
                        // Report once at the first class that exceeds the limit.
                        if depth == MAX_INHERITANCE_DEPTH.saturating_add(1) {
                            let span = c.base.as_ref().map_or(c.name_span, |b| b.span);
                            diags.push(Diagnostic::error(
                                span,
                                format!("class `{}` exceeds maximum inheritance depth of {MAX_INHERITANCE_DEPTH}", c.name),
                            ));
                        }
                    }
                    parent_ok_depth = None;
                }
                None => {
                    if let Some(c) = classes.get_mut(idx) {
                        c.hierarchy_ok = false;
                    }
                    parent_ok_depth = None;
                }
            }
        }
    }

    ClassGraph { classes, by_name, topo_order }
}
