//! Lists, insertion-ordered dicts, indexing, length and iteration.

use std::collections::HashMap;

use buke::abi::{NULL, Value, box_f64, box_int48};
use buke::metadata::RuntimeMeta;

use super::{BukeHeap, HeapObj, R, View, err};

/// A dict key: what makes two `Any` values the same key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DictKey {
    Null,
    Bool(bool),
    Int(i64),
    /// A float that is not an exact integer (canonical bits).
    Float(u64),
    Str(Box<str>),
    Entity(u64),
    Sym(u32),
    Func(u64),
}

#[derive(Debug)]
pub struct DictEntry {
    pub key: DictKey,
    /// The key as the guest gave it (handed back by iteration).
    pub kbits: u64,
    pub val: u64,
}

/// An insertion-ordered dict.
#[derive(Debug, Default)]
pub struct DictObj {
    entries: Vec<DictEntry>,
    index: HashMap<DictKey, usize>,
    /// Bytes of the string keys (accounted).
    key_bytes: usize,
}

impl DictObj {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[DictEntry] {
        &self.entries
    }

    pub(super) fn key_bytes(&self) -> usize {
        self.key_bytes
    }

    pub(super) fn find(&self, k: &DictKey) -> Option<usize> {
        self.index.get(k).copied()
    }

    fn insert_new(&mut self, key: DictKey, kbits: u64, val: u64) {
        if let DictKey::Str(s) = &key {
            self.key_bytes += s.len();
        }
        self.index.insert(key.clone(), self.entries.len());
        self.entries.push(DictEntry { key, kbits, val });
    }

    fn remove_at(&mut self, pos: usize) -> Option<DictEntry> {
        if pos >= self.entries.len() {
            return None;
        }
        let e = self.entries.remove(pos);
        self.index.remove(&e.key);
        if let DictKey::Str(s) = &e.key {
            self.key_bytes = self.key_bytes.saturating_sub(s.len());
        }
        for (i, en) in self.entries.iter().enumerate().skip(pos) {
            if let Some(slot) = self.index.get_mut(&en.key) {
                *slot = i;
            }
        }
        Some(e)
    }
}

pub(super) fn norm_index(i: i64, len: usize) -> Option<usize> {
    let l = i64::try_from(len).ok()?;
    let j = if i < 0 { i.checked_add(l)? } else { i };
    if (0..l).contains(&j) { Some(j as usize) } else { None }
}

fn key_from_f64(f: f64) -> DictKey {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18 { DictKey::Int(f as i64) } else { DictKey::Float(box_f64(f)) }
}

impl BukeHeap {
    pub(super) fn key_of(&self, k: u64) -> R<DictKey> {
        match self.view(k)? {
            View::Prim(Value::Null) => Ok(DictKey::Null),
            View::Prim(Value::Bool(b)) => Ok(DictKey::Bool(b)),
            View::Prim(Value::Int(i)) => Ok(DictKey::Int(i)),
            View::Prim(Value::F64(f)) => Ok(key_from_f64(f)),
            View::Prim(Value::Sym(s)) => Ok(DictKey::Sym(s)),
            View::Prim(Value::Func { .. }) => Ok(DictKey::Func(k)),
            View::Prim(_) => err("unhashable value"),
            View::Obj(_, HeapObj::Int64(i)) => Ok(DictKey::Int(*i)),
            View::Obj(_, HeapObj::Entity(e)) => Ok(DictKey::Entity(*e)),
            View::Obj(_, HeapObj::Str(s)) => Ok(DictKey::Str(s.clone())),
            View::Obj(_, _) => err("unhashable type"),
        }
    }

    pub fn len(&mut self, a: u64) -> R<i64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Str(s)) => {
                let n = s.chars().count();
                self.charge_n(n);
                Ok(n as i64)
            }
            View::Obj(_, HeapObj::Bytes(b)) => Ok(b.len() as i64),
            View::Obj(_, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => Ok(l.len() as i64),
            View::Obj(_, HeapObj::Dict(d)) => Ok(d.len() as i64),
            _ => err("object has no length"),
        }
    }

    pub fn get_item(&mut self, a: u64, k: u64) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::List(l) | HeapObj::ScriptInstance { fields: l, .. }) => {
                let i = self.expect_int(k, "list index")?;
                match norm_index(i, l.len()).and_then(|j| l.get(j)) {
                    Some(&v) => Ok(v),
                    None => err("list index out of range"),
                }
            }
            View::Obj(_, HeapObj::Dict(d)) => {
                let key = self.key_of(k)?;
                match d.find(&key).and_then(|j| d.entries.get(j)) {
                    Some(e) => Ok(e.val),
                    None => err("key not found"),
                }
            }
            View::Obj(_, HeapObj::Str(s)) => {
                let i = self.expect_int(k, "str index")?;
                let n = s.chars().count();
                let ch = norm_index(i, n).and_then(|j| s.chars().nth(j));
                self.charge_n(n);
                match ch {
                    Some(c) => {
                        let mut buf = [0u8; 4];
                        let t = c.encode_utf8(&mut buf);
                        self.alloc_str(t)
                    }
                    None => err("str index out of range"),
                }
            }
            View::Obj(_, HeapObj::Bytes(b)) => {
                let i = self.expect_int(k, "bytes index")?;
                match norm_index(i, b.len()).and_then(|j| b.get(j)) {
                    Some(&x) => Ok(box_int48(x as i64).unwrap_or(NULL)),
                    None => err("bytes index out of range"),
                }
            }
            _ => err("object is not subscriptable"),
        }
    }

    pub fn set_item(&mut self, a: u64, k: u64, v: u64) -> R<()> {
        match self.view(a)? {
            View::Obj(_, HeapObj::List(_) | HeapObj::ScriptInstance { .. }) => {
                let i = self.expect_int(k, "list index")?;
                self.list_set(a, i, v)
            }
            View::Obj(_, HeapObj::Dict(_)) => self.dict_set(a, k, v),
            View::Obj(_, HeapObj::Bytes(_)) => {
                let i = self.expect_int(k, "bytes index")?;
                self.bytes_set(a, i, v)
            }
            _ => err("object does not support item assignment"),
        }
    }

    pub fn iter_len(&mut self, a: u64) -> R<i64> {
        self.len(a)
    }

    pub fn iter_at(&mut self, a: u64, i: i64) -> R<u64> {
        match self.view(a)? {
            View::Obj(_, HeapObj::Dict(d)) => match norm_index(i, d.len()).and_then(|j| d.entries.get(j)) {
                Some(e) => Ok(e.kbits),
                None => err("iteration index out of range"),
            },
            _ => self.get_item(a, box_int48(i).unwrap_or(NULL)),
        }
    }

    pub fn list_new(&mut self, cap: i64) -> R<u64> {
        let cap = cap.clamp(0, 1024) as usize;
        self.alloc(HeapObj::List(Vec::with_capacity(cap)))
    }

    /// A list holding `items`.
    pub fn list_from(&mut self, items: &[u64]) -> R<u64> {
        if items.len() > self.quota.max_collection_len {
            return err("list too long");
        }
        self.alloc(HeapObj::List(items.to_vec()))
    }

    pub fn list_len(&self, l: u64) -> R<i64> {
        Ok(self.list_ref(l)?.1.len() as i64)
    }

    pub fn list_get(&self, l: u64, i: i64) -> R<u64> {
        let v = self.list_ref(l)?.1;
        match norm_index(i, v.len()).and_then(|j| v.get(j)) {
            Some(&x) => Ok(x),
            None => err("list index out of range"),
        }
    }

    pub fn list_set(&mut self, l: u64, i: i64, v: u64) -> R<()> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        let Some(j) = norm_index(i, len) else { return err("list index out of range") };
        if let Some(e) = self.list_at_mut(idx)?.get_mut(j) {
            *e = v;
        }
        Ok(())
    }

    pub fn list_push(&mut self, l: u64, v: u64) -> R<()> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        if len >= self.quota.max_collection_len {
            return err("list too long");
        }
        self.ensure_room(8)?;
        self.list_at_mut(idx)?.push(v);
        self.resync(idx);
        Ok(())
    }

    pub fn list_pop(&mut self, l: u64) -> R<u64> {
        let idx = self.list_ref(l)?.0;
        let Some(v) = self.list_at_mut(idx)?.pop() else { return err("pop from empty list") };
        self.resync(idx);
        Ok(v)
    }

    pub fn list_remove(&mut self, l: u64, i: i64) -> R<u64> {
        let (idx, len) = {
            let (idx, vec) = self.list_ref(l)?;
            (idx, vec.len())
        };
        let Some(j) = norm_index(i, len) else { return err("list index out of range") };
        self.charge_n(len);
        let v = self.list_at_mut(idx)?.remove(j);
        self.resync(idx);
        Ok(v)
    }

    /// `l.copy()`: a new list with the same elements.
    pub fn list_copy(&mut self, l: u64) -> R<u64> {
        let items = self.list_ref(l)?.1.clone();
        self.charge_n(items.len());
        self.list_from(&items)
    }

    /// `l.remove(v)`: removes the first element equal to `v`; traps if there is none.
    pub fn list_remove_value(&mut self, l: u64, v: u64) -> R<()> {
        self.list_remove_value_with_meta(l, v, None)
    }

    /// `l.remove(v)` with runtime metadata for boxed-value equality.
    pub fn list_remove_value_with_meta(&mut self, l: u64, v: u64, meta: Option<&RuntimeMeta>) -> R<()> {
        let items = self.list_ref(l)?.1.clone();
        self.charge_n(items.len());
        let mut found = None;
        for (j, &x) in items.iter().enumerate() {
            if self.eq_with_meta(x, v, meta)? {
                found = Some(j);
                break;
            }
        }
        let Some(j) = found else { return err("list.remove(x): the value is not in the list") };
        let idx = self.list_ref(l)?.0;
        let list = self.list_at_mut(idx)?;
        // `eq` cannot change the list, but never index blindly
        if j < list.len() {
            list.remove(j);
        }
        self.resync(idx);
        Ok(())
    }

    /// `d.keys()`: a new list of the keys in insertion order.
    pub fn dict_keys(&mut self, d: u64) -> R<u64> {
        let keys: Vec<u64> = self.dict_ref(d)?.1.entries.iter().map(|e| e.kbits).collect();
        self.charge_n(keys.len());
        self.list_from(&keys)
    }

    pub fn dict_new(&mut self, cap: i64) -> R<u64> {
        let cap = cap.clamp(0, 1024) as usize;
        let d = DictObj { entries: Vec::with_capacity(cap), index: HashMap::with_capacity(cap), key_bytes: 0 };
        self.alloc(HeapObj::Dict(d))
    }

    pub fn dict_len(&self, d: u64) -> R<i64> {
        Ok(self.dict_ref(d)?.1.len() as i64)
    }

    pub fn dict_get(&self, d: u64, k: u64, default: u64) -> R<u64> {
        let (_, dict) = self.dict_ref(d)?;
        let key = self.key_of(k)?;
        Ok(dict.find(&key).and_then(|j| dict.entries.get(j)).map_or(default, |e| e.val))
    }

    pub fn dict_set(&mut self, d: u64, k: u64, v: u64) -> R<()> {
        let key = self.key_of(k)?;
        let (idx, existing, len) = {
            let (idx, dict) = self.dict_ref(d)?;
            (idx, dict.find(&key), dict.len())
        };
        if let Some(j) = existing {
            if let Some(e) = self.dict_at_mut(idx)?.entries.get_mut(j) {
                e.val = v;
            }
            return Ok(());
        }
        if len >= self.quota.max_collection_len {
            return err("dict too long");
        }
        let extra = 64 + if let DictKey::Str(s) = &key { s.len() } else { 0 };
        self.ensure_room(extra)?;
        self.dict_at_mut(idx)?.insert_new(key, k, v);
        self.resync(idx);
        Ok(())
    }

    pub fn dict_has(&self, d: u64, k: u64) -> R<bool> {
        let (_, dict) = self.dict_ref(d)?;
        Ok(dict.find(&self.key_of(k)?).is_some())
    }

    pub fn dict_remove(&mut self, d: u64, k: u64) -> R<bool> {
        let key = self.key_of(k)?;
        let (idx, pos, len) = {
            let (idx, dict) = self.dict_ref(d)?;
            (idx, dict.find(&key), dict.len())
        };
        let Some(pos) = pos else { return Ok(false) };
        self.charge_n(len);
        self.dict_at_mut(idx)?.remove_at(pos);
        self.resync(idx);
        Ok(true)
    }

    /// The `pos`-th entry (insertion order) as `(key, value)`.
    pub fn dict_iter_at(&self, d: u64, pos: i64) -> R<Option<(u64, u64)>> {
        let (_, dict) = self.dict_ref(d)?;
        Ok(usize::try_from(pos).ok().and_then(|p| dict.entries.get(p)).map(|e| (e.kbits, e.val)))
    }
}
