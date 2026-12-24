//! Component bytes to named fields and back.

use std::collections::BTreeMap;

use efevm::Prim;

use super::SceneValue;
use crate::engine::types::TypeEntry;

fn f32_value(v: f32) -> f64 {
    // The shortest decimal of the f32, so `0.1` is written `0.1`, not `0.10000000149011612`.
    format!("{v}").parse().unwrap_or(f64::from(v))
}

/// The first `N` bytes of a field's slice.
fn head<const N: usize>(b: &[u8]) -> [u8; N] {
    *b.first_chunk().expect("a field's bytes hold at least one value of its Prim")
}

fn read_prim(p: Prim, b: &[u8]) -> SceneValue {
    match p {
        Prim::U8 => SceneValue::UInt(u64::from(b[0])),
        Prim::I8 => SceneValue::Int(i64::from(b[0] as i8)),
        Prim::U16 => SceneValue::UInt(u64::from(u16::from_le_bytes([b[0], b[1]]))),
        Prim::I16 => SceneValue::Int(i64::from(i16::from_le_bytes([b[0], b[1]]))),
        Prim::U32 => SceneValue::UInt(u64::from(u32::from_le_bytes(head(b)))),
        Prim::I32 => SceneValue::Int(i64::from(i32::from_le_bytes(head(b)))),
        Prim::U64 | Prim::Entity => SceneValue::UInt(u64::from_le_bytes(head(b))),
        Prim::I64 => SceneValue::Int(i64::from_le_bytes(head(b))),
        Prim::F32 => SceneValue::Float(f32_value(f32::from_le_bytes(head(b)))),
        Prim::F64 => SceneValue::Float(f64::from_le_bytes(head(b))),
        Prim::Bool => SceneValue::Bool(b[0] != 0),
    }
}

fn prim_size(p: Prim) -> usize {
    match p {
        Prim::U8 | Prim::I8 | Prim::Bool => 1,
        Prim::U16 | Prim::I16 => 2,
        Prim::U32 | Prim::I32 | Prim::F32 => 4,
        Prim::U64 | Prim::I64 | Prim::F64 | Prim::Entity => 8,
    }
}

pub(in crate::engine) fn int_of(v: &SceneValue) -> Option<i128> {
    match v {
        SceneValue::Int(i) => Some(i128::from(*i)),
        SceneValue::UInt(u) => Some(i128::from(*u)),
        _ => None,
    }
}

fn write_prim(p: Prim, v: &SceneValue, out: &mut [u8]) -> Result<(), String> {
    macro_rules! int {
        ($t:ty) => {{
            let i = int_of(v).ok_or_else(|| format!("expected an integer, got {v:?}"))?;
            let x = <$t>::try_from(i).map_err(|_| format!("{i} does not fit {}", stringify!($t)))?;
            out.copy_from_slice(&x.to_le_bytes());
        }};
    }
    match p {
        Prim::U8 => int!(u8),
        Prim::I8 => int!(i8),
        Prim::U16 => int!(u16),
        Prim::I16 => int!(i16),
        Prim::U32 => int!(u32),
        Prim::I32 => int!(i32),
        Prim::U64 | Prim::Entity => int!(u64),
        Prim::I64 => int!(i64),
        Prim::F32 | Prim::F64 => {
            let f = match v {
                SceneValue::Float(f) => *f,
                SceneValue::Int(i) => *i as f64,
                SceneValue::UInt(u) => *u as f64,
                _ => return Err(format!("expected a number, got {v:?}")),
            };
            if p == Prim::F32 {
                out.copy_from_slice(&(f as f32).to_le_bytes());
            } else {
                out.copy_from_slice(&f.to_le_bytes());
            }
        }
        Prim::Bool => match v {
            SceneValue::Bool(b) => out[0] = u8::from(*b),
            _ => match int_of(v) {
                Some(i @ (0 | 1)) => out[0] = i as u8,
                _ => return Err(format!("expected true, false, 0 or 1, got {v:?}")),
            },
        },
    }
    Ok(())
}

/// Component bytes to named fields (the codec's write side).
pub(crate) fn encode_component(entry: &TypeEntry, bytes: &[u8]) -> BTreeMap<String, SceneValue> {
    let mut fields = BTreeMap::new();
    for f in &entry.desc().fields {
        let sz = prim_size(f.ty);
        let at = |i: usize| read_prim(f.ty, &bytes[f.offset as usize + i * sz..]);
        let v = if f.count == 1 { at(0) } else { SceneValue::List((0..f.count as usize).map(at).collect()) };
        fields.insert(f.name.clone(), v);
    }
    fields
}

/// Named fields to component bytes (the codec's read side). A missing field is zero; an
/// unknown field, a wrong type or an out-of-range number is an error naming the field.
pub(crate) fn decode_component(entry: &TypeEntry, fields: &BTreeMap<String, SceneValue>) -> Result<Vec<u8>, (String, String)> {
    let desc = entry.desc();
    if let Some(unknown) = fields.keys().find(|k| !desc.fields.iter().any(|f| &f.name == *k)) {
        return Err((unknown.clone(), "no such field".into()));
    }
    let mut bytes = vec![0u8; desc.size as usize];
    for f in &desc.fields {
        let Some(v) = fields.get(&f.name) else { continue };
        let sz = prim_size(f.ty);
        let at = f.offset as usize;
        let fail = |m: String| (f.name.clone(), m);
        if f.count == 1 {
            write_prim(f.ty, v, &mut bytes[at..at + sz]).map_err(fail)?;
        } else {
            let SceneValue::List(items) = v else {
                return Err(fail(format!("expected a list of {} values", f.count)));
            };
            if items.len() != f.count as usize {
                return Err(fail(format!("expected {} values, got {}", f.count, items.len())));
            }
            for (i, item) in items.iter().enumerate() {
                let o = at + i * sz;
                write_prim(f.ty, item, &mut bytes[o..o + sz]).map_err(|m| (f.name.clone(), format!("[{i}]: {m}")))?;
            }
        }
    }
    Ok(bytes)
}

/// The restart restore's decoder (E6.2): never fails. A field the type no longer has is dropped
/// with a warning, a field the file lacks is zero (the registry holds no per-field defaults, so
/// zero is the default of a new field) with a warning, and a field whose value does not fit the
/// type (a changed type) is zero with a warning. `what` prefixes the warnings.
pub(in crate::engine) fn decode_component_lenient(
    entry: &TypeEntry,
    fields: &BTreeMap<String, SceneValue>,
    what: &str,
    warnings: &mut Vec<String>,
) -> Vec<u8> {
    let desc = entry.desc();
    for k in fields.keys().filter(|k| !desc.fields.iter().any(|f| &f.name == *k)) {
        warnings.push(format!("{what}: field `{k}` no longer exists, dropped"));
    }
    let mut bytes = vec![0u8; desc.size as usize];
    for f in &desc.fields {
        let Some(v) = fields.get(&f.name) else {
            warnings.push(format!("{what}: new field `{}` not in the snapshot, set to zero", f.name));
            continue;
        };
        let sz = prim_size(f.ty);
        let at = f.offset as usize;
        let mut one = |v: &SceneValue, o: usize| write_prim(f.ty, v, &mut bytes[o..o + sz]);
        let result = if f.count == 1 {
            one(v, at)
        } else {
            match v {
                SceneValue::List(items) if items.len() == f.count as usize => {
                    items.iter().enumerate().try_for_each(|(i, item)| one(item, at + i * sz))
                }
                _ => Err(format!("expected a list of {} values", f.count)),
            }
        };
        if let Err(m) = result {
            // A partly written list is cleared so the field is wholly zero.
            bytes[at..at + sz * f.count as usize].fill(0);
            warnings.push(format!("{what}: field `{}` does not fit its new type ({m}), set to zero", f.name));
        }
    }
    bytes
}

/// Replace Entity-typed field values found in `map` (old raw bits to new raw bits).
pub(in crate::engine) fn remap_entities(entry: &TypeEntry, bytes: &mut [u8], map: &BTreeMap<u64, u64>) {
    for f in &entry.desc().fields {
        if f.ty != Prim::Entity {
            continue;
        }
        for i in 0..f.count as usize {
            let at = f.offset as usize + i * 8;
            let old = u64::from_le_bytes(head(&bytes[at..]));
            if let Some(new) = map.get(&old) {
                bytes[at..at + 8].copy_from_slice(&new.to_le_bytes());
            }
        }
    }
}

pub(in crate::engine) fn renumber_entities(v: &mut SceneValue, map: &BTreeMap<u64, u64>) {
    match v {
        SceneValue::UInt(u) => {
            if let Some(n) = map.get(u) {
                *u = *n;
            }
        }
        SceneValue::List(l) => l.iter_mut().for_each(|x| renumber_entities(x, map)),
        _ => {}
    }
}
