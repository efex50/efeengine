//! `host_abi_fuzz_no_panic`: every `buke.*` host function called with forged values, handles,
//! indices and pointers, over sound, missing and corrupted metadata. A call may return or trap,
//! nothing else: a panic (also an overflow or an out of range index) fails the test.

use std::collections::BTreeMap;
use std::sync::Arc;

use buke::abi::{HOST_FUNCS, NULL, RootMaps, TAG_SHIFT, TAG_WEAK, TRUE, box_f64, box_func, box_int48};
use buke::metadata::{
    CallTarget, ClassDesc, ClassId, ClassKind, ContextKind, FieldDesc, LayoutId, MethodDesc, RuntimeMeta, RuntimeType, SymbolId, TargetId,
    ValueKind, ValueLayout, decode,
};
use buke_rt::{BukeHeap, BukeHost, BukeQuota, ExecPerm, ExecutionContext, TaskLimits, TaskState, drive_gc, register};
use efevm::{Exit, FuncType, FunctionBuilder, HostRegistry, Instance, Limits, Module, ModuleBuilder, Trap, ValType};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

/// Calls with sound metadata, calls per other variant, and the number of corrupted variants.
const SOUND_CALLS: usize = 1_500_000;
const CALLS: usize = 40_000;
const CORRUPTED: usize = 24;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.below(from.len())]
    }
}

struct FuzzHost {
    heap: BukeHeap,
    meta: Option<Arc<RuntimeMeta>>,
    tasks: TaskState,
}

impl BukeHost for FuzzHost {
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap> {
        Ok(&mut self.heap)
    }

    fn buke_heap_ref(&self) -> Option<&BukeHeap> {
        Some(&self.heap)
    }

    fn buke_roots(&self) -> Option<Arc<RootMaps>> {
        None
    }

    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        self.meta.clone()
    }

    fn buke_tasks(&mut self) -> Option<&mut TaskState> {
        Some(&mut self.tasks)
    }

    fn buke_tasks_ref(&self) -> Option<&TaskState> {
        Some(&self.tasks)
    }
}

fn sound_meta() -> RuntimeMeta {
    let field = |i: u32, ty| FieldDesc { name: SymbolId(3 + i), ty, slot: i };
    let fields = vec![
        field(0, RuntimeType::Any),
        field(1, RuntimeType::Int),
        field(2, RuntimeType::Str),
        field(3, RuntimeType::Value(LayoutId(0))),
        field(4, RuntimeType::OptValue(LayoutId(1))),
        field(5, RuntimeType::Class(ClassId(0))),
        field(6, RuntimeType::Callable),
    ];
    let method = |c| vec![MethodDesc { name: SymbolId(2), slot: 0, target: TargetId(2), declaring_class: ClassId(c) }];
    let class = |c: u32, parent, kind| ClassDesc {
        name: SymbolId(c),
        parent,
        kind,
        fields: fields.clone(),
        methods: method(c),
        constructor: TargetId(0),
    };
    let target = |function, min_args, max_args, context, captures| CallTarget { function, min_args, max_args, context, captures };
    // Shaped like a component, so that `value_marshal` has something to write.
    let component = ValueLayout { name: "Pos".into(), kind: ValueKind::Struct, component: Some(0x9000_0001), ..ValueLayout::vec3() };
    RuntimeMeta {
        symbols: ["A", "B", "ping", "a", "b", "c", "x", "y", "f", "g"].map(str::to_string).to_vec(),
        layouts: vec![ValueLayout::vec2(), component],
        targets: vec![
            target(0, 0, 0, ContextKind::None, 0),
            target(1, 0, 3, ContextKind::Closure, 2),
            target(2, 0, 1, ContextKind::Receiver, 0),
        ],
        classes: vec![class(0, None, ClassKind::Plain), class(1, Some(ClassId(0)), ClassKind::Plain)],
        task_dispatcher: Some(0),
        ..RuntimeMeta::default()
    }
}

/// One export per host function that passes its parameters straight through.
fn module() -> Module {
    let mut mb = ModuleBuilder::new();
    mb.memory(1, Some(2));
    let sig = |d: &buke::abi::HostFuncDesc| FuncType::new(d.params.iter().copied(), d.results.iter().copied());
    let imports: Vec<u32> = HOST_FUNCS.iter().map(|d| mb.import("buke", d.name, sig(d))).collect();
    for (d, imp) in HOST_FUNCS.iter().zip(imports) {
        let mut f = FunctionBuilder::new(16);
        f.call(imp, 0);
        f.ret(0);
        let i = mb.add_func(sig(d), f);
        mb.export_func(d.name, i);
    }
    mb.finish().unwrap()
}

fn forged_i32(rng: &mut Rng) -> u64 {
    let small = rng.below(12) as i32;
    if rng.below(2) == 0 {
        return u64::from(small as u32 % 3);
    }
    let v = rng.pick(&[small, small, small * 8, -1, i32::MIN, i32::MAX, 0xFFFF, 0x1_0000, 65_530, 1 << 20, rng.0 as i32]);
    u64::from(v as u32)
}

fn forged_value(rng: &mut Rng, pool: &[u64]) -> u64 {
    let r = rng.next();
    match rng.below(10) {
        0..=5 if !pool.is_empty() => rng.pick(pool),
        // A real handle with some bits changed: wrong generation, index or tag.
        6 if !pool.is_empty() => rng.pick(pool) ^ (1 << rng.below(64)),
        6 | 7 => rng.pick(&[NULL, TRUE, 0, u64::MAX, f64::NAN.to_bits(), box_f64(f64::INFINITY), box_f64(-0.5), box_f64(1e300)]),
        8 => box_int48(rng.pick(&[0, 1, 2, -1, 63, 64, (1 << 47) - 1, -(1 << 47)])).unwrap(),
        // Every tag of the NaN-box space with a small or a random payload.
        _ => ((0xFFF0 | (r & 15)) << 48) | if r & 16 == 0 { r >> 60 } else { (r >> 16) & 0xFFFF_FFFF_FFFF },
    }
}

/// Live objects of every kind, so that calls get past the first type check.
fn live_objects(heap: &mut BukeHeap, meta: Option<&Arc<RuntimeMeta>>, pool: &mut Vec<u64>) {
    let mut add = |v: Result<u64, Trap>| pool.extend(v.ok());
    add(heap.alloc_str("ab"));
    let list = heap.list_new(0).unwrap();
    let items = [box_int48(1).unwrap(), box_f64(2.5), NULL];
    for v in items {
        heap.list_push(list, v).unwrap();
    }
    add(Ok(list));
    add(heap.list_new(0));
    add(heap.dict_new(0));
    add(heap.bytes_new(8));
    add(heap.cell_new(list));
    add(heap.weak_of(list));
    for layout in [0, 0, 1] {
        let lanes = vec![0; if layout == 0 { 16 } else { 24 }];
        add(heap.value_box(LayoutId(layout), &lanes, meta.map(Arc::as_ref)));
    }
    add(heap.closure_new(TargetId(1), 2, meta));
    if let Ok(obj) = heap.new_obj(ClassId(1), meta) {
        add(Ok(obj));
        add(heap.bind_method(obj, SymbolId(2), meta));
    }
    pool.extend([box_f64(1.5), box_f64(1.5), box_int48(0).unwrap(), box_int48(1).unwrap(), box_func(0, 0), box_func(1, 0)]);
}

/// A plain (not boxed) `i64`: a pointer, a length, an index.
fn forged_raw(rng: &mut Rng) -> u64 {
    rng.pick(&[
        0,
        0,
        1,
        1,
        2,
        2,
        8,
        16,
        0x100,
        0x500,
        0x500,
        0x500,
        0x500,
        0x2500,
        0xFFFF,
        0x1_0000,
        0x2_0000,
        u64::MAX,
        i64::MAX as u64,
        i64::MIN as u64,
    ])
}

/// Returns, per host function, how many calls returned and how many trapped.
fn fuzz(meta: Option<Arc<RuntimeMeta>>, seed: u64, calls: usize) -> BTreeMap<&'static str, (u32, u32)> {
    let module = module();
    let mut reg = HostRegistry::new();
    register(&mut reg).unwrap();
    let mut inst: Instance<FuzzHost> = Instance::new(&module, &reg.imports(), Limits::default()).unwrap();
    let quota = BukeQuota { max_heap_bytes: 1 << 20, max_objects: 5_000, max_string_bytes: 8 << 10, max_collection_len: 512 };
    let mut host = FuzzHost { heap: BukeHeap::new(quota), meta, tasks: TaskState::new(TaskLimits::default()) };
    let mut rng = Rng(seed | 1);
    let mut pool: Vec<u64> = Vec::new();
    let mut seen = BTreeMap::new();
    for call in 0..calls {
        if call % 512 == 0 {
            // Random lanes, text and stale handles for the pointer parameters to read.
            let bytes: Vec<u8> = (0..0x2600).flat_map(|_| forged_value(&mut rng, &pool).to_le_bytes()).take(0x2600).collect();
            inst.memory_mut().write(0, &bytes).unwrap();
            // Readable text under some of the pointers of `forged_raw`.
            inst.memory_mut().write(rng.pick(&[0, 0x100, 0x2500]), &b"ab{}.2f:>8 x".repeat(20)).unwrap();
            live_objects(&mut host.heap, host.meta.as_ref(), &mut pool);
        }
        let d = &HOST_FUNCS[if call < HOST_FUNCS.len() { call } else { rng.below(HOST_FUNCS.len()) }];
        let args: Vec<u64> = d
            .params
            .iter()
            .enumerate()
            .map(|(i, t)| match t {
                ValType::I32 => forged_i32(&mut rng),
                // The first parameter is mostly an object, later ones often a pointer or length.
                ValType::I64 if rng.below(if i == 0 { 5 } else { 2 }) == 0 => forged_raw(&mut rng),
                ValType::I64 => forged_value(&mut rng, &pool),
                ValType::F32 => u64::from(rng.pick(&[0.0f32, -1.0, f32::NAN, f32::MAX]).to_bits()),
                ValType::F64 => rng.pick(&[0.0f64, 0.5, -1.0, f64::NAN, f64::INFINITY, f64::MAX, 1e18]).to_bits(),
            })
            .collect();
        // Waiting and spawning are allowed in some contexts only; both cases must be safe.
        if rng.below(8) == 0 {
            let perm = ExecPerm::from_bits(rng.below(4) as u8);
            host.tasks.replace_context(ExecutionContext { perm, ..ExecutionContext::sync_none() });
        }
        let fiber = inst.spawn(d.name, &args).unwrap();
        let (exit, _) = drive_gc(&mut inst, fiber, &mut host, 1_000_000, |_| Vec::new());
        let count = seen.entry(d.name).or_insert((0, 0));
        match exit {
            Exit::Trap(_) => count.1 += 1,
            Exit::Done => {
                count.0 += 1;
                for (t, &v) in d.results.iter().zip(inst.results(fiber).unwrap_or(&[])) {
                    if *t == ValType::I64 && v >> TAG_SHIFT >= u64::from(TAG_WEAK) {
                        pool.push(v);
                    }
                }
            }
            // `sleep`, `next_frame` and `exit` leave the request to the scheduler.
            Exit::Yield => {
                host.tasks.take_suspend();
                count.0 += 1;
            }
            other => panic!("{}: unexpected {other:?}", d.name),
        }
        inst.remove_fiber(fiber);
        if pool.len() > 400 {
            // Half of the pool goes stale but stays in use.
            let keep = pool.split_off(200);
            host.heap.collect(keep.iter().copied());
            pool.drain(..100);
            pool.extend(keep);
            live_objects(&mut host.heap, host.meta.as_ref(), &mut pool);
        }
    }
    seen
}

#[test]
fn host_abi_fuzz_no_panic() {
    let sound = sound_meta();
    sound.validate().unwrap();
    let seen = fuzz(Some(Arc::new(sound.clone())), 0x9E37_79B9_7F4A_7C15, SOUND_CALLS);
    assert_eq!(seen.len(), HOST_FUNCS.len());
    // The inputs are only worth something if calls also get past the first checks.
    let never: Vec<_> = seen.iter().filter(|(_, c)| c.0 == 0).map(|(n, _)| *n).collect();
    assert_eq!(never, ["trap"], "calls that never succeeded (`trap` never does)");
    fuzz(None, 7, CALLS);

    // Metadata as a hostile package would carry it: whatever the decoder accepts must be safe.
    let bytes = sound.encode_v2(None);
    let mut rng = Rng(0xD1B5_4A32_D192_ED03);
    let (mut accepted, mut refused) = (0, 0);
    while accepted < CORRUPTED && refused < 200_000 {
        let mut b = bytes.clone();
        for _ in 0..=rng.below(3) {
            let i = rng.below(b.len());
            b[i] = rng.next() as u8;
        }
        if rng.below(8) == 0 {
            b.truncate(rng.below(b.len()));
        }
        match decode(&b) {
            Ok(m) => {
                accepted += 1;
                fuzz(Some(Arc::new(m.meta)), rng.next(), CALLS);
            }
            Err(_) => refused += 1,
        }
    }
    assert!(accepted > 0 && refused > 0, "accepted {accepted}, refused {refused}");
}
