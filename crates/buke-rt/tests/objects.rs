//! Standalone integration tests for P6 object, `@script` instance, cell, closure, bound method
//! and dynamic call resolver runtime (`heap/object.rs`, `heap/object/`, `api/object.rs`, GC tracing, `ClassTables`
//! caching, read-only inspection helpers and malformed inputs for every host function).

use std::sync::Arc;

use buke::abi::{
    self, BINOP_ADD, BINOP_EQ, BINOP_IN, BINOP_MUL, FALSE, NULL, RootMaps, T_CELL, T_FUNC, T_INSTANCE, TRUE, TY_ANY, TY_BOOL, TY_BYTES,
    TY_CALLABLE, TY_CLASS, TY_DICT, TY_ENTITY, TY_FLOAT, TY_INT, TY_LIST, TY_NULL, TY_OPT_VALUE, TY_STR, TY_VALUE, box_f64, box_func,
    box_int48,
};
use buke::metadata::{
    CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, FieldDesc, LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId,
    ValueLayout,
};
use buke_rt::{BukeHeap, BukeHost, BukeQuota, ClassTables, HeapObj, InspectTarget, drive_gc, register};
use efevm::ValType::{I32, I64};
use efevm::{Exit, FuncType, FunctionBuilder, HostRegistry, Instance, Limits, Module, ModuleBuilder, Op, Trap};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

// Symbol indices in `fixture_meta()`.
const S_BASE: u32 = 0;
const S_CHILD: u32 = 1;
const S_GRAND: u32 = 2;
const S_SCRIPT: u32 = 3;
const S_TYPED: u32 = 4;
const S_EMPTY: u32 = 5;
const S_HP: u32 = 6;
const S_TAG: u32 = 7;
const S_CB: u32 = 8;
const S_PING: u32 = 9;
const S_EXTRA: u32 = 10;
const S_F_ANY: u32 = 11;
const S_F_NULL: u32 = 12;
const S_F_BOOL: u32 = 13;
const S_F_INT: u32 = 14;
const S_F_FLOAT: u32 = 15;
const S_F_STR: u32 = 16;
const S_F_BYTES: u32 = 17;
const S_F_LIST: u32 = 18;
const S_F_DICT: u32 = 19;
const S_F_ENTITY: u32 = 20;
const S_F_CALLABLE: u32 = 21;
const S_F_VEC2: u32 = 22;
const S_F_OPT_VEC2: u32 = 23;
const S_F_BASE: u32 = 24;
const S_MISSING: u32 = 25;
const S_SCORE: u32 = 27;
const S_BAD_METHOD: u32 = 28;

// Layout indices in `fixture_meta()`.
const L_VEC2: u32 = 0;
const L_VEC3: u32 = 1;

// Class indices in `fixture_meta()`.
const C_BASE: u32 = 0;
const C_CHILD: u32 = 1;
const C_GRAND: u32 = 2;
const C_SCRIPT: u32 = 3;
const C_TYPED: u32 = 4;
const C_EMPTY: u32 = 5;
const C_BAD_METHOD: u32 = 6;

// Target indices in `fixture_meta()`.
const T_CTOR: u32 = 0; // None, 0..=0, cap 0
const T_PLAIN_VARARG: u32 = 1; // None, 1..=3, cap 0
const T_CLOSURE_0: u32 = 2; // Closure, 0..=0, cap 0
const T_CLOSURE_2: u32 = 3; // Closure, 1..=2, cap 2
const T_BASE_PING: u32 = 4; // Receiver, 0..=1, cap 0
const T_CHILD_PING: u32 = 5; // Receiver, 0..=1, cap 0
const T_BAD_METHOD_TGT: u32 = 6; // None (wrong context kind for a method slot!)

fn fixture_meta() -> Arc<RuntimeMeta> {
    let symbols = vec![
        "Base",
        "Child",
        "Grand",
        "PlayerScript",
        "Typed",
        "Empty",
        "hp",
        "tag",
        "cb",
        "ping",
        "extra",
        "f_any",
        "f_null",
        "f_bool",
        "f_int",
        "f_float",
        "f_str",
        "f_bytes",
        "f_list",
        "f_dict",
        "f_entity",
        "f_callable",
        "f_vec2",
        "f_opt_vec2",
        "f_base",
        "missing",
        "x",
        "score",
        "BadMethod",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();

    let layouts = vec![ValueLayout::vec2(), ValueLayout::vec3()];

    let targets = vec![
        CallTarget { function: 0, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
        CallTarget { function: 1, min_args: 1, max_args: 3, context: ContextKind::None, captures: 0 },
        CallTarget { function: 2, min_args: 0, max_args: 0, context: ContextKind::Closure, captures: 0 },
        CallTarget { function: 3, min_args: 1, max_args: 2, context: ContextKind::Closure, captures: 2 },
        CallTarget { function: 4, min_args: 0, max_args: 1, context: ContextKind::Receiver, captures: 0 },
        CallTarget { function: 5, min_args: 0, max_args: 1, context: ContextKind::Receiver, captures: 0 },
        CallTarget { function: 6, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
    ];

    let base_fields = vec![
        FieldDesc { name: SymbolId(S_HP), ty: RuntimeType::Int, slot: 0 },
        FieldDesc { name: SymbolId(S_TAG), ty: RuntimeType::Any, slot: 1 },
        FieldDesc { name: SymbolId(S_CB), ty: RuntimeType::Callable, slot: 2 },
    ];
    let mut child_fields = base_fields.clone();
    child_fields.push(FieldDesc { name: SymbolId(S_EXTRA), ty: RuntimeType::Str, slot: 3 });

    let classes = vec![
        ClassDesc {
            name: SymbolId(S_BASE),
            parent: None,
            kind: ClassKind::Plain,
            fields: base_fields,
            methods: vec![MethodDesc { name: SymbolId(S_PING), slot: 0, target: TargetId(T_BASE_PING), declaring_class: ClassId(C_BASE) }],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_CHILD),
            parent: Some(ClassId(C_BASE)),
            kind: ClassKind::Plain,
            fields: child_fields.clone(),
            methods: vec![MethodDesc {
                name: SymbolId(S_PING),
                slot: 0,
                target: TargetId(T_CHILD_PING),
                declaring_class: ClassId(C_CHILD),
            }],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_GRAND),
            parent: Some(ClassId(C_CHILD)),
            kind: ClassKind::Plain,
            fields: child_fields,
            methods: vec![MethodDesc {
                name: SymbolId(S_PING),
                slot: 0,
                target: TargetId(T_CHILD_PING),
                declaring_class: ClassId(C_CHILD),
            }],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_SCRIPT),
            parent: None,
            kind: ClassKind::Script,
            fields: vec![
                FieldDesc { name: SymbolId(S_SCORE), ty: RuntimeType::Int, slot: 0 },
                FieldDesc { name: SymbolId(S_TAG), ty: RuntimeType::Any, slot: 1 },
            ],
            methods: vec![MethodDesc {
                name: SymbolId(S_PING),
                slot: 0,
                target: TargetId(T_BASE_PING),
                declaring_class: ClassId(C_SCRIPT),
            }],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_TYPED),
            parent: None,
            kind: ClassKind::Plain,
            fields: vec![
                FieldDesc { name: SymbolId(S_F_ANY), ty: RuntimeType::Any, slot: 0 },
                FieldDesc { name: SymbolId(S_F_NULL), ty: RuntimeType::Null, slot: 1 },
                FieldDesc { name: SymbolId(S_F_BOOL), ty: RuntimeType::Bool, slot: 2 },
                FieldDesc { name: SymbolId(S_F_INT), ty: RuntimeType::Int, slot: 3 },
                FieldDesc { name: SymbolId(S_F_FLOAT), ty: RuntimeType::Float, slot: 4 },
                FieldDesc { name: SymbolId(S_F_STR), ty: RuntimeType::Str, slot: 5 },
                FieldDesc { name: SymbolId(S_F_BYTES), ty: RuntimeType::Bytes, slot: 6 },
                FieldDesc { name: SymbolId(S_F_LIST), ty: RuntimeType::List, slot: 7 },
                FieldDesc { name: SymbolId(S_F_DICT), ty: RuntimeType::Dict, slot: 8 },
                FieldDesc { name: SymbolId(S_F_ENTITY), ty: RuntimeType::Entity, slot: 9 },
                FieldDesc { name: SymbolId(S_F_CALLABLE), ty: RuntimeType::Callable, slot: 10 },
                FieldDesc { name: SymbolId(S_F_VEC2), ty: RuntimeType::Value(LayoutId(L_VEC2)), slot: 11 },
                FieldDesc { name: SymbolId(S_F_OPT_VEC2), ty: RuntimeType::OptValue(LayoutId(L_VEC2)), slot: 12 },
                FieldDesc { name: SymbolId(S_F_BASE), ty: RuntimeType::Class(ClassId(C_BASE)), slot: 13 },
            ],
            methods: vec![],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_EMPTY),
            parent: None,
            kind: ClassKind::Plain,
            fields: vec![],
            methods: vec![],
            constructor: TargetId(T_CTOR),
        },
        ClassDesc {
            name: SymbolId(S_BAD_METHOD),
            parent: None,
            kind: ClassKind::Plain,
            fields: vec![],
            methods: vec![MethodDesc {
                name: SymbolId(S_PING),
                slot: 0,
                target: TargetId(T_BAD_METHOD_TGT),
                declaring_class: ClassId(C_BAD_METHOD),
            }],
            constructor: TargetId(T_CTOR),
        },
    ];

    Arc::new(RuntimeMeta { roots: RootMaps::default(), symbols, layouts, classes, targets, task_dispatcher: None })
}

struct ObjHost {
    heap: Option<BukeHeap>,
    quota: BukeQuota,
    roots: Option<Arc<RootMaps>>,
    meta: Option<Arc<RuntimeMeta>>,
}

impl ObjHost {
    fn new(meta: Option<Arc<RuntimeMeta>>) -> Self {
        Self { heap: None, quota: BukeQuota::default(), roots: None, meta }
    }
}

impl BukeHost for ObjHost {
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

fn registry() -> HostRegistry<ObjHost> {
    let mut r = HostRegistry::new();
    register(&mut r).unwrap();
    r
}

fn bimp(mb: &mut ModuleBuilder, name: &str) -> u32 {
    let (p, r) = abi::host_sig(name).unwrap();
    mb.import("buke", name, FuncType::new(p.iter().copied(), r.iter().copied()))
}

fn run_call(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64]) -> Result<Vec<u64>, Trap> {
    let raw_args: Vec<u64> = args.iter().map(|&v| v as u64).collect();
    let mut inst = Instance::new(module, &r.imports(), Limits::default()).unwrap();
    let f = inst.spawn("main", &raw_args).unwrap();
    let (exit, _) = inst.resume_units(f, h, 100_000);
    match exit {
        Exit::Done => Ok(inst.results(f).unwrap_or(&[]).to_vec()),
        Exit::Trap(t) => Err(t),
        other => panic!("unexpected exit {other:?}"),
    }
}

fn assert_traps_msg(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64], needle: &str) {
    let msg = match run_call(h, r, module, args) {
        Err(Trap::Host(m)) => m,
        other => panic!("expected host trap, got {other:?}"),
    };
    assert!(msg.starts_with("buke: "), "missing prefix: {msg}");
    assert!(msg.contains(needle), "expected `{needle}` in `{msg}`");
}

fn run_i64(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64]) -> i64 {
    run_call(h, r, module, args).unwrap()[0] as i64
}

fn run_i32(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64]) -> i32 {
    run_call(h, r, module, args).unwrap()[0] as i32
}

fn run_unit(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64]) {
    let _ = run_call(h, r, module, args).unwrap();
}

fn run_pair(h: &mut ObjHost, r: &HostRegistry<ObjHost>, module: &Module, args: &[i64]) -> (i32, u64) {
    let vs = run_call(h, r, module, args).unwrap();
    (vs[0] as i32, vs[1])
}

fn build_single_call_module(name: &str, params: &[efevm::ValType], results: &[efevm::ValType]) -> Module {
    let mut mb = ModuleBuilder::new();
    let imp = bimp(&mut mb, name);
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

fn call_mod_i_to_a(name: &str) -> Module {
    build_single_call_module(name, &[I32], &[I64])
}

fn call_mod_a_to_a(name: &str) -> Module {
    build_single_call_module(name, &[I64], &[I64])
}

fn call_mod_ai_to_a(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32], &[I64])
}

fn call_mod_ai_to_i(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32], &[I32])
}

fn call_mod_ii_to_a(name: &str) -> Module {
    build_single_call_module(name, &[I32, I32], &[I64])
}

fn call_mod_aa_to_unit(name: &str) -> Module {
    build_single_call_module(name, &[I64, I64], &[])
}

fn call_mod_aia_to_unit(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32, I64], &[])
}

fn call_mod_aii_to_i(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32, I32], &[I32])
}

fn call_mod_ai_to_ia(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32], &[I32, I64])
}

fn call_mod_aii_to_ia(name: &str) -> Module {
    build_single_call_module(name, &[I64, I32, I32], &[I32, I64])
}

fn make_vec2(h: &mut BukeHeap, meta: &RuntimeMeta, x: f64, y: f64) -> u64 {
    let mut bytes = Vec::with_capacity(16);
    bytes.extend_from_slice(&x.to_bits().to_le_bytes());
    bytes.extend_from_slice(&y.to_bits().to_le_bytes());
    h.value_box(LayoutId(L_VEC2), &bytes, Some(meta)).unwrap()
}

fn make_stale(h: &mut BukeHeap) -> u64 {
    let tmp = h.list_new(0).unwrap();
    let freed = h.collect([]);
    assert_eq!(freed, 1);
    tmp
}

fn make_dead_weak(h: &mut BukeHeap) -> u64 {
    let tmp = h.list_new(0).unwrap();
    let w = h.weak_of(tmp).unwrap();
    assert_eq!(h.collect([]), 1);
    w
}

// ---------------------------------------------------------------------------------------------
// Required P6 acceptance tests
// ---------------------------------------------------------------------------------------------

#[test]
fn closure_cycle_collected() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota::default());

    let inst = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let closure = h.closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let cell = h.cell_new(inst).unwrap();
    h.closure_set(closure, 0, cell).unwrap();
    h.closure_set(closure, 1, closure).unwrap();
    h.set_slot(inst, 2, closure, Some(&meta)).unwrap();
    h.set_slot(inst, 1, cell, Some(&meta)).unwrap();

    // First verify the entire cycle stays alive while rooted from only `inst`.
    assert_eq!(h.collect([inst]), 0);
    assert_eq!(h.stats().live_objects, 3);
    assert_eq!(h.cell_get(cell).unwrap(), inst);
    assert_eq!(h.closure_get(closure, 0).unwrap(), cell);
    assert_eq!(h.get_slot(inst, 2, Some(&meta)).unwrap(), closure);

    // Dropping the root frees Instance + Closure + Cell in a single cycle collection.
    assert_eq!(h.collect([]), 3);
    assert_eq!(h.stats().live_objects, 0);
    assert_eq!(h.stats().bytes, 0);
    assert!(h.get_slot(inst, 0, Some(&meta)).is_err());
    assert!(h.closure_get(closure, 0).is_err());
    assert!(h.cell_get(cell).is_err());

    // Also test a pure cell <-> closure cycle.
    let c2 = h.closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let cell2 = h.cell_new(c2).unwrap();
    h.closure_set(c2, 0, cell2).unwrap();
    assert_eq!(h.collect([cell2]), 0);
    assert_eq!(h.stats().live_objects, 2);
    assert_eq!(h.collect([]), 2);
    assert_eq!(h.stats().live_objects, 0);
}

#[test]
fn bound_receiver_survives() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota::default());

    let inst = h.new_obj(ClassId(C_CHILD), Some(&meta)).unwrap();
    let payload = h.alloc_str("keep-me").unwrap();
    let garbage = h.alloc_str("drop-me").unwrap();
    h.set_slot(inst, 3, payload, Some(&meta)).unwrap();

    // Binding via `bind_method` retains a strong receiver handle.
    let bm = h.bind_method(inst, SymbolId(S_PING), Some(&meta)).unwrap();
    assert_eq!(h.collect([bm]), 1); // only `garbage` freed
    assert!(h.str_of(garbage).is_err());
    assert_eq!(h.get_slot(inst, 3, Some(&meta)).unwrap(), payload);
    assert_eq!(h.str_of(payload).unwrap(), "keep-me");
    let (target, ctx) = h.resolve_call(bm, 1, Some(&meta)).unwrap();
    assert_eq!(target, T_CHILD_PING as i32);
    assert_eq!(ctx, inst);

    // Binding via `get_attr` from a live weak handle still promotes the receiver to a strong handle.
    let weak = h.weak_of(inst).unwrap();
    let bm2 = h.get_attr(weak, SymbolId(S_PING), Some(&meta)).unwrap();
    assert_eq!(h.collect([bm2]), 1); // old `bm` freed; `inst` and `payload` survive via `bm2`
    assert!(h.resolve_call(bm, 0, Some(&meta)).is_err());
    assert_eq!(h.resolve_call(bm2, 0, Some(&meta)).unwrap(), (T_CHILD_PING as i32, inst));
    let slot_val = h.get_slot(inst, 3, Some(&meta)).unwrap();
    assert_eq!(h.str_of(slot_val).unwrap(), "keep-me");

    // Dropping the bound method releases receiver and its field payload.
    assert_eq!(h.collect([]), 3);
    assert_eq!(h.stats().live_objects, 0);
}

#[test]
fn script_self_list_compat() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota::default());

    let self_obj = h.new_obj(ClassId(C_SCRIPT), Some(&meta)).unwrap();
    assert_eq!(h.type_of(self_obj).unwrap(), T_INSTANCE);
    assert!(h.is_instance(self_obj, ClassId(C_SCRIPT), Some(&meta)).unwrap());
    assert!(h.is_type(self_obj, TY_CLASS, C_SCRIPT as i32, Some(&meta)).unwrap());
    assert!(!h.is_type(self_obj, TY_LIST, 0, Some(&meta)).unwrap());

    // Initialized with null slots for the 2 declared fields.
    assert_eq!(h.len(self_obj).unwrap(), 2);
    assert_eq!(h.list_len(self_obj).unwrap(), 2);
    assert_eq!(h.iter_len(self_obj).unwrap(), 2);
    assert!(h.truthy(self_obj).unwrap());

    // Named field writes use slot / attr API with RuntimeType checks.
    h.set_slot(self_obj, 0, box_int48(42).unwrap(), Some(&meta)).unwrap();
    let hello = h.alloc_str("hi").unwrap();
    h.set_attr(self_obj, SymbolId(S_TAG), hello, Some(&meta)).unwrap();
    assert_eq!(h.get_slot(self_obj, 0, Some(&meta)).unwrap(), box_int48(42).unwrap());
    assert_eq!(h.get_attr(self_obj, SymbolId(S_TAG), Some(&meta)).unwrap(), hello);
    assert!(h.set_slot(self_obj, 0, hello, Some(&meta)).is_err());

    // List indexing, iteration and repr match List behavior.
    assert_eq!(h.list_get(self_obj, 0).unwrap(), box_int48(42).unwrap());
    assert_eq!(h.list_get(self_obj, -1).unwrap(), hello);
    assert_eq!(h.get_item(self_obj, box_int48(1).unwrap()).unwrap(), hello);
    assert_eq!(h.iter_at(self_obj, 0).unwrap(), box_int48(42).unwrap());
    assert_eq!(h.iter_at(self_obj, 1).unwrap(), hello);
    assert_eq!(h.repr_with_meta(self_obj, Some(&meta)), "[42, 'hi']");

    // Push, copy, contains, add, mul, remove and set_item.
    let seven = box_int48(7).unwrap();
    h.list_push(self_obj, seven).unwrap();
    assert_eq!(h.list_len(self_obj).unwrap(), 3);
    h.set_item(self_obj, box_int48(2).unwrap(), box_int48(9).unwrap()).unwrap();
    assert_eq!(h.list_get(self_obj, 2).unwrap(), box_int48(9).unwrap());
    assert_eq!(h.binop_with_meta(BINOP_IN, box_int48(9).unwrap(), self_obj, Some(&meta)).unwrap(), TRUE);
    assert_eq!(h.binop_with_meta(BINOP_IN, box_int48(99).unwrap(), self_obj, Some(&meta)).unwrap(), FALSE);

    let copy = h.list_copy(self_obj).unwrap();
    assert_eq!(h.type_of(copy).unwrap(), abi::T_LIST);
    assert!(h.eq_with_meta(self_obj, copy, Some(&meta)).unwrap());
    assert_eq!(h.binop_with_meta(BINOP_EQ, self_obj, copy, Some(&meta)).unwrap(), TRUE);
    assert_eq!(h.repr_with_meta(self_obj, Some(&meta)), h.repr_with_meta(copy, Some(&meta)));

    // Mutating the copy does not mutate `self_obj`.
    h.list_set(copy, 0, box_int48(100).unwrap()).unwrap();
    assert!(!h.eq_with_meta(self_obj, copy, Some(&meta)).unwrap());

    // Concat & repeat produce fresh Lists.
    let pair = h.list_from(&[box_int48(1).unwrap()]).unwrap();
    let cat = h.binop_with_meta(BINOP_ADD, self_obj, pair, Some(&meta)).unwrap();
    assert_eq!(h.repr(cat), "[42, 'hi', 9, 1]");
    let rep = h.binop_with_meta(BINOP_MUL, self_obj, box_int48(2).unwrap(), Some(&meta)).unwrap();
    assert_eq!(h.repr(rep), "[42, 'hi', 9, 42, 'hi', 9]");

    // GC traces every ScriptInstance slot including pushed tail items.
    let extra_str = h.alloc_str("tail-root").unwrap();
    h.list_push(self_obj, extra_str).unwrap();
    h.collect([self_obj]);
    let tail_val = h.list_get(self_obj, 3).unwrap();
    assert_eq!(h.str_of(tail_val).unwrap(), "tail-root");

    // Removing / popping below declared slot count causes slot access to trap cleanly (never panic).
    assert_eq!(h.list_pop(self_obj).unwrap(), extra_str);
    h.list_remove_value_with_meta(self_obj, box_int48(9).unwrap(), Some(&meta)).unwrap();
    assert_eq!(h.list_remove(self_obj, 1).unwrap(), hello);
    assert_eq!(h.list_len(self_obj).unwrap(), 1);
    assert!(h.get_slot(self_obj, 1, Some(&meta)).is_err());
    assert!(h.set_slot(self_obj, 1, TRUE, Some(&meta)).is_err());

    // ScriptInstance still supports method binding and resolve_attr_call.
    let (tgt, ctx) = h.resolve_attr_call(self_obj, SymbolId(S_PING), 0, Some(&meta)).unwrap();
    assert_eq!((tgt, ctx), (T_BASE_PING as i32, self_obj));

    // Plain instances have NO List behavior.
    let plain = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    assert!(h.len(plain).is_err());
    assert!(h.list_len(plain).is_err());
    assert!(h.get_item(plain, box_int48(0).unwrap()).is_err());
    assert!(h.set_item(plain, box_int48(0).unwrap(), NULL).is_err());
    assert!(h.list_push(plain, NULL).is_err());
    assert!(h.list_copy(plain).is_err());
}

#[test]
fn forged_target_traps() {
    let meta = fixture_meta();
    let r = registry();
    let mut h = ObjHost::new(Some(Arc::clone(&meta)));

    let m_resolve_call = call_mod_ai_to_ia("resolve_call");
    let m_resolve_attr = call_mod_aii_to_ia("resolve_attr_call");
    let m_resolve_method = call_mod_ai_to_i("resolve_method");
    let m_bind_method = call_mod_ai_to_a("bind_method");
    let m_closure_new = call_mod_ii_to_a("closure_new");

    // Forged TAG_FUNC bits: out-of-range target, wrong context kind, wrong arity payload, bad argc.
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(999, 0) as i64, 0], "unknown call target");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_CLOSURE_2, 2) as i64, 1], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_BASE_PING, 1) as i64, 0], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_PLAIN_VARARG, 99) as i64, 1], "forged function arity");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_PLAIN_VARARG, 3) as i64, 0], "expected 1..=3");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_PLAIN_VARARG, 3) as i64, 4], "expected 1..=3");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_CTOR, 0) as i64, -1], "invalid argument count");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_func(T_CTOR, 0) as i64, 70_000], "invalid argument count");

    // Non-callable values trap.
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[NULL as i64, 0], "not a function");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[box_int48(7).unwrap() as i64, 0], "not a function");
    assert_traps_msg(&mut h, &r, &m_resolve_call, &[0xFFFD_0000_0000_0001u64 as i64, 0], "reserved value");

    // closure_new rejects unlisted targets, wrong context kinds and mismatched capture counts.
    assert_traps_msg(&mut h, &r, &m_closure_new, &[999, 0], "unknown call target");
    assert_traps_msg(&mut h, &r, &m_closure_new, &[-1, 0], "invalid call target");
    assert_traps_msg(&mut h, &r, &m_closure_new, &[T_CTOR as i64, 0], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_closure_new, &[T_BASE_PING as i64, 0], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_closure_new, &[T_CLOSURE_2 as i64, 1], "expects 2 captures, got 1");
    assert_traps_msg(&mut h, &r, &m_closure_new, &[T_CLOSURE_2 as i64, -1], "invalid capture count");

    // Class method slot pointing to a non-Receiver target traps across all three paths.
    let bad = h.buke_heap().unwrap().new_obj(ClassId(C_BAD_METHOD), Some(&meta)).unwrap();
    assert_traps_msg(&mut h, &r, &m_resolve_method, &[bad as i64, 0], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_bind_method, &[bad as i64, S_PING as i64], "wrong context kind");
    assert_traps_msg(&mut h, &r, &m_resolve_attr, &[bad as i64, S_PING as i64, 0], "wrong context kind");

    // Verify valid target checks reject out-of-range closure/method metadata when metadata shrinks.
    let heap = h.buke_heap().unwrap();
    let base_inst = heap.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let closure = heap.closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let bm = heap.bind_method(base_inst, SymbolId(S_PING), Some(&meta)).unwrap();
    let mut shrunk = (*meta).clone();
    shrunk.targets.truncate(2);
    shrunk.classes.truncate(1);
    let shrunk_meta = Arc::new(shrunk);
    assert!(heap.resolve_call(closure, 1, Some(&shrunk_meta)).is_err());
    assert!(heap.resolve_call(bm, 0, Some(&shrunk_meta)).is_err());
    assert!(heap.resolve_call(box_func(T_CLOSURE_2, 0), 0, Some(&shrunk_meta)).is_err());
}

// ---------------------------------------------------------------------------------------------
// End-to-end host call coverage + malformed inputs for every single P6 host function
// ---------------------------------------------------------------------------------------------

#[test]
fn all_host_functions_happy_path_and_gc_root_result() {
    let meta = fixture_meta();
    let r = registry();
    let mut h = ObjHost::new(Some(Arc::clone(&meta)));

    let child = run_i64(&mut h, &r, &call_mod_i_to_a("new_obj"), &[C_CHILD as i64]) as u64;
    assert_eq!(h.buke_heap().unwrap().type_of(child).unwrap(), T_INSTANCE);
    assert_eq!(h.buke_heap().unwrap().type_name_with_meta(child, Some(&meta)), "Child");
    assert_eq!(h.buke_heap().unwrap().repr_with_meta(child, Some(&meta)), "<Child>");
    assert_eq!(h.buke_heap().unwrap().text_of_with_meta(child, Some(&meta)).unwrap(), "<Child>");
    assert!(h.buke_heap().unwrap().truthy(child).unwrap());

    // set_slot / get_slot / set_attr / get_attr
    run_unit(&mut h, &r, &call_mod_aia_to_unit("set_slot"), &[child as i64, 0, box_int48(99).unwrap() as i64]);
    assert_eq!(run_i64(&mut h, &r, &call_mod_ai_to_a("get_slot"), &[child as i64, 0]) as u64, box_int48(99).unwrap());
    let tag = h.buke_heap().unwrap().alloc_str("hero").unwrap();
    run_unit(&mut h, &r, &call_mod_aia_to_unit("set_attr"), &[child as i64, S_EXTRA as i64, tag as i64]);
    assert_eq!(run_i64(&mut h, &r, &call_mod_ai_to_a("get_attr"), &[child as i64, S_EXTRA as i64]) as u64, tag);

    // is_instance & is_type
    assert_eq!(run_i32(&mut h, &r, &call_mod_ai_to_i("is_instance"), &[child as i64, C_BASE as i64]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_ai_to_i("is_instance"), &[child as i64, C_CHILD as i64]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_ai_to_i("is_instance"), &[child as i64, C_GRAND as i64]), 0);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[child as i64, TY_CLASS as i64, C_BASE as i64]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[NULL as i64, TY_CLASS as i64, C_BASE as i64]), 0);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[box_int48(1).unwrap() as i64, TY_BOOL as i64, 0]), 0);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[TRUE as i64, TY_INT as i64, 0]), 0);
    let big = h.buke_heap().unwrap().box_i64(i64::MAX).unwrap();
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[big as i64, TY_INT as i64, 0]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[box_f64(1.0) as i64, TY_FLOAT as i64, 0]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[box_int48(1).unwrap() as i64, TY_FLOAT as i64, 0]), 0);
    let vec2 = make_vec2(h.buke_heap().unwrap(), &meta, 1.0, 2.0);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[vec2 as i64, TY_VALUE as i64, L_VEC2 as i64]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[vec2 as i64, TY_VALUE as i64, L_VEC3 as i64]), 0);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[NULL as i64, TY_OPT_VALUE as i64, L_VEC2 as i64]), 1);
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[vec2 as i64, TY_OPT_VALUE as i64, L_VEC2 as i64]), 1);

    // resolve_method, bind_method, get_attr on method, resolve_call, resolve_attr_call
    assert_eq!(run_i32(&mut h, &r, &call_mod_ai_to_i("resolve_method"), &[child as i64, 0]), T_CHILD_PING as i32);
    let bm = run_i64(&mut h, &r, &call_mod_ai_to_a("bind_method"), &[child as i64, S_PING as i64]) as u64;
    let bm_attr = run_i64(&mut h, &r, &call_mod_ai_to_a("get_attr"), &[child as i64, S_PING as i64]) as u64;
    assert_eq!(h.buke_heap().unwrap().type_of(bm).unwrap(), T_FUNC);
    assert_eq!(h.buke_heap().unwrap().repr(bm), "<function>");
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[bm as i64, TY_CALLABLE as i64, 0]), 1);
    assert_eq!(run_pair(&mut h, &r, &call_mod_ai_to_ia("resolve_call"), &[bm as i64, 1]), (T_CHILD_PING as i32, child));
    assert_eq!(run_pair(&mut h, &r, &call_mod_ai_to_ia("resolve_call"), &[bm_attr as i64, 0]), (T_CHILD_PING as i32, child));
    assert_eq!(
        run_pair(&mut h, &r, &call_mod_aii_to_ia("resolve_attr_call"), &[child as i64, S_PING as i64, 1]),
        (T_CHILD_PING as i32, child)
    );

    // cell_new / cell_get / cell_set
    let cell = run_i64(&mut h, &r, &call_mod_a_to_a("cell_new"), &[box_int48(10).unwrap() as i64]) as u64;
    assert_eq!(h.buke_heap().unwrap().type_of(cell).unwrap(), T_CELL);
    assert_eq!(h.buke_heap().unwrap().repr(cell), "<cell 10>");
    assert_eq!(run_i32(&mut h, &r, &call_mod_aii_to_i("is_type"), &[cell as i64, TY_CALLABLE as i64, 0]), 0);
    assert_eq!(run_i64(&mut h, &r, &call_mod_a_to_a("cell_get"), &[cell as i64]) as u64, box_int48(10).unwrap());
    run_unit(&mut h, &r, &call_mod_aa_to_unit("cell_set"), &[cell as i64, box_int48(20).unwrap() as i64]);
    assert_eq!(run_i64(&mut h, &r, &call_mod_a_to_a("cell_get"), &[cell as i64]) as u64, box_int48(20).unwrap());

    // closure_new / closure_set / closure_get + callable field via resolve_attr_call
    let closure = run_i64(&mut h, &r, &call_mod_ii_to_a("closure_new"), &[T_CLOSURE_2 as i64, 2]) as u64;
    assert_eq!(h.buke_heap().unwrap().type_of(closure).unwrap(), T_FUNC);
    assert_eq!(h.buke_heap().unwrap().repr(closure), "<function>");
    assert_eq!(run_i64(&mut h, &r, &call_mod_ai_to_a("closure_get"), &[closure as i64, 0]) as u64, NULL);
    run_unit(&mut h, &r, &call_mod_aia_to_unit("closure_set"), &[closure as i64, 0, cell as i64]);
    assert_eq!(run_i64(&mut h, &r, &call_mod_ai_to_a("closure_get"), &[closure as i64, 0]) as u64, cell);
    assert_eq!(run_pair(&mut h, &r, &call_mod_ai_to_ia("resolve_call"), &[closure as i64, 2]), (T_CLOSURE_2 as i32, closure));

    run_unit(&mut h, &r, &call_mod_aia_to_unit("set_slot"), &[child as i64, 2, closure as i64]);
    assert_eq!(
        run_pair(&mut h, &r, &call_mod_aii_to_ia("resolve_attr_call"), &[child as i64, S_CB as i64, 1]),
        (T_CLOSURE_2 as i32, closure)
    );

    // Plain TAG_FUNC resolves with NULL context.
    assert_eq!(
        run_pair(&mut h, &r, &call_mod_ai_to_ia("resolve_call"), &[box_func(T_PLAIN_VARARG, 3) as i64, 2]),
        (T_PLAIN_VARARG as i32, NULL)
    );

    // Result 1 of resolve_call/resolve_attr_call is marked as a GC root in ABI descriptors.
    assert!(!abi::host_desc("resolve_call").unwrap().result_is_any(0));
    assert!(abi::host_desc("resolve_call").unwrap().result_is_any(1));
    assert!(!abi::host_desc("resolve_attr_call").unwrap().result_is_any(0));
    assert!(abi::host_desc("resolve_attr_call").unwrap().result_is_any(1));

    // Identity equality for instances, closures, cells and bound methods.
    let child2 = h.buke_heap().unwrap().new_obj(ClassId(C_CHILD), Some(&meta)).unwrap();
    let closure2 = h.buke_heap().unwrap().closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let cell2 = h.buke_heap().unwrap().cell_new(box_int48(20).unwrap()).unwrap();
    let bm2 = h.buke_heap().unwrap().bind_method(child, SymbolId(S_PING), Some(&meta)).unwrap();
    assert!(h.buke_heap().unwrap().eq_with_meta(child, child, Some(&meta)).unwrap());
    assert!(!h.buke_heap().unwrap().eq_with_meta(child, child2, Some(&meta)).unwrap());
    assert!(h.buke_heap().unwrap().eq_with_meta(closure, closure, Some(&meta)).unwrap());
    assert!(!h.buke_heap().unwrap().eq_with_meta(closure, closure2, Some(&meta)).unwrap());
    assert!(h.buke_heap().unwrap().eq_with_meta(cell, cell, Some(&meta)).unwrap());
    assert!(!h.buke_heap().unwrap().eq_with_meta(cell, cell2, Some(&meta)).unwrap());
    assert!(h.buke_heap().unwrap().eq_with_meta(bm, bm, Some(&meta)).unwrap());
    assert!(!h.buke_heap().unwrap().eq_with_meta(bm, bm2, Some(&meta)).unwrap());
}

#[test]
fn drive_gc_keeps_resolved_context_alive() {
    let meta = fixture_meta();
    let r = registry();
    let mut h = ObjHost::new(Some(Arc::clone(&meta)));

    // Build a module that allocates an instance, resolves a method call into (r2=target, r3=ctx),
    // triggers `gc_collect` while only r3 holds the receiver, then verifies r3 is still live.
    let mut mb = ModuleBuilder::new();
    let new_obj = bimp(&mut mb, "new_obj");
    let set_slot = bimp(&mut mb, "set_slot");
    let resolve_attr_call = bimp(&mut mb, "resolve_attr_call");
    let gc_collect = bimp(&mut mb, "gc_collect");
    let get_slot = bimp(&mut mb, "get_slot");
    let mut f = FunctionBuilder::new(8);
    f.const_i32(0, C_BASE as i32);
    f.call(new_obj, 0);
    f.mov(1, 0); // r1 = inst
    f.mov(2, 1);
    f.const_i32(3, 0);
    f.const_i64(4, box_int48(777).unwrap() as i64);
    f.call(set_slot, 2);
    f.mov(2, 1);
    f.const_i32(3, S_PING as i32);
    f.const_i32(4, 0);
    f.call(resolve_attr_call, 2); // r2 = target, r3 = context (inst)
    f.const_i64(1, NULL as i64); // drop original register copy
    f.call(gc_collect, 0);
    f.mov(4, 3);
    f.const_i32(5, 0);
    f.call(get_slot, 4); // r4 = hp
    f.ret(4);
    let func_idx = mb.add_func(FuncType::new([], [I64]), f);
    mb.export_func("main", func_idx);
    let m = mb.finish().unwrap();

    // Record exact root sites: at pc after `resolve_attr_call` and after `gc_collect`, r3 holds ctx.
    let mut maps = RootMaps::default();
    for (pc, inst) in m.data().functions[0].code.iter().enumerate() {
        if matches!(inst.op, Op::Call) {
            maps.sites.insert((func_idx, pc as u32 + 1), vec![1, 3]);
        }
    }
    h.roots = Some(Arc::new(maps));

    let mut inst = Instance::new(&m, &r.imports(), Limits::default()).unwrap();
    let fiber = inst.spawn("main", &[]).unwrap();
    let (exit, _) = drive_gc(&mut inst, fiber, &mut h, 100_000, |_| Vec::new());
    match exit {
        Exit::Done => assert_eq!(inst.results(fiber).unwrap()[0], box_int48(777).unwrap()),
        other => panic!("expected return, got {other:?}"),
    }
    assert_eq!(h.buke_heap_ref().unwrap().stats().collections, 1);
}

#[test]
fn typed_field_validation_checks_every_runtime_type() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota::default());
    let obj = h.new_obj(ClassId(C_TYPED), Some(&meta)).unwrap();

    let s = h.alloc_str("abc").unwrap();
    let b = h.alloc_bytes(&[1, 2]).unwrap();
    let l = h.list_new(0).unwrap();
    let d = h.dict_new(0).unwrap();
    let e = h.box_entity(42).unwrap();
    let v2 = make_vec2(&mut h, &meta, 3.0, 4.0);
    let v3 = {
        let mut bytes = Vec::with_capacity(24);
        for x in [1.0f64, 2.0, 3.0] {
            bytes.extend_from_slice(&x.to_bits().to_le_bytes());
        }
        h.value_box(LayoutId(L_VEC3), &bytes, Some(&meta)).unwrap()
    };
    let big_i = h.box_i64(i64::MIN).unwrap();
    let base = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let grand = h.new_obj(ClassId(C_GRAND), Some(&meta)).unwrap();
    let empty = h.new_obj(ClassId(C_EMPTY), Some(&meta)).unwrap();
    let script = h.new_obj(ClassId(C_SCRIPT), Some(&meta)).unwrap();
    let closure = h.closure_new(TargetId(T_CLOSURE_0), 0, Some(&meta)).unwrap();
    let cell = h.cell_new(NULL).unwrap();
    let bm = h.bind_method(base, SymbolId(S_PING), Some(&meta)).unwrap();
    let func = box_func(T_CTOR, 0);

    // Valid values for every slot 0..=13.
    let ok_cases: &[(u32, &[u64])] = &[
        (0, &[NULL, s, TRUE, box_int48(1).unwrap()]),
        (1, &[NULL]),
        (2, &[TRUE, FALSE]),
        (3, &[box_int48(1).unwrap(), big_i]),
        (4, &[box_f64(1.5)]),
        (5, &[s]),
        (6, &[b]),
        (7, &[l]),
        (8, &[d]),
        (9, &[e]),
        (10, &[NULL, func, closure, bm]),
        (11, &[v2]),
        (12, &[NULL, v2]),
        (13, &[NULL, base, grand]),
    ];
    for &(slot, vals) in ok_cases {
        for &v in vals {
            h.set_slot(obj, slot, v, Some(&meta)).unwrap();
            assert_eq!(h.get_slot(obj, slot, Some(&meta)).unwrap(), v);
        }
    }

    // Check remaining primitive TY_* tags too.
    assert!(h.is_type(s, TY_STR, 0, Some(&meta)).unwrap());
    assert!(h.is_type(b, TY_BYTES, 0, Some(&meta)).unwrap());
    assert!(h.is_type(l, TY_LIST, 0, Some(&meta)).unwrap());
    assert!(h.is_type(d, TY_DICT, 0, Some(&meta)).unwrap());
    assert!(h.is_type(e, TY_ENTITY, 0, Some(&meta)).unwrap());
    assert!(h.is_type(NULL, TY_NULL, 0, Some(&meta)).unwrap());
    assert!(h.is_type(TRUE, TY_BOOL, 0, Some(&meta)).unwrap());
    assert!(h.is_type(cell, TY_ANY, 0, Some(&meta)).unwrap());

    // Wrong values trap and leave the previous slot value intact.
    let bad_cases: &[(u32, &[u64])] = &[
        (0, &[0xFFFD_0000_0000_0009]),
        (1, &[TRUE, box_int48(0).unwrap()]),
        (2, &[NULL, box_int48(1).unwrap()]),
        (3, &[NULL, TRUE, box_f64(1.0)]),
        (4, &[NULL, box_int48(1).unwrap(), TRUE]),
        (5, &[NULL, b]),
        (6, &[NULL, s]),
        (7, &[NULL, d, script]),
        (8, &[NULL, l]),
        (9, &[NULL, box_int48(42).unwrap()]),
        (10, &[box_int48(0).unwrap(), cell, base]),
        (11, &[NULL, v3]),
        (12, &[v3, box_int48(0).unwrap()]),
        (13, &[empty, script, box_int48(0).unwrap()]),
    ];
    for &(slot, vals) in bad_cases {
        let before = h.get_slot(obj, slot, Some(&meta)).unwrap();
        for &v in vals {
            let err = h.set_slot(obj, slot, v, Some(&meta)).unwrap_err();
            assert!(matches!(err, Trap::Host(ref m) if m.starts_with("buke: ")), "{err:?}");
            assert_eq!(h.get_slot(obj, slot, Some(&meta)).unwrap(), before);
        }
    }
}

#[test]
fn malformed_inputs_for_every_host_function() {
    let meta = fixture_meta();
    let r = registry();
    let mut h = ObjHost::new(Some(Arc::clone(&meta)));
    let mut no_meta = ObjHost::new(None);

    let stale = make_stale(h.buke_heap().unwrap());
    let dead_w = make_dead_weak(h.buke_heap().unwrap());
    let inst = h.buke_heap().unwrap().new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let closure = h.buke_heap().unwrap().closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let cell = h.buke_heap().unwrap().cell_new(NULL).unwrap();
    let list = h.buke_heap().unwrap().list_new(0).unwrap();
    let reserved = 0xFFFD_0000_0000_0003u64;

    // 1. new_obj
    let m = call_mod_i_to_a("new_obj");
    assert_traps_msg(&mut no_meta, &r, &m, &[0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[-1], "invalid class");
    assert_traps_msg(&mut h, &r, &m, &[99], "unknown class");

    // 2. get_slot
    let m = call_mod_ai_to_a("get_slot");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1], "invalid field slot");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 99], "out of range");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, 0], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[dead_w as i64, 0], "expected instance");

    // 3. set_slot
    let m = call_mod_aia_to_unit("set_slot");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0, NULL as i64], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1, NULL as i64], "invalid field slot");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 99, NULL as i64], "out of range");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, 0, NULL as i64], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0, NULL as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 0, stale as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 1, reserved as i64], "reserved value");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 0, TRUE as i64], "expects int");

    // 4. set_attr
    let m = call_mod_aia_to_unit("set_attr");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0, NULL as i64], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1, NULL as i64], "invalid symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 999, NULL as i64], "unknown symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_MISSING as i64, NULL as i64], "no field");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_PING as i64, NULL as i64], "cannot assign to method");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, S_HP as i64, NULL as i64], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, S_HP as i64, NULL as i64], "stale handle");

    // 5. get_attr
    let m = call_mod_ai_to_a("get_attr");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1], "unknown symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 999], "unknown symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_MISSING as i64], "no attribute");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, S_HP as i64], "expected value, got list");
    let bm = h.buke_heap().unwrap().bind_method(inst, SymbolId(S_PING), Some(&meta)).unwrap();
    assert_traps_msg(&mut h, &r, &m, &[bm as i64, S_HP as i64], "expected value, got function");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, S_HP as i64], "stale handle");

    // 6. is_instance
    let m = call_mod_ai_to_i("is_instance");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1], "invalid class");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 99], "unknown class");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0], "stale handle");
    assert_eq!(run_i32(&mut h, &r, &m, &[list as i64, C_BASE as i64]), 0);
    assert_eq!(run_i32(&mut h, &r, &m, &[dead_w as i64, C_BASE as i64]), 0);

    // 7. is_type
    let m = call_mod_aii_to_i("is_type");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, -1, 0], "unknown type kind");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, 99, 0], "unknown type kind");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, TY_ANY as i64, 0], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[reserved as i64, TY_ANY as i64, 0], "reserved value");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, TY_VALUE as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, TY_VALUE as i64, -1], "unknown value layout");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, TY_VALUE as i64, 99], "unknown value layout");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, TY_OPT_VALUE as i64, 99], "unknown value layout");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, TY_CLASS as i64, -1], "unknown class");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64, TY_CLASS as i64, 99], "unknown class");

    // 8. resolve_method
    let m = call_mod_ai_to_i("resolve_method");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1], "invalid method slot");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 5], "out of range");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, 0], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0], "stale handle");

    // 9. bind_method
    let m = call_mod_ai_to_a("bind_method");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1], "invalid symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 999], "unknown symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_HP as i64], "no method");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, S_PING as i64], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, S_PING as i64], "stale handle");

    // 10. cell_new
    let m = call_mod_a_to_a("cell_new");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[reserved as i64], "reserved value");

    // 11. cell_get
    let m = call_mod_a_to_a("cell_get");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64], "expected cell");
    assert_traps_msg(&mut h, &r, &m, &[NULL as i64], "expected cell");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64], "stale handle");

    // 12. cell_set
    let m = call_mod_aa_to_unit("cell_set");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, NULL as i64], "expected cell");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, NULL as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[cell as i64, stale as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[cell as i64, reserved as i64], "reserved value");

    // 13. closure_new
    let m = call_mod_ii_to_a("closure_new");
    assert_traps_msg(&mut no_meta, &r, &m, &[0, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[99, 0], "unknown call target");
    assert_traps_msg(&mut h, &r, &m, &[T_CLOSURE_2 as i64, 5], "expects 2 captures");

    // 14. closure_set
    let m = call_mod_aia_to_unit("closure_set");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 0, NULL as i64], "expected closure");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, -1, NULL as i64], "invalid capture index");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, 2, NULL as i64], "out of range");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, 0, stale as i64], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, 0, reserved as i64], "reserved value");

    // 15. closure_get
    let m = call_mod_ai_to_a("closure_get");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 0], "expected closure");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, -1], "invalid capture index");
    assert_traps_msg(&mut h, &r, &m, &[closure as i64, 2], "out of range");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0], "stale handle");

    // 16. resolve_call & resolve_attr_call
    let m = call_mod_ai_to_ia("resolve_call");
    assert_traps_msg(&mut no_meta, &r, &m, &[box_func(T_CTOR, 0) as i64, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, 0], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[dead_w as i64, 0], "not a function");

    let m = call_mod_aii_to_ia("resolve_attr_call");
    assert_traps_msg(&mut no_meta, &r, &m, &[NULL as i64, 0, 0], "missing runtime metadata");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, -1, 0], "invalid symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, 999, 0], "unknown symbol");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_MISSING as i64, 0], "no attribute");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_HP as i64, 0], "not a function");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_PING as i64, 2], "expected 0..=1");
    assert_traps_msg(&mut h, &r, &m, &[inst as i64, S_PING as i64, -1], "invalid argument count");
    assert_traps_msg(&mut h, &r, &m, &[list as i64, S_PING as i64, 0], "expected instance");
    assert_traps_msg(&mut h, &r, &m, &[stale as i64, S_PING as i64, 0], "stale handle");
    assert_traps_msg(&mut h, &r, &m, &[dead_w as i64, S_PING as i64, 0], "expected instance");
}

#[test]
fn class_tables_reject_malformed_metadata_and_cache_per_arc() {
    // 2-class inheritance cycle rejected.
    let mut cycle = (*fixture_meta()).clone();
    cycle.classes[C_BASE as usize].parent = Some(ClassId(C_CHILD));
    assert!(ClassTables::from_meta(&cycle).is_err());

    // Inheritance chain exceeding depth 64 rejected.
    let mut deep = RuntimeMeta {
        symbols: vec!["C".into()],
        targets: vec![CallTarget { function: 0, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }],
        ..Default::default()
    };
    for i in 0..=65u32 {
        deep.classes.push(ClassDesc {
            name: SymbolId(0),
            parent: i.checked_sub(1).map(ClassId),
            kind: ClassKind::Plain,
            fields: vec![],
            methods: vec![],
            constructor: TargetId(0),
        });
    }
    assert!(ClassTables::from_meta(&deep).is_err());

    // Exact depth 64 succeeds.
    deep.classes.pop();
    assert!(ClassTables::from_meta(&deep).is_ok());

    // `@script` class with parent rejected.
    let mut bad_script = (*fixture_meta()).clone();
    bad_script.classes[C_SCRIPT as usize].parent = Some(ClassId(C_BASE));
    assert!(ClassTables::from_meta(&bad_script).is_err());

    // Caching: same Arc returns same cached ClassTables; new Arc rebuilds; invalid Arc does not clobber cache.
    let mut h = BukeHeap::new(BukeQuota::default());
    let m1 = fixture_meta();
    let t1 = h.install_meta(&m1).unwrap();
    let t1_again = h.install_meta(&m1).unwrap();
    assert!(Arc::ptr_eq(&t1, &t1_again));

    let bad_arc = Arc::new(cycle);
    assert!(h.install_meta(&bad_arc).is_err());
    let still_t1 = h.install_meta(&m1).unwrap();
    assert!(Arc::ptr_eq(&t1, &still_t1));

    let m2 = Arc::new((*m1).clone());
    let t2 = h.install_meta(&m2).unwrap();
    assert!(!Arc::ptr_eq(&t1, &t2));
}

#[test]
fn inspection_helpers_and_cycle_safe_repr() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota::default());
    // Allocate stale and dead-weak handles before creating the live object graph.
    let stale = make_stale(&mut h);
    let dead_w = make_dead_weak(&mut h);

    let inst = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let closure = h.closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    let cell = h.cell_new(inst).unwrap();
    h.cell_set(cell, cell).unwrap(); // direct self-cycle in Cell
    h.closure_set(closure, 0, cell).unwrap();
    h.set_slot(inst, 1, cell, Some(&meta)).unwrap();
    h.set_slot(inst, 2, closure, Some(&meta)).unwrap();

    assert_eq!(h.repr_with_meta(cell, Some(&meta)), "<cell <cell ...>>");
    assert_eq!(h.repr_with_meta(inst, Some(&meta)), "<Base>");
    assert_eq!(h.repr(inst), "<instance 0>");
    assert_eq!(h.repr_with_meta(closure, Some(&meta)), "<function>");

    // Read-only inspection helpers for P13.
    assert_eq!(h.class_name(ClassId(C_BASE), Some(&meta)), Some("Base"));
    assert_eq!(h.field_name(ClassId(C_BASE), 0, Some(&meta)), Some("hp"));
    assert_eq!(h.field_name(ClassId(C_BASE), 99, Some(&meta)), None);
    assert_eq!(h.target_method_name(ClassId(C_BASE), TargetId(T_BASE_PING), Some(&meta)), Some("ping"));
    assert!(matches!(h.inspect_any(inst), InspectTarget::Live { weak: false, obj: HeapObj::Instance { .. }, .. }));
    let weak = h.weak_of(inst).unwrap();
    assert!(matches!(h.inspect_any(weak), InspectTarget::Live { weak: true, .. }));
    assert!(matches!(h.inspect_any(stale), InspectTarget::Stale { .. }));
    assert!(matches!(h.inspect_any(dead_w), InspectTarget::DeadWeak { .. }));

    let (children, truncated) = h.inspect_children(inst, Some(&meta), 2);
    assert_eq!(children.len(), 2);
    assert!(truncated);
    assert_eq!(children[0].0, "hp");
    assert_eq!(children[1], ("tag".to_string(), cell));

    let (c_children, c_trunc) = h.inspect_children(closure, Some(&meta), 10);
    assert!(!c_trunc);
    assert_eq!(c_children, vec![("capture[0]".to_string(), cell), ("capture[1]".to_string(), NULL)]);

    let bm = h.bind_method(inst, SymbolId(S_PING), Some(&meta)).unwrap();
    let (b_children, b_trunc) = h.inspect_children(bm, Some(&meta), 10);
    assert!(!b_trunc);
    assert_eq!(b_children, vec![("receiver".to_string(), inst)]);

    let big_list = h.list_new(0).unwrap();
    for i in 0..80i64 {
        h.list_push(big_list, box_int48(i).unwrap()).unwrap();
    }
    let (l_children, l_trunc) = h.inspect_children(big_list, Some(&meta), 64);
    assert!(l_trunc);
    assert_eq!(l_children.len(), 64);
}

#[test]
fn quotas_and_charges_apply_to_objects_and_closures() {
    let meta = fixture_meta();
    let mut h = BukeHeap::new(BukeQuota { max_heap_bytes: 200, max_objects: 3, max_string_bytes: 64, max_collection_len: 3 });

    let _ = h.new_obj(ClassId(C_BASE), Some(&meta)).unwrap();
    let _ = h.cell_new(NULL).unwrap();
    let _ = h.closure_new(TargetId(T_CLOSURE_2), 2, Some(&meta)).unwrap();
    assert!(h.stats().bytes > 0);
    assert_eq!(h.stats().live_objects, 3);
    // 4th object exceeds max_objects.
    assert!(h.new_obj(ClassId(C_EMPTY), Some(&meta)).is_err());
    assert!(h.cell_new(NULL).is_err());
    assert!(h.closure_new(TargetId(T_CLOSURE_0), 0, Some(&meta)).is_err());

    // ScriptInstance respects max_collection_len on push.
    let mut h2 = BukeHeap::new(BukeQuota { max_collection_len: 2, ..BukeQuota::default() });
    let s = h2.new_obj(ClassId(C_SCRIPT), Some(&meta)).unwrap();
    assert!(h2.list_push(s, NULL).is_err());
}
