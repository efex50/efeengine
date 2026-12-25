//! Integration tests for P13b read-only debugger inspection (`buke_rt::inspect`).

use std::sync::Arc;

use buke::abi::{NULL, TY_ANY, TY_INT, TY_VALUE, box_bool, box_f64, box_func, box_int48, box_obj, box_sym};
use buke::metadata::{
    CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, DebugGlobal, DebugInfo, DebugLocal, DebugLocation, DebugType, FieldDesc,
    LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId, ValueLayout,
};
use buke_rt::{
    BukeHeap, BukeQuota, InspectedValue, MAX_INSPECT_BYTES, MAX_INSPECT_CHILDREN, MAX_INSPECT_DEPTH, inspect_global, inspect_local,
    inspect_local_with_debug, inspect_location, inspect_unavailable, inspect_value,
};
use efevm::{FieldDesc as ApiField, FrameView, Prim, StructDesc};

const S_BASE: u32 = 0;
const S_SCRIPT: u32 = 1;
const S_HP: u32 = 2;
const S_LINK: u32 = 3;
const S_PING: u32 = 4;

const L_TRANSFORM: u32 = 3;

const C_BASE: u32 = 0;
const C_SCRIPT: u32 = 1;

const T_CTOR: u32 = 0;
const T_PING: u32 = 1;
const T_CLOSURE: u32 = 2;

fn sample_meta() -> Arc<RuntimeMeta> {
    let mut layouts = ValueLayout::synthetic_vecs().to_vec();
    layouts.push(ValueLayout::from_struct_desc(&StructDesc {
        name: "mod:demo/Transform".into(),
        size: 32,
        align: 4,
        fields: vec![
            ApiField::new("position", 0, Prim::F32, 3),
            ApiField::new("scale", 12, Prim::F32, 2),
            ApiField::new("flags", 20, Prim::U32, 1),
            ApiField::new("active", 24, Prim::Bool, 1),
            ApiField::new("raw", 25, Prim::U8, 3),
        ],
        doc: String::new(),
        owner: "engine".into(),
        component: Some(1),
        readonly: false,
    }));
    Arc::new(RuntimeMeta {
        roots: Default::default(),
        symbols: vec!["Base".into(), "MyScript".into(), "hp".into(), "link".into(), "ping".into()],
        layouts,
        classes: vec![
            ClassDesc {
                name: SymbolId(S_BASE),
                parent: None,
                kind: ClassKind::Plain,
                fields: vec![
                    FieldDesc { name: SymbolId(S_HP), ty: RuntimeType::Int, slot: 0 },
                    FieldDesc { name: SymbolId(S_LINK), ty: RuntimeType::Any, slot: 1 },
                ],
                methods: vec![MethodDesc { name: SymbolId(S_PING), slot: 0, target: TargetId(T_PING), declaring_class: ClassId(C_BASE) }],
                constructor: TargetId(T_CTOR),
            },
            ClassDesc {
                name: SymbolId(S_SCRIPT),
                parent: None,
                kind: ClassKind::Script,
                fields: vec![FieldDesc { name: SymbolId(S_HP), ty: RuntimeType::Int, slot: 0 }],
                methods: Vec::new(),
                constructor: TargetId(T_CTOR),
            },
        ],
        targets: vec![
            CallTarget { function: 0, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
            CallTarget { function: 1, min_args: 0, max_args: 0, context: ContextKind::Receiver, captures: 0 },
            CallTarget { function: 2, min_args: 0, max_args: 1, context: ContextKind::Closure, captures: 2 },
        ],
        task_dispatcher: None,
    })
}

fn total_text_bytes(v: &InspectedValue) -> usize {
    v.text.len() + v.children.iter().map(|c| total_text_bytes(&c.value)).sum::<usize>()
}

fn max_depth(v: &InspectedValue) -> usize {
    v.children.iter().map(|c| 1 + max_depth(&c.value)).max().unwrap_or(0)
}

fn assert_bounds(v: &InspectedValue) {
    assert!(total_text_bytes(v) <= MAX_INSPECT_BYTES, "total text {} exceeds {MAX_INSPECT_BYTES}", total_text_bytes(v));
    assert!(max_depth(v) <= MAX_INSPECT_DEPTH, "depth {} exceeds {MAX_INSPECT_DEPTH}", max_depth(v));
    fn check_node(node: &InspectedValue) {
        assert!(node.text.len() <= MAX_INSPECT_BYTES);
        assert!(node.children.len() <= MAX_INSPECT_CHILDREN, "children {} exceeds {MAX_INSPECT_CHILDREN}", node.children.len());
        for c in &node.children {
            check_node(&c.value);
        }
    }
    check_node(v);
}

#[test]
fn inspect_cycle_bounded() {
    let meta = sample_meta();
    let mut h = BukeHeap::new(BukeQuota::default());

    // 1. Direct list self-cycle.
    let list_cyc = h.list_new(0).unwrap();
    h.list_push(list_cyc, list_cyc).unwrap();
    let lv = inspect_value(list_cyc, Some(&meta), &h);
    assert_bounds(&lv);
    assert_eq!(lv.type_name, "List");
    assert_eq!(lv.children.len(), 1);
    assert!(lv.children[0].value.text.contains("<cycle"), "got {:?}", lv.children[0]);

    // 2. Two-node dict/instance/cell/closure/bound-method cycles.
    let d = h.dict_new(0).unwrap();
    let k_self = h.alloc_str("self").unwrap();
    h.dict_set(d, k_self, d).unwrap();
    let dv = inspect_value(d, Some(&meta), &h);
    assert_bounds(&dv);
    assert!(dv.children[0].value.text.contains("<cycle"));

    let inst = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let bm = h.bind_method(inst, SymbolId(S_PING), Some(&meta)).unwrap();
    let cell = h.cell_new(NULL).unwrap();
    let closure = h.closure_new(TargetId(T_CLOSURE), 2, Some(&meta)).unwrap();
    h.closure_set(closure, 0, cell).unwrap();
    h.closure_set(closure, 1, bm).unwrap();
    h.cell_set(cell, closure).unwrap();
    h.set_slot(inst, 1, bm, Some(&meta)).unwrap();

    let iv = inspect_value(inst, Some(&meta), &h);
    assert_bounds(&iv);
    assert_eq!(iv.type_name, "Base");
    let bm_child = iv.children.iter().find(|c| c.name == "link").unwrap();
    assert!(bm_child.value.text.contains("ping"));
    assert!(bm_child.value.children[0].value.text.contains("<cycle"));

    let cv = inspect_value(closure, Some(&meta), &h);
    assert_bounds(&cv);
    assert_eq!(cv.type_name, "Callable");
    assert_eq!(cv.children.len(), 2);
    assert!(cv.children[0].value.children[0].value.text.contains("<cycle"));

    // 3. Shared DAG is NOT misreported as a cycle.
    let shared = h.list_new(0).unwrap();
    h.list_push(shared, box_int48(7).unwrap()).unwrap();
    let dag = h.list_new(0).unwrap();
    h.list_push(dag, shared).unwrap();
    h.list_push(dag, shared).unwrap();
    let dag_v = inspect_value(dag, Some(&meta), &h);
    assert_bounds(&dag_v);
    assert_eq!(dag_v.children[0].value.children[0].value.text, "7");
    assert_eq!(dag_v.children[1].value.children[0].value.text, "7");

    // 4. Depth cap of 4.
    let mut cur = h.list_new(0).unwrap();
    h.list_push(cur, box_int48(99).unwrap()).unwrap();
    for _ in 0..8 {
        let next = h.list_new(0).unwrap();
        h.list_push(next, cur).unwrap();
        cur = next;
    }
    let deep = inspect_value(cur, Some(&meta), &h);
    assert_bounds(&deep);
    assert_eq!(max_depth(&deep), MAX_INSPECT_DEPTH);
    let mut leaf = &deep;
    for _ in 0..MAX_INSPECT_DEPTH {
        leaf = &leaf.children[0].value;
    }
    assert!(leaf.children.is_empty());
    assert!(leaf.children_truncated);

    // 5. Children cap of 64 (list and dict).
    let wide_list = h.list_new(0).unwrap();
    for i in 0..100i64 {
        h.list_push(wide_list, box_int48(i).unwrap()).unwrap();
    }
    let wlv = inspect_value(wide_list, Some(&meta), &h);
    assert_bounds(&wlv);
    assert_eq!(wlv.children.len(), MAX_INSPECT_CHILDREN);
    assert!(wlv.children_truncated);

    let wide_dict = h.dict_new(0).unwrap();
    for i in 0..100i64 {
        let k = h.alloc_str(&format!("k{i}")).unwrap();
        h.dict_set(wide_dict, k, box_int48(i).unwrap()).unwrap();
    }
    let wdv = inspect_value(wide_dict, Some(&meta), &h);
    assert_bounds(&wdv);
    assert_eq!(wdv.children.len(), MAX_INSPECT_CHILDREN);
    assert!(wdv.children_truncated);

    // 6. Text cap of 16 KiB on huge string and bytes.
    let huge_s = h.alloc_str(&"x".repeat(40_000)).unwrap();
    let sv = inspect_value(huge_s, Some(&meta), &h);
    assert_bounds(&sv);
    assert!(sv.text_truncated);
    assert_eq!(sv.text.len(), MAX_INSPECT_BYTES);
    assert!(sv.text.ends_with("..."));

    let huge_b = h.alloc_bytes(&vec![0xAB; 40_000]).unwrap();
    let bv = inspect_value(huge_b, Some(&meta), &h);
    assert_bounds(&bv);
    assert!(bv.text_truncated);
    assert_eq!(bv.text.len(), MAX_INSPECT_BYTES);

    // 7. Total byte cap across a wide list of large strings.
    let mut big_h = BukeHeap::new(BukeQuota { max_heap_bytes: 8 << 20, ..BukeQuota::default() });
    let list_big = big_h.list_new(0).unwrap();
    for _ in 0..64 {
        let s = big_h.alloc_str(&"a".repeat(2000)).unwrap();
        big_h.list_push(list_big, s).unwrap();
    }
    let lbv = inspect_value(list_big, Some(&meta), &big_h);
    assert_bounds(&lbv);
    assert!(lbv.children_truncated || lbv.children.iter().any(|c| c.value.text_truncated));
}

#[test]
fn inspect_vectors_structs_optional_structs_and_opaque_arrays() {
    let meta = sample_meta();
    let h = BukeHeap::new(BukeQuota::default());

    let regs = [
        1.5_f64.to_bits(), // r0: position.x (f64 lane)
        2.5_f64.to_bits(), // r1: position.y
        3.5_f64.to_bits(), // r2: position.z
        4.0_f64.to_bits(), // r3: scale.x
        5.0_f64.to_bits(), // r4: scale.y
        42,                // r5: flags (u32)
        1,                 // r6: active (bool)
        10,                // r7: raw[0]
        20,                // r8: raw[1]
        30,                // r9: raw[2]
        0,                 // r10: absent flag
        1,                 // r11: present flag
    ];
    let frame = FrameView { func: 0, pc: 0, regs: &regs };

    // Vector.
    let vec_v = inspect_location(&DebugLocation::Vector { first: 0, count: 3 }, &DebugType::Vec(3), &frame, &[], Some(&meta), &h);
    assert_eq!(vec_v.type_name, "Vec3");
    assert_eq!(vec_v.text, "Vec3(1.5, 2.5, 3.5)");
    assert_eq!(vec_v.children.len(), 3);
    assert_eq!(vec_v.children[2].name, "z");

    // Non-optional struct with nested Vec3, Vec2, scalar bool/int and opaque array.
    let st_v = inspect_location(
        &DebugLocation::Struct { first: 0, layout: LayoutId(L_TRANSFORM), flag: None },
        &DebugType::Struct(LayoutId(L_TRANSFORM)),
        &frame,
        &[],
        Some(&meta),
        &h,
    );
    assert_eq!(st_v.type_name, "Transform");
    assert_eq!(st_v.children.len(), 5);
    assert_eq!(st_v.children[0].name, "position");
    assert_eq!(st_v.children[0].value.type_name, "Vec3");
    assert_eq!(st_v.children[0].value.children.len(), 3);
    assert_eq!(st_v.children[1].name, "scale");
    assert_eq!(st_v.children[1].value.type_name, "Vec2");
    assert_eq!(st_v.children[2].value.text, "42");
    assert_eq!(st_v.children[3].value.text, "true");
    assert_eq!(st_v.children[4].name, "raw");
    assert_eq!(st_v.children[4].value.type_name, "array");
    assert_eq!(st_v.children[4].value.children.len(), 3);
    assert_eq!(st_v.children[4].value.children[1].value.text, "20");

    // Optional struct absent (flag == 0).
    let absent = inspect_location(
        &DebugLocation::Struct { first: 0, layout: LayoutId(L_TRANSFORM), flag: Some(10) },
        &DebugType::OptStruct(LayoutId(L_TRANSFORM)),
        &frame,
        &[],
        Some(&meta),
        &h,
    );
    assert_eq!(absent.type_name, "Transform?");
    assert_eq!(absent.text, "null");
    assert!(absent.children.is_empty());

    // Optional struct present (flag == 1).
    let present = inspect_location(
        &DebugLocation::Struct { first: 0, layout: LayoutId(L_TRANSFORM), flag: Some(11) },
        &DebugType::OptStruct(LayoutId(L_TRANSFORM)),
        &frame,
        &[],
        Some(&meta),
        &h,
    );
    assert_eq!(present.type_name, "Transform?");
    assert_eq!(present.children.len(), 5);

    // Raw-local struct resolved solely through DebugInfo.layouts when RuntimeMeta.layouts is empty.
    let empty_meta = RuntimeMeta::default();
    let debug = DebugInfo { layouts: meta.layouts.clone(), ..DebugInfo::default() };
    let local = DebugLocal {
        name: "t".into(),
        ty: DebugType::Struct(LayoutId(L_TRANSFORM)),
        start_pc: 0,
        end_pc: 1,
        location: DebugLocation::Struct { first: 0, layout: LayoutId(L_TRANSFORM), flag: None },
    };
    let via_debug = inspect_local_with_debug(&local, &frame, &[], Some(&empty_meta), Some(&debug), &h);
    assert_eq!(via_debug.type_name, "Transform");
    assert_eq!(via_debug.children.len(), 5);
}

#[test]
fn inspect_captures_cells_globals_stale_and_script_instance() {
    let meta = sample_meta();
    let mut h = BukeHeap::new(BukeQuota::default());

    let temp = h.alloc_str("gone").unwrap();
    let stale_handle = temp;
    h.collect([NULL]);
    let live = h.new_obj(ClassId(C_SCRIPT), Some(&meta)).unwrap();
    let weak = h.weak_of(live).unwrap();
    let dead_weak_obj = h.alloc_str("bye").unwrap();
    let dead_weak = h.weak_of(dead_weak_obj).unwrap();
    h.collect([live]);

    let s = h.alloc_str("captured").unwrap();
    let cell = h.cell_new(s).unwrap();
    let closure = h.closure_new(TargetId(T_CLOSURE), 2, Some(&meta)).unwrap();
    h.closure_set(closure, 0, cell).unwrap();
    h.closure_set(closure, 1, box_int48(123).unwrap()).unwrap();

    let regs = [cell, closure, stale_handle, dead_weak, weak];
    let frame = FrameView { func: 0, pc: 0, regs: &regs };
    let globals = [42_u64, 2.25_f64.to_bits(), 1, s];

    let cell_v = inspect_location(&DebugLocation::Cell(0), &DebugType::Any, &frame, &globals, Some(&meta), &h);
    assert_eq!(cell_v.type_name, "Cell");
    assert_eq!(cell_v.children[0].value.text, "'captured'");

    let cap_cell =
        inspect_location(&DebugLocation::Capture { env: 1, index: 0, by_cell: true }, &DebugType::Any, &frame, &globals, Some(&meta), &h);
    assert_eq!(cap_cell.type_name, "Cell");
    assert_eq!(cap_cell.children[0].value.text, "'captured'");

    let cap_val =
        inspect_location(&DebugLocation::Capture { env: 1, index: 1, by_cell: false }, &DebugType::Int, &frame, &globals, Some(&meta), &h);
    assert_eq!(cap_val.text, "123");

    let stale_v = inspect_location(&DebugLocation::Any(2), &DebugType::Any, &frame, &globals, Some(&meta), &h);
    assert_eq!(stale_v.type_name, "stale");
    assert!(stale_v.text.contains("stale handle"));

    let dead_w_v = inspect_location(&DebugLocation::Any(3), &DebugType::Any, &frame, &globals, Some(&meta), &h);
    assert_eq!(dead_w_v.type_name, "weak");
    assert!(dead_w_v.text.contains("dead weak"));

    let weak_v = inspect_location(&DebugLocation::Any(4), &DebugType::Any, &frame, &globals, Some(&meta), &h);
    assert_eq!(weak_v.type_name, "MyScript");
    assert!(weak_v.text.contains("(weak)"));

    let g_int = inspect_global(&DebugGlobal { index: 0, name: "gi".into(), ty: DebugType::Int }, &globals, Some(&meta), &h);
    assert_eq!(g_int.text, "42");
    let g_flt = inspect_global(&DebugGlobal { index: 1, name: "gf".into(), ty: DebugType::Float }, &globals, Some(&meta), &h);
    assert_eq!(g_flt.text, "2.25");
    let g_bool = inspect_global(&DebugGlobal { index: 2, name: "gb".into(), ty: DebugType::Bool }, &globals, Some(&meta), &h);
    assert_eq!(g_bool.text, "true");
    let g_str = inspect_global(&DebugGlobal { index: 3, name: "gs".into(), ty: DebugType::Str }, &globals, Some(&meta), &h);
    assert_eq!(g_str.text, "'captured'");
    let g_oob = inspect_global(&DebugGlobal { index: 99, name: "bad".into(), ty: DebugType::Int }, &globals, Some(&meta), &h);
    assert_eq!(g_oob.type_name, "unavailable");

    let _ = (TY_ANY, TY_INT, TY_VALUE, box_bool(true), box_f64(1.0), box_func(1, 0), box_sym(1), box_obj(99, 99));
}

#[test]
fn inspect_garbage_registers_and_unavailable_locals() {
    let meta = sample_meta();
    let mut h = BukeHeap::new(BukeQuota::default());
    let live_str = h.alloc_str("must not be read as raw").unwrap();

    let garbage_regs = [
        live_str,              // handle-shaped bits: raw Int must NOT dereference heap!
        0xFFFF_0000_0000_0001, // forged strong handle
        0xFFFE_0000_0000_0001, // forged weak handle
        0xFFFD_1234_5678_9ABC, // reserved NaN-box tag
        0x7FF8_0000_0000_0000, // quiet NaN
        0xFFF8_0000_0000_0001, // negative NaN
        f64::INFINITY.to_bits(),
        f64::NEG_INFINITY.to_bits(),
        (-0.0_f64).to_bits(),
        u64::MAX,
        0,
        1,
    ];
    let frame = FrameView { func: 0, pc: 0, regs: &garbage_regs };

    // Raw Int with handle bits shows signed integer, never the string.
    let raw_int = inspect_location(&DebugLocation::Raw(0), &DebugType::Int, &frame, &[], Some(&meta), &h);
    assert_eq!(raw_int.type_name, "int");
    assert_eq!(raw_int.text, live_str.cast_signed().to_string());
    assert!(!raw_int.text.contains("must not"));

    // Raw Bool with garbage high bits reads only low 32 bits.
    let raw_bool_zero = inspect_location(&DebugLocation::Raw(9), &DebugType::Bool, &frame, &[], Some(&meta), &h);
    assert_eq!(raw_bool_zero.text, "true");
    let raw_high_garbage = [0xABCD_0000_0000_0000_u64];
    let f_high = FrameView { func: 0, pc: 0, regs: &raw_high_garbage };
    assert_eq!(inspect_location(&DebugLocation::Raw(0), &DebugType::Bool, &f_high, &[], Some(&meta), &h).text, "false");

    // Raw with non-raw declared type reports unavailable instead of guessing boxedness.
    let mismatch = inspect_location(&DebugLocation::Raw(0), &DebugType::Str, &frame, &[], Some(&meta), &h);
    assert_eq!(mismatch.type_name, "unavailable");

    // Every garbage pattern in Any / Raw / Cell / Capture / Vector / Struct must never panic.
    let before_stats = h.stats();
    for i in 0..garbage_regs.len() as u16 {
        for ty in [DebugType::Int, DebugType::Float, DebugType::Bool, DebugType::Entity, DebugType::Any, DebugType::Str] {
            let v1 = inspect_location(&DebugLocation::Raw(i), &ty, &frame, &[], Some(&meta), &h);
            assert_bounds(&v1);
            let v2 = inspect_location(&DebugLocation::Any(i), &ty, &frame, &[], Some(&meta), &h);
            assert_bounds(&v2);
        }
        assert_bounds(&inspect_location(&DebugLocation::Cell(i), &DebugType::Any, &frame, &[], Some(&meta), &h));
        assert_bounds(&inspect_location(
            &DebugLocation::Capture { env: i, index: 0, by_cell: false },
            &DebugType::Any,
            &frame,
            &[],
            Some(&meta),
            &h,
        ));
        assert_bounds(&inspect_location(
            &DebugLocation::Capture { env: i, index: 0, by_cell: true },
            &DebugType::Any,
            &frame,
            &[],
            Some(&meta),
            &h,
        ));
        assert_bounds(&inspect_location(&DebugLocation::Vector { first: i, count: 4 }, &DebugType::Vec(4), &frame, &[], Some(&meta), &h));
        assert_bounds(&inspect_location(
            &DebugLocation::Struct { first: i, layout: LayoutId(L_TRANSFORM), flag: Some(u16::MAX) },
            &DebugType::OptStruct(LayoutId(L_TRANSFORM)),
            &frame,
            &[],
            Some(&meta),
            &h,
        ));
    }

    // Out-of-bounds, missing meta, invalid vector width, overflow, unavailable helper.
    assert_eq!(
        inspect_local(
            &DebugLocal { name: "x".into(), ty: DebugType::Any, start_pc: 0, end_pc: 1, location: DebugLocation::Any(99) },
            &frame,
            &[],
            Some(&meta),
            &h
        )
        .type_name,
        "unavailable"
    );
    assert_eq!(
        inspect_location(&DebugLocation::Vector { first: 0, count: 5 }, &DebugType::Vec(5), &frame, &[], Some(&meta), &h).type_name,
        "unavailable"
    );
    assert_eq!(
        inspect_location(
            &DebugLocation::Struct { first: 0, layout: LayoutId(L_TRANSFORM), flag: None },
            &DebugType::Struct(LayoutId(L_TRANSFORM)),
            &frame,
            &[],
            None,
            &h
        )
        .type_name,
        "unavailable"
    );
    assert_eq!(
        inspect_location(
            &DebugLocation::Struct { first: 0, layout: LayoutId(999), flag: None },
            &DebugType::Struct(LayoutId(999)),
            &frame,
            &[],
            Some(&meta),
            &h
        )
        .type_name,
        "unavailable"
    );
    assert_eq!(inspect_unavailable("optimized out").text, "<unavailable: optimized out>");

    // Strictly read-only: heap stats unchanged.
    assert_eq!(h.stats(), before_stats);
}
