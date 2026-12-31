//! Pre-emission linking plan for functions, classes, `$dyn` trampolines and table slots (§5.2).
//!
//! Every defined function index, table slot (`TargetId`) and trampoline position is assigned here
//! BEFORE either register-measurement pass runs, so the probe and real runs emit identical IDs.

use super::Body;
use crate::ast::CompiledSystemKind;
use crate::check::{Checked, ClosureId, ParamInfo};
use crate::metadata::{ClassId, ClassKind, ContextKind, TargetId};
use std::collections::HashMap;

/// Marks an already-resolved absolute defined-function index (from an earlier REPL input) in the
/// operand of a `call` instruction so `patch_calls` leaves it untouched.
pub(crate) const ABS_FUNC_FLAG: u32 = 0x4000_0000;

/// Metadata describing one generated `$dyn` trampoline: `(i64 context, i64 argv) -> i64`.
#[derive(Clone, Debug)]
pub(crate) struct TrampolineSpec {
    pub name: String,
    /// Defined position (relative to `nimp + fbase`) or `ABS_FUNC_FLAG | abs_func_idx`.
    pub target_pos: u32,
    pub context: ContextKind,
    /// Source parameters (excluding implicit `self` for `ContextKind::Receiver` and `$env` for `ContextKind::Closure`).
    pub params: Vec<ParamInfo>,
    pub min_args: u16,
    pub max_args: u16,
    /// Number of captured environment slots (`0` unless `context == ContextKind::Closure`).
    pub captures: u16,
}

/// Prior REPL inputs' absolute positions and emitted table target IDs (append-only).
#[derive(Clone, Debug, Default)]
pub(crate) struct PriorClassLinks {
    /// `ClassId` -> `ABS_FUNC_FLAG | abs_func_idx` of `Class$$new`.
    pub ctor_pos: HashMap<ClassId, u32>,
    /// `ClassId` -> `ABS_FUNC_FLAG | abs_func_idx` of `Class$$fields`.
    pub fields_pos: HashMap<ClassId, u32>,
    /// `ClassId` -> `ABS_FUNC_FLAG | abs_func_idx` of own `Class$init`.
    pub init_pos: HashMap<ClassId, u32>,
    /// Frontend method `TargetId` -> `ABS_FUNC_FLAG | abs_func_idx` of `Class$method`.
    pub method_pos: HashMap<TargetId, u32>,
    /// `ClassId` -> emitted dynamic `TargetId` of `ClassDesc::constructor`.
    pub ctor_targets: HashMap<ClassId, TargetId>,
    /// Frontend method `TargetId` -> emitted dynamic `TargetId` of `MethodDesc::target`.
    pub method_targets: HashMap<TargetId, TargetId>,
}

/// Complete, immutable layout of all functions and dynamic call targets for one compile unit.
#[derive(Clone, Debug)]
pub(crate) struct LinkPlan {
    pub table_base: u32,
    pub fbase: u32,
    pub class_base: usize,
    pub bodies: Vec<Body>,
    pub init_pos: Option<u32>,
    pub frame_pos: Option<u32>,
    /// Exported `(name, pos)` wrappers for decorated non-`frame` frame systems, in declaration order.
    pub system_frame_pos: Vec<(String, u32)>,
    pub eval_pos: Option<u32>,
    pub task_pos: Option<u32>,
    pub script_pos: Vec<u32>,
    pub provide_pos: Vec<u32>,
    pub class_ctor_pos: HashMap<ClassId, u32>,
    pub class_fields_pos: HashMap<ClassId, u32>,
    pub class_init_pos: HashMap<ClassId, u32>,
    pub method_pos: HashMap<TargetId, u32>,
    /// Function index in `Checked::funcs` -> emitted `TargetId` (file value-funcs and REPL funcs).
    pub func_targets: HashMap<u32, TargetId>,
    /// Closure id -> defined position of `Body::Closure`.
    pub closure_pos: HashMap<ClosureId, u32>,
    /// Closure id -> emitted dynamic `TargetId`.
    pub closure_targets: HashMap<ClosureId, TargetId>,
    /// Defined position (or `ABS_FUNC_FLAG | abs_idx` in REPL) of `__buke_list_sort`, if available.
    pub prelude_sort_pos: Option<u32>,
    /// Prelude public bindings to seed into the session dict on the first REPL eval: `(name, tid, max_args)`.
    pub prelude_exports: Vec<(String, TargetId, u16)>,
    pub class_ctor_targets: HashMap<ClassId, TargetId>,
    pub class_method_targets: HashMap<TargetId, TargetId>,
    /// Dynamic call trampolines for this compile unit, in exact `table_base + i` order.
    pub trampolines: Vec<TrampolineSpec>,
    /// True when the unit introduces any class, `@script`, closure or dynamic call target.
    pub needs_class_meta: bool,
}

impl LinkPlan {
    /// Builds the linking plan for a file module.
    ///
    /// Programs without classes, `@script`s, closures or functions used as values get zero
    /// trampolines and zero extra functions so their code and budget stay unchanged.
    pub fn for_file(ck: &Checked) -> LinkPlan {
        let user_init = ck.func_by_name("init");
        let user_frame = ck.func_by_name("frame");
        let mut plan = LinkPlan::empty(0, 0, 0, !ck.classes.is_empty() || !ck.program.scripts.is_empty() || !ck.closures.is_empty());

        for i in 0..ck.funcs.len() {
            plan.bodies.push(Body::User(i));
        }
        plan.prelude_sort_pos = ck.prelude_sort_func;
        plan.init_pos = Some(crate::num::u32_of(plan.bodies.len()));
        plan.bodies.push(Body::Init { user_init });
        if let Some(u) = user_frame {
            plan.frame_pos = Some(crate::num::u32_of(plan.bodies.len()));
            plan.bodies.push(Body::Frame { user: u });
        }
        for sys in &ck.program.systems {
            if sys.kind == CompiledSystemKind::Frame
                && sys.export != "frame"
                && let Some(u) = ck.func_by_name(&sys.export)
            {
                plan.system_frame_pos.push((sys.export.clone(), crate::num::u32_of(plan.bodies.len())));
                plan.bodies.push(Body::Frame { user: u });
            }
        }
        for k in 0..ck.program.scripts.len() {
            plan.script_pos.push(crate::num::u32_of(plan.bodies.len()));
            plan.bodies.push(Body::Script(k));
        }
        for k in 0..ck.program.provides.len() {
            plan.provide_pos.push(crate::num::u32_of(plan.bodies.len()));
            plan.bodies.push(Body::Provide(k));
        }
        if ck.uses_tasks {
            plan.task_pos = Some(crate::num::u32_of(plan.bodies.len()));
            plan.bodies.push(Body::Task);
        }

        plan.add_classes(ck, 0, false);
        plan.add_closures(ck);

        for &fi in &ck.value_funcs {
            if let Some(f) = ck.funcs.get(crate::num::usize_of(fi)) {
                let tid = plan.push_trampoline(f.name.clone(), fi, ContextKind::None, f.params.clone(), 0);
                plan.func_targets.insert(fi, tid);
            }
        }
        plan.add_class_trampolines(ck, 0);
        plan.add_closure_trampolines(ck);
        plan
    }

    /// Builds the append-only linking plan for one REPL input.
    pub fn for_repl(
        ck: &Checked,
        table_base: u32,
        fbase: u32,
        class_base: usize,
        prior: &PriorClassLinks,
        prelude_sort_pos: Option<u32>,
        prelude_exports: Vec<(String, TargetId, u16)>,
    ) -> LinkPlan {
        let mut plan = LinkPlan::empty(table_base, fbase, class_base, ck.classes.classes.len() > class_base || !ck.closures.is_empty());
        plan.class_ctor_pos.clone_from(&prior.ctor_pos);
        plan.class_fields_pos.clone_from(&prior.fields_pos);
        plan.class_init_pos.clone_from(&prior.init_pos);
        plan.method_pos.clone_from(&prior.method_pos);
        plan.class_ctor_targets.clone_from(&prior.ctor_targets);
        plan.class_method_targets.clone_from(&prior.method_targets);
        plan.prelude_sort_pos = prelude_sort_pos;
        plan.prelude_exports = prelude_exports;

        for i in 0..ck.funcs.len() {
            plan.bodies.push(Body::User(i));
        }
        plan.eval_pos = Some(crate::num::u32_of(plan.bodies.len()));
        plan.bodies.push(Body::Eval);

        plan.add_classes(ck, class_base, true);
        plan.add_closures(ck);

        // Every REPL function gets a `$dyn` trampoline so the session dict holds uniform targets.
        for (i, f) in ck.funcs.iter().enumerate() {
            let fi = crate::num::u32_of(i);
            let tid = plan.push_trampoline(f.name.clone(), fi, ContextKind::None, f.params.clone(), 0);
            plan.func_targets.insert(fi, tid);
        }
        plan.add_class_trampolines(ck, class_base);
        plan.add_closure_trampolines(ck);
        plan
    }

    fn empty(table_base: u32, fbase: u32, class_base: usize, needs_class_meta: bool) -> LinkPlan {
        LinkPlan {
            table_base,
            fbase,
            class_base,
            bodies: Vec::new(),
            init_pos: None,
            frame_pos: None,
            system_frame_pos: Vec::new(),
            eval_pos: None,
            task_pos: None,
            script_pos: Vec::new(),
            provide_pos: Vec::new(),
            class_ctor_pos: HashMap::new(),
            class_fields_pos: HashMap::new(),
            class_init_pos: HashMap::new(),
            method_pos: HashMap::new(),
            func_targets: HashMap::new(),
            closure_pos: HashMap::new(),
            closure_targets: HashMap::new(),
            prelude_sort_pos: None,
            prelude_exports: Vec::new(),
            class_ctor_targets: HashMap::new(),
            class_method_targets: HashMap::new(),
            trampolines: Vec::new(),
            needs_class_meta,
        }
    }

    fn add_closures(&mut self, ck: &Checked) {
        for c in &ck.closures {
            let pos = crate::num::u32_of(self.bodies.len());
            self.closure_pos.insert(c.id, pos);
            self.bodies.push(Body::Closure(c.id));
        }
    }

    fn add_closure_trampolines(&mut self, ck: &Checked) {
        for c in &ck.closures {
            if let Some(&pos) = self.closure_pos.get(&c.id) {
                let (ctx, captures) = if c.captures.is_empty() {
                    (ContextKind::None, 0)
                } else {
                    (ContextKind::Closure, crate::num::u16_of(c.captures.len()))
                };
                let tid = self.push_trampoline(c.name.clone(), pos, ctx, c.params.clone(), captures);
                self.closure_targets.insert(c.id, tid);
            }
        }
    }

    fn add_classes(&mut self, ck: &Checked, class_base: usize, emit_fields_fn: bool) {
        for cls in ck.classes.classes.iter().skip(class_base) {
            if emit_fields_fn {
                let fpos = crate::num::u32_of(self.bodies.len());
                self.class_fields_pos.insert(cls.id, fpos);
                self.bodies.push(Body::ClassFields(cls.id));
            }
            let ctor_pos = crate::num::u32_of(self.bodies.len());
            self.class_ctor_pos.insert(cls.id, ctor_pos);
            self.bodies.push(Body::ClassCtor(cls.id));

            if let Some(init) = &cls.init
                && init.has_own_init
            {
                let init_pos = crate::num::u32_of(self.bodies.len());
                self.class_init_pos.insert(cls.id, init_pos);
                self.bodies.push(Body::ClassInit(cls.id));
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                let mpos = crate::num::u32_of(self.bodies.len());
                self.method_pos.insert(rm.target, mpos);
                self.bodies.push(Body::ClassMethod { class: cls.id, slot: rm.slot });
            }
        }
    }

    fn add_class_trampolines(&mut self, ck: &Checked, class_base: usize) {
        for cls in ck.classes.classes.iter().skip(class_base) {
            if let Some(&ctor_pos) = self.class_ctor_pos.get(&cls.id) {
                let params = cls.init.as_ref().map_or_else(Vec::new, |i| i.params.clone());
                let tid = self.push_trampoline(cls.constructor_name.clone(), ctor_pos, ContextKind::None, params, 0);
                self.class_ctor_targets.insert(cls.id, tid);
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                if let Some(&mpos) = self.method_pos.get(&rm.target) {
                    let tid = self.push_trampoline(rm.mangled.clone(), mpos, ContextKind::Receiver, rm.params.clone(), 0);
                    self.class_method_targets.insert(rm.target, tid);
                }
            }
        }
    }

    fn push_trampoline(&mut self, name: String, target_pos: u32, context: ContextKind, params: Vec<ParamInfo>, captures: u16) -> TargetId {
        let idx = self.trampolines.len();
        let tid = TargetId(self.table_base.saturating_add(crate::num::u32_of(idx)));
        let max_args = crate::num::u16_of(params.len());
        let min_args = crate::num::u16_of(params.iter().take_while(|p| p.default.is_none()).count());
        self.trampolines.push(TrampolineSpec { name, target_pos, context, params, min_args, max_args, captures });
        self.bodies.push(Body::Trampoline(idx));
        tid
    }

    /// Position of the `i`-th trampoline in `self.bodies`.
    pub fn trampoline_pos(&self, idx: usize) -> Option<u32> {
        let total = self.bodies.len();
        let count = self.trampolines.len();
        let start = total.checked_sub(count)?;
        if idx < count { Some(crate::num::u32_of(start.saturating_add(idx))) } else { None }
    }

    /// Position of a `@script` method (`ready` or `update`) belonging to `cid`.
    pub fn script_method_pos(&self, ck: &Checked, cid: ClassId, name: &str) -> Option<u32> {
        let cls = ck.classes.get(cid)?;
        if cls.kind != ClassKind::Script {
            return None;
        }
        let rm = cls.methods.iter().find(|m| m.name == name)?;
        self.method_pos.get(&rm.target).copied()
    }

    /// Merges newly emitted class positions and dynamic target IDs into `prior` after a REPL
    /// compile succeeds.
    pub fn record_repl_classes(&self, ck: &Checked, nimp: u32, prior: &mut PriorClassLinks) {
        let abs = |pos: u32| {
            if pos & ABS_FUNC_FLAG != 0 { pos } else { ABS_FUNC_FLAG | nimp.saturating_add(self.fbase).saturating_add(pos) }
        };
        for cls in ck.classes.classes.iter().skip(self.class_base) {
            if let Some(&p) = self.class_fields_pos.get(&cls.id) {
                prior.fields_pos.insert(cls.id, abs(p));
            }
            if let Some(&p) = self.class_ctor_pos.get(&cls.id) {
                prior.ctor_pos.insert(cls.id, abs(p));
            }
            if let Some(&t) = self.class_ctor_targets.get(&cls.id) {
                prior.ctor_targets.insert(cls.id, t);
            }
            if let Some(init) = &cls.init
                && init.has_own_init
                && let Some(&p) = self.class_init_pos.get(&cls.id)
            {
                prior.init_pos.insert(cls.id, abs(p));
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                if let Some(&p) = self.method_pos.get(&rm.target) {
                    prior.method_pos.insert(rm.target, abs(p));
                }
                if let Some(&t) = self.class_method_targets.get(&rm.target) {
                    prior.method_targets.insert(rm.target, t);
                }
            }
        }
    }
}
