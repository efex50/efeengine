//! Side-effect-free collection of [`DebugInfo`] during bytecode emission.
//!
//! Runs only on the real emission pass (never the probe pass) and never allocates registers,
//! emits instructions or mutates `Shared` tables. Struct layouts referenced only by debug info
//! are appended to `RuntimeMeta::layouts` after all functions have been lowered so existing
//! bytecode layout IDs and `.efvm` bytes stay completely unchanged.

use super::*;
use crate::metadata::{DebugFunction, DebugGlobal, DebugLocal, DebugLocation, DebugStmt, DebugType, LayoutId, ValueLayout};
use efevm::ApiIndex;

#[derive(Clone, Debug)]
struct LocalMeta {
    name: String,
    ty: DebugType,
    layout_name: Option<String>,
    location: DebugLocation,
}

#[derive(Clone, Debug)]
struct ActiveLocal {
    slot: usize,
    name: String,
    depth: usize,
    start_pc: u32,
}

#[derive(Clone, Debug, Default)]
struct ScopeFrame {
    /// Outer locals paused when shadowed by a declaration in this scope.
    shadowed: Vec<ActiveLocal>,
}

#[derive(Clone, Debug)]
struct PendingRange {
    slot: usize,
    start_pc: u32,
    end_pc: u32,
}

/// Unresolved per-function debug record emitted alongside [`FuncOut`].
#[derive(Clone, Debug, Default)]
pub(crate) struct PendingDebugFunc {
    pub name: String,
    pub synthetic: bool,
    pub file_id: u32,
    pub code_len: u32,
    local_meta: Vec<LocalMeta>,
    ranges: Vec<PendingRange>,
    pub stmts: Vec<DebugStmt>,
}

/// Per-function lexical scope and statement tracker held inside [`FnGen`].
#[derive(Clone, Debug)]
pub(crate) struct DebugTracker {
    active: bool,
    name: String,
    synthetic: bool,
    file_id: u32,
    local_meta: Vec<LocalMeta>,
    live: Vec<ActiveLocal>,
    scopes: Vec<ScopeFrame>,
    ranges: Vec<PendingRange>,
    stmts: Vec<DebugStmt>,
}

impl DebugTracker {
    pub fn new(active: bool, file_id: u32) -> Self {
        DebugTracker {
            active,
            name: String::new(),
            synthetic: false,
            file_id,
            local_meta: Vec::new(),
            live: Vec::new(),
            scopes: Vec::new(),
            ranges: Vec::new(),
            stmts: Vec::new(),
        }
    }

    fn record_range(&mut self, slot: usize, start_pc: u32, end_pc: u32) {
        if start_pc >= end_pc {
            return;
        }
        // Coalesce adjacent segments when an inner shadowing scope emitted no instructions.
        if let Some(last) = self.ranges.last_mut()
            && last.slot == slot
            && last.end_pc == start_pc
        {
            last.end_pc = end_pc;
            return;
        }
        self.ranges.push(PendingRange { slot, start_pc, end_pc });
    }

    #[expect(clippy::too_many_arguments, reason = "captures and env_reg extend the function debug header directly")]
    fn begin_func(
        &mut self,
        name: &str,
        synthetic: bool,
        locals: &[LocalInfo],
        homes: &[Home],
        nparams: usize,
        captures: &[crate::check::CaptureSpec],
        env_reg: Option<u16>,
        pc: u32,
    ) {
        if !self.active {
            return;
        }
        self.name = name.to_string();
        self.synthetic = synthetic;
        self.local_meta.reserve(locals.len().saturating_add(captures.len()));
        for (l, home) in locals.iter().zip(homes.iter()) {
            let (ty, layout_name) = debug_type_of(&l.ty);
            let location = if l.in_cell {
                match *home {
                    Home::Any(r) => Some(DebugLocation::Cell(r)),
                    Home::Raw(_) | Home::Vec2(..) | Home::Multi(..) | Home::Struct(..) => None,
                }
            } else {
                debug_location_of(*home)
            };
            let Some(location) = location else {
                // Keep slot indices aligned with `locals` even if a home is skipped.
                self.local_meta.push(LocalMeta { name: l.name.clone(), ty, layout_name: None, location: DebugLocation::Any(u16::MAX) });
                continue;
            };
            self.local_meta.push(LocalMeta { name: l.name.clone(), ty, layout_name, location });
        }
        let cap_base = self.local_meta.len();
        if let Some(env) = env_reg {
            for (i, cap) in captures.iter().enumerate() {
                let (ty, layout_name) = debug_type_of(&cap.ty);
                let location = DebugLocation::Capture { env, index: crate::num::u16_of(i), by_cell: cap.by_cell };
                self.local_meta.push(LocalMeta { name: cap.name.clone(), ty, layout_name, location });
            }
        }
        self.scope_enter();
        if env_reg.is_some() {
            for i in 0..captures.len() {
                self.declare_local(cap_base.saturating_add(i), pc);
            }
        }
        for slot in 0..nparams.min(locals.len()) {
            self.declare_local(slot, pc);
        }
    }

    fn scope_enter(&mut self) {
        if !self.active {
            return;
        }
        self.scopes.push(ScopeFrame::default());
    }

    fn scope_leave(&mut self, pc: u32) {
        if !self.active {
            return;
        }
        let Some(frame) = self.scopes.pop() else {
            return;
        };
        let leaving_depth = self.scopes.len();
        let mut idx = 0usize;
        while idx < self.live.len() {
            let matches_depth = self.live.get(idx).is_some_and(|e| e.depth == leaving_depth);
            if matches_depth {
                let entry = self.live.swap_remove(idx);
                self.record_range(entry.slot, entry.start_pc, pc);
            } else {
                idx = idx.saturating_add(1);
            }
        }
        for mut outer in frame.shadowed.into_iter().rev() {
            if self.live.iter().any(|e| e.name == outer.name) {
                continue;
            }
            outer.start_pc = pc;
            self.live.push(outer);
        }
    }

    fn declare_local(&mut self, slot: usize, pc: u32) {
        if !self.active {
            return;
        }
        let Some(meta) = self.local_meta.get(slot) else {
            return;
        };
        if matches!(meta.location, DebugLocation::Any(u16::MAX)) {
            return;
        }
        let name = meta.name.clone();
        let cur_depth = self.scopes.len().saturating_sub(1);
        if let Some(pos) = self.live.iter().position(|e| e.name == name) {
            let prev = self.live.swap_remove(pos);
            self.record_range(prev.slot, prev.start_pc, pc);
            if prev.depth < cur_depth
                && let Some(frame) = self.scopes.last_mut()
            {
                frame.shadowed.push(prev);
            }
        }
        self.live.push(ActiveLocal { slot, name, depth: cur_depth, start_pc: pc });
    }

    fn stmt_enter(&mut self, span: Span, pc: u32) -> Option<usize> {
        if !self.active || span.line == 0 {
            return None;
        }
        let idx = self.stmts.len();
        self.stmts.push(DebugStmt { pc, line: span.line, col: span.col });
        Some(idx)
    }

    fn stmt_leave(&mut self, idx: Option<usize>, pc: u32) {
        let Some(idx) = idx else {
            return;
        };
        if !self.active {
            return;
        }
        // Drop statements that emitted no instructions (e.g. folded `const` declarations).
        if self.stmts.len() == idx.saturating_add(1) && self.stmts.get(idx).is_some_and(|st| st.pc == pc) {
            self.stmts.pop();
        }
    }

    fn finish(mut self, pc: u32) -> Option<PendingDebugFunc> {
        if !self.active {
            return None;
        }
        while !self.scopes.is_empty() {
            self.scope_leave(pc);
        }
        Some(PendingDebugFunc {
            name: self.name,
            synthetic: self.synthetic,
            file_id: self.file_id,
            code_len: 0,
            local_meta: self.local_meta,
            ranges: self.ranges,
            stmts: self.stmts,
        })
    }
}

fn is_executable_stmt(s: &Stmt) -> bool {
    !matches!(s.kind, StmtKind::Pass | StmtKind::Import { .. } | StmtKind::FromImport { .. } | StmtKind::Func(_) | StmtKind::Class(_))
}

fn debug_type_of(ty: &Type) -> (DebugType, Option<String>) {
    match ty {
        Type::Any => (DebugType::Any, None),
        Type::Null | Type::Void => (DebugType::Null, None),
        Type::Int => (DebugType::Int, None),
        Type::Float => (DebugType::Float, None),
        Type::Bool => (DebugType::Bool, None),
        Type::Str => (DebugType::Str, None),
        Type::Bytes => (DebugType::Bytes, None),
        Type::Entity => (DebugType::Entity, None),
        Type::Vec2 => (DebugType::Vec(2), None),
        Type::VecN(n) => (DebugType::Vec(*n), None),
        Type::Struct(name) => (DebugType::Struct(LayoutId(0)), Some(name.clone())),
        Type::OptStruct(name) => (DebugType::OptStruct(LayoutId(0)), Some(name.clone())),
        Type::List(_) => (DebugType::List, None),
        Type::Dict(..) => (DebugType::Dict, None),
        Type::Class(id) => (DebugType::Class(*id), None),
        Type::Callable => (DebugType::Callable, None),
    }
}

fn debug_location_of(home: Home) -> Option<DebugLocation> {
    match home {
        Home::Any(r) => Some(DebugLocation::Any(r)),
        Home::Raw(r) => Some(DebugLocation::Raw(r)),
        Home::Vec2(x, y) => {
            if y != x.saturating_add(1) {
                return None;
            }
            Some(DebugLocation::Vector { first: x, count: 2 })
        }
        Home::Multi(first, count) => Some(DebugLocation::Vector { first, count }),
        Home::Struct(first, _, flag) => Some(DebugLocation::Struct { first, layout: LayoutId(0), flag: (flag != NOFLAG).then_some(flag) }),
    }
}

fn find_layout_id(layouts: &[ValueLayout], name: &str) -> Option<LayoutId> {
    layouts.iter().position(|l| l.name == name).map(|i| LayoutId(crate::num::u32_of(i)))
}

fn ensure_layout_id(api: &ApiIndex, layouts: &mut Vec<ValueLayout>, name: &str) -> Option<LayoutId> {
    if let Some(id) = find_layout_id(layouts, name) {
        return Some(id);
    }
    for v in ValueLayout::synthetic_vecs() {
        if find_layout_id(layouts, &v.name).is_none() {
            layouts.push(v);
        }
    }
    if let Some(id) = find_layout_id(layouts, name) {
        return Some(id);
    }
    let layout = structs::value_layout_of(api, name).ok().flatten()?;
    let id = LayoutId(crate::num::u32_of(layouts.len()));
    layouts.push(layout);
    Some(id)
}

fn with_layout_id(ty: &DebugType, lid: LayoutId) -> DebugType {
    match ty {
        DebugType::Struct(_) => DebugType::Struct(lid),
        DebugType::OptStruct(_) => DebugType::OptStruct(lid),
        DebugType::Any
        | DebugType::Null
        | DebugType::Bool
        | DebugType::Int
        | DebugType::Float
        | DebugType::Str
        | DebugType::Bytes
        | DebugType::List
        | DebugType::Dict
        | DebugType::Entity
        | DebugType::Callable
        | DebugType::Vec(_)
        | DebugType::Class(_) => ty.clone(),
    }
}

/// Resolves layout IDs against `layouts` (appending any struct layout referenced only by debug
/// info) and produces the final [`DebugFunction`] for whole-index-space function `findex`.
pub(crate) fn finalize_func(pending: PendingDebugFunc, findex: u32, api: &ApiIndex, layouts: &mut Vec<ValueLayout>) -> DebugFunction {
    let mut locals = Vec::with_capacity(pending.ranges.len());
    for range in pending.ranges {
        let Some(meta) = pending.local_meta.get(range.slot) else {
            continue;
        };
        let (ty, location) = match (&meta.layout_name, &meta.ty, &meta.location) {
            (Some(name), ty, location) => {
                // Skip debug entry rather than failing compilation if an unboxed struct exceeds
                // `MAX_VALUE_LANES` (normal API structs always resolve).
                let Some(lid) = ensure_layout_id(api, layouts, name) else {
                    continue;
                };
                let resolved_ty = with_layout_id(ty, lid);
                let resolved_loc = match location {
                    DebugLocation::Struct { first, flag, .. } => DebugLocation::Struct { first: *first, layout: lid, flag: *flag },
                    loc @ (DebugLocation::Any(_)
                    | DebugLocation::Raw(_)
                    | DebugLocation::Vector { .. }
                    | DebugLocation::Cell(_)
                    | DebugLocation::Capture { .. }
                    | DebugLocation::Global(_)) => loc.clone(),
                };
                (resolved_ty, resolved_loc)
            }
            (None, ty, location) => (ty.clone(), location.clone()),
        };
        locals.push(DebugLocal { name: meta.name.clone(), ty, start_pc: range.start_pc, end_pc: range.end_pc, location });
    }
    locals.sort_by(|a, b| (a.start_pc, a.end_pc, a.name.as_str()).cmp(&(b.start_pc, b.end_pc, b.name.as_str())));
    DebugFunction {
        func: findex,
        name: pending.name,
        synthetic: pending.synthetic,
        file_id: pending.file_id,
        code_len: pending.code_len,
        locals,
        stmts: pending.stmts,
    }
}

/// Builds [`DebugGlobal`] descriptors for every module global, appending missing struct layouts
/// (e.g. unboxed optional struct globals) to `layouts`.
pub(crate) fn build_globals(ck: &Checked, api: &ApiIndex, layouts: &mut Vec<ValueLayout>) -> Vec<DebugGlobal> {
    let mut out = Vec::with_capacity(ck.globals.len());
    for (g, gi) in ck.globals.iter().enumerate() {
        let (ty, layout_name) = debug_type_of(&gi.ty);
        let resolved_ty = match layout_name {
            Some(ref name) => ensure_layout_id(api, layouts, name).map_or(DebugType::Any, |lid| with_layout_id(&ty, lid)),
            None => ty,
        };
        out.push(DebugGlobal { index: crate::num::u32_of(g), name: gi.name.clone(), ty: resolved_ty });
    }
    out
}

impl FnGen<'_, '_, '_, '_> {
    pub(super) fn debug_begin_func(
        &mut self,
        name: &str,
        synthetic: bool,
        locals: &[LocalInfo],
        nparams: usize,
        captures: &[crate::check::CaptureSpec],
        env_reg: Option<u16>,
    ) {
        let pc = self.b.len();
        self.debug.begin_func(name, synthetic, locals, &self.homes, nparams, captures, env_reg, pc);
    }

    pub(super) fn debug_end_func(&mut self) -> Option<PendingDebugFunc> {
        let pc = self.b.len();
        std::mem::replace(&mut self.debug, DebugTracker::new(false, 0)).finish(pc)
    }

    pub(super) fn debug_scope_enter(&mut self) {
        self.debug.scope_enter();
    }

    pub(super) fn debug_scope_leave(&mut self) {
        let pc = self.b.len();
        self.debug.scope_leave(pc);
    }

    pub(super) fn debug_declare_local(&mut self, slot: u32) {
        let pc = self.b.len();
        self.debug.declare_local(crate::num::usize_of(slot), pc);
    }

    pub(super) fn debug_stmt_enter(&mut self, s: &Stmt) -> Option<usize> {
        if !is_executable_stmt(s) {
            return None;
        }
        let pc = self.b.len();
        self.debug.stmt_enter(s.span, pc)
    }

    pub(super) fn debug_stmt_enter_span(&mut self, span: Span) -> Option<usize> {
        let pc = self.b.len();
        self.debug.stmt_enter(span, pc)
    }

    pub(super) fn debug_stmt_leave(&mut self, idx: Option<usize>) {
        let pc = self.b.len();
        self.debug.stmt_leave(idx, pc);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{abi, compile, mod_decls};
    use efevm::PAGE_SIZE;
    use efevm::{ApiIndex, Export, ExportKind, FieldDesc as ApiField, FuncLines, Lines, MemoryType, Module, ModuleData, Names, StructDesc};
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn sample_api() -> ApiIndex {
        let mut api = ApiIndex::default();
        api.types.push(StructDesc {
            name: "Transform".into(),
            size: 20,
            align: 4,
            fields: vec![
                ApiField::new("position", 0, efevm::Prim::F32, 3),
                ApiField::new("scale", 12, efevm::Prim::F32, 1),
                ApiField::new("flags", 16, efevm::Prim::U32, 1),
            ],
            doc: String::new(),
            owner: "engine".into(),
            component: Some(1),
            readonly: false,
        });
        api
    }

    fn build_module(src: &str, api: &ApiIndex, with_debug: bool) -> (Vec<u8>, abi::RootMaps, Names, Lines, Vec<u16>) {
        let ck = crate::check_source(src, api).unwrap();
        let mut sh = Shared::new(api, ImportSet::new(api, false), None, 0, Vec::new(), mod_decls::unit_events(&ck.program));
        let link = LinkPlan::for_file(&ck);
        let user_init = ck.func_by_name("init");
        let user_frame = ck.func_by_name("frame");
        let mut outs = Vec::new();
        let run = |sh: &mut Shared<'_>, body: Body| {
            if with_debug { gen_function(sh, &ck, &link, body) } else { gen_function_without_debug(sh, &ck, &link, body) }
        };
        for i in 0..ck.funcs.len() {
            outs.push(run(&mut sh, Body::User(i)).unwrap());
        }
        let init_pos = outs.len();
        outs.push(run(&mut sh, Body::Init { user_init }).unwrap());
        let frame_pos = user_frame.map(|u| {
            outs.push(run(&mut sh, Body::Frame { user: u }).unwrap());
            outs.len() - 1
        });
        let order = sh.imports.order();
        let final_of: HashMap<u32, u32> = order.iter().enumerate().map(|(i, k)| (*k, crate::num::u32_of(i))).collect();
        let nimp = crate::num::u32_of(order.len());
        let mut imports = Vec::with_capacity(order.len());
        let mut names = Names::default();
        for (i, k) in order.iter().enumerate() {
            let (ns, name, ty) = sh.imports.entries[crate::num::usize_of(*k)].clone();
            let type_idx = sh.types.add(ty);
            names.funcs.push((crate::num::u32_of(i), format!("{ns}.{name}")));
            imports.push(efevm::Import { namespace: ns, name, type_idx });
        }
        let mut roots = abi::RootMaps::default();
        let mut lines = Lines { files: vec!["sample.buke".into()], funcs: Vec::new() };
        let mut functions = Vec::with_capacity(outs.len());
        let mut nregs = Vec::with_capacity(outs.len());
        for (pos, mut out) in outs.into_iter().enumerate() {
            crate::compile::patch_calls(&mut out, &final_of, nimp).unwrap();
            let findex = nimp + crate::num::u32_of(pos);
            crate::compile::add_sites(&mut roots, findex, &out);
            names.funcs.push((findex, out.name.clone()));
            for (r, n) in &out.regs {
                names.regs.push((findex, u32::from(*r), n.clone()));
            }
            if !out.lines.is_empty() {
                lines.funcs.push(FuncLines { func: findex, entries: out.lines.clone() });
            }
            nregs.push(out.func.nregs);
            functions.push(out.func);
        }
        let mut globals = Vec::new();
        for (g, gi) in ck.globals.iter().enumerate() {
            let (ty, init) = match &gi.ty {
                Type::Int | Type::Entity => (ValType::I64, 0),
                Type::Float => (ValType::F64, 0),
                Type::Bool => (ValType::I32, 0),
                _ => {
                    roots.globals.push(crate::num::u32_of(g));
                    (ValType::I64, abi::NULL)
                }
            };
            globals.push(efevm::Global { ty, mutable: true, init });
        }
        let mut exports = vec![Export { name: "init".into(), kind: ExportKind::Func(nimp + crate::num::u32_of(init_pos)) }];
        if let Some(p) = frame_pos {
            exports.push(Export { name: "frame".into(), kind: ExportKind::Func(nimp + crate::num::u32_of(p)) });
        }
        let data_end = DATA_BASE + crate::num::u64_of(sh.pool.bytes.len());
        let min_pages = crate::num::u32_of(data_end.div_ceil(PAGE_SIZE).max(1));
        let data = if sh.pool.bytes.is_empty() { Vec::new() } else { vec![efevm::DataSegment { offset: DATA_BASE, bytes: sh.pool.bytes }] };
        let api_section = crate::compile::api_ref(api, &imports);
        let md = ModuleData {
            types: sh.types.types,
            imports,
            functions,
            table: Vec::new(),
            memory: MemoryType { min_pages, max_pages: None },
            globals,
            exports,
            data,
            names: names.clone(),
            lines: lines.clone(),
            api: Some(api_section),
            interface: None,
            events: sh.events,
        };
        let module = Module::new(md).unwrap();
        (module.encode(), roots, names, lines, nregs)
    }

    #[test]
    fn debug_collection_is_side_effect_free_on_encoded_modules() {
        let api = sample_api();
        let samples = [
            "func fib(n: int) -> int:\n    if n < 2:\n        return n\n    return fib(n - 1) + fib(n - 2)\nprint(fib(10))\n",
            "var g: int = 1\nfunc frame(dt: float):\n    var x: int = g\n    if dt > 0.0:\n        var x: int = 2\n        g = x\n    g += x\n",
            "func loops(xs: List[int], d: Dict[str, int]) -> int:\n    var s: int = 0\n    for i in 0..5:\n        s += i\n    for v in xs:\n        s += v\n    for k, v in d:\n        s += len(k) + v\n    while s > 10:\n        s -= 1\n    return s\n",
            "func vals(t: Transform) -> float:\n    var v: Vec2 = Vec2(1.0, 2.0)\n    var p: Vec3 = t.position\n    var local_t: Transform\n    local_t.scale = p.x + v.y\n    return local_t.scale\n",
            "var label: str = \"hi\"\nfunc greet(n: int) -> str:\n    var msg := f\"{label}:{n:03}\"\n    return msg\n",
        ];
        for src in samples {
            let compiled = compile(src, "sample.buke", &api).unwrap();
            let (with_bytes, with_roots, with_names, with_lines, with_nregs) = build_module(src, &api, true);
            let (no_bytes, no_roots, no_names, no_lines, no_nregs) = build_module(src, &api, false);
            assert_eq!(with_bytes, no_bytes, "encoded bytes differ for:\n{src}");
            assert_eq!(compiled.module.encode(), no_bytes, "public compile bytes differ for:\n{src}");
            assert_eq!(with_roots, no_roots);
            assert_eq!(with_names, no_names);
            assert_eq!(with_lines, no_lines);
            assert_eq!(with_nregs, no_nregs);
            assert_eq!(compiled.roots, no_roots);
            assert_eq!(compiled.metadata.validate_for_module(&compiled.module), Ok(()));
        }
    }
}
