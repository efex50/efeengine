//! Standalone file-module compilation (`$main: () -> i32`) and entry validation (design §7.1).
//!
//! Emits the `$main` entry wrapper directly after codegen so `Body` and `LinkPlan` stay unchanged.

use std::collections::HashMap;

use efevm::{Export, ExportKind, FuncType, Function, FunctionBuilder, Names, Op, ValType};

use crate::abi::{self, RootMaps};
use crate::ast::CompiledSystemKind;
use crate::check::{Checked, ConstValue, Type};
use crate::codegen::Shared;
use crate::diag::{BukeError, Diagnostic, Span, internal_error};

/// Checks standalone-only restrictions on the checked program before codegen.
pub(crate) fn validate(src: &str, ck: &Checked, mod_id: Option<&str>) -> Result<(), BukeError> {
    let mut diags = Vec::new();
    if mod_id.is_some() {
        diags.push(Diagnostic::error(Span::default(), "standalone mode cannot be combined with a mod id"));
    }
    for s in &ck.program.systems {
        diags.push(Diagnostic::error(
            s.span,
            format!(
                "`@{}` system `{}` is an engine entry point and is not available in standalone mode",
                s.side.decorator_name(),
                s.export
            ),
        ));
    }
    for s in &ck.program.scripts {
        if !ck.program.systems.iter().any(|sys| sys.kind == CompiledSystemKind::Entity && sys.export == s.class) {
            diags.push(Diagnostic::error(s.span, format!("`@script` class `{}` is not available in standalone mode", s.class)));
        }
    }
    if let Some(fi) = ck.func_by_name("frame")
        && !ck.program.systems.iter().any(|sys| sys.kind == CompiledSystemKind::Frame && sys.export == "frame")
        && let Some(f) = ck.funcs.get(fi)
    {
        diags.push(Diagnostic::error(f.span, "`frame` is an engine entry point and is not available in standalone mode"));
    }
    if let Some(mi) = ck.func_by_name("main")
        && let Some(f) = ck.funcs.get(mi)
    {
        for p in &f.params {
            if p.default.is_none() {
                diags.push(Diagnostic::error(p.span, format!("`main` parameter `{}` must not be required in standalone mode", p.name)));
            }
        }
        if f.ret_declared && !matches!(f.ret, Type::Int | Type::Any | Type::Null | Type::Void) {
            diags.push(Diagnostic::error(f.span, format!("`main` must return `int`, `Any`, or nothing, found `{}`", f.ret)));
        }
    }
    if diags.is_empty() { Ok(()) } else { Err(BukeError::compile(src, diags)) }
}

/// Reserved import keys and interned default strings prepared before finalizing imports and data.
pub(crate) struct MainPlan {
    user_main: Option<usize>,
    defaults: Vec<DefaultArg>,
    key_type_of: Option<u32>,
    key_unbox_i64: Option<u32>,
    key_box_i64: Option<u32>,
    key_str_lit: Option<u32>,
    key_trap: Option<u32>,
}

enum DefaultArg {
    Null,
    Bool(bool),
    Float(f64),
    IntInline(u64),
    IntBig(i64),
    Str { offset: u64, len: u32 },
}

/// Registers any `buke.*` imports and string literals needed by `$main` before `imports.order()`
/// and the data segment are finalized.
pub(crate) fn prepare_imports(sh: &mut Shared<'_>, ck: &Checked) -> Result<MainPlan, Diagnostic> {
    let Some(mi) = ck.func_by_name("main") else {
        return Ok(MainPlan {
            user_main: None,
            defaults: Vec::new(),
            key_type_of: None,
            key_unbox_i64: None,
            key_box_i64: None,
            key_str_lit: None,
            key_trap: None,
        });
    };
    let Some(f) = ck.funcs.get(mi) else {
        return Err(Diagnostic::error(Span::default(), "internal compiler error: missing main function info"));
    };
    let mut defaults = Vec::with_capacity(f.params.len());
    let mut need_box = false;
    let mut need_str = false;
    for p in &f.params {
        let Some(def) = &p.default else {
            return Err(Diagnostic::error(p.span, format!("`main` parameter `{}` must not be required in standalone mode", p.name)));
        };
        let arg = match def {
            ConstValue::Null => DefaultArg::Null,
            ConstValue::Bool(b) => DefaultArg::Bool(*b),
            ConstValue::Float(x) => DefaultArg::Float(*x),
            ConstValue::Int(i) => match abi::box_int48(*i) {
                Some(bits) => DefaultArg::IntInline(bits),
                None => {
                    need_box = true;
                    DefaultArg::IntBig(*i)
                }
            },
            ConstValue::Str(s) => {
                need_str = true;
                let (offset, len) = sh.pool.intern(s);
                DefaultArg::Str { offset, len }
            }
        };
        defaults.push(arg);
    }
    let key_type_of = Some(sh.imports.buke_key("type_of", f.span)?);
    let key_unbox_i64 = Some(sh.imports.buke_key("unbox_i64", f.span)?);
    let key_trap = Some(sh.imports.buke_key("trap", f.span)?);
    let key_box_i64 = if need_box { Some(sh.imports.buke_key("box_i64", f.span)?) } else { None };
    let key_str_lit = if need_str { Some(sh.imports.buke_key("str_lit", f.span)?) } else { None };
    Ok(MainPlan { user_main: Some(mi), defaults, key_type_of, key_unbox_i64, key_box_i64, key_str_lit, key_trap })
}

fn import_index(final_of: &HashMap<u32, u32>, key: Option<u32>, name: &str) -> Result<u32, String> {
    let k = key.ok_or_else(|| format!("missing import key for buke.{name}"))?;
    final_of.get(&k).copied().ok_or_else(|| format!("missing final import index for buke.{name}"))
}

/// Module buffers updated by [`append_main`].
pub(crate) struct MainOut<'a> {
    pub functions: &'a mut Vec<Function>,
    pub exports: &'a mut Vec<Export>,
    pub roots: &'a mut RootMaps,
    pub names: &'a mut Names,
}

/// Appends `$main: () -> i32` to `out.functions`, exports it, names it, and records its GC root sites.
pub(crate) fn append_main(
    src: &str,
    sh: &mut Shared<'_>,
    final_of: &HashMap<u32, u32>,
    nimp: u32,
    init_pos: u32,
    plan: &MainPlan,
    out: MainOut<'_>,
) -> Result<(), BukeError> {
    let MainOut { functions, exports, roots, names } = out;
    let findex = nimp.saturating_add(crate::num::u32_of(functions.len()));
    let ty_idx = sh.types.add(FuncType::new([], [ValType::I32]));
    let n_defaults = plan.defaults.len();
    let any_count = 1usize.saturating_add(n_defaults);
    let raw_count = 4usize;
    let win_size = n_defaults.max(2);
    let total_regs = any_count.saturating_add(raw_count).saturating_add(win_size);
    let Ok(nregs) = u16::try_from(total_regs) else {
        return Err(internal_error(src, "`$main` needs too many registers"));
    };
    let Ok(any_end) = u16::try_from(any_count) else {
        return Err(internal_error(src, "`$main` has too many default arguments"));
    };
    let res_reg = 0u16;
    let raw0 = any_end;
    let raw1 = any_end.saturating_add(1);
    let raw2 = any_end.saturating_add(2);
    let win_base = any_end.saturating_add(4);
    let any_regs: Vec<u16> = (0..any_end).collect();
    let mut any_plus_win = any_regs.clone();
    any_plus_win.push(win_base);

    let mut b = FunctionBuilder::new(nregs);
    // Keep every root-capable register initialized before the first call site.
    for &r in &any_regs {
        b.const_i64(r, abi::NULL.cast_signed());
    }

    // Run module initialization (globals, top-level statements, optional user `init()`) exactly once.
    b.call(nimp.saturating_add(init_pos), win_base);
    roots.sites.insert((findex, b.len()), any_regs.clone());

    match plan.user_main {
        None => {
            b.const_i32(raw0, 0);
            b.ret(raw0);
        }
        Some(mi) => {
            let fn_type_of = import_index(final_of, plan.key_type_of, "type_of").map_err(|e| internal_error(src, e))?;
            let fn_unbox_i64 = import_index(final_of, plan.key_unbox_i64, "unbox_i64").map_err(|e| internal_error(src, e))?;
            let fn_trap = import_index(final_of, plan.key_trap, "trap").map_err(|e| internal_error(src, e))?;

            for (k, def) in plan.defaults.iter().enumerate() {
                let dst = crate::num::u16_of(k.saturating_add(1));
                match def {
                    DefaultArg::Null => b.const_i64(dst, abi::NULL.cast_signed()),
                    DefaultArg::Bool(v) => b.const_i64(dst, abi::box_bool(*v).cast_signed()),
                    DefaultArg::Float(x) => b.const_i64(dst, abi::box_f64(*x).cast_signed()),
                    DefaultArg::IntInline(bits) => b.const_i64(dst, bits.cast_signed()),
                    DefaultArg::IntBig(i) => {
                        let fn_box = import_index(final_of, plan.key_box_i64, "box_i64").map_err(|e| internal_error(src, e))?;
                        b.const_i64(win_base, *i);
                        b.call(fn_box, win_base);
                        roots.sites.insert((findex, b.len()), any_plus_win.clone());
                        b.mov(dst, win_base);
                    }
                    DefaultArg::Str { offset, len } => {
                        let fn_str = import_index(final_of, plan.key_str_lit, "str_lit").map_err(|e| internal_error(src, e))?;
                        b.const_i64(win_base, offset.cast_signed());
                        b.const_i64(win_base.saturating_add(1), i64::from(*len));
                        b.call(fn_str, win_base);
                        roots.sites.insert((findex, b.len()), any_plus_win.clone());
                        b.mov(dst, win_base);
                    }
                }
            }

            // `LinkPlan::for_file` places user function `mi` at defined position `mi`.
            for k in 0..n_defaults {
                let src_reg = crate::num::u16_of(k.saturating_add(1));
                let dst_reg = win_base.saturating_add(crate::num::u16_of(k));
                b.mov(dst_reg, src_reg);
            }
            b.call(nimp.saturating_add(crate::num::u32_of(mi)), win_base);
            roots.sites.insert((findex, b.len()), any_plus_win);
            b.mov(res_reg, win_base);

            let ret_zero = b.new_label();
            let bad_result = b.new_label();

            // `null` (or falling off the end of an untyped `main`) exits with 0.
            b.const_i64(raw0, abi::NULL.cast_signed());
            b.op3(Op::I64Eq, raw1, res_reg, raw0);
            b.br_if(raw1, ret_zero);

            // Reject bool and every non-int value before calling `unbox_i64` (which accepts bool).
            b.mov(win_base, res_reg);
            b.call(fn_type_of, win_base);
            roots.sites.insert((findex, b.len()), any_regs.clone());
            b.const_i32(raw0, abi::T_INT);
            b.op3(Op::I32Ne, raw1, win_base, raw0);
            b.br_if(raw1, bad_result);

            b.mov(win_base, res_reg);
            b.call(fn_unbox_i64, win_base);
            roots.sites.insert((findex, b.len()), any_regs.clone());
            b.mov(raw0, win_base);

            b.const_i64(raw1, i64::from(i32::MIN));
            b.op3(Op::I64LtS, raw2, raw0, raw1);
            b.br_if(raw2, bad_result);
            b.const_i64(raw1, i64::from(i32::MAX));
            b.op3(Op::I64GtS, raw2, raw0, raw1);
            b.br_if(raw2, bad_result);

            b.op2(Op::I32WrapI64, raw0, raw0);
            b.ret(raw0);

            b.bind(ret_zero);
            b.const_i32(raw0, 0);
            b.ret(raw0);

            b.bind(bad_result);
            b.const_i32(win_base, abi::TRAP_MAIN_RESULT);
            b.call(fn_trap, win_base);
            roots.sites.insert((findex, b.len()), any_regs);
            b.unreachable();
        }
    }

    let (func, _lines) = b.finish(ty_idx).map_err(|e| internal_error(src, format!("`$main` build error: {e}")))?;
    functions.push(func);
    exports.push(Export { name: "$main".into(), kind: ExportKind::Func(findex) });
    names.funcs.push((findex, "$main".into()));
    Ok(())
}
