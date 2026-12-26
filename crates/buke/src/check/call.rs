//! Calls: user functions, engine functions, binders, builtins and methods.

use super::*;

impl Checker<'_> {
    pub(super) fn check_args_loosely(&mut self, args: &[Arg]) {
        for a in args {
            self.value_with(&a.value, None);
        }
    }

    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn call_expr(&mut self, e: &Expr, callee: &Expr, args: &[Arg]) -> Type {
        match &callee.kind {
            ExprKind::Name(n) => {
                let Some((b, owner_frame)) = self.lookup_with_frame(n) else {
                    if !self.is_session
                        && !self.checking_prelude
                        && crate::prelude::is_public(n)
                        && let Some(idx) = self.ensure_prelude_func(n)
                    {
                        self.set_sym(callee.id, Symbol::Func(idx));
                        return self.call_user(e, crate::num::usize_of(idx), args);
                    }
                    if n == "next_frame" {
                        if self.is_session {
                            self.error(callee.span, "`next_frame` is not supported in the REPL");
                        } else {
                            self.error(callee.span, "`next_frame` must be called with `await` (write `await next_frame()`)");
                        }
                        self.check_args_loosely(args);
                        return Type::Void;
                    }
                    self.error(callee.span, format!("unknown name `{n}`"));
                    self.check_args_loosely(args);
                    return Type::Any;
                };
                if !matches!(b.kind, BKind::Local(_))
                    && let Some(sym) = self.binding_symbol(n, &b.kind)
                {
                    self.set_sym(callee.id, sym);
                }
                match b.kind {
                    BKind::Func(i) => self.call_user(e, crate::num::usize_of(i), args),
                    BKind::SessionFunc(min, max) => {
                        let has_kw = args.iter().any(|a| a.name.is_some());
                        let is_prelude_sorted = n == "sorted" && self.env.is_some_and(|env| env.prelude_funcs.contains("sorted"));
                        if has_kw && is_prelude_sorted {
                            return self.check_sorted_kw_call(e, args);
                        }
                        let given = args.len();
                        if has_kw {
                            self.error(e.span, format!("keyword arguments are not supported when calling the session function `{n}`"));
                        } else if given < min || given > max {
                            self.error(e.span, format!("`{n}` takes {} but {given} {} given", arity_text(min, max), was_were(given)));
                        }
                        for a in args {
                            let t = self.value_with(&a.value, None);
                            self.coerce(&a.value, &t, &Type::Any);
                        }
                        Type::Any
                    }
                    BKind::Builtin(bi) => self.call_builtin(e, bi, args),
                    BKind::EngineFn(ns, name) => self.call_engine(e, &ns, &name, args),
                    BKind::StructType(sn) => self.call_struct_ctor(e, &sn, args),
                    BKind::Class(cid) => self.call_class_ctor(e, cid, args),
                    BKind::Namespace(_) => {
                        self.error(callee.span, format!("`{n}` is a namespace, not a function"));
                        self.check_args_loosely(args);
                        Type::Any
                    }
                    BKind::Local(slot) => {
                        let local_func = self.local_info_in(owner_frame, slot).and_then(|l| l.local_func);
                        if owner_frame < self.current_frame() {
                            if let Some((cid, idx, by_cell)) = self.capture_local(owner_frame, slot, false) {
                                self.record_capture_sym(callee.id, cid, idx, by_cell);
                            }
                            self.set_ty(callee.id, b.ty.clone());
                        } else {
                            self.set_sym(callee.id, Symbol::Local(slot));
                            let eff = self.narrowed.get(&slot).cloned().unwrap_or(b.ty.clone());
                            self.set_ty(callee.id, eff);
                        }
                        if let Some(cid) = local_func {
                            let (fname, params, ret) = match self.closures.get(cid.idx()) {
                                Some(info) => (info.name.clone(), info.params.clone(), info.ret.clone()),
                                None => return Type::Any,
                            };
                            self.local_func_calls.insert(e.id, cid);
                            self.check_param_list(e, &fname, &params, args);
                            return ret;
                        }
                        let eff = if owner_frame < self.current_frame() { b.ty } else { self.narrowed.get(&slot).cloned().unwrap_or(b.ty) };
                        if matches!(eff, Type::Any | Type::Callable) {
                            self.check_dyn_args(e, args);
                        } else {
                            self.error(callee.span, format!("`{n}` of type `{}` is not callable", self.fmt_type(&eff)));
                            self.check_args_loosely(args);
                        }
                        Type::Any
                    }
                    BKind::Global(_) | BKind::SessionVar => {
                        self.set_ty(callee.id, b.ty.clone());
                        if matches!(b.ty, Type::Any | Type::Callable) {
                            self.check_dyn_args(e, args);
                        } else {
                            self.error(callee.span, format!("`{n}` of type `{}` is not callable", self.fmt_type(&b.ty)));
                            self.check_args_loosely(args);
                        }
                        Type::Any
                    }
                    BKind::Const(_) | BKind::PendingConst => {
                        self.error(callee.span, format!("`{n}` is not a function"));
                        self.check_args_loosely(args);
                        Type::Any
                    }
                }
            }
            ExprKind::Attr(obj, field) if matches!(obj.kind, ExprKind::Super) => self.call_super_method(e, field, args),
            ExprKind::Attr(obj, field) => match self.try_path(callee) {
                Some(PathRes::Func(ns, name)) => {
                    self.set_sym(callee.id, Symbol::EngineFn { namespace: ns.clone(), name: name.clone() });
                    self.call_engine(e, &ns, &name, args)
                }
                Some(PathRes::Namespace(p)) => {
                    self.error(callee.span, format!("`{p}` is a namespace, not a function"));
                    self.check_args_loosely(args);
                    Type::Any
                }
                Some(PathRes::Missing(m)) => {
                    if let Some(PathRes::Namespace(ns)) = self.try_path(obj)
                        && matches!(ns.as_str(), "engine.time" | "std.time")
                        && matches!(field.name.as_str(), "sleep" | "next_frame")
                    {
                        if self.is_session {
                            self.error(e.span, format!("`{ns}.{}` is not supported in the REPL", field.name));
                        } else {
                            self.error(
                                e.span,
                                format!("`{ns}.{}` must be called with `await` (write `await time.{}(...)`)", field.name, field.name),
                            );
                        }
                        self.check_args_loosely(args);
                        return Type::Void;
                    }
                    self.error(callee.span, m);
                    self.check_args_loosely(args);
                    Type::Any
                }
                None => self.call_method(e, callee, obj, field, args),
            },
            _ => {
                let ct = self.value_with(callee, None);
                if matches!(ct, Type::Any | Type::Callable) {
                    self.check_dyn_args(e, args);
                } else {
                    self.error(callee.span, format!("this expression of type `{}` is not callable", self.fmt_type(&ct)));
                    self.check_args_loosely(args);
                }
                Type::Any
            }
        }
    }

    // ---- structs and the engine binder -----------------------------------------------------

    #[expect(
        clippy::indexing_slicing,
        reason = "positions are bounded by the list `slots` was sized from; `k` is a position in `lay.fields`"
    )]
    /// `Name(args)` for an engine struct: positional in field order and/or keywords.
    pub(super) fn call_struct_ctor(&mut self, e: &Expr, name: &str, args: &[Arg]) -> Type {
        let ty = Type::Struct(name.to_string());
        let Some(lay) = structs::layout_of(self.api, name) else {
            self.error(e.span, format!("unknown struct `{name}`"));
            self.check_args_loosely(args);
            return Type::Any;
        };
        let nf = lay.fields.len();
        let mut slot: Vec<Option<usize>> = vec![None; nf];
        let mut ok = true;
        let mut positional = 0usize;
        for (i, a) in args.iter().enumerate() {
            let field = match &a.name {
                None => {
                    let k = positional;
                    positional = positional.saturating_add(1);
                    if k < nf {
                        Some(k)
                    } else {
                        self.error(a.value.span, format!("too many arguments: `{name}` has {nf} field{}", if nf == 1 { "" } else { "s" }));
                        None
                    }
                }
                Some(kw) => match lay.field(&kw.name) {
                    Some((k, _)) => Some(k),
                    None => {
                        let names: Vec<&str> = lay.fields.iter().map(|x| x.name.as_str()).collect();
                        self.error(kw.span, format!("struct `{name}` has no field `{}` (fields: {})", kw.name, names.join(", ")));
                        None
                    }
                },
            };
            match field {
                Some(k) if slot[k].is_some() => {
                    let at = a.name.as_ref().map_or(a.value.span, |n| n.span);
                    self.error(at, format!("`{}` was given twice", lay.fields[k].name));
                    ok = false;
                }
                Some(k) => slot[k] = Some(i),
                None => ok = false,
            }
        }
        for (i, a) in args.iter().enumerate() {
            let fi = slot.iter().position(|s| *s == Some(i));
            let fty = fi.and_then(|k| Self::field_value_type(&lay.fields[k].kind));
            match (fi, fty) {
                (_, Some(t)) => {
                    let at = self.value_with(&a.value, Some(&t));
                    self.coerce(&a.value, &at, &t);
                }
                (Some(k), None) => {
                    self.value_with(&a.value, None);
                    let f = &lay.fields[k];
                    self.error(
                        a.value.span,
                        format!("field `{}` of `{name}` is an array of {} {} that Buke cannot set yet", f.name, f.count, f.prim),
                    );
                    ok = false;
                }
                (None, None) => {
                    self.value_with(&a.value, None);
                }
            }
        }
        if ok {
            self.ctors.insert(e.id, slot);
        }
        ty
    }

    /// The `(namespace, function)` an engine call's callee refers to.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the other node kinds share one rule")]
    pub(super) fn engine_callee(&self, callee: &Expr) -> Option<(String, String)> {
        match &callee.kind {
            ExprKind::Name(n) => match self.lookup(n)?.kind {
                BKind::EngineFn(a, b) => Some((a, b)),
                _ => None,
            },
            ExprKind::Attr(..) => match self.try_path(callee)? {
                PathRes::Func(a, b) => Some((a, b)),
                PathRes::Namespace(_) | PathRes::Missing(_) => None,
            },
            _ => None,
        }
    }

    /// A struct-type argument (`Transform` in `world.get(e, Transform)`): the struct name.
    pub(super) fn type_arg(&mut self, a: &Arg, q: &str) -> Option<String> {
        if let ExprKind::Name(n) = &a.value.kind
            && let Some(Binding { kind: BKind::StructType(s), .. }) = self.lookup(n)
        {
            self.set_sym(a.value.id, Symbol::StructType(s.clone()));
            return Some(s);
        }
        self.value_with(&a.value, None);
        self.error(a.value.span, format!("`{q}` expects a struct type here (for example `Transform`), not a value"));
        None
    }

    /// `name` must be a component (it has an id) and fit the marshal scratch.
    pub(super) fn check_component(&mut self, span: Span, name: &str, q: &str) -> bool {
        let Some(lay) = structs::layout_of(self.api, name) else {
            self.error(span, format!("unknown struct `{name}`"));
            return false;
        };
        if lay.component.is_none() {
            self.error(span, format!("`{name}` is not a component (it has no component id), so `{q}` cannot use it"));
            return false;
        }
        self.check_scratch(span, name)
    }

    pub(super) fn check_scratch(&mut self, span: Span, name: &str) -> bool {
        match structs::layout_of(self.api, name) {
            Some(l) if l.size > structs::SCRATCH_CAP => {
                self.error(
                    span,
                    format!("struct `{name}` is {} bytes, more than the {} byte marshal scratch", l.size, structs::SCRATCH_CAP),
                );
                false
            }
            _ => true,
        }
    }

    /// The event whose payload is `name` must exist.
    pub(super) fn check_event(&mut self, span: Span, name: &str) -> bool {
        if !self.check_scratch(span, name) {
            return false;
        }
        match structs::event_for_struct(self.api, name) {
            Ok(_) => true,
            Err(m) => {
                self.error(span, m);
                false
            }
        }
    }

    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    /// The high-level `engine.world.*` / `engine.events.*` calls (the binder): struct values
    /// and type names instead of component ids and pointers.
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn call_binder(&mut self, e: &Expr, ns: &str, name: &str, args: &[Arg]) -> Type {
        let q = format!("{ns}.{name}");
        let fallback = match (ns, name) {
            ("engine.world", "get") => Type::Any,
            ("engine.world", "has") => Type::Bool,
            ("engine.world", "query") => Type::List(Box::new(Type::Entity)),
            ("engine.events", "send") => Type::Void,
            _ => Type::Int,
        };
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(e.span, |n| n.span);
            self.error(sp, format!("keyword arguments are not supported for engine function `{q}`"));
        }
        let want = match name {
            "get" | "set" | "insert" | "remove" | "has" => 2,
            "read" => 1,
            _ => 1,
        };
        if args.len() != want {
            let hint = if matches!(name, "get" | "set" | "insert" | "remove" | "has" | "query" | "send" | "count" | "read") {
                " (raw component ids and pointers are not supported; pass the struct type or value)"
            } else {
                ""
            };
            self.error(e.span, format!("`{q}` takes {} but {} {} given{hint}", arity_text(want, want), args.len(), was_were(args.len())));
            self.check_args_loosely(args);
            return fallback;
        }
        let entity_arg = |this: &mut Self, a: &Arg| {
            let t = this.value_with(&a.value, Some(&Type::Entity));
            this.coerce(&a.value, &t, &Type::Entity);
        };
        match (ns, name) {
            ("engine.world", "get") => {
                entity_arg(self, &args[0]);
                match self.type_arg(&args[1], &q) {
                    Some(n) if self.check_component(args[1].value.span, &n, &q) => Type::OptStruct(n),
                    _ => Type::Any,
                }
            }
            ("engine.world", "has" | "remove") => {
                entity_arg(self, &args[0]);
                if let Some(n) = self.type_arg(&args[1], &q) {
                    self.check_component(args[1].value.span, &n, &q);
                }
                if name == "has" { Type::Bool } else { Type::Int }
            }
            ("engine.world", "set" | "insert") => {
                entity_arg(self, &args[0]);
                let t = self.value_with(&args[1].value, None);
                match &t {
                    Type::Struct(n) | Type::OptStruct(n) => {
                        let n = n.clone();
                        self.check_component(args[1].value.span, &n, &q);
                    }
                    Type::Any => {}
                    other => self.error(
                        args[1].value.span,
                        format!("`{q}` expects a component value (for example `Transform(...)`), found `{other}`"),
                    ),
                }
                Type::Int
            }
            ("engine.world", "query") => {
                if let Some(n) = self.type_arg(&args[0], &q) {
                    self.check_component(args[0].value.span, &n, &q);
                }
                Type::List(Box::new(Type::Entity))
            }
            ("engine.events", "send") => {
                let t = self.value_with(&args[0].value, None);
                match &t {
                    Type::Struct(n) => {
                        let n = n.clone();
                        self.check_event(args[0].value.span, &n);
                    }
                    Type::Any => {}
                    other => self.error(
                        args[0].value.span,
                        format!("`{q}` expects an event value (for example `Score(points = 1)`), found `{other}`"),
                    ),
                }
                Type::Void
            }
            ("engine.events", "count") => {
                if let Some(n) = self.type_arg(&args[0], &q) {
                    self.check_event(args[0].value.span, &n);
                }
                Type::Int
            }
            _ => {
                self.check_args_loosely(args);
                self.error(e.span, "`events.read(T)` can only be used as `for ev in events.read(T):`");
                Type::Any
            }
        }
    }

    /// `for ev in events.read(T):` — returns the event payload struct.
    #[expect(clippy::indexing_slicing, reason = "the arity was checked before the arguments are indexed")]
    #[expect(clippy::option_option, reason = "not a read loop, or one with an optional struct name")]
    pub(super) fn events_read_loop(&mut self, iter: &Expr) -> Option<Option<String>> {
        let ExprKind::Call { callee, args } = &iter.kind else { return None };
        let (ns, name) = self.engine_callee(callee)?;
        if (ns.as_str(), name.as_str()) != ("engine.events", "read") {
            return None;
        }
        self.set_sym(callee.id, Symbol::EngineFn { namespace: ns, name });
        if args.len() != 1 || args[0].name.is_some() {
            self.error(iter.span, "`events.read` takes exactly one argument, the event struct (for example `events.read(Score)`)");
            self.check_args_loosely(args);
            return Some(None);
        }
        let Some(n) = self.type_arg(&args[0], "engine.events.read") else { return Some(None) };
        if !self.check_event(args[0].value.span, &n) {
            return Some(None);
        }
        Some(Some(n))
    }

    pub(super) fn arity_error(&mut self, e: &Expr, name: &str, min: usize, max: usize, given: usize) {
        self.error(e.span, format!("`{name}` takes {} but {given} {} given", arity_text(min, max), was_were(given)));
    }

    #[expect(
        clippy::indexing_slicing,
        reason = "function indices are handed out by the checker for this list; positions are bounded by the list `slots` was sized from; the parameter count was checked, or the position comes from the same list"
    )]
    pub(super) fn call_user(&mut self, e: &Expr, idx: usize, args: &[Arg]) -> Type {
        let (name, params, ret) = {
            let f = &self.funcs[idx];
            (f.name.clone(), f.params.clone(), f.ret.clone())
        };
        let n = params.len();
        let min = params.iter().filter(|p| p.default.is_none()).count();
        let mut slots: Vec<Option<usize>> = vec![None; n];
        let mut ok = true;
        let mut positional = 0usize;
        for (i, a) in args.iter().enumerate() {
            match &a.name {
                None => {
                    if positional < n {
                        if slots[positional].is_none() {
                            slots[positional] = Some(i);
                        } else {
                            self.error(a.value.span, format!("`{}` was given twice", params[positional].name));
                            ok = false;
                        }
                    } else {
                        self.error(a.value.span, format!("too many arguments: `{name}` takes {}", arity_text(min, n)));
                        ok = false;
                    }
                    positional = positional.saturating_add(1);
                }
                Some(kw) => match params.iter().position(|p| p.name == kw.name) {
                    None => {
                        self.error(kw.span, format!("`{name}` has no parameter `{}`", kw.name));
                        ok = false;
                    }
                    Some(pi) if slots[pi].is_some() => {
                        self.error(kw.span, format!("`{}` was given twice", kw.name));
                        ok = false;
                    }
                    Some(pi) => slots[pi] = Some(i),
                },
            }
        }
        let mut sources = Vec::with_capacity(n);
        for (pi, p) in params.iter().enumerate() {
            match (&slots[pi], &p.default) {
                (Some(ai), _) => sources.push(ArgSource::Arg(*ai)),
                (None, Some(d)) => sources.push(ArgSource::Default(d.clone())),
                (None, None) => {
                    if ok {
                        self.arity_error(e, &name, min, n, args.len());
                    }
                    ok = false;
                    break;
                }
            }
        }
        for (i, a) in args.iter().enumerate() {
            let pty = slots.iter().position(|s| *s == Some(i)).map(|pi| params[pi].ty.clone());
            let t = self.value_with(&a.value, pty.as_ref());
            if let Some(pt) = pty {
                self.coerce(&a.value, &t, &pt);
            }
        }
        if ok {
            self.calls.insert(e.id, sources);
        }
        ret
    }

    pub(super) fn api_type_in(api: &ApiIndex, t: &ApiType) -> Result<Type, String> {
        Ok(match t {
            ApiType::I32 | ApiType::I64 => Type::Int,
            ApiType::F32 | ApiType::F64 => Type::Float,
            ApiType::Bool => Type::Bool,
            ApiType::Entity => Type::Entity,
            ApiType::Str => Type::Str,
            ApiType::Bytes => Type::Bytes,
            ApiType::Ptr => return Err("`ptr`".into()),
            ApiType::Struct(s) => match api.struct_type(s) {
                Some(desc) => match structs::is_canonical_wire_vec(desc) {
                    Some(2) => Type::Vec2,
                    Some(n) => Type::VecN(n),
                    None => Type::Struct(s.clone()),
                },
                None => return Err(format!("struct `{s}`")),
            },
        })
    }

    #[expect(clippy::indexing_slicing, reason = "indexed in the arm for one result")]
    pub(super) fn call_engine(&mut self, e: &Expr, ns: &str, name: &str, args: &[Arg]) -> Type {
        let Some(f) = self.api.function(ns, name).cloned() else {
            self.error(e.span, format!("unknown engine function `{ns}.{name}`"));
            self.check_args_loosely(args);
            return Type::Any;
        };
        if structs::is_binder(ns, name) {
            return self.call_binder(e, ns, name, args);
        }
        let lsig = structs::logical_provide_sig(self.api, &f);
        let params = lsig.params;
        let q = format!("{ns}.{name}");
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(e.span, |n| n.span);
            self.error(sp, format!("keyword arguments are not supported for engine function `{q}`"));
        }
        if args.len() != params.len() {
            self.error(
                e.span,
                format!("`{q}` takes {} but {} {} given", arity_text(params.len(), params.len()), args.len(), was_were(args.len())),
            );
        }
        let mut unsupported = false;
        for (i, a) in args.iter().enumerate() {
            let pty = params.get(i).map(|p| (p, Self::api_type_in(self.api, &p.ty)));
            match pty {
                Some((p, Err(what))) => {
                    self.value_with(&a.value, None);
                    if !unsupported {
                        self.error(e.span, format!("parameter `{}` of `{q}` has type {what}, which is not supported in B1", p.name));
                        unsupported = true;
                    }
                }
                Some((_, Ok(t))) => {
                    let at = self.value_with(&a.value, Some(&t));
                    self.coerce(&a.value, &at, &t);
                }
                None => {
                    self.value_with(&a.value, None);
                }
            }
        }
        if let Some(out) = lsig.hidden_out {
            return match out {
                structs::OutResultKind::Str => Type::Str,
                structs::OutResultKind::Bytes => Type::Bytes,
                structs::OutResultKind::Struct(s) => Type::Struct(s),
                structs::OutResultKind::Vec(2) => Type::Vec2,
                structs::OutResultKind::Vec(n) => Type::VecN(n),
            };
        }
        match f.results.len() {
            0 => Type::Void,
            1 => match Self::api_type_in(self.api, &f.results[0].ty) {
                Ok(t) => t,
                Err(what) => {
                    self.error(e.span, format!("`{q}` returns {what}, which is not supported in B1"));
                    Type::Any
                }
            },
            _ => {
                self.error(e.span, format!("`{q}` returns several values, which is not supported in B1"));
                Type::Any
            }
        }
    }

    #[expect(clippy::indexing_slicing, reason = "`tys` has one entry per argument and the arity was checked")]
    #[expect(clippy::wildcard_enum_match_arm, reason = "the types not named here share one rule")]
    pub(super) fn call_builtin(&mut self, e: &Expr, b: Builtin, args: &[Arg]) -> Type {
        let name = b.name();
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(e.span, |n| n.span);
            self.error(sp, format!("`{name}` does not take keyword arguments"));
        }
        let want = match b {
            Builtin::Print | Builtin::SpawnTask => None,
            Builtin::Max | Builtin::Min | Builtin::Vec2 => Some(2),
            Builtin::Vec3 => Some(3),
            Builtin::Vec4 => Some(4),
            Builtin::GcCollect => Some(0),
            Builtin::Repr
            | Builtin::Str
            | Builtin::Bytes
            | Builtin::Int
            | Builtin::Float
            | Builtin::Len
            | Builtin::TypeOf
            | Builtin::Abs => Some(1),
        };
        let count_ok = match want {
            Some(n) => args.len() == n,
            None => !args.is_empty(),
        };
        if b == Builtin::SpawnTask {
            if self.is_session {
                self.error(e.span, "`spawn_task` is not supported in the REPL");
                self.check_args_loosely(args);
                return Type::Null;
            }
            self.uses_tasks = true;
            if args.is_empty() {
                self.error(e.span, "`spawn_task` needs at least one argument (the callable)");
                return Type::Null;
            }
            let tys: Vec<Type> = args.iter().map(|a| self.value_with(&a.value, None)).collect();
            if !matches!(tys[0], Type::Any | Type::Callable) {
                self.error(
                    args[0].value.span,
                    format!("`spawn_task` expects a callable (function, closure or bound method), found `{}`", self.fmt_type(&tys[0])),
                );
            }
            for (a, t) in args.iter().zip(&tys).skip(1) {
                self.coerce(&a.value, t, &Type::Any);
            }
            return Type::Null;
        }
        let tys: Vec<Type> = args.iter().map(|a| self.value_with(&a.value, None)).collect();
        if !count_ok {
            match want {
                Some(n) => self.arity_error(e, name, n, n, args.len()),
                None => self.error(e.span, format!("`{name}` needs at least one argument")),
            }
            return match b {
                Builtin::Print | Builtin::GcCollect => Type::Void,
                Builtin::SpawnTask => Type::Null,
                Builtin::Repr | Builtin::Str => Type::Str,
                Builtin::Bytes => Type::Bytes,
                Builtin::Int | Builtin::Len | Builtin::TypeOf => Type::Int,
                Builtin::Float => Type::Float,
                Builtin::Vec2 => Type::Vec2,
                Builtin::Vec3 => Type::VecN(3),
                Builtin::Vec4 => Type::VecN(4),
                Builtin::Max | Builtin::Min | Builtin::Abs => Type::Any,
            };
        }
        let a0 = args.first().map(|a| &a.value);
        match b {
            Builtin::GcCollect => Type::Void,
            Builtin::SpawnTask => Type::Null,
            Builtin::Print => {
                for (a, t) in args.iter().zip(&tys) {
                    // value types print as their text
                    if !t.is_value() {
                        self.coerce(&a.value, t, &Type::Any);
                    }
                }
                Type::Void
            }
            Builtin::Repr | Builtin::Str | Builtin::TypeOf => {
                if let Some(a) = a0
                    && (b == Builtin::TypeOf || !tys[0].is_value())
                {
                    self.coerce(a, &tys[0], &Type::Any);
                }
                if b == Builtin::TypeOf { Type::Int } else { Type::Str }
            }
            Builtin::Int | Builtin::Float => {
                let ok = matches!(tys[0], Type::Int | Type::Float | Type::Bool | Type::Str | Type::Any);
                if !ok && let Some(a) = a0 {
                    self.error(a.span, format!("`{name}` cannot convert a value of type `{}`", tys[0]));
                }
                if b == Builtin::Int { Type::Int } else { Type::Float }
            }
            Builtin::Bytes => {
                if !matches!(tys[0], Type::Int | Type::Str | Type::Any)
                    && let Some(a) = a0
                {
                    self.error(a.span, format!("`bytes` expects an int or str, found `{}`", tys[0]));
                }
                Type::Bytes
            }
            Builtin::Len => {
                let is_script = matches!(tys[0], Type::Class(cid) if self.classes.is_script(cid));
                if !is_script
                    && !matches!(tys[0], Type::Str | Type::Bytes | Type::List(_) | Type::Dict(..) | Type::Any)
                    && let Some(a) = a0
                {
                    self.error(a.span, format!("a value of type `{}` has no length", tys[0]));
                }
                Type::Int
            }
            Builtin::Max | Builtin::Min => {
                let (x, y) = (&tys[0], &tys[1]);
                let numeric_or_any = |t: &Type| t.is_numeric() || *t == Type::Any;
                if !numeric_or_any(x) || !numeric_or_any(y) {
                    self.error(e.span, format!("`{name}` expects two numbers, found `{x}` and `{y}`"));
                    Type::Any
                } else if *x == Type::Any || *y == Type::Any {
                    Type::Any
                } else if *x == Type::Int && *y == Type::Int {
                    Type::Int
                } else {
                    Type::Float
                }
            }
            Builtin::Abs => match &tys[0] {
                Type::Int => Type::Int,
                Type::Float => Type::Float,
                Type::Any => Type::Any,
                other => {
                    self.error(e.span, format!("`abs` expects a number, found `{other}`"));
                    Type::Any
                }
            },
            Builtin::Vec2 | Builtin::Vec3 | Builtin::Vec4 => {
                for (a, t) in args.iter().zip(&tys) {
                    self.coerce(&a.value, t, &Type::Float);
                }
                match b {
                    Builtin::Vec2 => Type::Vec2,
                    Builtin::Vec3 => Type::VecN(3),
                    _ => Type::VecN(4),
                }
            }
        }
    }

    pub(super) fn call_method(&mut self, e: &Expr, callee: &Expr, obj: &Expr, field: &Ident, args: &[Arg]) -> Type {
        let ot = self.value_with(obj, None);
        if let Type::Class(cid) = ot {
            return self.call_class_method(e, callee, cid, field, args);
        }
        if ot == Type::Any {
            if field.name == "sort" {
                self.set_sym(callee.id, Symbol::DynMethod { builtin: Some(Method::ListSort) });
                self.set_ty(callee.id, Type::Any);
                self.check_list_sort_args(e, args);
                if !self.is_session {
                    self.ensure_prelude_func(crate::prelude::PRELUDE_SORT_HELPER);
                }
                return Type::Any;
            }
            let builtin = match field.name.as_str() {
                "push" => Some(Method::ListPush),
                "pop" => Some(Method::ListPop),
                "copy" => Some(Method::ListCopy),
                "is_empty" => Some(Method::IsEmpty),
                "keys" => Some(Method::DictKeys),
                "len" => Some(Method::Len),
                "get" => Some(Method::DictGet),
                "has" => Some(Method::DictHas),
                _ => None,
            };
            self.set_sym(callee.id, Symbol::DynMethod { builtin });
            self.set_ty(callee.id, Type::Any);
            self.check_dyn_args(e, args);
            return Type::Any;
        }
        if matches!(ot, Type::List(_)) && field.name == "sort" {
            self.set_sym(callee.id, Symbol::Method(Method::ListSort));
            self.set_ty(callee.id, ot);
            self.check_list_sort_args(e, args);
            if !self.is_session {
                self.ensure_prelude_func(crate::prelude::PRELUDE_SORT_HELPER);
            }
            return Type::Null;
        }
        self.call_builtin_method(e, callee, &ot, field, args)
    }

    /// Validates `items.sort()` / `items.sort(key_fn)` / `items.sort(key = key_fn)`.
    fn check_list_sort_args(&mut self, e: &Expr, args: &[Arg]) {
        let params = [ParamInfo { name: "key".into(), ty: Type::Any, default: Some(ConstValue::Null), span: e.span }];
        self.check_param_list(e, "sort", &params, args);
    }

    /// Validates keyword calls to unshadowed REPL prelude `sorted(items, key = ...)`.
    fn check_sorted_kw_call(&mut self, e: &Expr, args: &[Arg]) -> Type {
        let params = [
            ParamInfo { name: "items".into(), ty: Type::Any, default: None, span: e.span },
            ParamInfo { name: "key".into(), ty: Type::Any, default: Some(ConstValue::Null), span: e.span },
        ];
        self.check_param_list(e, "sorted", &params, args);
        Type::Any
    }

    pub(super) fn call_builtin_method(&mut self, e: &Expr, callee: &Expr, ot: &Type, field: &Ident, args: &[Arg]) -> Type {
        let name = field.name.as_str();
        if let Some(a) = args.iter().find(|a| a.name.is_some()) {
            let sp = a.name.as_ref().map_or(e.span, |n| n.span);
            self.error(sp, format!("method `{name}` does not take keyword arguments"));
        }
        // (kind, parameter types, min args, result type)
        let spec: Option<(Method, Vec<Type>, usize, Type)> = match (ot, name) {
            (Type::List(t), "push") => Some((Method::ListPush, vec![(**t).clone()], 1, Type::Void)),
            (Type::List(t), "pop") => Some((Method::ListPop, vec![Type::Int], 0, (**t).clone())),
            (Type::List(t), "remove") => Some((Method::ListRemove, vec![(**t).clone()], 1, Type::Void)),
            (Type::List(_), "len") => Some((Method::ListLen, vec![], 0, Type::Int)),
            (Type::List(_), "copy") => Some((Method::ListCopy, vec![], 0, ot.clone())),
            (Type::List(_) | Type::Dict(..) | Type::Str | Type::Bytes, "is_empty") => Some((Method::IsEmpty, vec![], 0, Type::Bool)),
            (Type::Dict(k, _), "keys") => Some((Method::DictKeys, vec![], 0, Type::List(k.clone()))),
            (Type::Dict(k, v), "get") => Some((Method::DictGet, vec![(**k).clone(), (**v).clone()], 1, (**v).clone())),
            (Type::Dict(k, _), "has") => Some((Method::DictHas, vec![(**k).clone()], 1, Type::Bool)),
            (Type::Dict(k, _), "remove") => Some((Method::DictRemove, vec![(**k).clone()], 1, Type::Bool)),
            (Type::Dict(..), "len") => Some((Method::DictLen, vec![], 0, Type::Int)),
            (Type::Str, "len") => Some((Method::StrLen, vec![], 0, Type::Int)),
            (Type::Bytes, "len") => Some((Method::Len, vec![], 0, Type::Int)),
            (Type::Vec2, "length") => Some((Method::Vec2Length, vec![], 0, Type::Float)),
            (Type::Vec2, "normalized") => Some((Method::Vec2Normalized, vec![], 0, Type::Vec2)),
            (Type::Vec2, "dot") => Some((Method::Vec2Dot, vec![Type::Vec2], 1, Type::Float)),
            (Type::Any, "push") => Some((Method::ListPush, vec![Type::Any], 1, Type::Void)),
            (Type::Any, "pop") => Some((Method::ListPop, vec![Type::Int], 0, Type::Any)),
            (Type::Any, "copy") => Some((Method::ListCopy, vec![], 0, Type::Any)),
            (Type::Any, "is_empty") => Some((Method::IsEmpty, vec![], 0, Type::Bool)),
            (Type::Any, "keys") => Some((Method::DictKeys, vec![], 0, Type::List(Box::new(Type::Any)))),
            (Type::Any, "len") => Some((Method::Len, vec![], 0, Type::Int)),
            (Type::Any, "get") => Some((Method::DictGet, vec![Type::Any, Type::Any], 1, Type::Any)),
            (Type::Any, "has") => Some((Method::DictHas, vec![Type::Any], 1, Type::Bool)),
            _ => None,
        };
        let Some((kind, params, min, result)) = spec else {
            self.error(field.span, format!("type `{}` has no method `{name}`", self.fmt_type(ot)));
            self.check_args_loosely(args);
            return Type::Any;
        };
        self.set_sym(callee.id, Symbol::Method(kind));
        self.set_ty(callee.id, ot.clone());
        if args.len() < min || args.len() > params.len() {
            self.error(
                e.span,
                format!("method `{name}` takes {} but {} {} given", arity_text(min, params.len()), args.len(), was_were(args.len())),
            );
        }
        for (i, a) in args.iter().enumerate() {
            let pt = params.get(i);
            let t = self.value_with(&a.value, pt);
            match pt {
                Some(pt) => {
                    self.coerce(&a.value, &t, pt);
                }
                None => {
                    self.coerce(&a.value, &t, &Type::Any);
                }
            }
        }
        // `dict.get(k)` with the default left out may give null.
        if kind == Method::DictGet && args.len() == 1 {
            return Type::Any;
        }
        result
    }
}
