//! File-module compilation: source text to a verified efevm module plus its GC root maps.

use crate::abi::{self, RootMaps};
use crate::check::{Checked, Type};
use crate::codegen::{self, Body, FuncOut, ImportSet, Shared, StrPool, TypeTable, DATA_BASE, IMPORT_FLAG};
use crate::diag::{BukeError, Diagnostic, Span};
use efevm::{
    ApiIndex, ApiRef, DataSegment, Export, ExportKind, FuncLines, Global, Import, Lines, MemoryType, Module, ModuleData, Names, Op,
    ValType, PAGE_SIZE,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// A compiled file module.
pub struct CompiledBuke {
    /// The verified module. Exports `init: () -> ()` and, if the source defines `func frame`,
    /// `frame: (f32) -> ()`.
    pub module: Module,
    /// Precise GC roots, to be handed to the engine next to the module.
    pub roots: RootMaps,
}

pub(crate) fn internal_error(src: &str, msg: impl std::fmt::Display) -> BukeError {
    BukeError::compile(src, vec![Diagnostic::error(Span::default(), format!("internal compiler error: {msg}"))])
}

/// Resolves the placeholder call operands emitted by the code generator: import keys to final
/// import indices, defined positions to `nimports + position`.
pub(crate) fn patch_calls(out: &mut FuncOut, final_of: &HashMap<u32, u32>, nimports: u32) {
    for inst in &mut out.func.code {
        if inst.op == Op::Call {
            if inst.a & IMPORT_FLAG != 0 {
                inst.a = final_of.get(&(inst.a & !IMPORT_FLAG)).copied().unwrap_or(0);
            } else {
                inst.a += nimports;
            }
        }
    }
}

/// `(namespace, version)` of every namespace the imports come from that the index knows.
pub(crate) fn api_ref(api: &ApiIndex, imports: &[Import]) -> ApiRef {
    let used: BTreeMap<&str, u32> = imports
        .iter()
        .filter_map(|i| api.namespace(&i.namespace).map(|n| (n.name.as_str(), n.version)))
        .collect();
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

/// Compiles a file module.
pub fn compile(src: &str, file_name: &str, api: &ApiIndex) -> Result<CompiledBuke, BukeError> {
    let ck = crate::check_source(src, api)?;
    compile_checked(src, file_name, api, &ck)
}

fn compile_checked(src: &str, file_name: &str, api: &ApiIndex, ck: &Checked) -> Result<CompiledBuke, BukeError> {
    let wrap = |d: Diagnostic| BukeError::compile(src, vec![d]);
    let mut sh = Shared {
        api,
        imports: ImportSet::new(api, false),
        types: TypeTable::default(),
        pool: StrPool::default(),
        repl: None,
        file_id: 0,
    };
    let user_init = ck.func_by_name("init");
    let user_frame = ck.func_by_name("frame");
    let mut outs: Vec<FuncOut> = Vec::new();
    for i in 0..ck.funcs.len() {
        outs.push(codegen::gen_function(&mut sh, ck, Body::User(i)).map_err(wrap)?);
    }
    let init_pos = outs.len();
    outs.push(codegen::gen_function(&mut sh, ck, Body::Init { user_init }).map_err(wrap)?);
    let frame_pos = match user_frame {
        Some(u) => {
            outs.push(codegen::gen_function(&mut sh, ck, Body::Frame { user: u }).map_err(wrap)?);
            Some(outs.len() - 1)
        }
        None => None,
    };

    // imports: only what is used, in canonical order
    let order = sh.imports.order();
    let final_of: HashMap<u32, u32> = order.iter().enumerate().map(|(i, k)| (*k, i as u32)).collect();
    let nimp = order.len() as u32;
    let mut imports = Vec::with_capacity(order.len());
    let mut names = Names::default();
    for (i, k) in order.iter().enumerate() {
        let (ns, name, ty) = sh.imports.entries[*k as usize].clone();
        let type_idx = sh.types.add(ty);
        names.funcs.push((i as u32, format!("{ns}.{name}")));
        imports.push(Import { namespace: ns, name, type_idx });
    }

    let mut roots = RootMaps::default();
    let mut lines = Lines { files: vec![file_name.to_string()], funcs: Vec::new() };
    let mut functions = Vec::with_capacity(outs.len());
    for (pos, mut out) in outs.into_iter().enumerate() {
        patch_calls(&mut out, &final_of, nimp);
        let findex = nimp + pos as u32;
        add_sites(&mut roots, findex, &out);
        names.funcs.push((findex, out.name.clone()));
        for (r, n) in &out.regs {
            names.regs.push((findex, u32::from(*r), n.clone()));
        }
        if !out.lines.is_empty() {
            lines.funcs.push(FuncLines { func: findex, entries: out.lines.clone() });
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
                roots.globals.push(g as u32);
                (ValType::I64, abi::NULL)
            }
        };
        globals.push(Global { ty, mutable: true, init });
    }

    let mut exports = vec![Export { name: "init".into(), kind: ExportKind::Func(nimp + init_pos as u32) }];
    if let Some(p) = frame_pos {
        exports.push(Export { name: "frame".into(), kind: ExportKind::Func(nimp + p as u32) });
    }
    let data_end = DATA_BASE + sh.pool.bytes.len() as u64;
    let min_pages = data_end.div_ceil(PAGE_SIZE).max(1) as u32;
    let data = if sh.pool.bytes.is_empty() { Vec::new() } else { vec![DataSegment { offset: DATA_BASE, bytes: sh.pool.bytes.clone() }] };
    let api_section = api_ref(api, &imports);
    let md = ModuleData {
        types: sh.types.types.clone(),
        imports,
        functions,
        table: Vec::new(),
        memory: MemoryType { min_pages, max_pages: None },
        globals,
        exports,
        data,
        names,
        lines,
        api: Some(api_section),
        interface: None,
        events: Vec::new(),
    };
    let module = Module::new(md).map_err(|e| internal_error(src, format!("the generated module does not verify: {e}")))?;
    Ok(CompiledBuke { module, roots })
}
