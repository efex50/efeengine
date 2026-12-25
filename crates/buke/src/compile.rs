//! File-module compilation: source text to a verified efevm module plus its GC root maps and runtime metadata.

use crate::abi::{self, RootMaps};
use crate::check::{Checked, Type};
use crate::codegen::{
    self, ABS_FUNC_FLAG, DATA_BASE, FuncOut, IMPORT_FLAG, ImportSet, LinkPlan, Shared, emit_class_meta, pre_intern_class_meta,
};
use crate::diag::{BukeError, Diagnostic, Span};
use crate::metadata::{CallTarget, DebugInfo, RuntimeMeta};
use crate::mod_decls;
use efevm::api::json::Value;
use efevm::{
    ApiIndex, ApiRef, DataSegment, Export, ExportKind, FuncLines, Global, Import, Lines, MemoryType, Module, ModuleData, Names, Op,
    PAGE_SIZE, ValType,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

/// A compiled file module.
pub struct CompiledBuke {
    /// The verified module. Exports `init: () -> ()` and, if the source defines `func frame`,
    /// `frame: (f32) -> ()`. Every `@script class Name` adds the export `Name: (i64 entity, f32 dt,
    /// i64 state) -> i64`.
    pub module: Module,
    /// Precise GC roots, to be handed to the engine next to the module.
    pub roots: RootMaps,
    /// Shared compiler metadata (carries `roots`, interned `symbols` and `layouts`).
    pub metadata: Arc<RuntimeMeta>,
    /// Source-local debugging metadata for `run` and `debug`.
    pub debug: Arc<DebugInfo>,
    /// The `@component` classes in declaration order, for `meta.component` of the mod's
    /// manifest (the module binary does not carry them). `@event` classes are in the module's
    /// section 13 interface, as are the `@provide`
    /// functions.
    pub components: Vec<ComponentDecl>,
}

/// How to compile a file module.
#[derive(Clone, Debug, Default)]
pub struct CompileOptions {
    /// The id of the mod the module belongs to; `None` for a game script. `@component`,
    /// `@event` and `@provide` need it.
    pub mod_id: Option<String>,
}

/// One field of a [`ComponentDecl`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentFieldDecl {
    pub name: String,
    /// The `type` string of `mod.toml` (`i32`, `f32`, `entity`, ...).
    pub prim_name: String,
    /// 1, or N for a `VecN`.
    pub count: u32,
    pub doc: String,
}

/// One `@component` class.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComponentDecl {
    /// The class name, without the `mod:<id>/` prefix.
    pub name: String,
    pub tracked: bool,
    /// The class docstring, or empty.
    pub doc: String,
    pub fields: Vec<ComponentFieldDecl>,
}

impl ComponentDecl {
    /// One entry of `meta.component`, as `efemod::components::parse_components_raw` reads it.
    pub fn to_json_value(&self) -> Value {
        let s = |v: &str| Value::Str(v.to_string());
        let pair = |k: &str, v: Value| (k.to_string(), v);
        let fields = self
            .fields
            .iter()
            .map(|f| {
                Value::Obj(vec![
                    pair("name", s(&f.name)),
                    pair("type", s(&f.prim_name)),
                    pair("count", Value::Num(f.count.to_string())),
                    pair("doc", s(&f.doc)),
                ])
            })
            .collect();
        Value::Obj(vec![
            pair("name", s(&self.name)),
            pair("doc", s(&self.doc)),
            pair("tracked", Value::Bool(self.tracked)),
            pair("fields", Value::Arr(fields)),
        ])
    }
}

pub(crate) fn internal_error(src: &str, msg: impl std::fmt::Display) -> BukeError {
    BukeError::compile(src, vec![Diagnostic::error(Span::default(), format!("internal compiler error: {msg}"))])
}

/// Resolves the placeholder call operands emitted by the code generator: import keys to final
/// import indices, defined positions to `nimports + position`.
pub(crate) fn patch_calls(out: &mut FuncOut, final_of: &HashMap<u32, u32>, nimports: u32) -> Result<(), String> {
    for inst in &mut out.func.code {
        if inst.op == Op::Call {
            if inst.a & IMPORT_FLAG != 0 {
                let key = inst.a & !IMPORT_FLAG;
                inst.a = final_of.get(&key).copied().ok_or_else(|| format!("missing import index for call key {key}"))?;
            } else if inst.a & ABS_FUNC_FLAG != 0 {
                inst.a &= !ABS_FUNC_FLAG;
            } else {
                inst.a = inst.a.saturating_add(nimports);
            }
        }
    }
    Ok(())
}

/// `(namespace, version)` of every namespace the imports come from that the index knows.
pub(crate) fn api_ref(api: &ApiIndex, imports: &[Import]) -> ApiRef {
    let used: BTreeMap<&str, u32> =
        imports.iter().filter_map(|i| api.namespace(&i.namespace).map(|n| (n.name.as_str(), n.version))).collect();
    ApiRef { hash: api.hash(), namespaces: used.into_iter().map(|(n, v)| (n.to_string(), v)).collect() }
}

/// Adds the root-map sites of `out` (function index `findex`) to `roots`.
pub(crate) fn add_sites(roots: &mut RootMaps, findex: u32, out: &FuncOut) {
    for (pc, win) in &out.sites {
        let mut regs: BTreeSet<u16> = out.any_regs.iter().copied().collect();
        regs.extend(win.iter().copied());
        roots.sites.insert((findex, *pc), regs.into_iter().collect());
    }
}

/// Compiles a file module that is not part of a mod.
pub fn compile(src: &str, file_name: &str, api: &ApiIndex) -> Result<CompiledBuke, BukeError> {
    compile_with(src, file_name, api, &CompileOptions::default())
}

/// Compiles a file module. With a `mod_id` the module may declare `@component` and `@event`
/// classes (and use them itself) and `@provide` functions.
pub fn compile_with(src: &str, file_name: &str, api: &ApiIndex, opts: &CompileOptions) -> Result<CompiledBuke, BukeError> {
    compile_with_mode(src, file_name, api, opts, false)
}

/// Shared entry point for [`compile_with`] and [`crate::standalone::compile_standalone`].
pub(crate) fn compile_with_mode(
    src: &str,
    file_name: &str,
    api: &ApiIndex,
    opts: &CompileOptions,
    standalone: bool,
) -> Result<CompiledBuke, BukeError> {
    let mod_id = opts.mod_id.as_deref();
    let (analysis, local) = crate::analyze_in(src, api, None, mod_id);
    let ck = crate::finish(src, analysis)?;
    if standalone {
        crate::standalone::validate(src, &ck, mod_id)?;
    }
    compile_checked(src, file_name, api, local.as_ref().unwrap_or(api), mod_id, standalone, &ck)
}

#[expect(clippy::indexing_slicing, reason = "indices were produced from this list, or it was sized to match")]
/// `host` is the index the module links against; `api` is the one it was checked against
/// (`host` plus the mod's own declarations).
#[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
fn compile_checked(
    src: &str,
    file_name: &str,
    host: &ApiIndex,
    api: &ApiIndex,
    mod_id: Option<&str>,
    standalone: bool,
    ck: &Checked,
) -> Result<CompiledBuke, BukeError> {
    let wrap = |d: Diagnostic| BukeError::compile(src, vec![d]);
    let mut sh = Shared::new(api, ImportSet::new(api, false), None, 0, Vec::new(), mod_decls::unit_events(&ck.program));
    // Assign all function, trampoline and table IDs before either register-measurement pass (§5.2).
    let link = LinkPlan::for_file(ck);
    if link.needs_class_meta {
        pre_intern_class_meta(&mut sh, ck, 0).map_err(wrap)?;
    }
    let mut outs: Vec<FuncOut> = Vec::with_capacity(link.bodies.len());
    let prelude_file_id = if ck.uses_prelude { Some(1u32) } else { None };
    for &body in &link.bodies {
        let is_prelude = match body {
            codegen::Body::User(i) => ck.funcs.get(i).is_some_and(|f| f.is_prelude),
            codegen::Body::Closure(cid) => ck.closures.get(cid.idx()).is_some_and(|c| c.is_prelude),
            _ => false,
        };
        sh.file_id = if is_prelude { prelude_file_id.unwrap_or(0) } else { 0 };
        outs.push(codegen::gen_function(&mut sh, ck, &link, body).map_err(wrap)?);
    }
    sh.file_id = 0;
    let init_pos = link.init_pos.ok_or_else(|| internal_error(src, "missing init position"))?;
    let frame_pos = link.frame_pos;
    let script_pos = &link.script_pos;
    let provide_pos = &link.provide_pos;

    let main_plan = if standalone { Some(crate::standalone::prepare_imports(&mut sh, ck).map_err(wrap)?) } else { None };
    // imports: only what is used, in canonical order
    let order = sh.imports.order();
    let final_of: HashMap<u32, u32> = order.iter().enumerate().map(|(i, k)| (*k, crate::num::u32_of(i))).collect();
    let nimp = crate::num::u32_of(order.len());
    let mut imports = Vec::with_capacity(order.len());
    let mut names = Names::default();
    for (i, k) in order.iter().enumerate() {
        let (ns, name, ty) = sh.imports.entries[crate::num::usize_of(*k)].clone();
        let type_idx = sh.types.add(ty);
        names.funcs.push((crate::num::u32_of(i), format!("{ns}.{name}")));
        imports.push(Import { namespace: ns, name, type_idx });
    }

    let mut roots = RootMaps::default();
    let mut debug = DebugInfo { layouts: sh.layouts.clone(), ..DebugInfo::default() };
    let mut files = vec![file_name.to_string()];
    if ck.uses_prelude {
        files.push(crate::prelude::PRELUDE_FILE_NAME.to_string());
    }
    let mut lines = Lines { files, funcs: Vec::new() };
    let mut functions = Vec::with_capacity(outs.len());
    for (pos, mut out) in outs.into_iter().enumerate() {
        patch_calls(&mut out, &final_of, nimp).map_err(|e| internal_error(src, e))?;
        let findex = nimp.saturating_add(crate::num::u32_of(pos));
        add_sites(&mut roots, findex, &out);
        names.funcs.push((findex, out.name.clone()));
        for (r, n) in &out.regs {
            names.regs.push((findex, u32::from(*r), n.clone()));
        }
        if !out.lines.is_empty() {
            lines.funcs.push(FuncLines { func: findex, entries: out.lines.clone() });
        }
        if let Some(pending) = out.debug.take() {
            debug.functions.push(codegen::debug::finalize_func(pending, findex, api, &mut debug.layouts));
        }
        functions.push(out.func);
    }

    // globals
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
        globals.push(Global { ty, mutable: true, init });
    }

    let mut exports = vec![Export { name: "init".into(), kind: ExportKind::Func(nimp.saturating_add(init_pos)) }];
    if let Some(p) = frame_pos {
        exports.push(Export { name: "frame".into(), kind: ExportKind::Func(nimp.saturating_add(p)) });
    }
    for (k, p) in script_pos.iter().enumerate() {
        exports.push(Export { name: ck.program.scripts[k].class.clone(), kind: ExportKind::Func(nimp.saturating_add(*p)) });
    }
    if let Some(plan) = main_plan {
        let out = crate::standalone::MainOut { functions: &mut functions, exports: &mut exports, roots: &mut roots, names: &mut names };
        crate::standalone::append_main(src, &mut sh, &final_of, nimp, init_pos, &plan, out)?;
    }
    let mut table = Vec::with_capacity(link.trampolines.len());
    let mut targets = Vec::with_capacity(link.trampolines.len());
    for (i, spec) in link.trampolines.iter().enumerate() {
        let Some(tpos) = link.trampoline_pos(i) else {
            return Err(internal_error(src, format!("missing trampoline position {i}")));
        };
        let findex = nimp.saturating_add(tpos);
        table.push(Some(findex));
        targets.push(CallTarget {
            function: findex,
            min_args: spec.min_args,
            max_args: spec.max_args,
            context: spec.context,
            captures: spec.captures,
        });
    }
    let classes = if link.needs_class_meta { emit_class_meta(&mut sh, ck, &link, 0).map_err(wrap)? } else { Vec::new() };
    let data_end = DATA_BASE.saturating_add(crate::num::u64_of(sh.pool.bytes.len()));
    let min_pages = crate::num::u32_of(data_end.div_ceil(PAGE_SIZE).max(1));
    let data = if sh.pool.bytes.is_empty() { Vec::new() } else { vec![DataSegment { offset: DATA_BASE, bytes: sh.pool.bytes.clone() }] };
    let api_section = api_ref(host, &imports);
    let interface = match mod_id {
        Some(id) => {
            let wrappers: Vec<u32> = provide_pos.iter().map(|p| nimp.saturating_add(*p)).collect();
            mod_decls::interface(&ck.program, api, id, &wrappers).map_err(|e| internal_error(src, e))?
        }
        None => None,
    };
    let md = ModuleData {
        types: sh.types.types.clone(),
        imports,
        functions,
        table,
        memory: MemoryType { min_pages, max_pages: None },
        globals,
        exports,
        data,
        names,
        lines,
        api: Some(api_section),
        interface,
        events: sh.events.clone(),
    };
    let module = Module::new(md).map_err(|e| internal_error(src, format!("the generated module does not verify: {e}")))?;
    debug.globals = codegen::debug::build_globals(ck, api, &mut debug.layouts);
    let metadata = Arc::new(RuntimeMeta {
        roots: roots.clone(),
        symbols: sh.symbols,
        layouts: sh.layouts,
        classes,
        targets,
        // Emitted only when `task_spawn` is used (wired by P12).
        task_dispatcher: None,
    });
    metadata.validate_for_module(&module).map_err(|e| internal_error(src, format!("generated metadata failed validation: {e}")))?;
    Ok(CompiledBuke { module, roots, metadata, debug: Arc::new(debug), components: mod_decls::components(&ck.program) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use efevm::{Function, Inst};
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    fn dummy_out(code: Vec<Inst>) -> FuncOut {
        FuncOut {
            name: "f".into(),
            func: Function { type_idx: 0, nregs: 1, code, br_tables: Vec::new() },
            regs: Vec::new(),
            lines: Vec::new(),
            sites: Vec::new(),
            any_regs: Vec::new(),
            debug: None,
        }
    }

    #[test]
    fn patch_calls_rejects_missing_import_key() {
        let mut out = dummy_out(vec![Inst { op: Op::Call, a: IMPORT_FLAG | 7, b: 0, c: 0 }]);
        let err = patch_calls(&mut out, &HashMap::new(), 3).unwrap_err();
        assert!(err.contains("missing import index") && err.contains('7'), "{err}");
    }

    #[test]
    fn patch_calls_resolves_imports_and_defined_functions() {
        let mut out = dummy_out(vec![Inst { op: Op::Call, a: IMPORT_FLAG | 4, b: 0, c: 0 }, Inst { op: Op::Call, a: 2, b: 0, c: 0 }]);
        let map = HashMap::from([(4, 1)]);
        patch_calls(&mut out, &map, 5).unwrap();
        assert_eq!(out.func.code[0].a, 1);
        assert_eq!(out.func.code[1].a, 7);
    }
}
