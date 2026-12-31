//! Operator, generic container, list and dict host functions.

use efevm::{ApiType as T, HostRegistry, RegistryError};

use crate::host::{BukeHost, any, bits, boolean, call, reg, unit};

pub(super) fn register_operators<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
    reg(
        r,
        "eq",
        "Value equality: `1 == 1.0`, strings by content, lists and dicts deeply, boxed values by IEEE element equality.",
        &[("a", T::I64), ("b", T::I64)],
        &[("value", T::Bool)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let (v, ok) = call(c, |h| h.eq_with_meta(bits(a, 0)?, bits(a, 1)?, meta.as_deref()))?;
            res.set_bool(0, v)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "binop",
        "`a <op> b` for op 0 add, 1 sub, 2 mul, 3 div (int/int gives a float), 4 floordiv, 5 mod, 6 pow, 7 eq, 8 ne, 9 lt, 10 le, 11 gt, 12 ge, 13 in, 14 bitand, 15 bitor, 16 bitxor, 17 shl, 18 shr. Status 0 means the value is the result; other statuses are reserved for user-defined operators. Integer overflow beyond i64, shift counts outside 0..63, and division by zero trap.",
        &[("op", T::I32), ("a", T::I64), ("b", T::I64)],
        &[("status", T::I32), ("value", T::I64)],
        |c, a, res| {
            let meta = c.host().buke_meta();
            let op = a.i32(0)?;
            let (v, ok) = call(c, |h| h.binop_with_meta(op, bits(a, 1)?, bits(a, 2)?, meta.as_deref()))?;
            res.set_i32(0, 0)?;
            res.set_i64(1, v as i64)?;
            Ok(ok)
        },
    )?;
    reg(
        r,
        "unop",
        "`<op> a` for op 0 neg, 1 not, 2 pos, 3 bitnot. Status 0 means the value is the result.",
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

pub(super) fn register_containers<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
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

pub(super) fn register_lists<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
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
    reg(
        r,
        "list_remove_value",
        "`l.remove(v)`: remove the first element equal to `v`; traps if there is none (O(n), charged to the budget).",
        &[("l", T::I64), ("v", T::I64)],
        &[],
        |c, a, _res| {
            let meta = c.host().buke_meta();
            Ok(call(c, |h| h.list_remove_value_with_meta(bits(a, 0)?, bits(a, 1)?, meta.as_deref()))?.1)
        },
    )
}

pub(super) fn register_dicts<H: BukeHost + 'static>(r: &mut HostRegistry<H>) -> Result<(), RegistryError> {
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
