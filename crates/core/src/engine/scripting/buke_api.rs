//! The `buke.*` host functions (owner `engine`, version 1): the runtime half of the Buke
//! language. Every value is an `Any`, an `i64` holding a NaN-box (`buke::abi`); objects live in the
//! calling module's [`BukeHeap`], reached through `ScriptHost::current`.
//!
//! The lowered signatures are `buke::abi::HOST_FUNCS` (a unit test checks this table against it).
//! Failures are `Trap::Host("buke: ...")`; guest input never panics the host. Functions that
//! allocate may answer `HostOk::Yield` when the heap is over its soft threshold: `drive` then
//! collects (see `buke_rt`) and resumes the same fiber.

use efevm::{ApiType as T, Args, Caller, HostFn, HostOk, HostRegistry, RegistryError, Results, Trap};

use super::ScriptHost;
use super::api_engine::OWNER;
use super::buke_rt::BukeHeap;

const NS: &str = "buke";

type R<T> = Result<T, Trap>;

/// Runs `f` on the running module's heap; charges the O(n) work it did and asks for a
/// collection (`Yield`) when an allocation left the heap over its soft threshold.
fn call<X>(c: &mut Caller<'_, ScriptHost>, f: impl FnOnce(&mut BukeHeap) -> R<X>) -> R<(X, HostOk)> {
    let h = c.host().buke_heap()?;
    let r = f(h);
    let charge = h.take_charge();
    let ok = if h.gc_pending() { HostOk::Yield } else { HostOk::Continue };
    c.charge(charge);
    r.map(|x| (x, ok))
}

fn bits(a: &Args<'_>, i: usize) -> R<u64> {
    a.i64(i).map(|v| v as u64)
}

type Params<'a> = &'a [(&'a str, T)];

fn reg<F>(
    r: &mut HostRegistry<ScriptHost>,
    name: &str,
    doc: &str,
    params: Params<'_>,
    results: Params<'_>,
    f: F,
) -> Result<(), RegistryError>
where
    F: Fn(&mut Caller<'_, ScriptHost>, &Args<'_>, &mut Results<'_>) -> R<HostOk> + Send + Sync + 'static,
{
    let mut d = HostFn::new(NS, name).doc(doc);
    for (n, t) in params {
        d = d.param(*n, t.clone());
    }
    for (n, t) in results {
        d = d.result(*n, t.clone());
    }
    r.register(d, f)
}

/// A function with one `Any`/`i64` result computed from the heap and the arguments.
fn any<F>(r: &mut HostRegistry<ScriptHost>, name: &str, doc: &str, params: Params<'_>, f: F) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<u64> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[("value", T::I64)], move |c, a, res| {
        let (v, ok) = call(c, |h| f(h, a))?;
        res.set_i64(0, v as i64)?;
        Ok(ok)
    })
}

/// A function without results.
fn unit<F>(r: &mut HostRegistry<ScriptHost>, name: &str, doc: &str, params: Params<'_>, f: F) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<()> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[], move |c, a, _res| Ok(call(c, |h| f(h, a))?.1))
}

/// A function with one `bool` result.
fn boolean<F>(r: &mut HostRegistry<ScriptHost>, name: &str, doc: &str, params: Params<'_>, f: F) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<bool> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[("value", T::Bool)], move |c, a, res| {
        let (v, ok) = call(c, |h| f(h, a))?;
        res.set_bool(0, v)?;
        Ok(ok)
    })
}

pub(crate) fn register_buke_api(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    r.define_namespace(
        NS,
        1,
        OWNER,
        "Runtime of the Buke language. Every value is an `Any`: an `i64` holding a NaN-box (floats are their own bits; null, bool, small int, symbol and function reference are tagged; strings, bytes, lists, dicts, entities and big ints are generational handles into the calling module's own heap). A stale or forged handle, a wrong type, an out of range index, integer overflow, division by zero or a heap quota trap with a `buke: ...` message, never a crash. The namespace needs no permission: it touches only the caller's own heap, which has quotas. Allocating functions may suspend the call so the heap can be collected; the program does not notice.",
    )?;
    scalars(r)?;
    strings(r)?;
    operators(r)?;
    containers(r)?;
    lists(r)?;
    dicts(r)?;
    misc(r)
}

fn scalars(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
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
        "The type code of `a`: 0 null, 1 bool, 2 int, 3 float, 4 str, 5 bytes, 6 list, 7 dict, 8 entity, 9 symbol, 10 func, 11 weak (a dead weak reads as null).",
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

fn strings(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    reg(
        r,
        "str_lit",
        "A new string from the UTF-8 text at `s` in guest memory (at most the module's string quota).",
        &[("s", T::Str)],
        &[("value", T::I64)],
        |c, a, res| {
            let sl = a.str(0)?;
            let max = c.host().buke_heap()?.quota().max_string_bytes as u64;
            if sl.len > max {
                return Err(Trap::Host("buke: string too long".into()));
            }
            let text = c.read_str(sl)?;
            let (v, ok) = call(c, |h| h.alloc_str(&text))?;
            res.set_i64(0, v as i64)?;
            Ok(ok)
        },
    )?;
    any(r, "str_concat", "`a + b` of two strings.", &[("a", T::I64), ("b", T::I64)], |h, a| h.str_concat(bits(a, 0)?, bits(a, 1)?))?;
    any(
        r,
        "str_format",
        "Format `a` according to the strict f-string format spec `spec` (`[[fill]align][0][width][.precision][type]`, width/precision <= 1000).",
        &[("a", T::I64), ("spec", T::I64)],
        |h, a| h.str_format(bits(a, 0)?, bits(a, 1)?),
    )?;
    any(r, "str_len", "Length of a string in characters.", &[("s", T::I64)], |h, a| Ok(h.str_len(bits(a, 0)?)? as u64))?;
    any(
        r,
        "str_slice",
        "`s[start:end]` by character index, with Python clamping and negative indices.",
        &[("s", T::I64), ("start", T::I64), ("end", T::I64)],
        |h, a| h.str_slice(bits(a, 0)?, a.i64(1)?, a.i64(2)?),
    )?;
    reg(
        r,
        "str_export",
        "Write the first `min(len, cap)` UTF-8 bytes of string `s` at `dst` and return the string's full byte length.",
        &[("s", T::I64), ("dst", T::Ptr), ("cap", T::I64)],
        &[("len", T::I64)],
        |c, a, res| {
            let (dst, cap) = (a.ptr(1)?, a.i64(2)?);
            let ((bytes, full), ok) = call(c, |h| h.str_export_bytes(bits(a, 0)?, cap))?;
            c.write_bytes(dst, &bytes)?;
            c.charge((bytes.len() / 64) as u64);
            res.set_i64(0, full)?;
            Ok(ok)
        },
    )?;
    any(r, "to_str", "`str(a)`: a string is itself, anything else its text.", &[("a", T::I64)], |h, a| h.to_str(bits(a, 0)?))?;
    any(r, "repr", "`repr(a)`: strings quoted, lists and dicts recursive (a cycle prints as `[...]`).", &[("a", T::I64)], |h, a| {
        h.repr_obj(bits(a, 0)?)
    })?;
    unit(
        r,
        "print",
        "Append `str(a)` and a newline to the module's output (the engine log, or the REPL's output; capped).",
        &[("a", T::I64)],
        |h, a| h.print(bits(a, 0)?),
    )
}

fn operators(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    boolean(
        r,
        "eq",
        "Value equality: `1 == 1.0`, strings by content, lists and dicts deeply.",
        &[("a", T::I64), ("b", T::I64)],
        |h, a| h.eq(bits(a, 0)?, bits(a, 1)?),
    )?;
    reg(
        r,
        "binop",
        "`a <op> b` for op 0 add, 1 sub, 2 mul, 3 div (int/int gives a float), 4 floordiv, 5 mod, 6 pow, 7 eq, 8 ne, 9 lt, 10 le, 11 gt, 12 ge, 13 in. Status 0 means the value is the result; other statuses are reserved for user-defined operators. Integer overflow beyond i64 and division by zero trap.",
        &[("op", T::I32), ("a", T::I64), ("b", T::I64)],
        &[("status", T::I32), ("value", T::I64)],
        |c, a, res| {
            let op = a.i32(0)?;
            let (v, ok) = call(c, |h| h.binop(op, bits(a, 1)?, bits(a, 2)?))?;
            res.set_i32(0, 0)?;
            res.set_i64(1, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "unop",
        "`<op> a` for op 0 neg, 1 not, 2 pos. Status 0 means the value is the result.",
        &[("op", T::I32), ("a", T::I64)],
        &[("status", T::I32), ("value", T::I64)],
        |c, a, res| {
            let op = a.i32(0)?;
            let (v, ok) = call(c, |h| h.unop(op, bits(a, 1)?))?;
            res.set_i32(0, 0)?;
            res.set_i64(1, v as i64)?;
            Ok(ok)
        },
    )
}

fn containers(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    any(r, "len", "`len(a)` of a string (characters), bytes, list or dict.", &[("a", T::I64)], |h, a| Ok(h.len(bits(a, 0)?)? as u64))?;
    any(
        r,
        "get_item",
        "`a[k]`: list[int] (negative ok), dict[key] (a missing key traps), str[int] (a one character string).",
        &[("a", T::I64), ("k", T::I64)],
        |h, a| h.get_item(bits(a, 0)?, bits(a, 1)?),
    )?;
    unit(r, "set_item", "`a[k] = v` for a list or a dict.", &[("a", T::I64), ("k", T::I64), ("v", T::I64)], |h, a| {
        h.set_item(bits(a, 0)?, bits(a, 1)?, bits(a, 2)?)
    })?;
    any(r, "iter_len", "Number of steps of a `for` over `a`: list length, dict length, string characters.", &[("a", T::I64)], |h, a| {
        Ok(h.iter_len(bits(a, 0)?)? as u64)
    })?;
    any(
        r,
        "iter_at",
        "Item `i` of a `for` over `a`: the element, the key at that insertion position, or the character.",
        &[("a", T::I64), ("i", T::I64)],
        |h, a| h.iter_at(bits(a, 0)?, a.i64(1)?),
    )
}

fn lists(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    any(r, "list_new", "A new empty list; `cap` is only a hint.", &[("cap", T::I64)], |h, a| h.list_new(a.i64(0)?))?;
    any(r, "list_len", "Length of a list.", &[("l", T::I64)], |h, a| Ok(h.list_len(bits(a, 0)?)? as u64))?;
    any(r, "list_get", "`l[i]` (negative indices count from the end; out of range traps).", &[("l", T::I64), ("i", T::I64)], |h, a| {
        h.list_get(bits(a, 0)?, a.i64(1)?)
    })?;
    unit(r, "list_set", "`l[i] = v`.", &[("l", T::I64), ("i", T::I64), ("v", T::I64)], |h, a| {
        h.list_set(bits(a, 0)?, a.i64(1)?, bits(a, 2)?)
    })?;
    unit(r, "list_push", "Append `v` (at most the module's collection length quota).", &[("l", T::I64), ("v", T::I64)], |h, a| {
        h.list_push(bits(a, 0)?, bits(a, 1)?)
    })?;
    any(r, "list_pop", "Remove and return the last element; an empty list traps.", &[("l", T::I64)], |h, a| h.list_pop(bits(a, 0)?))?;
    any(
        r,
        "list_remove",
        "Remove and return element `i` (`l.pop(i)`; O(n), charged to the budget).",
        &[("l", T::I64), ("i", T::I64)],
        |h, a| h.list_remove(bits(a, 0)?, a.i64(1)?),
    )?;
    any(r, "list_copy", "`l.copy()`: a new list with the same elements.", &[("l", T::I64)], |h, a| h.list_copy(bits(a, 0)?))?;
    unit(
        r,
        "list_remove_value",
        "`l.remove(v)`: remove the first element equal to `v`; traps if there is none (O(n), charged to the budget).",
        &[("l", T::I64), ("v", T::I64)],
        |h, a| h.list_remove_value(bits(a, 0)?, bits(a, 1)?),
    )
}

fn dicts(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
    any(r, "dict_new", "A new empty dict (insertion ordered); `cap` is only a hint.", &[("cap", T::I64)], |h, a| h.dict_new(a.i64(0)?))?;
    any(r, "dict_len", "Number of entries.", &[("d", T::I64)], |h, a| Ok(h.dict_len(bits(a, 0)?)? as u64))?;
    any(r, "dict_get", "`d.get(k, fallback)`.", &[("d", T::I64), ("k", T::I64), ("fallback", T::I64)], |h, a| {
        h.dict_get(bits(a, 0)?, bits(a, 1)?, bits(a, 2)?)
    })?;
    unit(
        r,
        "dict_set",
        "`d[k] = v` (keys: null, bool, number, string, entity, symbol; lists and dicts are unhashable).",
        &[("d", T::I64), ("k", T::I64), ("v", T::I64)],
        |h, a| h.dict_set(bits(a, 0)?, bits(a, 1)?, bits(a, 2)?),
    )?;
    boolean(r, "dict_has", "`k in d`.", &[("d", T::I64), ("k", T::I64)], |h, a| h.dict_has(bits(a, 0)?, bits(a, 1)?))?;
    boolean(
        r,
        "dict_remove",
        "Remove key `k`; true if it was there. The rest keeps its insertion order (O(n)).",
        &[("d", T::I64), ("k", T::I64)],
        |h, a| h.dict_remove(bits(a, 0)?, bits(a, 1)?),
    )?;
    any(r, "dict_keys", "`d.keys()`: a new list of the keys in insertion order.", &[("d", T::I64)], |h, a| h.dict_keys(bits(a, 0)?))?;
    reg(
        r,
        "dict_iter_at",
        "The entry at insertion position `pos`: `ok` 1 with its key and value, or 0 (and null, null) past the end.",
        &[("d", T::I64), ("pos", T::I64)],
        &[("ok", T::I32), ("key", T::I64), ("value", T::I64)],
        |c, a, res| {
            let pos = a.i64(1)?;
            let (e, ok) = call(c, |h| h.dict_iter_at(bits(a, 0)?, pos))?;
            let (present, k, v) = match e {
                Some((k, v)) => (1, k, v),
                None => (0, buke::abi::NULL, buke::abi::NULL),
            };
            res.set_i32(0, present)?;
            res.set_i64(1, k as i64)?;
            res.set_i64(2, v as i64)?;
            Ok(ok)
        },
    )
}

fn misc(r: &mut HostRegistry<ScriptHost>) -> Result<(), RegistryError> {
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
            if h.current_module().is_some_and(|id| h.is_mod(id)) {
                return Err(Trap::Host("buke: gc_collect is not available to mods".into()));
            }
            h.buke_heap()?.request_gc();
            Ok(HostOk::Yield)
        },
    )
}
