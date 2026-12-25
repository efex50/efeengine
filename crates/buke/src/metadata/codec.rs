//! Versioned `BKRM` binary encoder and decoder (v1 root maps and v2 runtime metadata).
//!
//! All integers are little-endian. Every count is checked against both a hard cap and the
//! minimum encoded byte size of its entries relative to remaining input before any allocation.
//! Trailing bytes and unknown tags/flags are rejected.

use super::{
    CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, FieldDesc, LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId,
    ValueElemDesc, ValueFieldDesc, ValueFieldKind, ValueKind, ValueLayout, validate,
};
use crate::abi::{ROOTS_MAGIC, ROOTS_VERSION, RootMaps};
use efevm::Prim;

pub const META_MAGIC: &[u8; 4] = ROOTS_MAGIC;
pub const META_VERSION_V1: u16 = ROOTS_VERSION;
pub const META_VERSION_V2: u16 = 2;

const FLAG_HAS_DIGEST: u16 = 1;
const FLAG_HAS_TASK_DISPATCHER: u16 = 2;
const KNOWN_FLAGS: u16 = FLAG_HAS_DIGEST | FLAG_HAS_TASK_DISPATCHER;
const DIGEST_LEN: usize = 32;

const MAX_SYMBOLS: usize = 1024 * 1024;
pub(super) const MAX_STR_LEN: usize = 64 * 1024;
const MAX_LAYOUTS: usize = 65_536;
const MAX_LAYOUT_FIELDS: usize = 4096;
const MAX_LAYOUT_ELEMS: usize = 65_536;
const MAX_TARGETS: usize = 1024 * 1024;
const MAX_CLASSES: usize = 65_536;

// Minimum encoded byte size of each entry kind (used to bound `Vec::with_capacity`).
const MIN_STR_BYTES: usize = 4;
const MIN_LAYOUT_BYTES: usize = 23;
const MIN_VALUE_FIELD_BYTES: usize = 18;
const MIN_VALUE_ELEM_BYTES: usize = 5;
const MIN_TARGET_BYTES: usize = 11;
const MIN_CLASS_BYTES: usize = 18;
const MIN_CLASS_FIELD_BYTES: usize = 9;
const MIN_CLASS_METHOD_BYTES: usize = 16;

/// Decoded `BKRM` envelope (v1 or v2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedMeta {
    pub version: u16,
    pub module_digest: Option<[u8; 32]>,
    pub meta: RuntimeMeta,
}

/// Encodes `meta` into a `BKRM` v2 byte buffer.
pub fn encode_v2(meta: &RuntimeMeta, module_digest: Option<[u8; 32]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.extend_from_slice(META_MAGIC);
    out.extend_from_slice(&META_VERSION_V2.to_le_bytes());
    let mut flags = 0u16;
    if module_digest.is_some() {
        flags |= FLAG_HAS_DIGEST;
    }
    if meta.task_dispatcher.is_some() {
        flags |= FLAG_HAS_TASK_DISPATCHER;
    }
    out.extend_from_slice(&flags.to_le_bytes());
    if let Some(d) = module_digest {
        out.extend_from_slice(&d);
    }
    meta.roots.encode_body_into(&mut out);

    put_u32(&mut out, crate::num::u32_of(meta.symbols.len()));
    for s in &meta.symbols {
        put_str(&mut out, s);
    }

    put_u32(&mut out, crate::num::u32_of(meta.layouts.len()));
    for l in &meta.layouts {
        put_str(&mut out, &l.name);
        out.push(encode_value_kind(l.kind));
        put_u32(&mut out, l.size);
        put_u32(&mut out, l.align);
        match l.component {
            Some(cid) => {
                out.push(1);
                put_u32(&mut out, cid);
            }
            None => out.push(0),
        }
        out.push(u8::from(l.padded));
        put_u32(&mut out, crate::num::u32_of(l.fields.len()));
        for f in &l.fields {
            put_str(&mut out, &f.name);
            out.push(encode_prim(f.prim));
            put_u32(&mut out, f.count);
            put_u32(&mut out, f.offset);
            put_u32(&mut out, f.first);
            match f.kind {
                ValueFieldKind::Scalar => out.push(0),
                ValueFieldKind::Vec(n) => {
                    out.push(1);
                    out.push(n);
                }
                ValueFieldKind::Opaque => out.push(2),
            }
        }
        put_u32(&mut out, crate::num::u32_of(l.elems.len()));
        for e in &l.elems {
            out.push(encode_prim(e.prim));
            put_u32(&mut out, e.offset);
        }
    }

    put_u32(&mut out, crate::num::u32_of(meta.targets.len()));
    for t in &meta.targets {
        put_u32(&mut out, t.function);
        put_u16(&mut out, t.min_args);
        put_u16(&mut out, t.max_args);
        out.push(encode_context_kind(t.context));
        put_u16(&mut out, t.captures);
    }

    put_u32(&mut out, crate::num::u32_of(meta.classes.len()));
    for c in &meta.classes {
        put_u32(&mut out, c.name.0);
        match c.parent {
            Some(p) => {
                out.push(1);
                put_u32(&mut out, p.0);
            }
            None => out.push(0),
        }
        out.push(encode_class_kind(c.kind));
        put_u32(&mut out, c.constructor.0);
        put_u32(&mut out, crate::num::u32_of(c.fields.len()));
        for f in &c.fields {
            put_u32(&mut out, f.name.0);
            encode_runtime_type(&mut out, f.ty);
            put_u32(&mut out, f.slot);
        }
        put_u32(&mut out, crate::num::u32_of(c.methods.len()));
        for m in &c.methods {
            put_u32(&mut out, m.name.0);
            put_u32(&mut out, m.slot);
            put_u32(&mut out, m.target.0);
            put_u32(&mut out, m.declaring_class.0);
        }
    }
    // Appended behind a flag bit so earlier BKRM v2 payloads keep decoding with `task_dispatcher: None`.
    if let Some(func) = meta.task_dispatcher {
        put_u32(&mut out, func);
    }
    out
}

/// Decodes a `BKRM` v1 (root maps only) or v2 (full [`RuntimeMeta`]) envelope.
/// Never panics or over-allocates on arbitrary or truncated input.
pub fn decode(bytes: &[u8]) -> Result<DecodedMeta, String> {
    let mut r = Rd(bytes);
    if r.take(4)? != META_MAGIC {
        return Err("metadata: bad magic".into());
    }
    let version = r.u16()?;
    match version {
        META_VERSION_V1 => {
            let (roots, tail) = RootMaps::decode_body(r.0)?;
            if !tail.is_empty() {
                return Err("metadata: trailing bytes".into());
            }
            Ok(DecodedMeta { version, module_digest: None, meta: RuntimeMeta { roots, ..RuntimeMeta::default() } })
        }
        META_VERSION_V2 => decode_v2(&mut r),
        other => Err(format!("metadata: unsupported version {other}")),
    }
}

fn decode_v2(r: &mut Rd<'_>) -> Result<DecodedMeta, String> {
    let flags = r.u16()?;
    if flags & !KNOWN_FLAGS != 0 {
        return Err(format!("metadata: unknown flags {flags:#x}"));
    }
    let module_digest = if flags & FLAG_HAS_DIGEST != 0 { Some(r.array::<DIGEST_LEN>()?) } else { None };
    let (roots, rest) = RootMaps::decode_body(r.0)?;
    r.0 = rest;

    let nsym = r.count("symbol", MAX_SYMBOLS, MIN_STR_BYTES)?;
    let mut symbols = Vec::with_capacity(nsym);
    for _ in 0..nsym {
        symbols.push(r.string()?);
    }

    let nlay = r.count("layout", MAX_LAYOUTS, MIN_LAYOUT_BYTES)?;
    let mut layouts = Vec::with_capacity(nlay);
    for _ in 0..nlay {
        let name = r.string()?;
        let kind = decode_value_kind(r.u8()?)?;
        let size = r.u32()?;
        let align = r.u32()?;
        let component = r.opt_u32("component flag")?;
        let padded = r.bool("padded flag")?;
        let nf = r.count("layout field", MAX_LAYOUT_FIELDS, MIN_VALUE_FIELD_BYTES)?;
        let mut fields = Vec::with_capacity(nf);
        for _ in 0..nf {
            let fname = r.string()?;
            let prim = decode_prim(r.u8()?)?;
            let count = r.u32()?;
            let offset = r.u32()?;
            let first = r.u32()?;
            let fkind = match r.u8()? {
                0 => ValueFieldKind::Scalar,
                1 => ValueFieldKind::Vec(r.u8()?),
                2 => ValueFieldKind::Opaque,
                other => return Err(format!("metadata: bad layout field kind {other}")),
            };
            fields.push(ValueFieldDesc { name: fname, prim, count, offset, first, kind: fkind });
        }
        let ne = r.count("layout elem", MAX_LAYOUT_ELEMS, MIN_VALUE_ELEM_BYTES)?;
        let mut elems = Vec::with_capacity(ne);
        for _ in 0..ne {
            let prim = decode_prim(r.u8()?)?;
            let offset = r.u32()?;
            elems.push(ValueElemDesc { prim, offset });
        }
        layouts.push(ValueLayout { name, kind, fields, elems, size, align, component, padded });
    }

    let ntargets = r.count("call target", MAX_TARGETS, MIN_TARGET_BYTES)?;
    let mut targets = Vec::with_capacity(ntargets);
    for _ in 0..ntargets {
        let function = r.u32()?;
        let min_args = r.u16()?;
        let max_args = r.u16()?;
        let context = decode_context_kind(r.u8()?)?;
        let captures = r.u16()?;
        targets.push(CallTarget { function, min_args, max_args, context, captures });
    }

    let nclasses = r.count("class", MAX_CLASSES, MIN_CLASS_BYTES)?;
    let mut classes = Vec::with_capacity(nclasses);
    for _ in 0..nclasses {
        let name = SymbolId(r.u32()?);
        let parent = r.opt_u32("parent flag")?.map(ClassId);
        let kind = decode_class_kind(r.u8()?)?;
        let constructor = TargetId(r.u32()?);
        let nf = r.count("class field", validate::MAX_CLASS_FIELDS, MIN_CLASS_FIELD_BYTES)?;
        let mut fields = Vec::with_capacity(nf);
        for _ in 0..nf {
            let fname = SymbolId(r.u32()?);
            let ty = decode_runtime_type(r)?;
            let slot = r.u32()?;
            fields.push(FieldDesc { name: fname, ty, slot });
        }
        let nm = r.count("class method", validate::MAX_CLASS_METHODS, MIN_CLASS_METHOD_BYTES)?;
        let mut methods = Vec::with_capacity(nm);
        for _ in 0..nm {
            let mname = SymbolId(r.u32()?);
            let slot = r.u32()?;
            let target = TargetId(r.u32()?);
            let declaring_class = ClassId(r.u32()?);
            methods.push(MethodDesc { name: mname, slot, target, declaring_class });
        }
        classes.push(ClassDesc { name, parent, kind, fields, methods, constructor });
    }

    let task_dispatcher = if flags & FLAG_HAS_TASK_DISPATCHER != 0 { Some(r.u32()?) } else { None };
    if !r.0.is_empty() {
        return Err("metadata: trailing bytes".into());
    }
    let meta = RuntimeMeta { roots, symbols, layouts, classes, targets, task_dispatcher };
    validate::validate_meta(&meta)?;
    Ok(DecodedMeta { version: META_VERSION_V2, module_digest, meta })
}

struct Rd<'a>(&'a [u8]);

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.0.len() < n {
            return Err("metadata: truncated".into());
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        self.take(N)?.try_into().map_err(|_| "metadata: truncated".into())
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        self.array().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, String> {
        self.array().map(u32::from_le_bytes)
    }

    fn bool(&mut self, what: &str) -> Result<bool, String> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            other => Err(format!("metadata: bad {what} {other}")),
        }
    }

    fn opt_u32(&mut self, what: &str) -> Result<Option<u32>, String> {
        if self.bool(what)? { Ok(Some(self.u32()?)) } else { Ok(None) }
    }

    fn count(&mut self, what: &str, max: usize, min_entry_bytes: usize) -> Result<usize, String> {
        let raw = self.u32()?;
        let n = usize::try_from(raw).map_err(|_| format!("metadata: bad {what} count {raw}"))?;
        let max_by_len = self.0.len().checked_div(min_entry_bytes).unwrap_or(0);
        if n > max || n > max_by_len {
            return Err(format!("metadata: bad {what} count {raw}"));
        }
        Ok(n)
    }

    fn string(&mut self) -> Result<String, String> {
        let raw = self.u32()?;
        let len = usize::try_from(raw).map_err(|_| format!("metadata: bad string length {raw}"))?;
        if len > MAX_STR_LEN || len > self.0.len() {
            return Err(format!("metadata: bad string length {raw}"));
        }
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes).map(str::to_string).map_err(|_| "metadata: invalid UTF-8 string".into())
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_u32(out, crate::num::u32_of(s.len()));
    out.extend_from_slice(s.as_bytes());
}

fn encode_value_kind(k: ValueKind) -> u8 {
    match k {
        ValueKind::Struct => 0,
        ValueKind::Vec2 => 1,
        ValueKind::Vec3 => 2,
        ValueKind::Vec4 => 3,
    }
}

fn decode_value_kind(b: u8) -> Result<ValueKind, String> {
    match b {
        0 => Ok(ValueKind::Struct),
        1 => Ok(ValueKind::Vec2),
        2 => Ok(ValueKind::Vec3),
        3 => Ok(ValueKind::Vec4),
        other => Err(format!("metadata: bad value kind {other}")),
    }
}

fn encode_class_kind(k: ClassKind) -> u8 {
    match k {
        ClassKind::Plain => 0,
        ClassKind::Script => 1,
    }
}

fn decode_class_kind(b: u8) -> Result<ClassKind, String> {
    match b {
        0 => Ok(ClassKind::Plain),
        1 => Ok(ClassKind::Script),
        other => Err(format!("metadata: bad class kind {other}")),
    }
}

fn encode_context_kind(k: ContextKind) -> u8 {
    match k {
        ContextKind::None => 0,
        ContextKind::Closure => 1,
        ContextKind::Receiver => 2,
    }
}

fn decode_context_kind(b: u8) -> Result<ContextKind, String> {
    match b {
        0 => Ok(ContextKind::None),
        1 => Ok(ContextKind::Closure),
        2 => Ok(ContextKind::Receiver),
        other => Err(format!("metadata: bad context kind {other}")),
    }
}

fn encode_prim(p: Prim) -> u8 {
    match p {
        Prim::U8 => 0,
        Prim::I8 => 1,
        Prim::U16 => 2,
        Prim::I16 => 3,
        Prim::U32 => 4,
        Prim::I32 => 5,
        Prim::U64 => 6,
        Prim::I64 => 7,
        Prim::F32 => 8,
        Prim::F64 => 9,
        Prim::Bool => 10,
        Prim::Entity => 11,
    }
}

fn decode_prim(b: u8) -> Result<Prim, String> {
    match b {
        0 => Ok(Prim::U8),
        1 => Ok(Prim::I8),
        2 => Ok(Prim::U16),
        3 => Ok(Prim::I16),
        4 => Ok(Prim::U32),
        5 => Ok(Prim::I32),
        6 => Ok(Prim::U64),
        7 => Ok(Prim::I64),
        8 => Ok(Prim::F32),
        9 => Ok(Prim::F64),
        10 => Ok(Prim::Bool),
        11 => Ok(Prim::Entity),
        other => Err(format!("metadata: bad prim tag {other}")),
    }
}

fn encode_runtime_type(out: &mut Vec<u8>, ty: RuntimeType) {
    match ty {
        RuntimeType::Any => out.push(0),
        RuntimeType::Null => out.push(1),
        RuntimeType::Bool => out.push(2),
        RuntimeType::Int => out.push(3),
        RuntimeType::Float => out.push(4),
        RuntimeType::Str => out.push(5),
        RuntimeType::Bytes => out.push(6),
        RuntimeType::List => out.push(7),
        RuntimeType::Dict => out.push(8),
        RuntimeType::Entity => out.push(9),
        RuntimeType::Callable => out.push(10),
        RuntimeType::Value(id) => {
            out.push(11);
            put_u32(out, id.0);
        }
        RuntimeType::OptValue(id) => {
            out.push(12);
            put_u32(out, id.0);
        }
        RuntimeType::Class(id) => {
            out.push(13);
            put_u32(out, id.0);
        }
    }
}

fn decode_runtime_type(r: &mut Rd<'_>) -> Result<RuntimeType, String> {
    match r.u8()? {
        0 => Ok(RuntimeType::Any),
        1 => Ok(RuntimeType::Null),
        2 => Ok(RuntimeType::Bool),
        3 => Ok(RuntimeType::Int),
        4 => Ok(RuntimeType::Float),
        5 => Ok(RuntimeType::Str),
        6 => Ok(RuntimeType::Bytes),
        7 => Ok(RuntimeType::List),
        8 => Ok(RuntimeType::Dict),
        9 => Ok(RuntimeType::Entity),
        10 => Ok(RuntimeType::Callable),
        11 => Ok(RuntimeType::Value(LayoutId(r.u32()?))),
        12 => Ok(RuntimeType::OptValue(LayoutId(r.u32()?))),
        13 => Ok(RuntimeType::Class(ClassId(r.u32()?))),
        other => Err(format!("metadata: bad runtime type tag {other}")),
    }
}
