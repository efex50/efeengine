//! `await` intrinsic checking and fixed-point `may_suspend` / `may_spawn` effect analysis (§8.1-§8.2).
//!
//! Runs after all user, class, closure and prelude bodies have been checked so direct calls,
//! virtual overrides, constructors, field initializers, generated entry points and prelude calls
//! are all visible. Unknown dynamic targets cannot be resolved statically and are enforced at run
//! time by the permission mask (`buke.perm_push` / `buke.perm_pop` and host checks).

use super::*;
use crate::metadata::{ClassId, ClassKind};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// Resolved form of an `await` statement (`Checked::awaits`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AwaitKind {
    Sleep,
    NextFrame,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum EffectNode {
    TopLevel,
    Func(usize),
    Closure(ClosureId),
    ClassField(ClassId, u32),
    ClassCtor(ClassId),
    ClassInit(ClassId),
    ClassMethod(ClassId, u32),
}

#[derive(Clone, Copy, Debug)]
enum Witness {
    Direct(Span),
    Via { target: EffectNode, call_span: Span },
}

#[derive(Default)]
struct NodeInfo {
    direct_suspend: Option<Span>,
    direct_spawn: Option<Span>,
    edges: Vec<(EffectNode, Span)>,
    seen_edges: HashSet<EffectNode>,
}

impl NodeInfo {
    fn add_edge(&mut self, target: EffectNode, span: Span) {
        if self.seen_edges.insert(target) {
            self.edges.push((target, span));
        }
    }
}

struct PreludeCb {
    target: EffectNode,
    caller_name: String,
    span: Span,
}

struct EffectGraph<'b, 'a> {
    ck: &'b Checker<'a>,
    nodes: BTreeMap<EffectNode, NodeInfo>,
    reverse: HashMap<EffectNode, Vec<(EffectNode, Span)>>,
    prelude_cbs: Vec<PreludeCb>,
}

impl Checker<'_> {
    /// Checks an `await <expr>` statement and records its [`AwaitKind`] in `self.awaits`.
    pub(super) fn check_await(&mut self, stmt_span: Span, expr: &Expr) {
        if self.is_session {
            self.error(stmt_span, "`await` is not supported in the REPL");
            return;
        }
        let ExprKind::Call { callee, args } = &expr.kind else {
            self.error(expr.span, "`await` only supports `time.sleep(seconds)`, `next_frame()` and `time.next_frame()`");
            self.value_with(expr, None);
            return;
        };
        match &callee.kind {
            ExprKind::Name(n) if n == "next_frame" => {
                self.uses_tasks = true;
                self.check_await_next_frame(expr, callee.span, args, "next_frame");
            }
            ExprKind::Attr(obj, field) => {
                if let Some(PathRes::Namespace(ns)) = self.try_path(obj)
                    && matches!(ns.as_str(), "engine.time" | "std.time")
                {
                    match field.name.as_str() {
                        "next_frame" => {
                            self.uses_tasks = true;
                            self.check_await_next_frame(expr, callee.span, args, &format!("{ns}.next_frame"));
                        }
                        "sleep" => {
                            self.uses_tasks = true;
                            self.check_await_sleep(expr, args, &format!("{ns}.sleep"));
                        }
                        _ => {
                            self.error(expr.span, "`await` only supports `time.sleep(seconds)`, `next_frame()` and `time.next_frame()`");
                            self.check_args_loosely(args);
                        }
                    }
                    return;
                }
                if matches!(&obj.kind, ExprKind::Name(n) if n == "time")
                    && self.lookup("time").is_none()
                    && matches!(field.name.as_str(), "sleep" | "next_frame")
                {
                    self.error(obj.span, "`time` is not imported; add `from engine import time` or `from std import time`");
                    self.check_args_loosely(args);
                    return;
                }
                self.error(expr.span, "`await` only supports `time.sleep(seconds)`, `next_frame()` and `time.next_frame()`");
                self.check_args_loosely(args);
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::FStr(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Name(_)
            | ExprKind::List(_)
            | ExprKind::Dict(_)
            | ExprKind::Unary(..)
            | ExprKind::Binary(..)
            | ExprKind::Call { .. }
            | ExprKind::Index(..)
            | ExprKind::Super
            | ExprKind::Fn(_)
            | ExprKind::TypeTest { .. }
            | ExprKind::Error => {
                self.error(expr.span, "`await` only supports `time.sleep(seconds)`, `next_frame()` and `time.next_frame()`");
                self.check_args_loosely(args);
            }
        }
    }

    fn check_await_next_frame(&mut self, expr: &Expr, callee_span: Span, args: &[Arg], name: &str) {
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(callee_span, |n| n.span);
            self.error(sp, format!("`{name}` does not take keyword arguments"));
        }
        if !args.is_empty() {
            self.arity_error(expr, name, 0, 0, args.len());
            self.check_args_loosely(args);
        }
        self.set_ty(expr.id, Type::Void);
        self.awaits.insert(expr.id, AwaitKind::NextFrame);
    }

    fn check_await_sleep(&mut self, expr: &Expr, args: &[Arg], name: &str) {
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(expr.span, |n| n.span);
            self.error(sp, format!("`{name}` does not take keyword arguments"));
        }
        if args.len() != 1 {
            self.arity_error(expr, name, 1, 1, args.len());
            self.check_args_loosely(args);
        } else if let Some(arg) = args.first() {
            let t = self.value_with(&arg.value, Some(&Type::Float));
            self.coerce(&arg.value, &t, &Type::Float);
        }
        self.set_ty(expr.id, Type::Void);
        self.awaits.insert(expr.id, AwaitKind::Sleep);
    }

    /// Computes `may_suspend` and `may_spawn` to a fixed point and diagnoses every forbidden
    /// direct or transitive call per the table in design §8.2.
    pub(super) fn check_effects(&mut self, program: &Program) {
        if self.is_session || self.checking_prelude || !self.uses_tasks {
            return;
        }
        let mut graph = EffectGraph { ck: self, nodes: BTreeMap::new(), reverse: HashMap::new(), prelude_cbs: Vec::new() };
        graph.build(program);
        let suspend_w = graph.propagate(true);
        let spawn_w = graph.propagate(false);
        let recorded = if self.trace.is_some() { Some(graph.collect_trace(&suspend_w, &spawn_w)) } else { None };
        let mut reports: Vec<(Span, String)> = Vec::new();
        graph.check_roots(program, &suspend_w, &spawn_w, &mut reports);
        if let (Some(trace), Some(effects)) = (self.trace.as_mut(), recorded) {
            trace.effects = effects;
        }
        for (sp, msg) in reports {
            self.error(sp, msg);
        }
    }
}

impl EffectGraph<'_, '_> {
    fn build(&mut self, program: &Program) {
        // Top-level statements (run inside `$init`).
        self.nodes.entry(EffectNode::TopLevel).or_default();
        for s in &program.stmts {
            if !matches!(s.kind, StmtKind::Func(_) | StmtKind::Class(_)) {
                self.visit_stmt(EffectNode::TopLevel, &self.ck.ctx.locals, s);
            }
        }
        // User and linked prelude functions.
        for (i, f) in self.ck.funcs.iter().enumerate() {
            let node = EffectNode::Func(i);
            self.nodes.entry(node).or_default();
            let decl = if f.is_prelude {
                self.ck.prelude_decls.get(f.stmt)
            } else {
                match program.stmts.get(f.stmt).map(|s| &s.kind) {
                    Some(StmtKind::Func(d)) => Some(d),
                    Some(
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
                        | StmtKind::Class(_)
                        | StmtKind::If { .. }
                        | StmtKind::While { .. }
                        | StmtKind::ForRange { .. }
                        | StmtKind::ForIn { .. }
                        | StmtKind::Match { .. },
                    )
                    | None => None,
                }
            };
            if let Some(d) = decl {
                self.visit_block(node, &f.locals, &d.body);
            }
        }
        // Closures and nested named functions.
        for c in &self.ck.closures {
            let node = EffectNode::Closure(c.id);
            self.nodes.entry(node).or_default();
            self.visit_block(node, &c.locals, &c.body);
        }
        // Classes (plain and `@script`): constructors, field initializers, own init, own methods.
        for cls in &self.ck.classes.classes {
            let ctor = EffectNode::ClassCtor(cls.id);
            let ctor_info = self.nodes.entry(ctor).or_default();
            for f in &cls.fields {
                ctor_info.add_edge(EffectNode::ClassField(f.declaring_class, f.slot), f.span);
            }
            if let Some(init) = &cls.init {
                ctor_info.add_edge(EffectNode::ClassInit(init.declaring_class), init.span);
            }
            let Some(decl) = program.stmts.get(cls.stmt).and_then(|s| match &s.kind {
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
            }) else {
                continue;
            };
            for f in &cls.fields {
                if f.declaring_class != cls.id {
                    continue;
                }
                let node = EffectNode::ClassField(cls.id, f.slot);
                self.nodes.entry(node).or_default();
                if let Some(init) = decl.fields.get(f.decl_index).and_then(|df| df.init.as_ref()) {
                    self.visit_expr(node, &[], init);
                }
            }
            if let Some(init) = &cls.init
                && init.has_own_init
            {
                let node = EffectNode::ClassInit(cls.id);
                self.nodes.entry(node).or_default();
                if let Some(m) = decl.methods.get(init.method_index) {
                    self.visit_block(node, &init.locals, &m.body);
                }
            }
            for rm in &cls.methods {
                if rm.declaring_class != cls.id {
                    continue;
                }
                let node = EffectNode::ClassMethod(cls.id, rm.slot);
                self.nodes.entry(node).or_default();
                if let Some(m) = decl.methods.get(rm.method_index) {
                    self.visit_block(node, &rm.locals, &m.body);
                }
            }
        }
        // Build reverse adjacency list for BFS fixed-point propagation.
        for (&caller, info) in &self.nodes {
            for &(callee, call_span) in &info.edges {
                self.reverse.entry(callee).or_default().push((caller, call_span));
            }
        }
    }

    fn effect_key(node: EffectNode) -> TraceEffectKey {
        match node {
            EffectNode::TopLevel => TraceEffectKey::TopLevel,
            EffectNode::Func(i) => TraceEffectKey::Func(crate::num::u32_of(i)),
            EffectNode::Closure(cid) => TraceEffectKey::Closure(cid),
            EffectNode::ClassField(cid, slot) => TraceEffectKey::ClassField(cid, slot),
            EffectNode::ClassCtor(cid) => TraceEffectKey::ClassCtor(cid),
            EffectNode::ClassInit(cid) => TraceEffectKey::ClassInit(cid),
            EffectNode::ClassMethod(cid, slot) => TraceEffectKey::ClassMethod(cid, slot),
        }
    }

    fn collect_trace(
        &self,
        suspend_w: &HashMap<EffectNode, Witness>,
        spawn_w: &HashMap<EffectNode, Witness>,
    ) -> BTreeMap<TraceEffectKey, TraceEffectInfo> {
        let mut out = BTreeMap::new();
        for (&node, info) in &self.nodes {
            let sw = suspend_w.get(&node);
            let pw = spawn_w.get(&node);
            let suspend_chain = sw.map(|w| self.format_chain(node, None, suspend_w, "await", *w));
            let spawn_chain = pw.map(|w| self.format_chain(node, None, spawn_w, "spawn_task", *w));
            out.insert(
                Self::effect_key(node),
                TraceEffectInfo {
                    direct_suspend: info.direct_suspend.is_some(),
                    direct_spawn: info.direct_spawn.is_some(),
                    may_suspend: sw.is_some(),
                    may_spawn: pw.is_some(),
                    suspend_chain,
                    spawn_chain,
                },
            );
        }
        out
    }

    fn propagate(&self, suspend: bool) -> HashMap<EffectNode, Witness> {
        let mut out: HashMap<EffectNode, Witness> = HashMap::new();
        let mut queue: VecDeque<EffectNode> = VecDeque::new();
        for (&node, info) in &self.nodes {
            let direct = if suspend { info.direct_suspend } else { info.direct_spawn };
            if let Some(sp) = direct {
                out.insert(node, Witness::Direct(sp));
                queue.push_back(node);
            }
        }
        while let Some(callee) = queue.pop_front() {
            let Some(callers) = self.reverse.get(&callee) else { continue };
            for &(caller, call_span) in callers {
                if let std::collections::hash_map::Entry::Vacant(e) = out.entry(caller) {
                    e.insert(Witness::Via { target: callee, call_span });
                    queue.push_back(caller);
                }
            }
        }
        out
    }

    fn check_roots(
        &self,
        program: &Program,
        suspend_w: &HashMap<EffectNode, Witness>,
        spawn_w: &HashMap<EffectNode, Witness>,
        reports: &mut Vec<(Span, String)>,
    ) {
        self.report_if_hit(EffectNode::TopLevel, "top-level initialization code", true, false, suspend_w, spawn_w, reports);
        for (i, f) in self.ck.funcs.iter().enumerate() {
            if f.is_prelude {
                continue;
            }
            if f.name == "init" {
                self.report_if_hit(EffectNode::Func(i), "`init`", true, false, suspend_w, spawn_w, reports);
            } else if let Some(sys) = program.systems.iter().find(|s| s.kind == CompiledSystemKind::Frame && s.export == f.name) {
                let ctx = format!("`@{} func {}`", sys.side.decorator_name(), f.name);
                self.report_if_hit(EffectNode::Func(i), &ctx, true, false, suspend_w, spawn_w, reports);
            } else if f.name == "frame" {
                self.report_if_hit(EffectNode::Func(i), "`frame`", true, false, suspend_w, spawn_w, reports);
            }
        }
        for p in &program.provides {
            if let Some((i, _)) = self.ck.funcs.iter().enumerate().find(|(_, f)| !f.is_prelude && f.name == p.name) {
                let ctx = format!("`@provide func {}`", p.name);
                self.report_if_hit(EffectNode::Func(i), &ctx, true, true, suspend_w, spawn_w, reports);
            }
        }
        for cls in &self.ck.classes.classes {
            for f in &cls.fields {
                if f.declaring_class != cls.id {
                    continue;
                }
                let ctx = format!("field initializer `{}.{}`", cls.name, f.name);
                self.report_if_hit(EffectNode::ClassField(cls.id, f.slot), &ctx, true, true, suspend_w, spawn_w, reports);
            }
            if let Some(init) = &cls.init
                && init.has_own_init
            {
                let ctx = format!("constructor `{}.init`", cls.name);
                self.report_if_hit(EffectNode::ClassInit(cls.id), &ctx, true, true, suspend_w, spawn_w, reports);
            }
            if cls.kind == ClassKind::Script {
                for rm in &cls.methods {
                    if rm.declaring_class == cls.id && matches!(rm.name.as_str(), "ready" | "update") {
                        let ctx = format!("`@script` method `{}.{}`", cls.name, rm.name);
                        self.report_if_hit(EffectNode::ClassMethod(cls.id, rm.slot), &ctx, true, false, suspend_w, spawn_w, reports);
                    }
                }
            }
        }
        for cb in &self.prelude_cbs {
            let ctx = format!("prelude callback passed to `{}`", cb.caller_name);
            for (is_suspend, map) in [(true, suspend_w), (false, spawn_w)] {
                if let Some(w) = map.get(&cb.target) {
                    let op = if is_suspend { "await" } else { "spawn_task" };
                    let chain = self.format_chain(cb.target, Some(cb.caller_name.as_str()), map, op, *w);
                    reports.push((cb.span, format!("`{op}` is not allowed in {ctx} (call chain: {chain})")));
                }
            }
        }
    }

    #[expect(clippy::too_many_arguments, reason = "explicit context keeps effect checking stateless")]
    fn report_if_hit(
        &self,
        root: EffectNode,
        context_label: &str,
        forbid_suspend: bool,
        forbid_spawn: bool,
        suspend_w: &HashMap<EffectNode, Witness>,
        spawn_w: &HashMap<EffectNode, Witness>,
        reports: &mut Vec<(Span, String)>,
    ) {
        if forbid_suspend && let Some(&w) = suspend_w.get(&root) {
            let sp = self.first_span(w);
            let chain = self.format_chain(root, None, suspend_w, "await", w);
            reports.push((sp, format!("`await` is not allowed in {context_label} (call chain: {chain})")));
        }
        if forbid_spawn && let Some(&w) = spawn_w.get(&root) {
            let sp = self.first_span(w);
            let chain = self.format_chain(root, None, spawn_w, "spawn_task", w);
            reports.push((sp, format!("`spawn_task` is not allowed in {context_label} (call chain: {chain})")));
        }
    }

    fn first_span(&self, w: Witness) -> Span {
        match w {
            Witness::Direct(sp) => sp,
            Witness::Via { call_span, .. } => call_span,
        }
    }

    fn format_chain(
        &self,
        start: EffectNode,
        prefix: Option<&str>,
        map: &HashMap<EffectNode, Witness>,
        op: &str,
        first: Witness,
    ) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(p) = prefix {
            parts.push(p.to_string());
        }
        let mut visited: HashSet<EffectNode> = HashSet::new();
        let mut cur = start;
        let mut cur_w = Some(first);
        let limit = self.nodes.len().saturating_add(1);
        for _ in 0..limit {
            if !visited.insert(cur) {
                break;
            }
            parts.push(self.node_name(cur));
            match cur_w {
                Some(Witness::Direct(_)) => {
                    parts.push(op.to_string());
                    break;
                }
                Some(Witness::Via { target, .. }) => {
                    cur = target;
                    cur_w = map.get(&target).copied();
                }
                None => break,
            }
        }
        parts.join(" -> ")
    }

    fn node_name(&self, node: EffectNode) -> String {
        match node {
            EffectNode::TopLevel => "<top-level>".into(),
            EffectNode::Func(i) => self.ck.funcs.get(i).map_or_else(|| format!("func#{i}"), |f| f.name.clone()),
            EffectNode::Closure(cid) => self.ck.closures.get(cid.idx()).map_or_else(|| format!("closure#{}", cid.0), |c| c.name.clone()),
            EffectNode::ClassCtor(cid) => self.ck.classes.get(cid).map_or_else(|| format!("class#{}", cid.0), |c| format!("{}()", c.name)),
            EffectNode::ClassField(cid, slot) => self
                .ck
                .classes
                .get(cid)
                .and_then(|c| c.fields.get(crate::num::usize_of(slot)).map(|f| format!("{}.{}", c.name, f.name)))
                .unwrap_or_else(|| format!("class#{} field#{slot}", cid.0)),
            EffectNode::ClassInit(cid) => {
                self.ck.classes.get(cid).map_or_else(|| format!("class#{}.init", cid.0), |c| format!("{}.init", c.name))
            }
            EffectNode::ClassMethod(cid, slot) => self
                .ck
                .classes
                .get(cid)
                .and_then(|c| c.methods.get(crate::num::usize_of(slot)).map(|m| format!("{}.{}", c.name, m.name)))
                .unwrap_or_else(|| format!("class#{} method#{slot}", cid.0)),
        }
    }

    fn record_direct_suspend(&mut self, node: EffectNode, span: Span) {
        let info = self.nodes.entry(node).or_default();
        if info.direct_suspend.is_none() {
            info.direct_suspend = Some(span);
        }
    }

    fn record_direct_spawn(&mut self, node: EffectNode, span: Span) {
        let info = self.nodes.entry(node).or_default();
        if info.direct_spawn.is_none() {
            info.direct_spawn = Some(span);
        }
    }

    fn add_edge(&mut self, from: EffectNode, to: EffectNode, span: Span) {
        self.nodes.entry(from).or_default().add_edge(to, span);
    }

    fn add_virtual_edges(&mut self, from: EffectNode, class: ClassId, slot: u32, exact: bool, span: Span) {
        let Some(cls) = self.ck.classes.get(class) else { return };
        let Some(base_rm) = cls.methods.get(crate::num::usize_of(slot)) else { return };
        let base_decl = base_rm.declaring_class;
        self.add_edge(from, EffectNode::ClassMethod(base_decl, slot), span);
        if exact || cls.kind == ClassKind::Script {
            return;
        }
        for sub in &self.ck.classes.classes {
            if sub.id != class
                && self.ck.classes.is_subclass(sub.id, class)
                && let Some(sub_rm) = sub.methods.get(crate::num::usize_of(slot))
                && sub_rm.declaring_class != base_decl
            {
                self.add_edge(from, EffectNode::ClassMethod(sub_rm.declaring_class, slot), span);
            }
        }
    }

    fn resolve_callback_target(&self, expr: &Expr, locals: &[LocalInfo]) -> Option<EffectNode> {
        match self.ck.symbols.get(expr.id.idx()).and_then(Option::as_ref) {
            Some(Symbol::Func(fi)) => Some(EffectNode::Func(crate::num::usize_of(*fi))),
            Some(Symbol::Closure(cid)) => Some(EffectNode::Closure(*cid)),
            Some(Symbol::Local(slot)) => locals.get(crate::num::usize_of(*slot)).and_then(|l| l.local_func).map(EffectNode::Closure),
            Some(Symbol::BoundMethod { class, slot, .. }) => self
                .ck
                .classes
                .get(*class)
                .and_then(|c| c.methods.get(crate::num::usize_of(*slot)))
                .map(|rm| EffectNode::ClassMethod(rm.declaring_class, *slot)),
            Some(
                Symbol::Global(_)
                | Symbol::Builtin(_)
                | Symbol::EngineFn { .. }
                | Symbol::Session(_)
                | Symbol::Namespace(_)
                | Symbol::Const(_)
                | Symbol::Method(_)
                | Symbol::StructType(_)
                | Symbol::Class(_)
                | Symbol::ClassField { .. }
                | Symbol::ClassMethod { .. }
                | Symbol::DynMethod { .. }
                | Symbol::Capture { .. },
            )
            | None => None,
        }
    }

    fn check_prelude_callback_arg(&mut self, e: &Expr, callee_name: &str, arg_expr: &Expr, locals: &[LocalInfo]) {
        if let Some(target) = self.resolve_callback_target(arg_expr, locals) {
            self.prelude_cbs.push(PreludeCb { target, caller_name: callee_name.to_string(), span: arg_expr.span });
            // If the callback is a bound method, also inspect overrides in case receiver is a base class.
            if let Some(Symbol::BoundMethod { class, slot, .. }) = self.ck.symbols.get(arg_expr.id.idx()).and_then(Option::as_ref)
                && let Some(cls) = self.ck.classes.get(*class)
                && cls.kind != ClassKind::Script
                && let Some(base_rm) = cls.methods.get(crate::num::usize_of(*slot))
            {
                let base_decl = base_rm.declaring_class;
                for sub in &self.ck.classes.classes {
                    if sub.id != *class
                        && self.ck.classes.is_subclass(sub.id, *class)
                        && let Some(sub_rm) = sub.methods.get(crate::num::usize_of(*slot))
                        && sub_rm.declaring_class != base_decl
                    {
                        self.prelude_cbs.push(PreludeCb {
                            target: EffectNode::ClassMethod(sub_rm.declaring_class, *slot),
                            caller_name: callee_name.to_string(),
                            span: arg_expr.span,
                        });
                    }
                }
            }
        }
        let _ = e;
    }

    fn visit_block(&mut self, node: EffectNode, locals: &[LocalInfo], b: &Block) {
        for s in &b.stmts {
            self.visit_stmt(node, locals, s);
        }
    }

    fn visit_stmt(&mut self, node: EffectNode, locals: &[LocalInfo], s: &Stmt) {
        match &s.kind {
            StmtKind::Await(e) => {
                self.record_direct_suspend(node, s.span);
                self.visit_expr(node, locals, e);
            }
            StmtKind::Var { init: Some(e), .. } | StmtKind::Const { init: e, .. } | StmtKind::Return(Some(e)) | StmtKind::Expr(e) => {
                self.visit_expr(node, locals, e);
            }
            StmtKind::Assign { target, value, .. } => {
                self.visit_expr(node, locals, target);
                self.visit_expr(node, locals, value);
            }
            StmtKind::If { arms, else_body } => {
                for (c, b) in arms {
                    self.visit_expr(node, locals, c);
                    self.visit_block(node, locals, b);
                }
                if let Some(b) = else_body {
                    self.visit_block(node, locals, b);
                }
            }
            StmtKind::While { cond, body } => {
                self.visit_expr(node, locals, cond);
                self.visit_block(node, locals, body);
            }
            StmtKind::ForRange { start, end, body, .. } => {
                self.visit_expr(node, locals, start);
                self.visit_expr(node, locals, end);
                self.visit_block(node, locals, body);
            }
            StmtKind::ForIn { iter, body, .. } => {
                self.visit_expr(node, locals, iter);
                self.visit_block(node, locals, body);
            }
            StmtKind::Match { scrutinee, arms } => {
                self.visit_expr(node, locals, scrutinee);
                for a in arms {
                    self.visit_block(node, locals, &a.body);
                }
            }
            // Nested function bodies are analyzed as their own `EffectNode::Closure`.
            StmtKind::Func(_)
            | StmtKind::Class(_)
            | StmtKind::Var { init: None, .. }
            | StmtKind::Return(None)
            | StmtKind::Break
            | StmtKind::Continue
            | StmtKind::Pass
            | StmtKind::Import { .. }
            | StmtKind::FromImport { .. } => {}
        }
    }

    fn visit_expr(&mut self, node: EffectNode, locals: &[LocalInfo], e: &Expr) {
        match &e.kind {
            ExprKind::Call { callee, args } => {
                if let Some(st) = self.ck.super_calls.get(&e.id) {
                    match st.slot {
                        None => {
                            if let Some(init) = self.ck.classes.get(st.parent_class).and_then(|p| p.init.as_ref()) {
                                self.add_edge(node, EffectNode::ClassInit(init.declaring_class), e.span);
                            }
                        }
                        Some(slot) => {
                            if let Some(pm) = self.ck.classes.get(st.parent_class).and_then(|p| p.methods.get(crate::num::usize_of(slot))) {
                                self.add_edge(node, EffectNode::ClassMethod(pm.declaring_class, slot), e.span);
                            }
                        }
                    }
                } else if let Some(&cid) = self.ck.local_func_calls.get(&e.id) {
                    self.add_edge(node, EffectNode::Closure(cid), e.span);
                } else {
                    match self.ck.symbols.get(callee.id.idx()).and_then(Option::as_ref) {
                        Some(Symbol::Builtin(Builtin::SpawnTask)) => {
                            self.record_direct_spawn(node, e.span);
                        }
                        Some(Symbol::Func(fi)) => {
                            let idx = crate::num::usize_of(*fi);
                            self.add_edge(node, EffectNode::Func(idx), e.span);
                            if let Some(f) = self.ck.funcs.get(idx)
                                && f.is_prelude
                            {
                                let cb_param = match f.name.as_str() {
                                    "map" | "filter" => Some(0usize),
                                    "sorted" => Some(1usize),
                                    _ => None,
                                };
                                if let Some(pi) = cb_param
                                    && let Some(ArgSource::Arg(ai)) = self.ck.calls.get(&e.id).and_then(|v| v.get(pi))
                                    && let Some(arg) = args.get(*ai)
                                {
                                    self.check_prelude_callback_arg(e, &f.name, &arg.value, locals);
                                }
                            }
                        }
                        Some(Symbol::Class(cid)) => {
                            self.add_edge(node, EffectNode::ClassCtor(*cid), e.span);
                        }
                        Some(Symbol::ClassMethod { class, slot, .. }) => {
                            let exact = matches!(
                                &callee.kind,
                                ExprKind::Attr(obj, _)
                                    if matches!(
                                        &obj.kind,
                                        ExprKind::Call { callee: c, .. }
                                            if matches!(self.ck.symbols.get(c.id.idx()).and_then(Option::as_ref), Some(Symbol::Class(_)))
                                    )
                            );
                            self.add_virtual_edges(node, *class, *slot, exact, e.span);
                        }
                        Some(Symbol::Method(Method::ListSort) | Symbol::DynMethod { builtin: Some(Method::ListSort) }) => {
                            if let Some(si) = self.ck.prelude_sort_func {
                                self.add_edge(node, EffectNode::Func(crate::num::usize_of(si)), e.span);
                            }
                            let key_arg = args
                                .iter()
                                .find(|a| a.name.as_ref().is_some_and(|n| n.name == "key"))
                                .or_else(|| args.first().filter(|a| a.name.is_none()));
                            if let Some(arg) = key_arg {
                                self.check_prelude_callback_arg(e, "list.sort", &arg.value, locals);
                            }
                        }
                        Some(
                            Symbol::Local(_)
                            | Symbol::Global(_)
                            | Symbol::EngineFn { .. }
                            | Symbol::Session(_)
                            | Symbol::Namespace(_)
                            | Symbol::Const(_)
                            | Symbol::Method(_)
                            | Symbol::StructType(_)
                            | Symbol::ClassField { .. }
                            | Symbol::BoundMethod { .. }
                            | Symbol::DynMethod { .. }
                            | Symbol::Capture { .. }
                            | Symbol::Closure(_)
                            | Symbol::Builtin(
                                Builtin::Print
                                | Builtin::Repr
                                | Builtin::Str
                                | Builtin::Bytes
                                | Builtin::Int
                                | Builtin::Float
                                | Builtin::Len
                                | Builtin::TypeOf
                                | Builtin::Max
                                | Builtin::Min
                                | Builtin::Abs
                                | Builtin::GcCollect
                                | Builtin::Vec2
                                | Builtin::Vec3
                                | Builtin::Vec4,
                            ),
                        )
                        | None => {}
                    }
                }
                self.visit_expr(node, locals, callee);
                for a in args {
                    self.visit_expr(node, locals, &a.value);
                }
            }
            ExprKind::FStr(parts) => {
                for p in parts {
                    if let FStrPart::Expr { expr, .. } = p {
                        self.visit_expr(node, locals, expr);
                    }
                }
            }
            ExprKind::List(items) => {
                for it in items {
                    self.visit_expr(node, locals, it);
                }
            }
            ExprKind::Dict(pairs) => {
                for (k, v) in pairs {
                    self.visit_expr(node, locals, k);
                    self.visit_expr(node, locals, v);
                }
            }
            ExprKind::Unary(_, x) | ExprKind::Attr(x, _) | ExprKind::TypeTest { value: x, .. } => {
                self.visit_expr(node, locals, x);
            }
            ExprKind::Binary(_, l, r) | ExprKind::Index(l, r) => {
                self.visit_expr(node, locals, l);
                self.visit_expr(node, locals, r);
            }
            // Anonymous closure bodies are analyzed as their own `EffectNode::Closure`.
            ExprKind::Fn(_)
            | ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Str(_)
            | ExprKind::Bool(_)
            | ExprKind::Null
            | ExprKind::Name(_)
            | ExprKind::Super
            | ExprKind::Error => {}
        }
    }
}
