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
use crate::check::SessionEnv;
use crate::codegen::{
    self, FuncOut, ImportSet, LinkPlan, PriorClassLinks, ReplCx, Shared, TypeTable, emit_class_meta, pre_intern_class_meta,
};
use crate::compile::{add_sites, api_ref, internal_error, patch_calls};
use crate::diag::{BukeError, Diagnostic};
use crate::metadata::{CallTarget, DebugInfo, RuntimeMeta};
use efevm::{ApiIndex, EventRef, Export, ExportKind, FuncLines, Function, Import, Lines, MemoryType, Module, ModuleData, Names};
use std::collections::HashMap;
use std::sync::Arc;

/// What the compiler needs from the engine side of a session. Both handles are pinned heap
/// objects (GC roots for the lifetime of the session) and are baked into the code as
/// constants.
pub trait ReplHost {
    /// The session dict (a `Dict` handle as NaN-box bits).
    fn session_dict(&mut self) -> u64;
    /// A pinned `str` object with this text (NaN-box bits). Used for dict keys and string
    /// literals.
    fn intern_str(&mut self, s: &str) -> u64;
}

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

    /// Compiles one input and appends it to the session. On a compile error the session is
    /// unchanged. (`host.intern_str` may already have been called for the input's strings;
    /// those pinned strings stay interned.)
    pub fn compile_input(&mut self, src: &str, host: &mut dyn ReplHost) -> Result<ReplUnit, BukeError> {
        let ck = crate::check_session(src, &self.api, &self.state.env)?;
        if let Some(first) = ck.program.scripts.first() {
            return Err(BukeError::compile(src, vec![Diagnostic::error(first.span, "`@script` classes are not supported in the REPL")]));
        }
        let mut st = self.state.clone();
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
        let link = LinkPlan::for_repl(&ck, table_base, fbase, class_base, &st.class_links);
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
                captures: 0,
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
