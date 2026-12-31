//! The append-only REPL compiler (spec 5.6).
//!
//! One [`ReplCompiler`] is one session. Its efevm module only ever grows: the imports (every
//! `buke.*` function and every function of the API index) are fixed when the session is
//! created, and every input appends functions, table entries, types, names, lines and root
//! map sites; nothing is renumbered, so old `FuncRef`s in the heap stay valid forever.
//!
//! Top-level `var`/`const` are entries of the session dict; `func foo` gets a new function and
//! a new table entry and `"foo"` in the dict is rebound. Calls to session functions are late
//! bound: the callee is read from the dict at run time, checked to be a function reference
//! with the right arity, and called with `call_indirect`.

use crate::abi::RootMaps;
use crate::ast::StmtKind;
use crate::check::{self, Checked, SessionEnv};
use crate::codegen::{
    self, FuncOut, ImportSet, LinkPlan, PriorClassLinks, ReplCx, Shared, TypeTable, emit_class_meta, pre_intern_class_meta,
};
use crate::compile::{add_sites, api_ref, patch_calls};
use crate::diag::{BukeError, Diagnostic, Span, internal_error};
use crate::metadata::{CallTarget, DebugInfo, RuntimeMeta, TargetId};
use crate::parser;
use crate::prelude::{PRELUDE_SORT_HELPER, PRELUDE_SRC, is_public};
use efevm::{ApiIndex, EventRef, Export, ExportKind, FuncLines, Function, Import, Lines, MemoryType, Module, ModuleData, Names};
use std::collections::HashMap;
use std::sync::Arc;

pub use crate::codegen::ReplHost;

/// The result of one successful input.
pub struct ReplUnit {
    /// The whole session module so far (verified).
    pub module: Module,
    /// The GC root maps of the whole session module.
    pub roots: Arc<RootMaps>,
    /// Shared compiler metadata for the whole session module so far.
    pub metadata: Arc<RuntimeMeta>,
    /// Source-local debugging metadata for the whole session module so far.
    pub debug: Arc<DebugInfo>,
    /// The export that runs this input: `$repl_eval_<k>: () -> (i64)`; it returns the boxed
    /// value of the last expression statement, or null.
    pub export: String,
}

/// Compiles and checks the full prelude in file mode for one-time REPL installation.
///
/// Marks `map`, `filter` and `sorted` as value functions so the linker emits uniform `$dyn`
/// trampolines for them in the session function table.
fn check_full_prelude(api: &ApiIndex) -> Result<Checked, Diagnostic> {
    let parsed = parser::parse(PRELUDE_SRC);
    if let Some(d) = parsed.diagnostics.into_iter().find(Diagnostic::is_error) {
        return Err(Diagnostic::error(Span::default(), format!("internal compiler error in prelude: {}", d.message)));
    }
    let (mut ck, diags) = check::check_program(parsed.program, api, None);
    if let Some(d) = diags.into_iter().find(Diagnostic::is_error) {
        return Err(Diagnostic::error(Span::default(), format!("internal compiler error in prelude: {}", d.message)));
    }
    for f in &mut ck.funcs {
        let decl_idx = ck.prelude_decls.len();
        if let Some(StmtKind::Func(d)) = ck.program.stmts.get(f.stmt).map(|s| &s.kind) {
            ck.prelude_decls.push(d.clone());
        }
        f.stmt = decl_idx;
        f.is_prelude = true;
    }
    for c in &mut ck.closures {
        c.is_prelude = true;
    }
    ck.prelude_sort_func = ck.funcs.iter().position(|f| f.name == PRELUDE_SORT_HELPER).map(crate::num::u32_of);
    ck.uses_prelude = true;
    for (i, f) in ck.funcs.iter().enumerate() {
        if is_public(&f.name) {
            ck.value_funcs.push(crate::num::u32_of(i));
        }
    }
    Ok(ck)
}

#[derive(Clone)]
struct SessionState {
    types: TypeTable,
    imports: ImportSet,
    import_list: Vec<Import>,
    functions: Vec<Function>,
    table: Vec<Option<u32>>,
    names: Names,
    lines: Lines,
    exports: Vec<Export>,
    /// Append-only runtime metadata (root maps, symbols, layouts, classes, dynamic call targets).
    meta: RuntimeMeta,
    /// Append-only source-local debugging metadata for the session.
    debug: DebugInfo,
    env: SessionEnv,
    /// Section 14 of the session module (append-only: event ids stay stable).
    events: Vec<EventRef>,
    class_links: PriorClassLinks,
    prelude_installed: bool,
    prelude_sort_pos: Option<u32>,
    pending_prelude_exports: Vec<(String, TargetId, u16)>,
    counter: u32,
}

pub struct ReplCompiler {
    api: ApiIndex,
    state: SessionState,
}

impl ReplCompiler {
    /// A fresh session. The imports are every `buke.*` function followed by every function
    /// of `api` (sorted by namespace and name); they never change during the session.
    pub fn new(api: &ApiIndex) -> ReplCompiler {
        let mut types = TypeTable::default();
        let imports = ImportSet::new(api, true);
        let mut import_list = Vec::new();
        let mut names = Names::default();
        for (i, (ns, name, ty)) in imports.entries.iter().enumerate() {
            let type_idx = types.add(ty.clone());
            names.funcs.push((crate::num::u32_of(i), format!("{ns}.{name}")));
            import_list.push(Import { namespace: ns.clone(), name: name.clone(), type_idx });
        }
        let state = SessionState {
            types,
            imports,
            import_list,
            functions: Vec::new(),
            table: Vec::new(),
            names,
            lines: Lines::default(),
            exports: Vec::new(),
            meta: RuntimeMeta::default(),
            debug: DebugInfo::default(),
            env: SessionEnv::new(),
            events: Vec::new(),
            class_links: PriorClassLinks::default(),
            prelude_installed: false,
            prelude_sort_pos: None,
            pending_prelude_exports: Vec::new(),
            counter: 0,
        };
        ReplCompiler { api: api.clone(), state }
    }

    /// Number of table entries so far (one per function ever defined in the session).
    pub fn table_len(&self) -> usize {
        self.state.table.len()
    }

    /// Number of defined functions so far (not counting imports).
    pub fn function_count(&self) -> usize {
        self.state.functions.len()
    }

    /// Number of imports (fixed for the lifetime of the session).
    pub fn import_count(&self) -> usize {
        self.state.import_list.len()
    }

    /// The names the session defines so far.
    pub fn env(&self) -> &SessionEnv {
        &self.state.env
    }

    /// The append-only runtime metadata accumulated by this session so far.
    pub fn metadata(&self) -> &RuntimeMeta {
        &self.state.meta
    }

    /// The append-only debugging metadata accumulated by this session so far.
    pub fn debug(&self) -> &DebugInfo {
        &self.state.debug
    }

    /// Compiles and appends `prelude.buke` once into candidate session state `st`.
    fn install_prelude(&self, st: &mut SessionState, host: &mut dyn ReplHost) -> Result<(), BukeError> {
        let wrap = |d: Diagnostic| BukeError::compile(crate::prelude::PRELUDE_SRC, vec![d]);
        let pck = check_full_prelude(&self.api).map_err(wrap)?;
        let file_id = crate::num::u32_of(st.lines.files.len());
        st.lines.files.push(crate::prelude::PRELUDE_FILE_NAME.to_string());
        let session = host.session_dict();
        let table_base = crate::num::u32_of(st.table.len());
        let fbase = crate::num::u32_of(st.functions.len());
        let nimp = crate::num::u32_of(st.import_list.len());
        let link = LinkPlan::for_file(&pck);
        let mut outs: Vec<FuncOut> = Vec::with_capacity(link.bodies.len());
        {
            let mut sh = Shared::new(
                &self.api,
                st.imports.clone(),
                Some(ReplCx { host, session, interned: HashMap::new() }),
                file_id,
                st.events.clone(),
                std::collections::BTreeSet::new(),
            )
            .with_types(st.types.clone())
            .with_meta(st.meta.symbols.clone(), st.meta.layouts.clone());
            // Skip synthetic `$init` wrapper: prelude defines only functions (no globals or top-level statements).
            for &body in &link.bodies {
                if matches!(body, codegen::Body::Init { .. }) {
                    continue;
                }
                outs.push(codegen::gen_function(&mut sh, &pck, &link, body).map_err(wrap)?);
            }
            st.types = sh.types;
            st.events = sh.events;
            st.meta.symbols = sh.symbols;
            st.meta.layouts = sh.layouts;
        }
        // Adjust positions because `$init` was skipped in `outs` above.
        let init_pos = link.init_pos.unwrap_or(u32::MAX);
        let remap = |pos: u32| if pos > init_pos { pos.saturating_sub(1) } else { pos };
        let final_of: HashMap<u32, u32> = (0..nimp).map(|i| (i, i)).collect();
        for (pos, mut out) in outs.into_iter().enumerate() {
            for inst in &mut out.func.code {
                if inst.op == efevm::Op::Call && inst.a & codegen::IMPORT_FLAG == 0 && inst.a & codegen::ABS_FUNC_FLAG == 0 {
                    inst.a = remap(inst.a);
                }
            }
            patch_calls(&mut out, &final_of, nimp.saturating_add(fbase)).map_err(|e| internal_error(crate::prelude::PRELUDE_SRC, e))?;
            let findex = nimp.saturating_add(fbase).saturating_add(crate::num::u32_of(pos));
            add_sites(&mut st.meta.roots, findex, &out);
            st.names.funcs.push((findex, out.name.clone()));
            for (r, n) in &out.regs {
                st.names.regs.push((findex, u32::from(*r), n.clone()));
            }
            if !out.lines.is_empty() {
                st.lines.funcs.push(FuncLines { func: findex, entries: out.lines.clone() });
            }
            if let Some(pending) = out.debug.take() {
                st.debug.functions.push(codegen::debug::finalize_func(pending, findex, &self.api, &mut st.debug.layouts));
            }
            st.functions.push(out.func);
        }
        for (i, spec) in link.trampolines.iter().enumerate() {
            let Some(tpos) = link.trampoline_pos(i) else {
                return Err(internal_error(crate::prelude::PRELUDE_SRC, format!("missing prelude trampoline position {i}")));
            };
            let findex = nimp.saturating_add(fbase).saturating_add(remap(tpos));
            let tid = TargetId(table_base.saturating_add(crate::num::u32_of(i)));
            st.table.push(Some(findex));
            st.meta.targets.push(CallTarget {
                function: findex,
                min_args: spec.min_args,
                max_args: spec.max_args,
                context: spec.context,
                captures: spec.captures,
            });
            if crate::prelude::is_public(&spec.name) {
                st.pending_prelude_exports.push((spec.name.clone(), tid, spec.max_args));
                st.env.funcs.insert(
                    spec.name.clone(),
                    crate::check::SessionFunc { min_args: usize::from(spec.min_args), max_args: usize::from(spec.max_args) },
                );
                st.env.prelude_funcs.insert(spec.name.clone());
            }
        }
        if let Some(sort_idx) = pck.prelude_sort_func {
            let abs_sort = nimp.saturating_add(fbase).saturating_add(remap(sort_idx));
            st.prelude_sort_pos = Some(codegen::ABS_FUNC_FLAG | abs_sort);
        }
        st.prelude_installed = true;
        Ok(())
    }

    /// Compiles one input and appends it to the session. On a compile error the session is
    /// unchanged. (`host.intern_str` may already have been called for the input's strings;
    /// those pinned strings stay interned.)
    pub fn compile_input(&mut self, src: &str, host: &mut dyn ReplHost) -> Result<ReplUnit, BukeError> {
        let mut st = self.state.clone();
        if !st.prelude_installed {
            self.install_prelude(&mut st, host)?;
        }
        let ck = crate::check_session(src, &self.api, &st.env)?;
        if let Some(first) = ck.program.scripts.first() {
            return Err(BukeError::compile(src, vec![Diagnostic::error(first.span, "`@script` classes are not supported in the REPL")]));
        }
        if let Some(first) = ck.program.systems.first() {
            return Err(BukeError::compile(
                src,
                vec![Diagnostic::error(first.decorator_span, format!("`@{}` is not supported in the REPL", first.side.decorator_name()))],
            ));
        }
        let k = st.counter;
        let file_id = crate::num::u32_of(st.lines.files.len());
        st.lines.files.push(format!("<repl:{k}>"));
        let session = host.session_dict();
        let table_base = crate::num::u32_of(st.table.len());
        let fbase = crate::num::u32_of(st.functions.len());
        let class_base = st.env.classes.classes.len();
        let nimp = crate::num::u32_of(st.import_list.len());
        let wrap = |d: Diagnostic| BukeError::compile(src, vec![d]);

        // Fix all function, trampoline and table IDs before either register-measurement pass (§5.2).
        let prelude_exports = std::mem::take(&mut st.pending_prelude_exports);
        let link = LinkPlan::for_repl(&ck, table_base, fbase, class_base, &st.class_links, st.prelude_sort_pos, prelude_exports);
        let mut outs: Vec<FuncOut> = Vec::with_capacity(link.bodies.len());
        let new_classes;
        {
            let mut sh = Shared::new(
                &self.api,
                st.imports.clone(),
                Some(ReplCx { host, session, interned: HashMap::new() }),
                file_id,
                st.events.clone(),
                std::collections::BTreeSet::new(),
            )
            .with_types(st.types.clone())
            .with_meta(st.meta.symbols.clone(), st.meta.layouts.clone());
            if link.needs_class_meta {
                pre_intern_class_meta(&mut sh, &ck, class_base).map_err(wrap)?;
            }
            for &body in &link.bodies {
                outs.push(codegen::gen_function(&mut sh, &ck, &link, body).map_err(wrap)?);
            }
            new_classes = if link.needs_class_meta { emit_class_meta(&mut sh, &ck, &link, class_base).map_err(wrap)? } else { Vec::new() };
            st.types = sh.types;
            st.events = sh.events;
            st.meta.symbols = sh.symbols;
            st.meta.layouts = sh.layouts;
        }

        let final_of: HashMap<u32, u32> = (0..nimp).map(|i| (i, i)).collect();
        for (pos, mut out) in outs.into_iter().enumerate() {
            patch_calls(&mut out, &final_of, nimp.saturating_add(fbase)).map_err(|e| internal_error(src, e))?;
            let findex = nimp.saturating_add(fbase).saturating_add(crate::num::u32_of(pos));
            add_sites(&mut st.meta.roots, findex, &out);
            st.names.funcs.push((findex, out.name.clone()));
            for (r, n) in &out.regs {
                st.names.regs.push((findex, u32::from(*r), n.clone()));
            }
            if !out.lines.is_empty() {
                st.lines.funcs.push(FuncLines { func: findex, entries: out.lines.clone() });
            }
            if let Some(pending) = out.debug.take() {
                st.debug.functions.push(codegen::debug::finalize_func(pending, findex, &self.api, &mut st.debug.layouts));
            }
            st.functions.push(out.func);
        }
        // Append uniform `$dyn` trampoline targets and new class descriptors (append-only).
        for (i, spec) in link.trampolines.iter().enumerate() {
            let Some(tpos) = link.trampoline_pos(i) else {
                return Err(internal_error(src, format!("missing REPL trampoline position {i}")));
            };
            let findex = nimp.saturating_add(fbase).saturating_add(tpos);
            st.table.push(Some(findex));
            st.meta.targets.push(CallTarget {
                function: findex,
                min_args: spec.min_args,
                max_args: spec.max_args,
                context: spec.context,
                captures: spec.captures,
            });
        }
        st.meta.classes.extend(new_classes);
        link.record_repl_classes(&ck, nimp, &mut st.class_links);
        let Some(eval_pos) = link.eval_pos else {
            return Err(internal_error(src, "missing REPL eval position"));
        };
        let export = format!("$repl_eval_{k}");
        st.exports.push(Export { name: export.clone(), kind: ExportKind::Func(nimp.saturating_add(fbase).saturating_add(eval_pos)) });

        // Update session bindings only in candidate state (committed after verify + validate).
        st.env.apply(&ck.session_defs);
        for cls in ck.classes.classes.iter().skip(class_base) {
            st.env.vars.remove(&cls.name);
            st.env.funcs.remove(&cls.name);
        }
        st.env.classes = ck.classes;
        for cls in &mut st.env.classes.classes {
            cls.stmt = usize::MAX;
        }
        // Keep `by_name` consistent if this input also defined a var/func shadowing an older class.
        for d in &ck.session_defs {
            st.env.classes.by_name.remove(&d.name);
        }
        st.counter = st.counter.saturating_add(1);

        let md = ModuleData {
            types: st.types.types.clone(),
            imports: st.import_list.clone(),
            functions: st.functions.clone(),
            table: st.table.clone(),
            memory: MemoryType { min_pages: 1, max_pages: None },
            globals: Vec::new(),
            exports: st.exports.clone(),
            data: Vec::new(),
            names: st.names.clone(),
            lines: st.lines.clone(),
            api: Some(api_ref(&self.api, &st.import_list)),
            interface: None,
            events: st.events.clone(),
        };
        let module = Module::new(md).map_err(|e| internal_error(src, format!("the generated module does not verify: {e}")))?;
        st.meta.validate_for_module(&module).map_err(|e| internal_error(src, format!("generated REPL metadata failed validation: {e}")))?;
        let roots = Arc::new(st.meta.roots.clone());
        let metadata = Arc::new(st.meta.clone());
        let debug = Arc::new(st.debug.clone());
        self.state = st;
        Ok(ReplUnit { module, roots, metadata, debug, export })
    }
}
