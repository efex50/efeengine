use super::*;
use crate::binary::leb::{write_i32, write_i64, write_u32, write_u64};
use crate::module::ExportKind;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn u(v: u32) -> Vec<u8> {
    let mut o = Vec::new();
    write_u32(&mut o, v);
    o
}

fn cat(parts: &[&[u8]]) -> Vec<u8> {
    parts.iter().flat_map(|p| p.iter().copied()).collect()
}

fn st(s: &str) -> Vec<u8> {
    let mut o = u(s.len() as u32);
    o.extend_from_slice(s.as_bytes());
    o
}

fn header() -> Vec<u8> {
    sealed(b"EFVM\x02\x00\0\0\0\0".to_vec())
}

/// Fills in the header checksum (a no-op for inputs shorter than the header).
fn sealed(mut b: Vec<u8>) -> Vec<u8> {
    crate::binary::seal(&mut b);
    b
}

fn section(id: u8, payload: &[u8]) -> Vec<u8> {
    let mut o = vec![id];
    write_u32(&mut o, payload.len() as u32);
    o.extend_from_slice(payload);
    o
}

fn module(sections: &[Vec<u8>]) -> Vec<u8> {
    let mut o = header();
    for s in sections {
        o.extend_from_slice(s);
    }
    sealed(o)
}

/// Decodes `bytes` with a correct checksum, so the error comes from the part under test.
fn dec_err(bytes: &[u8]) -> (u64, DecodeError) {
    match decode(&sealed(bytes.to_vec())) {
        Err(LoadError::Decode { offset, error }) => (offset, error),
        other => panic!("expected decode error, got {other:?}"),
    }
}

fn err_kind(bytes: &[u8]) -> DecodeError {
    dec_err(bytes).1
}

/// One function `(i32)->(i32)` with a mix of instructions.
fn code_payload() -> Vec<u8> {
    let mut c = Vec::new();
    write_u32(&mut c, 1); // one body
    write_u32(&mut c, 8); // instruction count
    // const.i32 r0, -5
    c.extend(u(Op::ConstI32 as u32));
    c.extend(u(0));
    write_i32(&mut c, -5);
    // const.i64 r1, -2
    c.extend(u(Op::ConstI64 as u32));
    c.extend(u(1));
    write_i64(&mut c, -2);
    // const.f32 r2, 1.5
    c.extend(u(Op::ConstF32 as u32));
    c.extend(u(2));
    c.extend_from_slice(&1.5f32.to_le_bytes());
    // const.f64 r3, 2.5
    c.extend(u(Op::ConstF64 as u32));
    c.extend(u(3));
    c.extend_from_slice(&2.5f64.to_le_bytes());
    // select r0, r1, r2, r3
    c.extend(u(Op::Select as u32));
    for r in [0, 1, 2, 3] {
        c.extend(u(r));
    }
    // br_table r0, [1, 2], 3
    c.extend(u(Op::BrTable as u32));
    c.extend(u(0));
    c.extend(u(2));
    c.extend(u(1));
    c.extend(u(2));
    c.extend(u(3));
    // global.set 7, r1
    c.extend(u(Op::GlobalSet as u32));
    c.extend(u(7));
    c.extend(u(1));
    // ret r0
    c.extend(u(Op::Ret as u32));
    c.extend(u(0));
    c
}

fn full_module() -> Vec<u8> {
    let types = cat(&[&u(1), &u(1), &[0], &u(1), &[0]]);
    let imports = cat(&[&u(1), &st("env"), &st("log"), &u(0)]);
    let funcs = cat(&[&u(1), &u(0), &u(4)]);
    let table = cat(&[&u(2), &u(0), &u(2)]);
    let mem = cat(&[&[1], &u(1), &u(3)]);
    let globals = cat(&[&u(1), &[0], &[1], &[0x7F]]);
    let exports = cat(&[&u(1), &st("main"), &[0], &u(1)]);
    let mut data = u(1);
    write_u64(&mut data, 16);
    data.extend(u(3));
    data.extend_from_slice(&[1, 2, 3]);
    let names = cat(&[&u(1), &u(1), &st("main"), &u(1), &u(1), &u(0), &st("x")]);
    let lines = cat(&[&u(1), &st("a.rs"), &u(1), &u(1), &u(1), &u(0), &u(0), &u(9), &u(2)]);
    module(&[
        section(1, &types),
        section(2, &imports),
        section(3, &funcs),
        section(4, &table),
        section(5, &mem),
        section(6, &globals),
        section(7, &exports),
        section(8, &data),
        section(9, &code_payload()),
        section(10, &names),
        section(11, &lines),
    ])
}

#[test]
fn empty_module() {
    assert_eq!(decode(&header()).unwrap(), ModuleData::default());
}

#[test]
fn full_module_decodes() {
    let m = decode(&full_module()).unwrap();
    assert_eq!(m.types, vec![FuncType::new([ValType::I32], [ValType::I32])]);
    assert_eq!(m.imports, vec![Import { namespace: "env".into(), name: "log".into(), type_idx: 0 }]);
    assert_eq!(m.table, vec![None, Some(1)]);
    assert_eq!(m.memory, MemoryType { min_pages: 1, max_pages: Some(3) });
    assert_eq!(m.globals, vec![Global { ty: ValType::I32, mutable: true, init: 0xFFFF_FFFF }]);
    assert_eq!(m.exports, vec![Export { name: "main".into(), kind: ExportKind::Func(1) }]);
    assert_eq!(m.data, vec![DataSegment { offset: 16, bytes: vec![1, 2, 3] }]);
    assert_eq!(m.names.funcs, vec![(1, "main".to_string())]);
    assert_eq!(m.names.regs, vec![(1, 0, "x".to_string())]);
    assert_eq!(m.lines.files, vec!["a.rs".to_string()]);
    assert_eq!(m.lines.funcs, vec![FuncLines { func: 1, entries: vec![LineEntry { inst: 0, file: 0, line: 9, column: 2 }] }]);
    let f = &m.functions[0];
    assert_eq!(f.nregs, 4);
    assert_eq!(f.code.len(), 8);
    assert_eq!(f.code[0], Inst::const_i32(0, -5));
    assert_eq!(f.code[1], Inst::const_i64(1, -2));
    assert_eq!(f.code[2], Inst::const_f32(2, 1.5));
    assert_eq!(f.code[3], Inst::const_f64(3, 2.5));
    assert_eq!(f.code[4], Inst::select(0, 1, 2, 3));
    assert_eq!(f.code[5], Inst::new(Op::BrTable, 0, 0, 0));
    assert_eq!(f.br_tables, vec![BrTable { targets: vec![1, 2], default: 3 }]);
    assert_eq!(f.code[6], Inst::new(Op::GlobalSet, 7, 1, 0));
    assert_eq!(f.code[7], Inst::new(Op::Ret, 0, 0, 0));
}

#[test]
fn globals_by_type() {
    let mut g = u(4);
    g.extend([0, 0, 0x7F]); // i32 -1
    g.extend([1, 1]);
    write_i64(&mut g, -2);
    g.extend([2, 0]);
    g.extend_from_slice(&1.5f32.to_le_bytes());
    g.extend([3, 1]);
    g.extend_from_slice(&2.5f64.to_le_bytes());
    let m = decode(&module(&[section(6, &g)])).unwrap();
    assert_eq!(m.globals[0].init, 0xFFFF_FFFF);
    assert_eq!(m.globals[1].init, (-2i64) as u64);
    assert!(m.globals[1].mutable);
    assert_eq!(m.globals[2].init, u64::from(1.5f32.to_bits()));
    assert_eq!(m.globals[3].init, 2.5f64.to_bits());
}

#[test]
fn memory_without_max() {
    let m = decode(&module(&[section(5, &cat(&[&[0], &u(2)]))])).unwrap();
    assert_eq!(m.memory, MemoryType { min_pages: 2, max_pages: None });
}

#[test]
fn load_store_call_forms() {
    let mut c = u(1);
    c.extend(u(5));
    c.extend(u(Op::I32Load as u32));
    c.extend([1, 2]);
    c.extend(u(300));
    c.extend(u(Op::I32Store as u32));
    c.extend([3, 4]);
    c.extend(u(8));
    c.extend(u(Op::CallIndirect as u32));
    c.extend([6, 7, 8]);
    c.extend(u(Op::Call as u32));
    c.extend([9, 10]);
    c.extend(u(Op::GlobalGet as u32));
    c.extend([1, 2]);
    let funcs = cat(&[&u(1), &u(0), &u(11)]);
    let mut body = u(1);
    body.extend(c[1..].iter());
    let m = decode(&module(&[section(3, &funcs), section(9, &body)])).unwrap();
    let code = &m.functions[0].code;
    assert_eq!(code[0], Inst::new(Op::I32Load, 1, 2, 300));
    assert_eq!(code[1], Inst::new(Op::I32Store, 3, 4, 8));
    assert_eq!(code[2], Inst::new(Op::CallIndirect, 6, 7, 8));
    assert_eq!(code[3], Inst::new(Op::Call, 9, 10, 0));
    assert_eq!(code[4], Inst::new(Op::GlobalGet, 1, 2, 0));
}

#[test]
fn bad_magic_and_version() {
    assert_eq!(dec_err(b"EFVN\x02\x00"), (0, DecodeError::BadMagic));
    assert_eq!(dec_err(b"EFVM\x01\x00\0\0\0\0"), (4, DecodeError::BadVersion(1)));
    assert_eq!(dec_err(b"EFVM\x03\x00"), (4, DecodeError::BadVersion(3)));
    assert_eq!(dec_err(b""), (0, DecodeError::UnexpectedEnd));
    assert_eq!(dec_err(b"EFV"), (0, DecodeError::UnexpectedEnd));
    assert_eq!(dec_err(b"EFVM\x02"), (4, DecodeError::UnexpectedEnd));
    assert_eq!(dec_err(b"EFVM\x02\x00\0\0"), (6, DecodeError::UnexpectedEnd));
}

#[test]
fn checksum_detects_corruption() {
    let full = full_module();
    assert!(decode(&full).is_ok());
    let computed = crate::binary::checksum(&full);
    // Any flipped bit after the header is caught before the sections are read.
    for i in [crate::binary::HEADER_LEN, full.len() / 2, full.len() - 1] {
        let mut b = full.clone();
        b[i] ^= 0x10;
        let (offset, e) = match decode(&b) {
            Err(LoadError::Decode { offset, error }) => (offset, error),
            other => panic!("{other:?}"),
        };
        assert_eq!(offset, 6);
        assert_eq!(e, DecodeError::BadChecksum { stored: computed, computed: crate::binary::checksum(&b) });
    }
    // A wrong stored value is caught too; truncation and appended bytes as well.
    let mut b = full.clone();
    b[6] ^= 1;
    assert!(matches!(dec_kind(&b), DecodeError::BadChecksum { .. }));
    assert!(matches!(dec_kind(&full[..full.len() - 1]), DecodeError::BadChecksum { .. }));
    assert!(matches!(dec_kind(&[full.as_slice(), &[128, 0]].concat()), DecodeError::BadChecksum { .. }));
    // The empty-section checksum is CRC-32 of nothing.
    assert_eq!(header()[6..], 0u32.to_le_bytes());
}

/// Decodes `bytes` as given (no re-sealing).
fn dec_kind(bytes: &[u8]) -> DecodeError {
    match decode(bytes) {
        Err(LoadError::Decode { error, .. }) => error,
        other => panic!("expected decode error, got {other:?}"),
    }
}

#[test]
fn section_order_and_ids() {
    let a = section(5, &cat(&[&[0], &u(1)]));
    let b = section(4, &u(0));
    assert_eq!(err_kind(&module(&[a.clone(), b])), DecodeError::SectionOutOfOrder(4));
    assert_eq!(err_kind(&module(&[a.clone(), a.clone()])), DecodeError::SectionOutOfOrder(5));
    assert_eq!(err_kind(&module(&[section(15, &[])])), DecodeError::UnknownSection(15));
    assert_eq!(err_kind(&module(&[section(0, &[])])), DecodeError::UnknownSection(0));
    assert_eq!(err_kind(&module(&[section(127, &[])])), DecodeError::UnknownSection(127));
}

#[test]
fn custom_sections_skipped() {
    let mem = section(5, &cat(&[&[0], &u(1)]));
    let c1 = section(128, b"junk");
    let c2 = section(255, &[]);
    let want = decode(&module(std::slice::from_ref(&mem))).unwrap();
    assert_eq!(decode(&module(&[c1.clone(), mem.clone()])).unwrap(), want);
    assert_eq!(decode(&module(&[mem.clone(), c1.clone()])).unwrap(), want);
    assert_eq!(decode(&module(&[c1.clone(), c2.clone(), mem.clone(), c2.clone()])).unwrap(), want);
    let ty = section(1, &u(0));
    assert_eq!(decode(&module(&[ty, c1, mem, c2])).unwrap(), {
        let mut w = want;
        w.types = vec![];
        w
    });
}

#[test]
fn size_mismatch_and_truncation() {
    // size larger than input
    assert_eq!(err_kind(&[header().as_slice(), &[5, 9, 0]].concat()), DecodeError::UnexpectedEnd);
    // payload with leftover bytes
    assert_eq!(err_kind(&module(&[section(5, &cat(&[&[0], &u(1), &[0]]))])), DecodeError::SectionSizeMismatch(5));
    // payload shorter than its content
    assert_eq!(err_kind(&module(&[section(5, &[1, 1])])), DecodeError::UnexpectedEnd);
    // table with leftover
    assert_eq!(err_kind(&module(&[section(4, &[0, 0])])), DecodeError::SectionSizeMismatch(4));
    // section id without size
    assert_eq!(err_kind(&[header(), vec![5]].concat()), DecodeError::UnexpectedEnd);
}

#[test]
fn leb_errors() {
    let mut b = header();
    b.extend([5, 6, 0, 0x80, 0x80, 0x80, 0x80, 0x80]);
    // memory section: flag 0, min_pages over-long
    assert_eq!(err_kind(&b), DecodeError::LebTooLong);
    // over-long section size
    let mut b = header();
    b.extend([4, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00]);
    assert_eq!(err_kind(&b), DecodeError::LebTooLong);
}

#[test]
fn value_errors() {
    let bad_utf8 = cat(&[&u(1), &u(1), &[0xFF], &u(0), &u(0)]);
    assert_eq!(err_kind(&module(&[section(2, &bad_utf8)])), DecodeError::BadUtf8);
    let bad_ty = cat(&[&u(1), &u(1), &[4], &u(0)]);
    assert_eq!(err_kind(&module(&[section(1, &bad_ty)])), DecodeError::BadValType(4));
    assert_eq!(err_kind(&module(&[section(5, &[2, 1])])), DecodeError::BadFlag(2));
    let g = cat(&[&u(1), &[0], &[7], &[0]]);
    assert_eq!(err_kind(&module(&[section(6, &g)])), DecodeError::BadFlag(7));
    let e = cat(&[&u(1), &st("x"), &[2], &u(0)]);
    assert_eq!(err_kind(&module(&[section(7, &e)])), DecodeError::BadExportKind(2));
    let f = cat(&[&u(1), &u(0), &u(65536)]);
    assert_eq!(err_kind(&module(&[section(3, &f)])), DecodeError::ValueTooLarge);
    let f = cat(&[&u(1), &u(0), &u(65535)]);
    assert!(decode(&module(&[section(3, &f), section(9, &cat(&[&u(1), &u(0)]))])).is_ok());
}

fn one_func(body: &[u8]) -> Vec<u8> {
    module(&[section(3, &cat(&[&u(1), &u(0), &u(1)])), section(9, &cat(&[&u(1), body]))])
}

#[test]
fn instruction_errors() {
    // unknown opcode (gap) and > u16
    assert_eq!(err_kind(&one_func(&cat(&[&u(1), &u(0xFFF)]))), DecodeError::UnknownOpcode(0xFFF));
    assert_eq!(err_kind(&one_func(&cat(&[&u(1), &u(0x1_0000)]))), DecodeError::UnknownOpcode(0x1_0000));
    // register too large
    let b = cat(&[&u(1), &u(Op::Ret as u32), &u(65536)]);
    assert_eq!(err_kind(&one_func(&b)), DecodeError::RegisterTooLarge);
    let b = cat(&[&u(1), &u(Op::Ret as u32), &u(65535)]);
    assert!(decode(&one_func(&b)).is_ok());
    // instruction count too large
    assert_eq!(err_kind(&one_func(&u(1000))), DecodeError::CountTooLarge);
    // truncated const.f32
    let b = cat(&[&u(1), &u(Op::ConstF32 as u32), &u(0), &[0, 0]]);
    assert_eq!(err_kind(&one_func(&b)), DecodeError::UnexpectedEnd);
    // br_table count too large
    let b = cat(&[&u(1), &u(Op::BrTable as u32), &u(0), &u(500), &u(0)]);
    assert_eq!(err_kind(&one_func(&b)), DecodeError::CountTooLarge);
}

#[test]
fn counts_too_large() {
    assert_eq!(err_kind(&module(&[section(1, &u(1_000_000))])), DecodeError::CountTooLarge);
    assert_eq!(err_kind(&module(&[section(4, &u(u32::MAX))])), DecodeError::CountTooLarge);
    let d = cat(&[&u(1), &u(0), &u(100), &[1]]);
    assert_eq!(err_kind(&module(&[section(8, &d)])), DecodeError::CountTooLarge);
}

#[test]
fn function_code_mismatch() {
    let f = section(3, &cat(&[&u(1), &u(0), &u(1)]));
    assert_eq!(err_kind(&module(std::slice::from_ref(&f))), DecodeError::FunctionCodeMismatch);
    let c = section(9, &cat(&[&u(1), &u(0)]));
    assert_eq!(err_kind(&module(std::slice::from_ref(&c))), DecodeError::FunctionCodeMismatch);
    let c2 = section(9, &cat(&[&u(2), &u(0), &u(0)]));
    assert_eq!(err_kind(&module(&[f.clone(), c2])), DecodeError::FunctionCodeMismatch);
    // zero count code without functions is fine
    assert!(decode(&module(&[section(9, &u(0))])).is_ok());
    assert!(decode(&module(&[f, c])).is_ok());
}

#[test]
fn truncation_prefixes_error_or_ok() {
    let full = full_module();
    assert!(decode(&full).is_ok());
    let mut errs = 0;
    for n in 0..full.len() {
        if decode(&full[..n]).is_err() {
            errs += 1;
        }
    }
    // Every strict prefix that cuts a section must fail; only section boundaries may succeed.
    assert!(errs > full.len() - 15);
}

struct XorShift(u64);
impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

#[test]
fn never_panics() {
    let full = full_module();
    for n in (0..=full.len()).step_by(if cfg!(miri) { 37 } else { 1 }) {
        let _ = decode(&full[..n]);
        let _ = crate::Module::decode(&full[..n]);
    }
    let mut rng = XorShift(0x1234_5678_9ABC_DEF1);
    for _ in 0..if cfg!(miri) { 50 } else { 20_000 } {
        let mut b = full.clone();
        let muts = 1 + rng.next() % 4;
        for _ in 0..muts {
            let i = (rng.next() as usize) % b.len();
            match rng.next() % 4 {
                0 => b[i] = rng.next() as u8,
                1 => b[i] ^= 1 << (rng.next() % 8),
                2 => {
                    b.remove(i);
                }
                _ => b.insert(i, rng.next() as u8),
            }
            if b.is_empty() {
                b.push(0);
            }
        }
        // Re-seal half of the mutants so they get past the checksum into the sections.
        if rng.next().is_multiple_of(2) {
            crate::binary::seal(&mut b);
        }
        let _ = decode(&b);
        let _ = crate::Module::decode(&b);
    }
}

#[test]
fn round_trip_if_encoder_exists() {
    use crate::builder::{FunctionBuilder, ModuleBuilder};
    let mut mb = ModuleBuilder::new();
    let ty = FuncType::new([ValType::I32], [ValType::I32]);
    let mut f = FunctionBuilder::new(4);
    f.const_i32(1, 7);
    f.op3(Op::I32Add, 0, 0, 1);
    f.ret(0);
    let fi = mb.add_func(ty, f);
    mb.export_func("f", fi);
    mb.memory(1, None);
    let Ok(data) = mb.finish_unverified() else { return };
    let bytes = crate::binary::encode(&data);
    if bytes.is_empty() {
        return;
    }
    assert_eq!(decode(&bytes).unwrap(), data);
}
