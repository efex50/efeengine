//! Class instance, cell, closure and dynamic call resolver host functions (§4.3, §5.1, §5.2).

use buke::metadata::{ClassId, SymbolId, TargetId};
use efevm::{ApiType as T, HostRegistry, RegistryError, Trap};

use crate::host::{BukeHost, any, bits, call, reg, unit};

fn u32_arg(raw: i32, what: &str) -> Result<u32, Trap> {
    u32::try_from(raw).map_err(|_| Trap::Host(format!("buke: invalid {what} {raw}")))
}

fn u16_arg(raw: i32, what: &str) -> Result<u16, Trap> {
    u16::try_from(raw).map_err(|_| Trap::Host(format!("buke: invalid {what} {raw}")))
}

pub(super) fn register<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    reg(
        r,
        "new_obj",
        "Allocate null-initialized storage for a validated plain or @script class.",
        &[("class", T::I32)],
        &[("obj", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let cid = ClassId(u32_arg(a.i32(0)?, "class")?);
            let (v, ok) = call(c, |h| h.new_obj(cid, meta.as_ref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "get_slot",
        "Read field `slot` of a class or @script instance.",
        &[("obj", T::I64), ("slot", T::I32)],
        &[("value", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let slot = u32_arg(a.i32(1)?, "field slot")?;
            let (v, ok) = call(c, |h| h.get_slot(obj, slot, meta.as_ref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "set_slot",
        "Validate `slot` and `value`'s runtime type, then store into the instance field.",
        &[("obj", T::I64), ("slot", T::I32), ("value", T::I64)],
        &[],
        |c, a, _res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let slot = u32_arg(a.i32(1)?, "field slot")?;
            let val = bits(a, 2)?;
            Ok(call(c, |h| h.set_slot(obj, slot, val, meta.as_ref()))?.1)
        },
    )?;
    reg(
        r,
        "set_attr",
        "Dynamic write to a declared field named by interned `symbol` on a class or @script instance.",
        &[("obj", T::I64), ("symbol", T::I32), ("value", T::I64)],
        &[],
        |c, a, _res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let sym = SymbolId(u32_arg(a.i32(1)?, "symbol")?);
            let val = bits(a, 2)?;
            Ok(call(c, |h| h.set_attr(obj, sym, val, meta.as_ref()))?.1)
        },
    )?;
    reg(
        r,
        "is_instance",
        "True if `obj` is an instance of `class` or a subclass (bounded ancestry walk).",
        &[("obj", T::I64), ("class", T::I32)],
        &[("value", T::Bool)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let cid = ClassId(u32_arg(a.i32(1)?, "class")?);
            let (v, ok) = call(c, |h| h.is_instance(obj, cid, meta.as_ref()))?;
            res.set_bool(0, v)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "is_type",
        "Built-in, class ancestry or exact value layout type test (`buke::abi::TY_*`).",
        &[("value", T::I64), ("kind", T::I32), ("id", T::I32)],
        &[("result", T::Bool)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let val = bits(a, 0)?;
            let kind = a.i32(1)?;
            let id = a.i32(2)?;
            let (v, ok) = call(c, |h| h.is_type(val, kind, id, meta.as_ref()))?;
            res.set_bool(0, v)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "resolve_method",
        "Resolve virtual method `slot` on an instance to its validated dynamic call target ID.",
        &[("obj", T::I64), ("slot", T::I32)],
        &[("target", T::I32)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let slot = u32_arg(a.i32(1)?, "method slot")?;
            let (target, ok) = call(c, |h| h.resolve_method(obj, slot, meta.as_ref()))?;
            res.set_i32(0, target)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "bind_method",
        "Resolve method `symbol` on an instance and allocate a bound method retaining a strong handle to it.",
        &[("obj", T::I64), ("symbol", T::I32)],
        &[("callable", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let obj = bits(a, 0)?;
            let sym = SymbolId(u32_arg(a.i32(1)?, "symbol")?);
            let (v, ok) = call(c, |h| h.bind_method(obj, sym, meta.as_ref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    any(r, "cell_new", "Allocate a mutable lexical capture cell holding `initial`.", &[("initial", T::I64)], |h, a| {
        h.cell_new(bits(a, 0)?)
    })?;
    any(r, "cell_get", "Read the current value inside a capture cell.", &[("cell", T::I64)], |h, a| h.cell_get(bits(a, 0)?))?;
    unit(r, "cell_set", "Write `value` into a mutable capture cell.", &[("cell", T::I64), ("value", T::I64)], |h, a| {
        h.cell_set(bits(a, 0)?, bits(a, 1)?)
    })?;
    reg(
        r,
        "closure_new",
        "Allocate a null-filled closure for validated closure `target` with exact capture `count`.",
        &[("target", T::I32), ("count", T::I32)],
        &[("closure", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let target = TargetId(u32_arg(a.i32(0)?, "call target")?);
            let count = u32_arg(a.i32(1)?, "capture count")?;
            let (v, ok) = call(c, |h| h.closure_new(target, count, meta.as_ref()))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    unit(
        r,
        "closure_set",
        "Store `value` into capture slot `index` of a closure.",
        &[("closure", T::I64), ("index", T::I32), ("value", T::I64)],
        |h, a| h.closure_set(bits(a, 0)?, u32_arg(a.i32(1)?, "capture index")?, bits(a, 2)?),
    )?;
    any(r, "closure_get", "Read capture slot `index` of a closure.", &[("closure", T::I64), ("index", T::I32)], |h, a| {
        h.closure_get(bits(a, 0)?, u32_arg(a.i32(1)?, "capture index")?)
    })?;
    reg(
        r,
        "resolve_call",
        "Validate a dynamic callable and `argc`, returning `(target, context_root)` without invoking VM code.",
        &[("callable", T::I64), ("argc", T::I32)],
        &[("target", T::I32), ("context", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let callable = bits(a, 0)?;
            let argc = u16_arg(a.i32(1)?, "argument count")?;
            let ((target, ctx), ok) = call(c, |h| h.resolve_call(callable, argc, meta.as_ref()))?;
            res.set_i32(0, target)?;
            res.set_i64(1, ctx as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "resolve_attr_call",
        "Validate a method or callable-field call on `receiver` and return `(target, context_root)` without invoking VM code.",
        &[("receiver", T::I64), ("symbol", T::I32), ("argc", T::I32)],
        &[("target", T::I32), ("context", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let receiver = bits(a, 0)?;
            let sym = SymbolId(u32_arg(a.i32(1)?, "symbol")?);
            let argc = u16_arg(a.i32(2)?, "argument count")?;
            let ((target, ctx), ok) = call(c, |h| h.resolve_attr_call(receiver, sym, argc, meta.as_ref()))?;
            res.set_i32(0, target)?;
            res.set_i64(1, ctx as i64)?;
            Ok(ok)
        },
    )
}
