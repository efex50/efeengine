//! Binary decoder (SPEC.md section 9 and 9.1). Produces unverified `ModuleData`.

use super::DecodeError;
use super::leb::{self, LebError};
use crate::api::{ApiType, FieldDesc, Param, Prim, StructDesc};
use crate::error::LoadError;
use crate::module::{
    ApiRef, BrTable, DataSegment, EventRef, Export, ExportKind, FuncLines, Function, Global, Import, Inst, Interface, LineEntry,
    MemoryType, ModuleData, Provide, ProvidedEvent,
};
use crate::num::{index, lo32, narrow, wide};
use crate::op::{Op, Shape};
use crate::types::{FuncType, ValType};

type Res<T> = Result<T, LoadError>;

/// Elements reserved up front for a counted vector. A count is only bounded by the bytes
/// left, and an element in memory is up to ~80 times its smallest encoding, so reserving the
/// whole claim would let a small file ask for gigabytes; the vector grows as elements decode.
const RESERVE: usize = 4096;

/// Cursor over a sub-slice; `base` is the absolute offset of `buf[0]` for error reporting.
struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8], base: usize) -> Self {
        Reader { buf, pos: 0, base }
    }

    fn err_at(&self, pos: usize, error: DecodeError) -> LoadError {
        LoadError::Decode { offset: wide(self.base.saturating_add(pos)), error }
    }

    fn err(&self, error: DecodeError) -> LoadError {
        self.err_at(self.pos, error)
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn leb<T>(&mut self, f: fn(&[u8], &mut usize) -> Result<T, LebError>) -> Res<T> {
        let start = self.pos;
        let mut p = self.pos;
        match f(self.buf, &mut p) {
            Ok(v) => {
                self.pos = p;
                Ok(v)
            }
            Err(LebError::UnexpectedEnd) => Err(self.err_at(start, DecodeError::UnexpectedEnd)),
            Err(LebError::TooLong) => Err(self.err_at(start, DecodeError::LebTooLong)),
        }
    }

    fn u32(&mut self) -> Res<u32> {
        self.leb(leb::read_u32)
    }

    fn u64(&mut self) -> Res<u64> {
        self.leb(leb::read_u64)
    }

    fn i32(&mut self) -> Res<i32> {
        self.leb(leb::read_i32)
    }

    fn i64(&mut self) -> Res<i64> {
        self.leb(leb::read_i64)
    }

    fn byte(&mut self) -> Res<u8> {
        match self.buf.get(self.pos) {
            Some(&b) => {
                self.pos = self.pos.saturating_add(1);
                Ok(b)
            }
            None => Err(self.err(DecodeError::UnexpectedEnd)),
        }
    }

    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let found = self.pos.checked_add(n).and_then(|end| Some((end, self.buf.get(self.pos..end)?)));
        match found {
            Some((end, s)) => {
                self.pos = end;
                Ok(s)
            }
            None => Err(self.err(DecodeError::UnexpectedEnd)),
        }
    }

    fn array<const N: usize>(&mut self) -> Res<[u8; N]> {
        let s = self.take(N)?;
        let mut a = [0u8; N];
        a.copy_from_slice(s);
        Ok(a)
    }

    /// A vector count; every element takes at least one byte, so it may not exceed the rest.
    fn count(&mut self) -> Res<usize> {
        let start = self.pos;
        let n = index(self.u32()?);
        if n > self.remaining() {
            return Err(self.err_at(start, DecodeError::CountTooLarge));
        }
        Ok(n)
    }

    fn string(&mut self) -> Res<String> {
        let n = self.count()?;
        let start = self.pos;
        let s = self.take(n)?;
        match std::str::from_utf8(s) {
            Ok(s) => Ok(s.to_owned()),
            Err(_) => Err(self.err_at(start, DecodeError::BadUtf8)),
        }
    }

    fn valtype(&mut self) -> Res<ValType> {
        let at = self.pos;
        let b = self.byte()?;
        ValType::from_byte(b).ok_or_else(|| self.err_at(at, DecodeError::BadValType(b)))
    }

    fn flag(&mut self) -> Res<bool> {
        let at = self.pos;
        match self.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(self.err_at(at, DecodeError::BadFlag(b))),
        }
    }

    fn reg(&mut self) -> Res<u32> {
        let at = self.pos;
        let r = self.u32()?;
        if r > 0xFFFF {
            return Err(self.err_at(at, DecodeError::RegisterTooLarge));
        }
        Ok(r)
    }

    /// Fails with `SectionSizeMismatch` unless everything was consumed.
    fn finish(&self, id: u8) -> Res<()> {
        if self.pos != self.buf.len() {
            return Err(self.err(DecodeError::SectionSizeMismatch(id)));
        }
        Ok(())
    }
}

pub(crate) fn decode(bytes: &[u8]) -> Result<ModuleData, LoadError> {
    let mut r = Reader::new(bytes, 0);
    let magic = r.take(4).map_err(|_| r.err_at(0, DecodeError::UnexpectedEnd))?;
    if magic != super::MAGIC {
        return Err(r.err_at(0, DecodeError::BadMagic));
    }
    let [v0, v1] = r.array::<2>().map_err(|_| r.err_at(4, DecodeError::UnexpectedEnd))?;
    let version = u16::from_le_bytes([v0, v1]);
    if version != super::VERSION {
        return Err(r.err_at(4, DecodeError::BadVersion(version)));
    }
    let stored = u32::from_le_bytes(r.array::<4>().map_err(|_| r.err_at(6, DecodeError::UnexpectedEnd))?);
    let computed = super::checksum(bytes);
    if stored != computed {
        return Err(r.err_at(6, DecodeError::BadChecksum { stored, computed }));
    }

    let mut m = ModuleData::default();
    let mut last_id: u8 = 0;
    let mut code_seen = false;
    while r.remaining() > 0 {
        let id_pos = r.pos;
        let id = r.byte()?;
        let size = index(r.u32()?);
        if size > r.remaining() {
            return Err(r.err_at(id_pos, DecodeError::UnexpectedEnd));
        }
        let base = r.pos;
        let payload = r.take(size)?;
        if id >= 128 {
            continue;
        }
        if !(1..=14).contains(&id) {
            return Err(r.err_at(id_pos, DecodeError::UnknownSection(id)));
        }
        if id <= last_id {
            return Err(r.err_at(id_pos, DecodeError::SectionOutOfOrder(id)));
        }
        last_id = id;
        let mut p = Reader::new(payload, base);
        match id {
            1 => types(&mut p, &mut m)?,
            2 => imports(&mut p, &mut m)?,
            3 => functions(&mut p, &mut m)?,
            4 => table(&mut p, &mut m)?,
            5 => memory(&mut p, &mut m)?,
            6 => globals(&mut p, &mut m)?,
            7 => exports(&mut p, &mut m)?,
            8 => data(&mut p, &mut m)?,
            9 => {
                code_seen = true;
                code(&mut p, &mut m)?;
            }
            10 => names(&mut p, &mut m)?,
            11 => lines(&mut p, &mut m)?,
            12 => api(&mut p, &mut m)?,
            13 => interface(&mut p, &mut m)?,
            _ => events(&mut p, &mut m)?,
        }
        p.finish(id)?;
    }
    if !code_seen && !m.functions.is_empty() {
        return Err(r.err(DecodeError::FunctionCodeMismatch));
    }
    Ok(m)
}

fn types(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.types.reserve(n.min(RESERVE));
    for _ in 0..n {
        let np = p.count()?;
        let mut params = Vec::with_capacity(np.min(RESERVE));
        for _ in 0..np {
            params.push(p.valtype()?);
        }
        let nr = p.count()?;
        let mut results = Vec::with_capacity(nr.min(RESERVE));
        for _ in 0..nr {
            results.push(p.valtype()?);
        }
        m.types.push(FuncType { params, results });
    }
    Ok(())
}

fn imports(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.imports.reserve(n.min(RESERVE));
    for _ in 0..n {
        let namespace = p.string()?;
        let name = p.string()?;
        let type_idx = p.u32()?;
        m.imports.push(Import { namespace, name, type_idx });
    }
    Ok(())
}

fn functions(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.functions.reserve(n.min(RESERVE));
    for _ in 0..n {
        let type_idx = p.u32()?;
        let at = p.pos;
        let nregs = p.u32()?;
        let Ok(nregs) = u16::try_from(nregs) else {
            return Err(p.err_at(at, DecodeError::ValueTooLarge));
        };
        m.functions.push(Function { type_idx, nregs, ..Default::default() });
    }
    Ok(())
}

fn table(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.table.reserve(n.min(RESERVE));
    for _ in 0..n {
        let at = p.pos;
        let v = p.u64()?;
        m.table.push(if v == 0 {
            None
        } else {
            match u32::try_from(v.saturating_sub(1)) {
                Ok(i) => Some(i),
                Err(_) => return Err(p.err_at(at, DecodeError::ValueTooLarge)),
            }
        });
    }
    Ok(())
}

fn memory(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let has_max = p.flag()?;
    let min_pages = p.u32()?;
    let max_pages = if has_max { Some(p.u32()?) } else { None };
    m.memory = MemoryType { min_pages, max_pages };
    Ok(())
}

fn globals(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.globals.reserve(n.min(RESERVE));
    for _ in 0..n {
        let ty = p.valtype()?;
        let mutable = p.flag()?;
        let init = match ty {
            ValType::I32 => u64::from(p.i32()?.cast_unsigned()),
            ValType::I64 => p.i64()?.cast_unsigned(),
            ValType::F32 => u64::from(u32::from_le_bytes(p.array::<4>()?)),
            ValType::F64 => u64::from_le_bytes(p.array::<8>()?),
        };
        m.globals.push(Global { ty, mutable, init });
    }
    Ok(())
}

fn exports(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.exports.reserve(n.min(RESERVE));
    for _ in 0..n {
        let name = p.string()?;
        let at = p.pos;
        let kind = p.byte()?;
        let index = p.u32()?;
        let kind = match kind {
            0 => ExportKind::Func(index),
            1 => ExportKind::Global(index),
            b => return Err(p.err_at(at, DecodeError::BadExportKind(b))),
        };
        m.exports.push(Export { name, kind });
    }
    Ok(())
}

fn data(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.data.reserve(n.min(RESERVE));
    for _ in 0..n {
        let offset = p.u64()?;
        let len = p.count()?;
        let bytes = p.take(len)?.to_vec();
        m.data.push(DataSegment { offset, bytes });
    }
    Ok(())
}

fn code(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let at = p.pos;
    let n = index(p.u32()?);
    if n != m.functions.len() {
        return Err(p.err_at(at, DecodeError::FunctionCodeMismatch));
    }
    for f in &mut m.functions {
        let count = p.count()?;
        let mut insts = Vec::with_capacity(count.min(RESERVE));
        let mut br_tables = Vec::new();
        for _ in 0..count {
            insts.push(inst(p, &mut br_tables)?);
        }
        f.code = insts;
        f.br_tables = br_tables;
    }
    Ok(())
}

fn inst(p: &mut Reader, br_tables: &mut Vec<BrTable>) -> Res<Inst> {
    let at = p.pos;
    let code = p.u32()?;
    let op = u16::try_from(code).ok().and_then(Op::from_u16).ok_or_else(|| p.err_at(at, DecodeError::UnknownOpcode(u64::from(code))))?;
    let (a, b, c) = match op.shape() {
        Shape::None => (0, 0, 0),
        Shape::D => (p.reg()?, 0, 0),
        Shape::DA => (p.reg()?, p.reg()?, 0),
        Shape::DAB | Shape::ABC => (p.reg()?, p.reg()?, p.reg()?),
        Shape::ConstI32 => {
            let d = p.reg()?;
            (d, p.i32()?.cast_unsigned(), 0)
        }
        Shape::ConstF32 => {
            let d = p.reg()?;
            (d, u32::from_le_bytes(p.array::<4>()?), 0)
        }
        Shape::ConstI64 => {
            let d = p.reg()?;
            let v = p.i64()?.cast_unsigned();
            (d, lo32(v), lo32(v >> 32))
        }
        Shape::ConstF64 => {
            let d = p.reg()?;
            let v = u64::from_le_bytes(p.array::<8>()?);
            (d, lo32(v), lo32(v >> 32))
        }
        Shape::Select => {
            let d = p.reg()?;
            let cond = p.reg()?;
            let ra = p.reg()?;
            let rb = p.reg()?;
            (d, cond, ra | (rb << 16))
        }
        Shape::Load | Shape::Store => {
            let x = p.reg()?;
            let base = p.reg()?;
            (x, base, p.u32()?)
        }
        Shape::GlobalGet => {
            let d = p.reg()?;
            (d, p.u32()?, 0)
        }
        Shape::GlobalSet => {
            let g = p.u32()?;
            (g, p.reg()?, 0)
        }
        Shape::Jmp => (p.u32()?, 0, 0),
        Shape::Br => {
            let r = p.reg()?;
            (r, p.u32()?, 0)
        }
        Shape::BrTable => {
            let r = p.reg()?;
            let n = p.count()?;
            let mut targets = Vec::with_capacity(n.min(RESERVE));
            for _ in 0..n {
                targets.push(p.u32()?);
            }
            let default = p.u32()?;
            let idx = narrow(br_tables.len());
            br_tables.push(BrTable { targets, default });
            (r, idx, 0)
        }
        Shape::Call => (p.u32()?, p.reg()?, 0),
        Shape::CallIndirect => {
            let ty = p.u32()?;
            let r = p.reg()?;
            (ty, r, p.reg()?)
        }
        Shape::Ret => (p.reg()?, 0, 0),
    };
    Ok(Inst { op, a, b, c })
}

/// Section 12: `u64` hash (8 bytes little-endian), then `vec((string namespace, uleb version))`.
fn api(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let hash = u64::from_le_bytes(p.array::<8>()?);
    let n = p.count()?;
    let mut namespaces = Vec::with_capacity(n.min(RESERVE));
    for _ in 0..n {
        let name = p.string()?;
        let version = p.u32()?;
        namespaces.push((name, version));
    }
    m.api = Some(ApiRef { hash, namespaces });
    Ok(())
}

/// Section 13 (SPEC.md 9.2): `scratch, vec(struct), vec(provide), vec(pevent)`. Vectors grow
/// by push: the elements are much larger than the one byte per element `count` guarantees.
fn interface(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let scratch = if p.flag()? { Some((p.u64()?, p.u32()?)) } else { None };
    let mut structs = Vec::new();
    for _ in 0..p.count()? {
        structs.push(struct_desc(p)?);
    }
    let mut provides = Vec::new();
    for _ in 0..p.count()? {
        let name = p.string()?;
        let func = p.u32()?;
        let doc = p.string()?;
        let params = param_list(p)?;
        let results = param_list(p)?;
        provides.push(Provide { name, func, doc, params, results });
    }
    let mut events = Vec::new();
    for _ in 0..p.count()? {
        let name = p.string()?;
        let payload = if p.flag()? { Some(p.string()?) } else { None };
        let doc = p.string()?;
        events.push(ProvidedEvent { name, payload, doc });
    }
    m.interface = Some(Interface { scratch, structs, provides, events });
    Ok(())
}

/// Section 14 (SPEC.md 9.3): `vec(eventref)`; eventref = `string namespace, string name,
/// flag byte; if 1: string struct name, uleb size`. Grows by push.
fn events(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    for _ in 0..p.count()? {
        let namespace = p.string()?;
        let name = p.string()?;
        let payload = if p.flag()? { Some((p.string()?, p.u32()?)) } else { None };
        m.events.push(EventRef { namespace, name, payload });
    }
    Ok(())
}

fn struct_desc(p: &mut Reader) -> Res<StructDesc> {
    let name = p.string()?;
    let owner = p.string()?;
    let component = if p.flag()? { Some(u32::from_le_bytes(p.array::<4>()?)) } else { None };
    let doc = p.string()?;
    let size = p.u32()?;
    let align = p.u32()?;
    let mut fields = Vec::new();
    for _ in 0..p.count()? {
        let name = p.string()?;
        let at = p.pos;
        let b = p.byte()?;
        let ty = prim(b).ok_or_else(|| p.err_at(at, DecodeError::BadPrim(b)))?;
        let count = p.u32()?;
        let offset = p.u32()?;
        let doc = p.string()?;
        fields.push(FieldDesc { name, offset, ty, count, doc });
    }
    Ok(StructDesc { name, size, align, fields, doc, owner, component, readonly: false })
}

fn param_list(p: &mut Reader) -> Res<Vec<Param>> {
    let mut out = Vec::new();
    for _ in 0..p.count()? {
        let name = p.string()?;
        let at = p.pos;
        let ty = match p.byte()? {
            0 => ApiType::I32,
            1 => ApiType::I64,
            2 => ApiType::F32,
            3 => ApiType::F64,
            4 => ApiType::Bool,
            5 => ApiType::Entity,
            6 => ApiType::Str,
            7 => ApiType::Bytes,
            8 => ApiType::Struct(p.string()?),
            b => return Err(p.err_at(at, DecodeError::BadApiType(b))),
        };
        out.push(Param { name, ty });
    }
    Ok(out)
}

fn prim(b: u8) -> Option<Prim> {
    Some(match b {
        0 => Prim::U8,
        1 => Prim::I8,
        2 => Prim::U16,
        3 => Prim::I16,
        4 => Prim::U32,
        5 => Prim::I32,
        6 => Prim::U64,
        7 => Prim::I64,
        8 => Prim::F32,
        9 => Prim::F64,
        10 => Prim::Bool,
        11 => Prim::Entity,
        _ => return None,
    })
}

fn names(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.names.funcs.reserve(n.min(RESERVE));
    for _ in 0..n {
        let f = p.u32()?;
        let s = p.string()?;
        m.names.funcs.push((f, s));
    }
    let n = p.count()?;
    m.names.regs.reserve(n.min(RESERVE));
    for _ in 0..n {
        let f = p.u32()?;
        let reg = p.u32()?;
        let s = p.string()?;
        m.names.regs.push((f, reg, s));
    }
    Ok(())
}

fn lines(p: &mut Reader, m: &mut ModuleData) -> Res<()> {
    let n = p.count()?;
    m.lines.files.reserve(n.min(RESERVE));
    for _ in 0..n {
        let s = p.string()?;
        m.lines.files.push(s);
    }
    let n = p.count()?;
    m.lines.funcs.reserve(n.min(RESERVE));
    for _ in 0..n {
        let func = p.u32()?;
        let ne = p.count()?;
        let mut entries = Vec::with_capacity(ne.min(RESERVE));
        for _ in 0..ne {
            let inst = p.u32()?;
            let file = p.u32()?;
            let line = p.u32()?;
            let column = p.u32()?;
            entries.push(LineEntry { inst, file, line, column });
        }
        m.lines.funcs.push(FuncLines { func, entries });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
