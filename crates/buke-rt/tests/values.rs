//! Standalone integration tests for P3 boxed value runtime (`HeapObj::Value`, `buke.value_*`,
//! `get_attr`, `with_attr`, equality, formatting, GC non-tracing, quotas and malformed inputs).

use std::sync::Arc;

use buke::abi::{
    self, BINOP_EQ, BINOP_IN, BINOP_NE, CANON_NAN, LANE_BUF_CAP, LANE_BUF_PTR, MAX_VALUE_LANES, NULL, RootMaps, T_VALUE, TRUE, box_bool,
    box_f64, box_func, box_int48, box_obj, box_sym, decode,
};
use buke::metadata::{LayoutId, RuntimeMeta, SymbolId, ValueElemDesc, ValueFieldDesc, ValueFieldKind, ValueKind, ValueLayout};
use buke::structs;
use buke_rt::{BukeHeap, BukeHost, BukeQuota, drive_gc, register};
use efevm::ValType::{I32, I64};
use efevm::api::MAX_COMPONENT_BYTES;
use efevm::{
    Exit, FieldDesc, FuncType, FunctionBuilder, HostRegistry, Instance, Limits, Module, ModuleBuilder, Op, Prim, StructDesc, Trap,
};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

const L_VEC2: u32 = 0;
const L_VEC3: u32 = 1;
const L_TRANSFORM: u32 = 3;
const L_MIXED: u32 = 4;
const L_MOD_HP: u32 = 5;
const L_ZERO: u32 = 6;
const L_MAX: u32 = 7;

const S_X: u32 = 0;
const S_Y: u32 = 1;
const S_POS: u32 = 2;
const S_ROT: u32 = 3;
const S_OPAQUE_I32: u32 = 5;
const S_U8: u32 = 9;
const S_I8: u32 = 10;
const S_U16: u32 = 11;
const S_I16: u32 = 12;
const S_U32: u32 = 13;
const S_I32: u32 = 14;
const S_U64: u32 = 15;
const S_I64: u32 = 16;
const S_F64: u32 = 18;
const S_BOOL: u32 = 19;
const S_ENT: u32 = 20;
const S_MISSING: u32 = 22;

struct ValueHost {
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    roots: Option<Arc<RootMaps>>,
    meta: Option<Arc<RuntimeMeta>>,
}

impl ValueHost {
    fn new(meta: Option<Arc<RuntimeMeta>>) -> Self {
        Self { heap: None, quota: BukeQuota::default(), roots: None, meta }
    }

    fn with_quota(meta: Option<Arc<RuntimeMeta>>, quota: BukeQuota) -> Self {
        Self { heap: None, quota, roots: None, meta }
    }
}

impl BukeHost for ValueHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        let q = self.quota;
        Ok(self.heap.get_or_insert_with(|| BukeHeap::new(q)))
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        self.heap.as_ref()
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        self.roots.clone()
    }

    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        self.meta.clone()
    }
}

fn transform_desc() -> StructDesc {
    let mut d = StructDesc::new("Transform", 20, 4)
        .field(FieldDesc::new("position", 0, Prim::F32, 2))
        .field(FieldDesc::new("rotation", 8, Prim::F32, 1))
        .field(FieldDesc::new("scale", 12, Prim::F32, 2));
    d.component = Some(11);
    d
}

fn mixed_desc() -> StructDesc {
    // Covers every primitive width/sign, bool, entity, padding, a Vec2, and opaque arrays.
    let mut d = StructDesc::repr_c(
        "MixedAll",
        "test",
        "",
        &[
            ("a_u8".into(), Prim::U8, 1, String::new()),
            ("a_i8".into(), Prim::I8, 1, String::new()),
            ("a_u16".into(), Prim::U16, 1, String::new()),
            ("a_i16".into(), Prim::I16, 1, String::new()),
            ("a_u32".into(), Prim::U32, 1, String::new()),
            ("a_i32".into(), Prim::I32, 1, String::new()),
            ("a_u64".into(), Prim::U64, 1, String::new()),
            ("a_i64".into(), Prim::I64, 1, String::new()),
            ("a_f32".into(), Prim::F32, 1, String::new()),
            ("a_f64".into(), Prim::F64, 1, String::new()),
            ("a_bool".into(), Prim::Bool, 1, String::new()),
            ("a_ent".into(), Prim::Entity, 1, String::new()),
            ("pos".into(), Prim::F32, 2, String::new()),
            ("op_i32".into(), Prim::I32, 3, String::new()),
            ("op_f32".into(), Prim::F32, 5, String::new()),
            ("op_bool".into(), Prim::Bool, 2, String::new()),
            ("op_ent".into(), Prim::Entity, 2, String::new()),
        ],
    )
    .unwrap();
    d.component = Some(42);
    d
}

fn mod_hp_desc() -> StructDesc {
    let mut d = StructDesc::repr_c("mod:coins/Health", "mod:coins", "", &[("hp".into(), Prim::I32, 1, String::new())]).unwrap();
    d.component = Some(77);
    d
}

fn sample_meta() -> RuntimeMeta {
    let symbols = vec![
        "x", "y", "position", "rotation", "scale", "op_i32", "op_f32", "op_bool", "op_ent", "a_u8", "a_i8", "a_u16", "a_i16", "a_u32",
        "a_i32", "a_u64", "a_i64", "a_f32", "a_f64", "a_bool", "a_ent", "hp", "missing",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let mut layouts = structs::synthetic_value_layouts().to_vec();
    layouts.push(structs::value_layout_of_desc(&transform_desc()).unwrap());
    layouts.push(structs::value_layout_of_desc(&mixed_desc()).unwrap());
    layouts.push(structs::value_layout_of_desc(&mod_hp_desc()).unwrap());
    layouts.push(structs::value_layout_of_desc(&StructDesc::new("Empty", 0, 1)).unwrap());
    layouts.push(
        structs::value_layout_of_desc(&StructDesc::new("MaxArr", MAX_VALUE_LANES, 1).field(FieldDesc::new(
            "b",
            0,
            Prim::U8,
            MAX_VALUE_LANES,
        )))
        .unwrap(),
    );
    assert_eq!(layouts[L_TRANSFORM as usize].name, "Transform");
    assert_eq!(layouts[L_MIXED as usize].name, "MixedAll");
    assert_eq!(layouts[L_MOD_HP as usize].name, "mod:coins/Health");
    assert_eq!(layouts[L_ZERO as usize].name, "Empty");
    assert_eq!(layouts[L_MAX as usize].name, "MaxArr");
    let meta = RuntimeMeta { symbols, layouts, ..Default::default() };
    meta.validate().unwrap();
    meta
}

fn registry() -> HostRegistry<ValueHost> {
    let mut r = HostRegistry::new();
    register(&mut r).unwrap();
    r
}

fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap();
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

fn roots_everywhere(m: &Module, regs: &[u16], globals: &[u32]) -> RootMaps {
    let d = m.data();
    let mut maps = RootMaps { globals: globals.to_vec(), ..Default::default() };
    for (i, f) in d.functions.iter().enumerate() {
        let idx = (d.imports.len() + i) as u32;
        for (pc, inst) in f.code.iter().enumerate() {
            if matches!(inst.op, Op::Call | Op::CallIndirect) {
                maps.sites.insert((idx, pc as u32 + 1), regs.to_vec());
            }
        }
    }
    maps
}

fn run_call(host: &mut ValueHost, module: &Module, func: &str, args: &[u64]) -> Result<Vec<u64>, Trap> {
    let r = registry();
    let mut inst = Instance::new(module, &r.imports(), Limits::default()).unwrap();
    let fiber = inst.spawn(func, args).unwrap();
    let (exit, _) = drive_gc(&mut inst, fiber, host, 100_000, |_| Vec::new());
    match exit {
        Exit::Done => Ok(inst.results(fiber).unwrap_or(&[]).to_vec()),
        Exit::Trap(t) => Err(t),
        other => panic!("unexpected exit {other:?}"),
    }
}

fn run_with_instance(host: &mut ValueHost, module: &Module, func: &str, args: &[u64]) -> (Result<Vec<u64>, Trap>, Instance<ValueHost>) {
    let r = registry();
    let mut inst = Instance::new(module, &r.imports(), Limits::default()).unwrap();
    let fiber = inst.spawn(func, args).unwrap();
    let (exit, _) = drive_gc(&mut inst, fiber, host, 100_000, |_| Vec::new());
    let res = match exit {
        Exit::Done => Ok(inst.results(fiber).unwrap_or(&[]).to_vec()),
        Exit::Trap(t) => Err(t),
        other => panic!("unexpected exit {other:?}"),
    };
    (res, inst)
}

fn lanes_bytes(lanes: &[u64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(lanes.len() * 8);
    for &l in lanes {
        out.extend_from_slice(&l.to_le_bytes());
    }
    out
}

fn bytes_to_lanes(bytes: &[u8]) -> Vec<u64> {
    bytes.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c)).collect()
}

fn host_trap(r: Result<impl std::fmt::Debug, Trap>) -> String {
    match r {
        Err(Trap::Host(m)) => m,
        other => panic!("expected Trap::Host, got {other:?}"),
    }
}

fn box_via_vm(host: &mut ValueHost, layout: u32, lanes: &[u64]) -> u64 {
    let mut mb = ModuleBuilder::new();
    let vbox = bimp(&mut mb, "value_box");
    mb.memory(1, None);
    mb.data(LANE_BUF_PTR, &lanes_bytes(lanes));
    let mut f = FunctionBuilder::new(16);
    f.const_i32(0, layout as i32);
    f.const_i64(1, LANE_BUF_PTR as i64);
    f.const_i32(2, lanes.len() as i32);
    f.call(vbox, 0);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], [I64]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();
    run_call(host, &m, "main", &[]).unwrap()[0]
}

fn build_single_call_module(name: &str, params: &[efevm::ValType], results: &[efevm::ValType], pages: u32) -> Module {
    let mut mb = ModuleBuilder::new();
    let imp = bimp(&mut mb, name);
    if pages > 0 {
        mb.memory(pages, None);
    }
    let mut f = FunctionBuilder::new(16);
    for i in 0..params.len() {
        f.mov(i as u16, i as u16);
    }
    f.call(imp, 0);
    f.ret(0);
    let main = mb.add_func(FuncType::new(params.iter().copied(), results.iter().copied()), f);
    mb.export_func("main", main);
    mb.finish().unwrap()
}

#[test]
fn value_f64_precision() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let px = 1.0_f64 + 1e-12;
    let py = 0.333_333_333_333_333_3_f64;
    let rot = -std::f64::consts::E;
    let sx = 1.0_f64 + 5e-14;
    let sy = 42.123_456_789_012_34_f64;
    assert_ne!(px.to_bits(), (px as f32 as f64).to_bits(), "test value must lose precision as f32");

    let lanes = [px.to_bits(), py.to_bits(), rot.to_bits(), sx.to_bits(), sy.to_bits()];
    let mut mb = ModuleBuilder::new();
    let vbox = bimp(&mut mb, "value_box");
    let vunpack = bimp(&mut mb, "value_unpack");
    let get_attr = bimp(&mut mb, "get_attr");
    let with_attr = bimp(&mut mb, "with_attr");
    let vmarshal = bimp(&mut mb, "value_marshal");
    let eq = bimp(&mut mb, "eq");
    mb.memory(1, None);
    mb.data(LANE_BUF_PTR, &lanes_bytes(&lanes));
    let px2 = 1.0_f64 + 2e-12;
    let mut f = FunctionBuilder::new(24);
    f.const_i32(0, L_TRANSFORM as i32);
    f.const_i64(1, LANE_BUF_PTR as i64);
    f.const_i32(2, 5);
    f.call(vbox, 0);
    f.mov(10, 0);
    f.mov(0, 10);
    f.const_i32(1, L_TRANSFORM as i32);
    f.const_i64(2, (LANE_BUF_PTR + 0x100) as i64);
    f.call(vunpack, 0);
    f.mov(0, 10);
    f.const_i32(1, S_POS as i32);
    f.call(get_attr, 0);
    f.mov(11, 0);
    f.mov(0, 11);
    f.const_i32(1, S_X as i32);
    f.call(get_attr, 0);
    f.mov(12, 0);
    // Replace x with 1.0 + 2e-12 (same f32, different f64!)
    f.mov(0, 11);
    f.const_i32(1, S_X as i32);
    f.const_i64(2, px2.to_bits() as i64);
    f.call(with_attr, 0);
    f.mov(13, 0);
    f.mov(0, 13);
    f.const_i32(1, S_X as i32);
    f.call(get_attr, 0);
    f.mov(14, 0);
    f.mov(0, 11);
    f.mov(1, 13);
    f.call(eq, 0);
    f.mov(15, 0);
    // Also verify int assigned to float field converts cleanly
    f.mov(0, 11);
    f.const_i32(1, S_Y as i32);
    f.const_i64(2, box_int48(100).unwrap() as i64);
    f.call(with_attr, 0);
    f.mov(16, 0);
    f.mov(0, 10);
    f.const_i64(1, 0x0100);
    f.const_i64(2, 1024);
    f.call(vmarshal, 0);
    f.mov(17, 0);
    // Pack results at r12, r14, r15, r17, r11, r16
    f.mov(0, 12);
    f.mov(1, 14);
    f.mov(2, 15);
    f.mov(3, 17);
    f.mov(4, 11);
    f.mov(5, 16);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], [I64, I64, I32, I32, I64, I64]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let (res, inst) = run_with_instance(&mut host, &m, "main", &[]);
    let out = res.unwrap();
    assert_eq!(out[0], px.to_bits());
    assert_eq!(out[1], px2.to_bits());
    assert_eq!(out[2], 0, "distinct f64 values that round to the same f32 must not compare equal");
    assert_eq!(out[3], 11, "component id");
    // Unpacked lanes retain full f64 bits.
    let mut unpacked = [0u8; 40];
    inst.memory().read(LANE_BUF_PTR + 0x100, &mut unpacked).unwrap();
    assert_eq!(bytes_to_lanes(&unpacked), lanes);
    // Marshalled bytes are demoted to f32.
    let mut marshalled = [0u8; 20];
    inst.memory().read(0x0100, &mut marshalled).unwrap();
    for (k, &v) in [px, py, rot, sx, sy].iter().enumerate() {
        assert_eq!(&marshalled[k * 4..(k + 1) * 4], &(v as f32).to_le_bytes());
    }
    // Original Vec2 is immutable; updated y is 100.0.
    let h = host.buke_heap_ref().unwrap();
    assert_eq!(h.repr_with_meta(out[4], Some(&meta)), format!("Vec2({px:?}, {py:?})"));
    assert_eq!(h.repr_with_meta(out[5], Some(&meta)), format!("Vec2({px:?}, 100.0)"));
}

#[test]
fn value_opaque_roundtrip() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let desc = mixed_desc();
    let raw_lanes: Vec<u64> = vec![
        257,                      // a_u8 (truncates to 1 at marshal)
        (-56i64).cast_unsigned(), // a_i8
        70_000,                   // a_u16 (truncates to 4464)
        (-2i64).cast_unsigned(),  // a_i16
        0x1_0000_0001,            // a_u32 (truncates to 1)
        (-3i64).cast_unsigned(),  // a_i32
        0xDEAD_BEEF_CAFE_BABEu64, // a_u64
        (-4i64).cast_unsigned(),  // a_i64
        1.5_f64.to_bits(),        // a_f32
        (-2.25_f64).to_bits(),    // a_f64
        1,                        // a_bool
        0x0011_2233_4455_6677u64, // a_ent
        3.5_f64.to_bits(),        // pos.x
        (-4.5_f64).to_bits(),     // pos.y
        10,                       // op_i32[0]
        (-20i64).cast_unsigned(), // op_i32[1]
        30,                       // op_i32[2]
        0.25_f64.to_bits(),       // op_f32[0]
        0.5_f64.to_bits(),        // op_f32[1]
        0.75_f64.to_bits(),       // op_f32[2]
        1.25_f64.to_bits(),       // op_f32[3]
        1.5_f64.to_bits(),        // op_f32[4]
        0,                        // op_bool[0]
        1,                        // op_bool[1]
        0xAA00_0000_0000_0001u64, // op_ent[0]
        0xBB00_0000_0000_0002u64, // op_ent[1]
    ];
    let layout = &meta.layouts[L_MIXED as usize];
    assert_eq!(raw_lanes.len(), layout.elems.len());

    // Emit the exact opcodes `codegen/binder.rs::marshal_store` emits into 0x0300 for comparison.
    let mut mb = ModuleBuilder::new();
    let vbox = bimp(&mut mb, "value_box");
    let vunpack = bimp(&mut mb, "value_unpack");
    let vmarshal = bimp(&mut mb, "value_marshal");
    let with_attr = bimp(&mut mb, "with_attr");
    let eq = bimp(&mut mb, "eq");
    mb.memory(1, None);
    mb.data(LANE_BUF_PTR, &lanes_bytes(&raw_lanes));
    // Pre-fill both marshal buffers with 0xAA to prove padding bytes are zeroed.
    let poison = vec![0xAAu8; desc.size as usize];
    mb.data(0x0100, &poison);
    mb.data(0x0300, &poison);

    let mut f = FunctionBuilder::new(40);
    f.const_i32(0, L_MIXED as i32);
    f.const_i64(1, LANE_BUF_PTR as i64);
    f.const_i32(2, raw_lanes.len() as i32);
    f.call(vbox, 0);
    f.mov(30, 0);
    // Unpack back to LANE_BUF_PTR + 0x200
    f.mov(0, 30);
    f.const_i32(1, L_MIXED as i32);
    f.const_i64(2, (LANE_BUF_PTR + 0x200) as i64);
    f.call(vunpack, 0);
    // value_marshal into 0x0100
    f.mov(0, 30);
    f.const_i64(1, 0x0100);
    f.const_i64(2, 512);
    f.call(vmarshal, 0);
    f.mov(31, 0);
    // Reference marshal via efevm store opcodes into 0x0300
    f.const_i64(32, 0x0300);
    f.const_i64(33, 0);
    let mut off = 0u32;
    while off < desc.size {
        let left = desc.size - off;
        let (op, step) = if left >= 8 {
            (Op::I64Store, 8)
        } else if left >= 4 {
            (Op::I32Store, 4)
        } else if left >= 2 {
            (Op::I32Store16, 2)
        } else {
            (Op::I32Store8, 1)
        };
        f.store(op, 33, 32, off);
        off += step;
    }
    for (&raw, el) in raw_lanes.iter().zip(layout.elems.iter()) {
        f.const_i64(34, raw.cast_signed());
        match el.prim {
            Prim::F32 => {
                f.op2(Op::F32DemoteF64, 35, 34);
                f.store(Op::F32Store, 35, 32, el.offset);
            }
            Prim::F64 => f.store(Op::F64Store, 34, 32, el.offset),
            Prim::I8 | Prim::U8 => f.store(Op::I64Store8, 34, 32, el.offset),
            Prim::I16 | Prim::U16 => f.store(Op::I64Store16, 34, 32, el.offset),
            Prim::I32 | Prim::U32 => f.store(Op::I64Store32, 34, 32, el.offset),
            Prim::I64 | Prim::U64 | Prim::Entity => f.store(Op::I64Store, 34, 32, el.offset),
            Prim::Bool => f.store(Op::I32Store8, 34, 32, el.offset),
        }
    }
    // Change a non-opaque field and verify opaque lanes stay intact and old != new.
    f.mov(0, 30);
    f.const_i32(1, S_BOOL as i32);
    f.const_i64(2, box_bool(false) as i64);
    f.call(with_attr, 0);
    f.mov(36, 0);
    f.mov(0, 36);
    f.const_i32(1, L_MIXED as i32);
    f.const_i64(2, (LANE_BUF_PTR + 0x400) as i64);
    f.call(vunpack, 0);
    f.mov(0, 30);
    f.mov(1, 36);
    f.call(eq, 0);
    f.mov(37, 0);
    f.mov(0, 31);
    f.mov(1, 37);
    f.mov(2, 30);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], [I32, I32, I64]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let (res, inst) = run_with_instance(&mut host, &m, "main", &[]);
    let out = res.unwrap();
    assert_eq!(out[0], 42, "component id");
    assert_eq!(out[1], 0, "modified value must differ");
    let mut got_bytes = vec![0u8; desc.size as usize];
    let mut ref_bytes = vec![0u8; desc.size as usize];
    inst.memory().read(0x0100, &mut got_bytes).unwrap();
    inst.memory().read(0x0300, &mut ref_bytes).unwrap();
    assert_eq!(got_bytes, ref_bytes, "value_marshal must match binder::marshal_store byte-for-byte");
    // Padding byte between a_bool (1 byte) and a_ent (8-aligned) must be 0.
    let bool_off = desc.field_named("a_bool").unwrap().offset as usize;
    assert_eq!(got_bytes[bool_off], 1);
    assert_eq!(got_bytes[bool_off + 1], 0);
    // Unpacked original lanes match verbatim.
    let mut unpacked = vec![0u8; raw_lanes.len() * 8];
    inst.memory().read(LANE_BUF_PTR + 0x200, &mut unpacked).unwrap();
    assert_eq!(bytes_to_lanes(&unpacked), raw_lanes);
    // Unpacked updated lanes differ only at a_bool (lane 10); every opaque lane is untouched.
    let mut updated_bytes = vec![0u8; raw_lanes.len() * 8];
    inst.memory().read(LANE_BUF_PTR + 0x400, &mut updated_bytes).unwrap();
    let updated_lanes = bytes_to_lanes(&updated_bytes);
    let mut expected_updated = raw_lanes.clone();
    expected_updated[10] = 0;
    assert_eq!(updated_lanes, expected_updated);
    // Changing an opaque lane makes values unequal.
    let mut diff_opaque = raw_lanes.clone();
    diff_opaque[14] = 99;
    let h = host.buke_heap().unwrap();
    let v_diff = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&diff_opaque), Some(&meta)).unwrap();
    assert!(!h.eq_with_meta(out[2], v_diff, Some(&meta)).unwrap());
}

#[test]
fn value_nan_equality() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let nan_v = box_via_vm(&mut host, L_VEC2, &[CANON_NAN, 1.0_f64.to_bits()]);
    let tag_nan_v = box_via_vm(&mut host, L_VEC2, &[0xFFFF_1234_5678_9ABCu64, 1.0_f64.to_bits()]);
    let nan_v2 = box_via_vm(&mut host, L_VEC2, &[CANON_NAN, 1.0_f64.to_bits()]);
    let pos_zero = box_via_vm(&mut host, L_VEC2, &[0.0_f64.to_bits(), 2.0_f64.to_bits()]);
    let neg_zero = box_via_vm(&mut host, L_VEC2, &[(-0.0_f64).to_bits(), 2.0_f64.to_bits()]);

    let mut mb = ModuleBuilder::new();
    let eq = bimp(&mut mb, "eq");
    let binop = bimp(&mut mb, "binop");
    let list_new = bimp(&mut mb, "list_new");
    let list_push = bimp(&mut mb, "list_push");
    let mut f = FunctionBuilder::new(16);
    // r0 = eq(v, v)
    f.mov(0, 0);
    f.mov(1, 0);
    // Pass nan_v at r8, tag_nan_v at r9, nan_v2 at r10
    f.mov(8, 0);
    f.mov(9, 1);
    f.mov(10, 2);
    f.mov(0, 8);
    f.mov(1, 8);
    f.call(eq, 0);
    f.mov(11, 0);
    f.mov(0, 9);
    f.mov(1, 9);
    f.call(eq, 0);
    f.mov(12, 0);
    f.mov(0, 8);
    f.mov(1, 10);
    f.call(eq, 0);
    f.mov(13, 0);
    f.const_i32(0, BINOP_EQ);
    f.mov(1, 8);
    f.mov(2, 8);
    f.call(binop, 0);
    f.mov(14, 1);
    f.const_i32(0, BINOP_NE);
    f.mov(1, 8);
    f.mov(2, 8);
    f.call(binop, 0);
    f.mov(15, 1);
    // Two distinct lists holding the same NaN value slot must not compare equal.
    f.const_i64(0, 1);
    f.call(list_new, 0);
    f.mov(6, 0);
    f.mov(0, 6);
    f.mov(1, 8);
    f.call(list_push, 0);
    f.const_i64(0, 1);
    f.call(list_new, 0);
    f.mov(7, 0);
    f.mov(0, 7);
    f.mov(1, 8);
    f.call(list_push, 0);
    f.mov(0, 6);
    f.mov(1, 7);
    f.call(eq, 0);
    f.mov(4, 0);
    // `nan_v in [nan_v]` is false.
    f.const_i32(0, BINOP_IN);
    f.mov(1, 8);
    f.mov(2, 6);
    f.call(binop, 0);
    f.mov(5, 1);
    // Return (eq(v,v), eq(tag_nan,tag_nan), eq(v,v2), binop_eq, binop_ne, list_eq, in_list)
    f.mov(0, 11);
    f.mov(1, 12);
    f.mov(2, 13);
    f.mov(3, 14);
    f.mov(6, 4);
    f.mov(7, 5);
    f.mov(4, 15);
    f.mov(5, 6);
    f.mov(6, 7);
    f.ret(0);
    let main = mb.add_func(FuncType::new([I64, I64, I64], [I32, I32, I32, I64, I64, I32, I64]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let out = run_call(&mut host, &m, "main", &[nan_v, tag_nan_v, nan_v2]).unwrap();
    assert_eq!(out[0], 0, "eq(nan_v, nan_v) must be false even on the same slot");
    assert_eq!(out[1], 0, "eq(tag_nan_v, tag_nan_v) must be false");
    assert_eq!(out[2], 0, "eq(nan_v, nan_v2) must be false");
    assert_eq!(out[3], abi::FALSE);
    assert_eq!(out[4], TRUE);
    assert_eq!(out[5], 0, "[nan_v] == [nan_v] across distinct lists must be false");
    assert_eq!(out[6], abi::FALSE, "nan_v in [nan_v] must be false");

    // list_remove_value([nan_v], nan_v) must trap because nan_v != nan_v.
    let mut mb2 = ModuleBuilder::new();
    let list_new2 = bimp(&mut mb2, "list_new");
    let list_push2 = bimp(&mut mb2, "list_push");
    let list_rem2 = bimp(&mut mb2, "list_remove_value");
    let mut f2 = FunctionBuilder::new(8);
    f2.mov(4, 0);
    f2.const_i64(0, 1);
    f2.call(list_new2, 0);
    f2.mov(5, 0);
    f2.mov(0, 5);
    f2.mov(1, 4);
    f2.call(list_push2, 0);
    f2.mov(0, 5);
    f2.mov(1, 4);
    f2.call(list_rem2, 0);
    f2.ret(0);
    let main2 = mb2.add_func(FuncType::new([I64], []), f2);
    mb2.export_func("main", main2);
    let m2 = mb2.finish().unwrap();
    assert!(host_trap(run_call(&mut host, &m2, "main", &[nan_v])).contains("not in the list"));

    // Signed zero compares equal for float lanes, while opaque NaN f32 array is unequal to itself.
    let h = host.buke_heap().unwrap();
    assert!(h.eq_with_meta(pos_zero, neg_zero, Some(&meta)).unwrap());
    let mut opaque_nan_lanes = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    opaque_nan_lanes[18] = CANON_NAN; // op_f32[1]
    let mixed_nan = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&opaque_nan_lanes), Some(&meta)).unwrap();
    assert!(!h.eq_with_meta(mixed_nan, mixed_nan, Some(&meta)).unwrap());
    // Signed zero bit pattern in an integer lane is i64::MIN, NOT equal to 0.
    let mut int_min_lanes = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    int_min_lanes[7] = i64::MIN.cast_unsigned();
    let int_zero_lanes = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    let v_min = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&int_min_lanes), Some(&meta)).unwrap();
    let v_zero = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&int_zero_lanes), Some(&meta)).unwrap();
    assert!(!h.eq_with_meta(v_min, v_zero, Some(&meta)).unwrap());
    // Different layouts are never equal.
    let v3 = h.value_box(LayoutId(L_VEC3), &lanes_bytes(&[0, 0, 0]), Some(&meta)).unwrap();
    assert!(!h.eq_with_meta(pos_zero, v3, Some(&meta)).unwrap());
    // Equal values charge proportional to lanes.
    let max_lanes = vec![7u64; MAX_VALUE_LANES as usize];
    let big_a = h.value_box(LayoutId(L_MAX), &lanes_bytes(&max_lanes), Some(&meta)).unwrap();
    let big_b = h.value_box(LayoutId(L_MAX), &lanes_bytes(&max_lanes), Some(&meta)).unwrap();
    let _ = h.take_charge();
    assert!(h.eq_with_meta(big_a, big_b, Some(&meta)).unwrap());
    assert!(h.take_charge() >= 16);
}

#[test]
fn raw_lanes_are_not_roots() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let mut mb = ModuleBuilder::new();
    let list_new = bimp(&mut mb, "list_new");
    let str_lit = bimp(&mut mb, "str_lit");
    let vbox = bimp(&mut mb, "value_box");
    let vunpack = bimp(&mut mb, "value_unpack");
    let gc = bimp(&mut mb, "gc_collect");
    mb.memory(1, None);
    mb.data(16, b"ephemeral");
    let mut f = FunctionBuilder::new(16);
    // r4 = list_new(0) (will be forgotten from roots after embedding its bits into Value lanes)
    f.const_i64(0, 0);
    f.call(list_new, 0);
    f.mov(4, 0);
    // r5 = str_lit("ephemeral") (will also be forgotten from roots)
    f.const_i64(0, 16);
    f.const_i64(1, 9);
    f.call(str_lit, 0);
    f.mov(5, 0);
    // Write raw handle bits of r4 and r5 into the lane transfer buffer as Vec2 float lanes.
    f.const_i64(8, LANE_BUF_PTR as i64);
    f.store(Op::I64Store, 4, 8, 0);
    f.store(Op::I64Store, 5, 8, 8);
    // r6 = value_box(Vec2, LANE_BUF_PTR, 2) -- only r6 stays in the root map!
    f.const_i32(0, L_VEC2 as i32);
    f.const_i64(1, LANE_BUF_PTR as i64);
    f.const_i32(2, 2);
    f.call(vbox, 0);
    f.mov(6, 0);
    // Force GC with ONLY r6 rooted (r4 and r5 are NOT in the root map).
    f.call(gc, 0);
    // Unpack r6 into LANE_BUF_PTR + 0x100 to verify raw bits are untouched.
    f.mov(0, 6);
    f.const_i32(1, L_VEC2 as i32);
    f.const_i64(2, (LANE_BUF_PTR + 0x100) as i64);
    f.call(vunpack, 0);
    // Return (list_handle, str_handle, value_handle).
    f.mov(0, 4);
    f.mov(1, 5);
    f.mov(2, 6);
    f.ret(0);
    let main = mb.add_func(FuncType::new([], [I64, I64, I64]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    // Only register 6 is rooted across calls.
    host.roots = Some(Arc::new(roots_everywhere(&m, &[6], &[])));
    let (res, inst) = run_with_instance(&mut host, &m, "main", &[]);
    let out = res.unwrap();
    let (h_list, h_str, h_val) = (out[0], out[1], out[2]);
    assert!(matches!(decode(h_list), buke::abi::Value::Obj { .. }));
    assert!(matches!(decode(h_str), buke::abi::Value::Obj { .. }));

    // Unpacked lanes preserved the exact handle-shaped bit patterns.
    let mut unpacked = [0u8; 16];
    inst.memory().read(LANE_BUF_PTR + 0x100, &mut unpacked).unwrap();
    assert_eq!(bytes_to_lanes(&unpacked), [h_list, h_str]);

    // The list and string were collected (only the Value survived).
    let st = host.buke_heap_ref().unwrap().stats();
    assert_eq!((st.collections, st.skipped_collections, st.live_objects, st.freed_total), (1, 0, 1, 2));
    let h = host.buke_heap().unwrap();
    assert!(host_trap(h.list_len(h_list)).contains("stale"));
    assert!(host_trap(h.str_of(h_str)).contains("stale"));
    assert_eq!(h.value_layout(h_val).unwrap(), L_VEC2 as i32);

    // Also test direct `collect` with a Value whose integer/entity/opaque lanes hold a handle.
    let target = h.list_new(0).unwrap();
    let mut raw = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    raw[6] = target; // a_u64
    raw[7] = target; // a_i64
    raw[11] = target; // a_ent
    raw[24] = target; // op_ent[0]
    let holder = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&raw), Some(&meta)).unwrap();
    let freed = h.collect([h_val, holder]);
    assert_eq!(freed, 1, "raw integer/entity/opaque lanes must not keep target alive");
    assert!(matches!(h.list_len(target), Err(Trap::Host(m)) if m.contains("stale")));
    assert_eq!(h.value_layout(holder).unwrap(), L_MIXED as i32);
}

#[test]
fn formatting_typeof_truthy_containers_and_quota() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let v2 = box_via_vm(&mut host, L_VEC2, &[1.0_f64.to_bits(), 2.0_f64.to_bits()]);
    let v_zero = box_via_vm(&mut host, L_VEC2, &[0.0_f64.to_bits(), 0.0_f64.to_bits()]);
    let tf = box_via_vm(
        &mut host,
        L_TRANSFORM,
        &[1.0_f64.to_bits(), 2.0_f64.to_bits(), 0.5_f64.to_bits(), 3.0_f64.to_bits(), 4.0_f64.to_bits()],
    );
    let hp = box_via_vm(&mut host, L_MOD_HP, &[10]);
    let mut mixed_lanes = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    mixed_lanes[10] = 1;
    mixed_lanes[11] = 0x2a;
    mixed_lanes[14] = 1;
    mixed_lanes[15] = (-2i64).cast_unsigned();
    mixed_lanes[16] = 3;
    mixed_lanes[17] = CANON_NAN;
    mixed_lanes[18] = f64::INFINITY.to_bits();
    mixed_lanes[19] = f64::NEG_INFINITY.to_bits();
    mixed_lanes[20] = 0.0_f64.to_bits();
    mixed_lanes[21] = 1.0_f64.to_bits();
    mixed_lanes[22] = 0;
    mixed_lanes[23] = 1;
    mixed_lanes[24] = 0x10;
    mixed_lanes[25] = 0x20;
    let mixed = box_via_vm(&mut host, L_MIXED, &mixed_lanes);

    // Run `to_str`, `repr`, `print`, `str_format`, `type_of`, `truthy`, `dict_set` via VM host calls.
    let mut mb = ModuleBuilder::new();
    let to_str = bimp(&mut mb, "to_str");
    let repr = bimp(&mut mb, "repr");
    let print = bimp(&mut mb, "print");
    let str_fmt = bimp(&mut mb, "str_format");
    let str_lit = bimp(&mut mb, "str_lit");
    let type_of = bimp(&mut mb, "type_of");
    let truthy = bimp(&mut mb, "truthy");
    let vlayout = bimp(&mut mb, "value_layout");
    mb.memory(1, None);
    mb.data(16, b">20");
    let mut f = FunctionBuilder::new(16);
    f.mov(10, 0); // v2
    f.mov(11, 1); // tf
    f.mov(12, 2); // hp
    f.mov(13, 3); // v_zero
    f.mov(0, 10);
    f.call(print, 0);
    f.mov(0, 11);
    f.call(print, 0);
    f.mov(0, 12);
    f.call(print, 0);
    f.mov(0, 10);
    f.call(to_str, 0);
    f.mov(8, 0);
    f.mov(0, 11);
    f.call(repr, 0);
    f.mov(9, 0);
    f.const_i64(0, 16);
    f.const_i64(1, 3);
    f.call(str_lit, 0);
    f.mov(1, 0);
    f.mov(0, 10);
    f.call(str_fmt, 0);
    f.mov(14, 0);
    f.mov(0, 10);
    f.call(type_of, 0);
    f.mov(15, 0);
    f.mov(0, 13);
    f.call(truthy, 0);
    f.mov(1, 0);
    f.mov(0, 11);
    f.call(vlayout, 0);
    f.mov(2, 0);
    f.mov(0, 8);
    f.mov(3, 1);
    f.mov(1, 9);
    f.mov(4, 2);
    f.mov(2, 14);
    f.mov(5, 15);
    f.mov(6, 3);
    f.mov(3, 5);
    f.mov(5, 4);
    f.mov(4, 6);
    f.ret(0);
    let main = mb.add_func(FuncType::new([I64, I64, I64, I64], [I64, I64, I64, I32, I32, I32]), f);
    mb.export_func("main", main);
    let m = mb.finish().unwrap();

    let out = run_call(&mut host, &m, "main", &[v2, tf, hp, v_zero]).unwrap();
    assert_eq!(out[3], T_VALUE as u64);
    assert_eq!(out[4], 1, "Vec2(0.0, 0.0) is truthy");
    assert_eq!(out[5], L_TRANSFORM as u64);

    let h = host.buke_heap().unwrap();
    assert_eq!(h.str_of(out[0]).unwrap(), "Vec2(1.0, 2.0)");
    assert_eq!(h.str_of(out[1]).unwrap(), "Transform(position=Vec2(1.0, 2.0), rotation=0.5, scale=Vec2(3.0, 4.0))");
    assert_eq!(h.str_of(out[2]).unwrap(), "      Vec2(1.0, 2.0)");
    assert_eq!(h.take_output(), "Vec2(1.0, 2.0)\nTransform(position=Vec2(1.0, 2.0), rotation=0.5, scale=Vec2(3.0, 4.0))\nHealth(hp=10)\n");
    let mixed_text = h.text_of_with_meta(mixed, Some(&meta)).unwrap();
    assert!(mixed_text.starts_with("MixedAll("), "{mixed_text}");
    assert!(mixed_text.contains("a_bool=true"), "{mixed_text}");
    assert!(mixed_text.contains("a_ent=<entity 0x2a>"), "{mixed_text}");
    assert!(mixed_text.contains("op_i32=[1, -2, 3]"), "{mixed_text}");
    assert!(mixed_text.contains("op_f32=[nan, inf, -inf, 0.0, 1.0]"), "{mixed_text}");
    assert!(mixed_text.contains("op_bool=[false, true]"), "{mixed_text}");
    assert!(mixed_text.contains("op_ent=[<entity 0x10>, <entity 0x20>]"), "{mixed_text}");

    // Bad format specifiers reject values.
    for spec in ["d", "x", "f", "010"] {
        let sp = h.alloc_str(spec).unwrap();
        assert!(host_trap(h.str_format_with_meta(v2, sp, Some(&meta))).contains("expects"));
    }

    // Dict rejects Value keys, allows Value values; List allows Value items and keeps them alive.
    let d = h.dict_new(0).unwrap();
    let k = h.alloc_str("t").unwrap();
    assert!(host_trap(h.dict_set(d, tf, k)).contains("unhashable"));
    h.dict_set(d, k, tf).unwrap();
    let l = h.list_new(0).unwrap();
    h.list_push(l, v2).unwrap();
    assert!(h.text_of_with_meta(d, Some(&meta)).unwrap().contains("Transform("));
    assert_eq!(h.text_of_with_meta(l, Some(&meta)).unwrap(), "[Vec2(1.0, 2.0)]");
    assert!(h.collect([d, l]) >= 3, "unrooted values (v_zero, hp, mixed) must be collected");
    assert!(host_trap(h.value_layout(v_zero)).contains("stale"));
    assert_eq!(h.value_layout(h.dict_get(d, k, NULL).unwrap()).unwrap(), L_TRANSFORM as i32);
    assert_eq!(h.value_layout(h.list_get(l, 0).unwrap()).unwrap(), L_VEC2 as i32);

    // Bounded formatting traps on max_string_bytes and still charges proportional work.
    let tight = BukeQuota { max_string_bytes: 24, ..Default::default() };
    let mut small = ValueHost::with_quota(Some(meta.clone()), tight);
    let big_lanes = vec![12345u64; MAX_VALUE_LANES as usize];
    let sh = small.buke_heap().unwrap();
    let big_val = sh.value_box(LayoutId(L_MAX), &lanes_bytes(&big_lanes), Some(&meta)).unwrap();
    let _ = sh.take_charge();
    assert!(host_trap(sh.repr_obj_with_meta(big_val, Some(&meta))).contains("string too long"));
    assert!(sh.repr_with_meta(big_val, Some(&meta)).contains("string too long"));

    // Quota accounting charges 32 + 8 * lanes.
    let q = BukeQuota { max_heap_bytes: 32 + 8 * 16 + 10, max_objects: 2, ..Default::default() };
    let mut qh = ValueHost::with_quota(Some(meta.clone()), q);
    let hq = qh.buke_heap().unwrap();
    let _ = hq.value_box(LayoutId(L_VEC2), &lanes_bytes(&[0, 0]), Some(&meta)).unwrap();
    assert_eq!(hq.stats().bytes, 32 + 16);
    assert!(host_trap(hq.value_box(LayoutId(L_MAX), &lanes_bytes(&big_lanes), Some(&meta))).contains("heap limit"));
    let _ = hq.value_box(LayoutId(L_VEC2), &lanes_bytes(&[0, 0]), Some(&meta)).unwrap();
    assert!(host_trap(hq.value_box(LayoutId(L_VEC2), &lanes_bytes(&[0, 0]), Some(&meta))).contains("too many objects"));
}

#[test]
fn with_attr_truncates_ints_and_validates_types() {
    let meta = Arc::new(sample_meta());
    let mut host = ValueHost::new(Some(meta.clone()));
    let base = vec![0u64; meta.layouts[L_MIXED as usize].elems.len()];
    let h = host.buke_heap().unwrap();
    let m0 = h.value_box(LayoutId(L_MIXED), &lanes_bytes(&base), Some(&meta)).unwrap();
    let m1 = h.value_with_attr(m0, SymbolId(S_U8), box_int48(257).unwrap(), Some(&meta)).unwrap();
    let m2 = h.value_with_attr(m1, SymbolId(S_I8), box_int48(200).unwrap(), Some(&meta)).unwrap();
    let m3 = h.value_with_attr(m2, SymbolId(S_U16), box_int48(70_000).unwrap(), Some(&meta)).unwrap();
    let m4 = h.value_with_attr(m3, SymbolId(S_I16), box_int48(70_000).unwrap(), Some(&meta)).unwrap();
    let m5 = h.value_with_attr(m4, SymbolId(S_U32), box_int48(4_294_967_297).unwrap(), Some(&meta)).unwrap();
    let m6 = h.value_with_attr(m5, SymbolId(S_I32), box_int48(4_294_967_297).unwrap(), Some(&meta)).unwrap();
    let ent = h.box_entity(999).unwrap();
    let m7 = h.value_with_attr(m6, SymbolId(S_ENT), ent, Some(&meta)).unwrap();
    let neg_one = h.box_i64(-1).unwrap();
    let m8 = h.value_with_attr(m7, SymbolId(S_U64), neg_one, Some(&meta)).unwrap();
    let i64_min = h.box_i64(i64::MIN).unwrap();
    let m9 = h.value_with_attr(m8, SymbolId(S_I64), i64_min, Some(&meta)).unwrap();
    let m10 = h.value_with_attr(m9, SymbolId(S_F64), box_f64(3.25), Some(&meta)).unwrap();

    let mut get_i = |v, s| {
        let a = h.value_get_attr(v, SymbolId(s), Some(&meta)).unwrap();
        h.unbox_i64(a).unwrap()
    };
    assert_eq!(get_i(m10, S_U8), 1);
    assert_eq!(get_i(m10, S_I8), -56);
    assert_eq!(get_i(m10, S_U16), 4464);
    assert_eq!(get_i(m10, S_I16), 4464);
    assert_eq!(get_i(m10, S_U32), 1);
    assert_eq!(get_i(m10, S_I32), 1);
    assert_eq!(get_i(m10, S_U64), -1);
    assert_eq!(get_i(m10, S_I64), i64::MIN);
    // Original m0 is unchanged.
    assert_eq!(get_i(m0, S_U8), 0);
    let e_out = h.value_get_attr(m10, SymbolId(S_ENT), Some(&meta)).unwrap();
    assert_eq!(h.unbox_entity(e_out).unwrap(), 999);
    let f_out = h.value_get_attr(m10, SymbolId(S_F64), Some(&meta)).unwrap();
    assert_eq!(h.to_f64(f_out).unwrap(), 3.25);
}

#[test]
fn malformed_inputs_for_every_value_host_function() {
    let meta = Arc::new(sample_meta());
    let mut no_meta = ValueHost::new(None);
    let mut host = ValueHost::new(Some(meta.clone()));
    let v2 = box_via_vm(&mut host, L_VEC2, &[1.0_f64.to_bits(), 2.0_f64.to_bits()]);
    let v3 = box_via_vm(&mut host, L_VEC3, &[1.0_f64.to_bits(), 2.0_f64.to_bits(), 3.0_f64.to_bits()]);
    let tf = box_via_vm(&mut host, L_TRANSFORM, &[0; 5]);
    let mixed = box_via_vm(&mut host, L_MIXED, &vec![0u64; meta.layouts[L_MIXED as usize].elems.len()]);
    let s_val = host.buke_heap().unwrap().alloc_str("hi").unwrap();
    let dead = {
        let h = host.buke_heap().unwrap();
        let tmp = h.list_new(0).unwrap();
        let w = h.weak_of(tmp).unwrap();
        h.collect([v2, v3, tf, mixed, s_val]);
        (tmp, w)
    };
    let (stale, dead_weak) = dead;

    // 1. value_box
    let m_box = build_single_call_module("value_box", &[I32, I64, I32], &[I64], 1);
    assert!(host_trap(run_call(&mut no_meta, &m_box, "main", &[L_VEC2 as u64, LANE_BUF_PTR, 2])).contains("missing runtime metadata"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[u32::MAX as u64, LANE_BUF_PTR, 2])).contains("unknown value layout"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[999, LANE_BUF_PTR, 2])).contains("unknown value layout"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, LANE_BUF_PTR, 1])).contains("expects 2 lanes"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, LANE_BUF_PTR, 3])).contains("expects 2 lanes"));
    assert!(
        host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, LANE_BUF_PTR, (-1i32) as u32 as u64]))
            .contains("negative lane count")
    );
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, 0x04FF, 2])).contains("outside"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, 0x24F8, 2])).contains("outside"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_ZERO as u64, 0x2500, 0])).contains("outside"));
    assert!(host_trap(run_call(&mut host, &m_box, "main", &[L_VEC2 as u64, u64::MAX, 2])).contains("overflow"));
    // Max 1024-lane boundary at 0x0500..=0x24FF succeeds; 0-lane at 0x0500 succeeds.
    assert!(run_call(&mut host, &m_box, "main", &[L_MAX as u64, LANE_BUF_PTR, MAX_VALUE_LANES as u64]).is_ok());
    assert!(run_call(&mut host, &m_box, "main", &[L_ZERO as u64, LANE_BUF_PTR, 0]).is_ok());
    // 0-page memory traps OutOfBounds safely even for valid LANE_BUF_PTR.
    let m_box_nomem = build_single_call_module("value_box", &[I32, I64, I32], &[I64], 0);
    assert!(matches!(run_call(&mut host, &m_box_nomem, "main", &[L_VEC2 as u64, LANE_BUF_PTR, 2]), Err(Trap::OutOfBounds)));

    // 2. value_unpack
    let m_unpack = build_single_call_module("value_unpack", &[I64, I32, I64], &[], 1);
    assert!(host_trap(run_call(&mut no_meta, &m_unpack, "main", &[v2, L_VEC2 as u64, LANE_BUF_PTR])).contains("missing runtime metadata"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[v2, (-1i32) as u32 as u64, LANE_BUF_PTR])).contains("unknown value layout"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[v2, 999, LANE_BUF_PTR])).contains("unknown value layout"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[v2, L_VEC2 as u64, 0x0100])).contains("outside"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[v2, L_VEC2 as u64, LANE_BUF_PTR + LANE_BUF_CAP - 8])).contains("outside"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[v2, L_VEC3 as u64, LANE_BUF_PTR])).contains("expected value layout"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[NULL, L_VEC2 as u64, LANE_BUF_PTR])).contains("expected value, got null"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[stale, L_VEC2 as u64, LANE_BUF_PTR])).contains("stale"));
    assert!(host_trap(run_call(&mut host, &m_unpack, "main", &[s_val, L_VEC2 as u64, LANE_BUF_PTR])).contains("expected value, got str"));

    // 3. value_layout
    let no_meta_str = no_meta.buke_heap().unwrap().alloc_str("hi").unwrap();
    let m_layout = build_single_call_module("value_layout", &[I64], &[I32], 0);
    for other in [NULL, TRUE, box_int48(7).unwrap(), box_f64(1.5), no_meta_str, box_sym(1), box_func(1, 2), dead_weak] {
        assert_eq!(run_call(&mut no_meta, &m_layout, "main", &[other]).unwrap(), [(-1i32) as u32 as u64]);
    }
    assert_eq!(run_call(&mut host, &m_layout, "main", &[s_val]).unwrap(), [(-1i32) as u32 as u64]);
    assert_eq!(run_call(&mut host, &m_layout, "main", &[v2]).unwrap(), [L_VEC2 as u64]);
    assert_eq!(run_call(&mut host, &m_layout, "main", &[tf]).unwrap(), [L_TRANSFORM as u64]);
    assert!(host_trap(run_call(&mut host, &m_layout, "main", &[stale])).contains("stale"));
    assert!(host_trap(run_call(&mut host, &m_layout, "main", &[0xFFFD_0000_0000_0001])).contains("reserved"));

    // 4. value_marshal
    let m_marshal = build_single_call_module("value_marshal", &[I64, I64, I64], &[I32], 1);
    assert!(host_trap(run_call(&mut no_meta, &m_marshal, "main", &[tf, 0x0100, 1024])).contains("missing runtime metadata"));
    assert!(host_trap(run_call(&mut host, &m_marshal, "main", &[v2, 0x0100, 1024])).contains("not a component"));
    assert!(host_trap(run_call(&mut host, &m_marshal, "main", &[NULL, 0x0100, 1024])).contains("expected value, got null"));
    assert!(host_trap(run_call(&mut host, &m_marshal, "main", &[stale, 0x0100, 1024])).contains("stale"));
    assert!(host_trap(run_call(&mut host, &m_marshal, "main", &[tf, 0x0100, (-1i64).cast_unsigned()])).contains("negative marshal"));
    assert!(host_trap(run_call(&mut host, &m_marshal, "main", &[tf, 0x0100, 19])).contains("too small"));
    assert!(matches!(run_call(&mut host, &m_marshal, "main", &[tf, u64::MAX, 32]), Err(Trap::OutOfBounds)));
    assert!(matches!(run_call(&mut host, &m_marshal, "main", &[tf, 0xFFFE, 64]), Err(Trap::OutOfBounds)));
    assert!(run_call(&mut host, &m_marshal, "main", &[tf, 0x0100, 20]).unwrap() == [11]);

    // 5. get_attr
    let m_get = build_single_call_module("get_attr", &[I64, I32], &[I64], 0);
    assert!(host_trap(run_call(&mut no_meta, &m_get, "main", &[tf, S_POS as u64])).contains("missing runtime metadata"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[tf, (-1i32) as u32 as u64])).contains("unknown symbol"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[tf, 999])).contains("unknown symbol"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[tf, S_MISSING as u64])).contains("no field"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[mixed, S_OPAQUE_I32 as u64])).contains("opaque"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[NULL, S_POS as u64])).contains("expected value, got null"));
    assert!(host_trap(run_call(&mut host, &m_get, "main", &[stale, S_POS as u64])).contains("stale"));

    // 6. with_attr
    let m_with = build_single_call_module("with_attr", &[I64, I32, I64], &[I64], 0);
    assert!(host_trap(run_call(&mut no_meta, &m_with, "main", &[tf, S_ROT as u64, box_f64(1.0)])).contains("missing runtime metadata"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, (-1i32) as u32 as u64, box_f64(1.0)])).contains("unknown symbol"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, 999, box_f64(1.0)])).contains("unknown symbol"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, S_MISSING as u64, box_f64(1.0)])).contains("no field"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[mixed, S_OPAQUE_I32 as u64, box_int48(1).unwrap()])).contains("opaque"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[NULL, S_ROT as u64, box_f64(1.0)])).contains("expected value, got null"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[stale, S_ROT as u64, box_f64(1.0)])).contains("stale"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, S_POS as u64, v3])).contains("expects Vec2, got Vec3"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, S_POS as u64, NULL])).contains("expects Vec2, got null"));
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[tf, S_ROT as u64, TRUE])).contains("expects float, got bool"));
    assert!(
        host_trap(run_call(&mut host, &m_with, "main", &[mixed, S_BOOL as u64, box_int48(1).unwrap()])).contains("expects bool, got int")
    );
    assert!(host_trap(run_call(&mut host, &m_with, "main", &[mixed, S_U8 as u64, TRUE])).contains("expects int, got bool"));
    assert!(
        host_trap(run_call(&mut host, &m_with, "main", &[mixed, S_ENT as u64, box_int48(1).unwrap()])).contains("expects entity, got int")
    );

    // 7. Corrupted / forged metadata never panics (oversized lanes, bad offset, huge component, bad component id, missing Vec2).
    let mut bad_meta = sample_meta();
    bad_meta.layouts.push(ValueLayout {
        name: "TooWide".into(),
        kind: ValueKind::Struct,
        fields: vec![],
        elems: vec![ValueElemDesc { prim: Prim::U8, offset: 0 }; MAX_VALUE_LANES as usize + 1],
        size: MAX_VALUE_LANES + 1,
        align: 1,
        component: None,
        padded: false,
    });
    let too_wide_id = (bad_meta.layouts.len() - 1) as u32;
    bad_meta.layouts.push(ValueLayout {
        name: "HugeComp".into(),
        kind: ValueKind::Struct,
        fields: vec![],
        elems: vec![],
        size: MAX_COMPONENT_BYTES + 1,
        align: 1,
        component: Some(1),
        padded: false,
    });
    let huge_comp_id = (bad_meta.layouts.len() - 1) as u32;
    bad_meta.layouts.push(ValueLayout {
        name: "BadOffset".into(),
        kind: ValueKind::Struct,
        fields: vec![ValueFieldDesc { name: "x".into(), prim: Prim::U64, count: 1, offset: 4, first: 0, kind: ValueFieldKind::Scalar }],
        elems: vec![ValueElemDesc { prim: Prim::U64, offset: 4 }],
        size: 8,
        align: 8,
        component: Some(2),
        padded: false,
    });
    let bad_off_id = (bad_meta.layouts.len() - 1) as u32;
    bad_meta.layouts.push(ValueLayout {
        name: "BadCid".into(),
        kind: ValueKind::Struct,
        fields: vec![],
        elems: vec![],
        size: 0,
        align: 1,
        component: Some(u32::MAX),
        padded: false,
    });
    let bad_cid_id = (bad_meta.layouts.len() - 1) as u32;
    bad_meta.layouts.push(ValueLayout {
        name: "BadField".into(),
        kind: ValueKind::Struct,
        fields: vec![ValueFieldDesc { name: "x".into(), prim: Prim::F32, count: 1, offset: 0, first: 5, kind: ValueFieldKind::Scalar }],
        elems: vec![ValueElemDesc { prim: Prim::F32, offset: 0 }],
        size: 4,
        align: 4,
        component: None,
        padded: false,
    });
    let bad_field_id = (bad_meta.layouts.len() - 1) as u32;
    let bad_meta = Arc::new(bad_meta);
    let mut bad_host = ValueHost::new(Some(bad_meta.clone()));
    let bh = bad_host.buke_heap().unwrap();
    assert!(host_trap(bh.value_box(LayoutId(too_wide_id), &[], Some(&bad_meta))).contains("1024"));
    let huge_v = bh.value_box(LayoutId(huge_comp_id), &[], Some(&bad_meta)).unwrap();
    assert!(host_trap(bh.value_marshal_bytes(huge_v, MAX_COMPONENT_BYTES as i64 * 2, Some(&bad_meta))).contains("limit"));
    let badoff_v = bh.value_box(LayoutId(bad_off_id), &lanes_bytes(&[1]), Some(&bad_meta)).unwrap();
    assert!(host_trap(bh.value_marshal_bytes(badoff_v, 64, Some(&bad_meta))).contains("exceeds layout size"));
    let badcid_v = bh.value_box(LayoutId(bad_cid_id), &[], Some(&bad_meta)).unwrap();
    // Full `u32` component IDs (including high-bit FNV-1a hashes like `Transform`) bitcast cleanly via `I32`.
    assert_eq!(bh.value_marshal_bytes(badcid_v, 64, Some(&bad_meta)).unwrap().0.cast_unsigned(), u32::MAX);
    let badfield_v = bh.value_box(LayoutId(bad_field_id), &lanes_bytes(&[0]), Some(&bad_meta)).unwrap();
    assert!(host_trap(bh.value_get_attr(badfield_v, SymbolId(S_X), Some(&bad_meta))).contains("exceeds value lanes"));
    assert!(host_trap(bh.value_with_attr(badfield_v, SymbolId(S_X), box_f64(1.0), Some(&bad_meta))).contains("exceeds value lanes"));
    assert!(host_trap(bh.text_of_with_meta(badfield_v, Some(&bad_meta))).contains("exceeds value lanes"));

    // Missing metadata on eq / repr / to_str / print / str_format with a Value traps cleanly.
    let h = host.buke_heap().unwrap();
    assert!(host_trap(h.eq(v2, v2)).contains("missing runtime metadata"));
    assert!(host_trap(h.text_of(v2)).contains("missing runtime metadata"));
    assert!(host_trap(h.to_str(v2)).contains("missing runtime metadata"));
    assert!(host_trap(h.repr_obj(v2)).contains("missing runtime metadata"));
    assert!(host_trap(h.print(v2)).contains("missing runtime metadata"));
    let pad_spec = h.alloc_str(">10").unwrap();
    assert!(host_trap(h.str_format(v2, pad_spec)).contains("missing runtime metadata"));
    // Non-value operations still succeed when metadata is absent.
    let hn = no_meta.buke_heap().unwrap();
    assert!(hn.eq(box_int48(1).unwrap(), box_f64(1.0)).unwrap());
    assert_eq!(hn.text_of(box_int48(5).unwrap()).unwrap(), "5");
    // Forged object handle never aliases a valid value.
    assert!(host_trap(h.value_layout(box_obj(999, 1))).contains("stale"));
}
