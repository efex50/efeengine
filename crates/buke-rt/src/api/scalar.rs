//! Scalar conversion, boxing, type inspection, traps and GC request host functions.

use efevm::{ApiType as T, HostOk, HostRegistry, RegistryError, Trap};

use crate::host::{BukeHost, any, bits, boolean, call, reg};

pub(super) fn register_scalars<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    any(r, "box_i64", "Box an `i64` as an Any: a small int when it fits in 48 bits, else a heap cell.", &[("v", T::I64)], |h, a| {
        h.box_i64(a.i64(0)?)
    })?;
    any(r, "unbox_i64", "The `i64` of an int (small or big); a bool gives 0 or 1; anything else traps.", &[("a", T::I64)], |h, a| {
        Ok(h.unbox_i64(bits(a, 0)?)? as u64)
    })?;
    any(r, "box_entity", "Box an entity handle as an Any (a heap cell).", &[("e", T::Entity)], |h, a| h.box_entity(a.entity(0)?))?;
    reg(
        r,
        "unbox_entity",
        "The entity handle of an entity Any; traps if it is not one.",
        &[("a", T::I64)],
        &[("e", T::Entity)],
        |c, a, res| {
            let (v, ok) = call(c, |h| h.unbox_entity(bits(a, 0)?))?;
            res.set_entity(0, v)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "to_f64",
        "A float Any, or an int Any converted, as an `f64`; anything else traps.",
        &[("a", T::I64)],
        &[("x", T::F64)],
        |c, a, res| {
            let (v, ok) = call(c, |h| h.to_f64(bits(a, 0)?))?;
            res.set_f64(0, v)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "type_of",
        "The type code of `a`: 0 null, 1 bool, 2 int, 3 float, 4 str, 5 bytes, 6 list, 7 dict, 8 entity, 9 symbol, 10 func, 11 weak (a dead weak reads as null), 12 value, 13 instance, 14 cell.",
        &[("a", T::I64)],
        &[("code", T::I32)],
        |c, a, res| {
            let (v, ok) = call(c, |h| h.type_of(bits(a, 0)?))?;
            res.set_i32(0, v)?;
            Ok(ok)
        },
    )?;
    boolean(
        r,
        "truthy",
        "Python truthiness of `a`: null, false, 0, 0.0, empty str, bytes, list and dict are false.",
        &[("a", T::I64)],
        |h, a| h.truthy(bits(a, 0)?),
    )
}

pub(super) fn register_misc<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    any(
        r,
        "int_of",
        "`int(a)`: an int stays, a float truncates toward zero, a bool is 0 or 1, a string is parsed; anything else, a bad string or an out-of-range float traps.",
        &[("a", T::I64)],
        |h, a| h.convert_int(bits(a, 0)?),
    )?;
    any(
        r,
        "float_of",
        "`float(a)`: a float stays, an int or bool converts, a string is parsed; anything else or a bad string traps.",
        &[("a", T::I64)],
        |h, a| h.convert_float(bits(a, 0)?),
    )?;
    reg(
        r,
        "trap",
        "Trap with a fixed message for a failure of generated code (code 1 not callable, 2 wrong number of arguments, 3 string too long for the engine bridge, 4 expected a bool, 5 undefined name; other codes give a generic message).",
        &[("code", T::I32)],
        &[],
        |_c, a, _res| Err(Trap::Host(buke::abi::trap_message(a.i32(0)?))),
    )?;
    reg(
        r,
        "gc_collect",
        "Ask for a garbage collection now (the call suspends and the engine collects). Only for game modules and the REPL; a mod traps.",
        &[],
        &[],
        |c, _a, _res| {
            let h = c.host();
            if !h.allow_gc_collect() {
                return Err(Trap::Host("buke: gc_collect is not available to mods".into()));
            }
            h.buke_heap()?.request_gc();
            Ok(HostOk::Yield)
        },
    )
}
