//! Read-only, bounded object and metadata inspection helpers for P13.

use buke::abi::{Value, decode};
use buke::metadata::{ClassId, RuntimeMeta, TargetId};

use super::super::{BukeHeap, HeapObj};

/// Upper bound on children returned by one [`BukeHeap::inspect_children`] call.
const MAX_INSPECT_CHILDREN_CAP: usize = 1024;

/// Read-only view of an `Any` value for debugger inspection (never mutates the heap or traps).
#[derive(Debug)]
pub enum InspectTarget<'a> {
    Prim(Value),
    Live { slot: u32, gen_: u32, weak: bool, obj: &'a HeapObj },
    DeadWeak { slot: u32, gen_: u32 },
    Stale { slot: u32, gen_: u32 },
}

impl BukeHeap {
    // ---- read-only inspection helpers for P13 ------------------------------------------

    /// Resolves `bits` for read-only inspection without mutating the heap or trapping.
    pub fn inspect_any(&self, bits: u64) -> InspectTarget<'_> {
        match decode(bits) {
            Value::Obj { slot, gen_ } => match self.live(slot, gen_) {
                Some(obj) => InspectTarget::Live { slot, gen_, weak: false, obj },
                None => InspectTarget::Stale { slot, gen_ },
            },
            Value::Weak { slot, gen_ } => match self.live(slot, gen_) {
                Some(obj) => InspectTarget::Live { slot, gen_, weak: true, obj },
                None => InspectTarget::DeadWeak { slot, gen_ },
            },
            v => InspectTarget::Prim(v),
        }
    }

    /// Name of `class` in `meta`, if present.
    pub fn class_name<'a>(&self, class: ClassId, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(class.0).ok()?)?;
        meta.symbols.get(usize::try_from(cls.name.0).ok()?).map(String::as_str)
    }

    /// Name of field `slot` in `class`, if present in `meta`.
    pub fn field_name<'a>(&self, class: ClassId, slot: u32, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(class.0).ok()?)?;
        let field = cls.fields.get(usize::try_from(slot).ok()?)?;
        meta.symbols.get(usize::try_from(field.name.0).ok()?).map(String::as_str)
    }

    /// Name of the method on `receiver_class` whose dynamic target equals `target`, if any.
    pub fn target_method_name<'a>(&self, receiver_class: ClassId, target: TargetId, meta: Option<&'a RuntimeMeta>) -> Option<&'a str> {
        let meta = meta?;
        let cls = meta.classes.get(usize::try_from(receiver_class.0).ok()?)?;
        let m = cls.methods.iter().find(|m| m.target == target)?;
        meta.symbols.get(usize::try_from(m.name.0).ok()?).map(String::as_str)
    }

    /// Returns up to `limit` (capped) named child edges of `bits` and whether more were omitted.
    /// Read-only and cycle-free (does not recurse).
    pub fn inspect_children(&self, bits: u64, meta: Option<&RuntimeMeta>, limit: usize) -> (Vec<(String, u64)>, bool) {
        let cap = limit.min(MAX_INSPECT_CHILDREN_CAP);
        let InspectTarget::Live { obj, .. } = self.inspect_any(bits) else {
            return (Vec::new(), false);
        };
        let mut out = Vec::new();
        let mut truncated = false;
        match obj {
            HeapObj::List(items) => {
                for (i, &val) in items.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    out.push((i.to_string(), val));
                }
            }
            HeapObj::Dict(d) => {
                for (i, entry) in d.entries().iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label = self.repr_limited_with_meta(entry.kbits, 64, meta).unwrap_or_else(|_| format!("entry[{i}]"));
                    out.push((label, entry.val));
                }
            }
            HeapObj::Instance { class, fields } => {
                for (i, &val) in fields.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label = u32::try_from(i)
                        .ok()
                        .and_then(|s| self.field_name(*class, s, meta))
                        .map_or_else(|| format!("slot[{i}]"), str::to_string);
                    out.push((label, val));
                }
            }
            HeapObj::ScriptInstance { class, fields } => {
                for (i, &val) in fields.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    let label =
                        u32::try_from(i).ok().and_then(|s| self.field_name(*class, s, meta)).map_or_else(|| i.to_string(), str::to_string);
                    out.push((label, val));
                }
            }
            HeapObj::Cell { value } => {
                if cap == 0 {
                    truncated = true;
                } else {
                    out.push(("value".into(), *value));
                }
            }
            HeapObj::Closure { captures, .. } => {
                for (i, &val) in captures.iter().enumerate() {
                    if out.len() >= cap {
                        truncated = true;
                        break;
                    }
                    out.push((format!("capture[{i}]"), val));
                }
            }
            HeapObj::BoundMethod { receiver, .. } => {
                if cap == 0 {
                    truncated = true;
                } else {
                    out.push(("receiver".into(), *receiver));
                }
            }
            HeapObj::Int64(_) | HeapObj::Entity(_) | HeapObj::Str(_) | HeapObj::Bytes(_) | HeapObj::Value { .. } => {}
        }
        (out, truncated)
    }
}
