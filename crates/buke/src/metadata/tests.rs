use super::*;
use crate::structs::StructLayout;
use efevm::{FieldDesc as ApiField, StructDesc};
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

fn sample_struct_desc() -> StructDesc {
    StructDesc {
        name: "Transform".into(),
        size: 36,
        align: 4,
        fields: vec![
            ApiField::new("position", 0, Prim::F32, 3),
            ApiField::new("scale", 12, Prim::F32, 2),
            ApiField::new("flags", 20, Prim::U32, 1),
            ApiField::new("opaque", 24, Prim::U8, 5),
            ApiField::new("active", 29, Prim::Bool, 1),
        ],
        doc: "Sample component".into(),
        owner: "engine".into(),
        component: Some(7),
        readonly: false,
    }
}

fn sample_meta() -> RuntimeMeta {
    let mut roots = RootMaps::default();
    roots.sites.insert((3, 12), vec![0, 2, 5]);
    roots.sites.insert((4, 1), vec![]);
    roots.globals = vec![1, 4];

    let mut layouts = ValueLayout::synthetic_vecs().to_vec();
    layouts.push(ValueLayout::from_struct_desc(&sample_struct_desc()));

    let symbols =
        vec!["Base".into(), "Derived".into(), "Script".into(), "hp".into(), "pos".into(), "peer".into(), "hit".into(), "extra".into()];
    let targets = vec![
        CallTarget { function: 10, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 },
        CallTarget { function: 11, min_args: 1, max_args: 2, context: ContextKind::Receiver, captures: 0 },
        CallTarget { function: 12, min_args: 0, max_args: 1, context: ContextKind::Closure, captures: 3 },
    ];
    let classes = vec![
        ClassDesc {
            name: SymbolId(0),
            parent: None,
            kind: ClassKind::Plain,
            fields: vec![
                FieldDesc { name: SymbolId(3), ty: RuntimeType::Int, slot: 0 },
                FieldDesc { name: SymbolId(4), ty: RuntimeType::Value(LayoutId(3)), slot: 1 },
            ],
            methods: vec![MethodDesc { name: SymbolId(6), slot: 0, target: TargetId(1), declaring_class: ClassId(0) }],
            constructor: TargetId(0),
        },
        ClassDesc {
            name: SymbolId(1),
            parent: Some(ClassId(0)),
            kind: ClassKind::Plain,
            fields: vec![
                FieldDesc { name: SymbolId(3), ty: RuntimeType::Int, slot: 0 },
                FieldDesc { name: SymbolId(4), ty: RuntimeType::Value(LayoutId(3)), slot: 1 },
                FieldDesc { name: SymbolId(7), ty: RuntimeType::OptValue(LayoutId(1)), slot: 2 },
                FieldDesc { name: SymbolId(5), ty: RuntimeType::Class(ClassId(0)), slot: 3 },
            ],
            methods: vec![MethodDesc { name: SymbolId(6), slot: 0, target: TargetId(2), declaring_class: ClassId(1) }],
            constructor: TargetId(0),
        },
        ClassDesc {
            name: SymbolId(2),
            parent: None,
            kind: ClassKind::Script,
            fields: vec![
                FieldDesc { name: SymbolId(3), ty: RuntimeType::Any, slot: 0 },
                FieldDesc { name: SymbolId(4), ty: RuntimeType::Callable, slot: 1 },
                FieldDesc { name: SymbolId(5), ty: RuntimeType::Bytes, slot: 2 },
            ],
            methods: Vec::new(),
            constructor: TargetId(0),
        },
    ];
    RuntimeMeta { roots, symbols, layouts, classes, targets, task_dispatcher: None }
}

#[test]
fn metadata_v1_v2_roundtrip() {
    // v1 still decodes through both RootMaps::decode and metadata::decode
    let mut roots = RootMaps::default();
    roots.sites.insert((2, 9), vec![1, 3]);
    roots.globals = vec![0, 2];
    let v1 = roots.encode();
    assert_eq!(RootMaps::decode(&v1).unwrap(), roots);
    let dec1 = decode(&v1).unwrap();
    assert_eq!(dec1.version, META_VERSION_V1);
    assert_eq!(dec1.module_digest, None);
    assert_eq!(dec1.meta.roots, roots);
    assert!(dec1.meta.symbols.is_empty() && dec1.meta.layouts.is_empty() && dec1.meta.classes.is_empty() && dec1.meta.targets.is_empty());

    // v2 empty
    let empty = RuntimeMeta::default();
    let dec_empty = decode(&empty.encode_v2(None)).unwrap();
    assert_eq!(dec_empty.version, META_VERSION_V2);
    assert_eq!(dec_empty.module_digest, None);
    assert_eq!(dec_empty.meta, empty);

    // v2 full without digest and with digest
    let meta = sample_meta();
    meta.validate().unwrap();
    let dec_no_digest = decode(&meta.encode_v2(None)).unwrap();
    assert_eq!(dec_no_digest.version, META_VERSION_V2);
    assert_eq!(dec_no_digest.module_digest, None);
    assert_eq!(dec_no_digest.meta, meta);

    let digest = [0xABu8; 32];
    let encoded = meta.encode_v2(Some(digest));
    let dec_digest = decode(&encoded).unwrap();
    assert_eq!(dec_digest.version, META_VERSION_V2);
    assert_eq!(dec_digest.module_digest, Some(digest));
    assert_eq!(dec_digest.meta, meta);
}

#[test]
fn layouts_vec_and_struct_desc() {
    let [v2, v3, v4] = ValueLayout::synthetic_vecs();
    assert_eq!(
        (v2.name.as_str(), v2.kind, v2.size, v2.align, v2.fields.len(), v2.elems.len(), v2.padded),
        ("Vec2", ValueKind::Vec2, 8, 4, 2, 2, false)
    );
    assert_eq!(
        (v3.name.as_str(), v3.kind, v3.size, v3.align, v3.fields.len(), v3.elems.len(), v3.padded),
        ("Vec3", ValueKind::Vec3, 12, 4, 3, 3, false)
    );
    assert_eq!(
        (v4.name.as_str(), v4.kind, v4.size, v4.align, v4.fields.len(), v4.elems.len(), v4.padded),
        ("Vec4", ValueKind::Vec4, 16, 4, 4, 4, false)
    );

    let desc = sample_struct_desc();
    let vl = ValueLayout::from_struct_desc(&desc);
    let sl = StructLayout::of(&desc);
    assert_eq!(vl.name, sl.name);
    assert_eq!(vl.size, sl.size);
    assert_eq!(vl.align, desc.align);
    assert_eq!(vl.component, sl.component);
    assert_eq!(vl.padded, sl.padded);
    assert!(vl.padded);
    assert_eq!(vl.fields.len(), sl.fields.len());
    assert_eq!(vl.elems.len(), sl.elems.len());
    assert_eq!(vl.fields[0].kind, ValueFieldKind::Vec(3));
    assert_eq!(vl.fields[1].kind, ValueFieldKind::Vec(2));
    assert_eq!(vl.fields[2].kind, ValueFieldKind::Scalar);
    assert_eq!(vl.fields[3].kind, ValueFieldKind::Opaque);
    assert_eq!(vl.fields[4].kind, ValueFieldKind::Scalar);
    for (vf, sf) in vl.fields.iter().zip(sl.fields.iter()) {
        assert_eq!(
            (vf.name.as_str(), vf.prim, vf.count, vf.offset, vf.first as usize),
            (sf.name.as_str(), sf.prim, sf.count, sf.offset, sf.first)
        );
    }
    for (ve, se) in vl.elems.iter().zip(sl.elems.iter()) {
        assert_eq!((ve.prim, ve.offset), (se.prim, se.offset));
    }
}

#[test]
fn metadata_rejects_bad_indices() {
    let base = sample_meta();
    let reject = |m: RuntimeMeta, label: &str| {
        assert!(m.validate().is_err(), "{label}: validate accepted invalid metadata");
        let bytes = m.encode_v2(None);
        assert!(decode(&bytes).is_err(), "{label}: decode accepted invalid metadata");
    };

    // Class name symbol out of range
    let mut m = base.clone();
    m.classes[0].name = SymbolId(99);
    reject(m, "class name symbol");

    // Parent class out of range / self-parent / cycle / depth > 64 / @script parent
    let mut m = base.clone();
    m.classes[0].parent = Some(ClassId(99));
    reject(m, "parent out of range");

    let mut m = base.clone();
    m.classes[0].parent = Some(ClassId(0));
    reject(m, "self parent");

    let mut m = base.clone();
    m.classes[0].parent = Some(ClassId(1));
    m.classes[1].parent = Some(ClassId(0));
    reject(m, "inheritance cycle");

    let mut m = base.clone();
    m.classes[0].parent = Some(ClassId(2));
    reject(m, "inherit from script");

    let mut m = base.clone();
    m.classes[2].parent = Some(ClassId(0));
    reject(m, "script has parent");

    let mut deep = RuntimeMeta {
        symbols: vec!["C".into()],
        targets: vec![CallTarget { function: 0, min_args: 0, max_args: 0, context: ContextKind::None, captures: 0 }],
        ..RuntimeMeta::default()
    };
    for i in 0..=validate::MAX_INHERITANCE_DEPTH + 1 {
        deep.classes.push(ClassDesc {
            name: SymbolId(0),
            parent: if i == 0 { None } else { Some(ClassId(i as u32 - 1)) },
            kind: ClassKind::Plain,
            fields: Vec::new(),
            methods: Vec::new(),
            constructor: TargetId(0),
        });
    }
    reject(deep, "inheritance depth exceeded");

    // Constructor / method target / declaring class / symbol / slot bounds
    let mut m = base.clone();
    m.classes[0].constructor = TargetId(99);
    reject(m, "constructor target");

    let mut m = base.clone();
    m.classes[0].fields[0].name = SymbolId(99);
    reject(m, "field name symbol");

    let mut m = base.clone();
    m.classes[0].fields[0].slot = 5;
    reject(m, "field slot oob");

    let mut m = base.clone();
    m.classes[0].fields[1].slot = 0;
    reject(m, "field slot duplicate");

    let mut m = base.clone();
    m.classes[0].fields[1].ty = RuntimeType::Value(LayoutId(99));
    reject(m, "field value layout oob");

    let mut m = base.clone();
    m.classes[1].fields[2].ty = RuntimeType::OptValue(LayoutId(99));
    reject(m, "field optvalue layout oob");

    let mut m = base.clone();
    m.classes[1].fields[3].ty = RuntimeType::Class(ClassId(99));
    reject(m, "field class oob");

    let mut m = base.clone();
    m.classes[0].methods[0].name = SymbolId(99);
    reject(m, "method name symbol");

    let mut m = base.clone();
    m.classes[0].methods[0].slot = 1;
    reject(m, "method slot oob");

    let mut m = base.clone();
    m.classes[0].methods[0].target = TargetId(99);
    reject(m, "method target oob");

    let mut m = base.clone();
    m.classes[0].methods[0].declaring_class = ClassId(99);
    reject(m, "method declaring class oob");

    // Call target invariants
    let mut m = base.clone();
    m.targets[0].min_args = 3;
    m.targets[0].max_args = 1;
    reject(m, "target min > max");

    let mut m = base.clone();
    m.targets[0].captures = 1;
    reject(m, "non-closure target captures");

    // Layout invariants
    let mut m = base.clone();
    m.layouts[3].align = 3;
    reject(m, "non-power-of-two align");

    let mut m = base.clone();
    m.layouts[3].size = 35;
    reject(m, "unaligned size");

    let mut m = base.clone();
    m.layouts[3].fields[0].first = 99;
    reject(m, "layout field lane oob");

    let mut m = base.clone();
    m.layouts[3].fields[0].offset = 32;
    reject(m, "layout field byte oob");

    let mut m = base.clone();
    m.layouts[3].elems[0].offset = 36;
    reject(m, "layout elem byte oob");

    let mut m = base.clone();
    m.layouts[0].size = 12;
    reject(m, "corrupt synthetic Vec2");

    // Wire-level header errors
    assert!(decode(b"BAD!\x02\x00\x00\x00").is_err());
    assert!(decode(b"BKRM\x03\x00\x00\x00").is_err());
    let mut bad_flags = base.encode_v2(None);
    bad_flags[6] = 0x04;
    assert!(decode(&bad_flags).is_err());
    // Flag bit 2 without its trailing u32 dispatcher index must be rejected as truncated.
    let mut missing_dispatcher = base.encode_v2(None);
    missing_dispatcher[6] = 0x02;
    assert!(decode(&missing_dispatcher).is_err());
    let mut trailing = base.encode_v2(None);
    trailing.push(0);
    assert!(decode(&trailing).is_err());
    let mut bad_utf8 = RuntimeMeta { symbols: vec!["a".into()], ..RuntimeMeta::default() }.encode_v2(None);
    *bad_utf8.last_mut().unwrap() = 0xFF;
    assert!(decode(&bad_utf8).is_err());
}

#[test]
fn every_truncation_is_err() {
    let bytes = sample_meta().encode_v2(Some([0x5Au8; 32]));
    for i in 0..bytes.len() {
        assert!(decode(&bytes[..i]).is_err(), "accepted truncated len {i}");
    }
}

#[test]
fn garbage_and_mutated_never_panic_or_overallocate() {
    let mut s = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    let good = sample_meta().encode_v2(Some([0x33u8; 32]));
    // Crafted v2 header declaring huge counts in every table position must reject immediately.
    let mut huge = Vec::from(*b"BKRM\x02\x00\x00\x00");
    for _ in 0..8 {
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
    }
    assert!(decode(&huge).is_err());

    for round in 0..2000usize {
        let len = round % 96;
        let v: Vec<u8> = (0..len).map(|_| next() as u8).collect();
        let _ = decode(&v);
        if round % 2 == 0 {
            let mut m = good.clone();
            let i = (next() as usize) % m.len();
            m[i] ^= (next() >> 32) as u8 | 1;
            let _ = decode(&m);
        }
        // Random prefix with valid BKRM v2 header (stresses count bounds)
        if round % 4 == 0 {
            let mut h = Vec::from(*b"BKRM\x02\x00\x00\x00");
            h.extend_from_slice(&v);
            let _ = decode(&h);
        }
    }
}

#[test]
fn validate_decoded_for_module_checks_digest_roots_targets_and_required_imports() {
    use efevm::{FuncType, Function, Global, Import, Inst, Module, ModuleData, Op, ValType};

    let md = ModuleData {
        types: vec![
            FuncType::new([ValType::I64], [ValType::I64]),
            FuncType::new([ValType::I64, ValType::I64], [ValType::I64]),
            FuncType::new([ValType::I32], [ValType::I32]),
        ],
        imports: vec![
            Import { namespace: "buke".into(), name: "box_i64".into(), type_idx: 0 },
            Import { namespace: "buke".into(), name: "needs_meta_synth".into(), type_idx: 0 },
        ],
        functions: vec![
            Function {
                type_idx: 1,
                nregs: 4,
                code: vec![Inst::new(Op::Call, 0, 0, 0), Inst::new(Op::Ret, 0, 0, 0)],
                br_tables: Vec::new(),
            },
            Function { type_idx: 2, nregs: 2, code: vec![Inst::new(Op::Ret, 0, 0, 0)], br_tables: Vec::new() },
        ],
        table: vec![Some(2)],
        globals: vec![Global { ty: ValType::I64, mutable: true, init: 0 }, Global { ty: ValType::I32, mutable: true, init: 0 }],
        ..ModuleData::default()
    };
    let module = Module::new(md).expect("valid module");
    let digest = [0x42u8; 32];

    let mut base_roots = RootMaps::default();
    base_roots.sites.insert((2, 1), vec![0, 3]);
    base_roots.globals = vec![0];
    let base_meta = RuntimeMeta {
        roots: base_roots.clone(),
        targets: vec![CallTarget { function: 2, min_args: 1, max_args: 2, context: ContextKind::None, captures: 0 }],
        ..RuntimeMeta::default()
    };

    let v2 = decode(&base_meta.encode_v2(Some(digest))).unwrap();
    assert!(validate_decoded_for_module(&v2, &module, Some(digest), true, &["needs_meta_synth"]).is_ok());

    // Wrong digest or missing digest (when required) is rejected.
    let err = validate_decoded_for_module(&v2, &module, Some([0x99u8; 32]), true, &[]).unwrap_err();
    assert!(err.contains("digest mismatch"), "{err}");
    let v2_no_digest = decode(&base_meta.encode_v2(None)).unwrap();
    let err = validate_decoded_for_module(&v2_no_digest, &module, Some(digest), true, &[]).unwrap_err();
    assert!(err.contains("missing module digest"), "{err}");
    assert!(validate_decoded_for_module(&v2_no_digest, &module, Some(digest), false, &[]).is_ok());

    // v1 succeeds without required imports, fails with a synthetic required import.
    let v1 = decode(&base_roots.encode()).unwrap();
    assert!(validate_decoded_for_module(&v1, &module, Some(digest), true, crate::abi::META_REQUIRED_FUNCS).is_ok());
    let err = validate_decoded_for_module(&v1, &module, Some(digest), true, &["needs_meta_synth"]).unwrap_err();
    assert!(err.contains("needs_meta_synth") && err.contains("v2"), "{err}");
    assert_eq!(missing_required_meta_import(&module, &["needs_meta_synth"]).as_deref(), Some("buke.needs_meta_synth"));

    // Root map binding checks.
    let reject = |m: RuntimeMeta, needle: &str| {
        let err = validate_for_module(&m, &module).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    };
    let mut m = base_meta.clone();
    m.roots.sites.insert((0, 1), vec![]);
    reject(m, "import");

    let mut m = base_meta.clone();
    m.roots.sites.insert((9, 1), vec![]);
    reject(m, "out of range");

    let mut m = base_meta.clone();
    m.roots.sites.insert((2, 0), vec![]);
    reject(m, "pc 0");

    let mut m = base_meta.clone();
    m.roots.sites.insert((2, 3), vec![]);
    reject(m, "pc 3");

    let mut m = base_meta.clone();
    m.roots.sites.insert((2, 1), vec![4]);
    reject(m, "register 4");

    let mut m = base_meta.clone();
    m.roots.globals = vec![2];
    reject(m, "global root 2");

    let mut m = base_meta.clone();
    m.roots.globals = vec![0, 0];
    reject(m, "duplicate global root");

    let mut m = base_meta.clone();
    m.roots.globals = vec![1];
    reject(m, "expected I64");

    // Target table and signature checks.
    let mut m = base_meta.clone();
    m.targets.clear();
    reject(m, "target count");

    let mut m = base_meta.clone();
    m.targets[0].function = 3;
    reject(m, "does not match table slot");

    let mut md_bad_table = module.data().clone();
    md_bad_table.table = vec![Some(0)];
    let mod_imp_table = Module::new(md_bad_table).unwrap();
    let mut m = base_meta.clone();
    m.targets[0].function = 0;
    assert!(validate_for_module(&m, &mod_imp_table).unwrap_err().contains("import"));

    let mut md_bad_sig = module.data().clone();
    md_bad_sig.table = vec![Some(3)];
    let mod_bad_sig = Module::new(md_bad_sig).unwrap();
    let mut m = base_meta.clone();
    m.targets[0].function = 3;
    assert!(validate_for_module(&m, &mod_bad_sig).unwrap_err().contains("incompatible signature"));

    // Every dynamic target (regardless of context kind) requires DYN_SIG `(i64, i64) -> i64`.
    let mut md_one_arg = module.data().clone();
    md_one_arg.functions[0].type_idx = 0;
    let mod_one_arg = Module::new(md_one_arg).unwrap();
    let mut m = base_meta.clone();
    m.targets[0] = CallTarget { function: 2, min_args: 1, max_args: 1, context: ContextKind::Receiver, captures: 0 };
    assert!(validate_for_module(&m, &mod_one_arg).unwrap_err().contains("incompatible signature"));
    m.targets[0] = CallTarget { function: 2, min_args: 1, max_args: 1, context: ContextKind::None, captures: 0 };
    assert!(validate_for_module(&m, &mod_one_arg).unwrap_err().contains("incompatible signature"));
}

#[test]
fn task_dispatcher_metadata_compat_and_validation() {
    use efevm::{FuncType, Function, Import, Inst, MemoryType, Module, ModuleData, Op, ValType};

    // Function 0: import buke.task_spawn (i64, i64) -> ()
    // Function 1: defined (i64, i64) -> ()   (valid $task dispatcher)
    // Function 2: defined (i64, i64) -> i64  (wrong result signature)
    let mut md = ModuleData {
        types: vec![FuncType::new([ValType::I64, ValType::I64], []), FuncType::new([ValType::I64, ValType::I64], [ValType::I64])],
        imports: vec![Import { namespace: "buke".into(), name: "task_spawn".into(), type_idx: 0 }],
        functions: vec![
            Function {
                type_idx: 0,
                nregs: 2,
                code: vec![Inst::new(Op::Call, 0, 0, 0), Inst::new(Op::Ret, 0, 0, 0)],
                br_tables: Vec::new(),
            },
            Function { type_idx: 1, nregs: 2, code: vec![Inst::new(Op::Ret, 0, 0, 0)], br_tables: Vec::new() },
        ],
        memory: MemoryType { min_pages: 1, max_pages: None },
        ..ModuleData::default()
    };
    let module = Module::new(md.clone()).expect("valid module");

    // Roundtrip with task_dispatcher = Some(1) and digest.
    let meta = RuntimeMeta { task_dispatcher: Some(1), ..RuntimeMeta::default() };
    let digest = [0x11u8; 32];
    let enc = meta.encode_v2(Some(digest));
    let dec = decode(&enc).unwrap();
    assert_eq!(dec.meta.task_dispatcher, Some(1));
    assert_eq!(dec.module_digest, Some(digest));
    assert!(validate_decoded_for_module(&dec, &module, Some(digest), true, crate::abi::META_REQUIRED_FUNCS).is_ok());
    // Trailing byte after dispatcher index rejected.
    let mut trailing = enc.clone();
    trailing.push(0);
    assert!(decode(&trailing).is_err());
    // Truncated dispatcher index rejected.
    for i in 0..enc.len() {
        assert!(decode(&enc[..i]).is_err(), "accepted truncated len {i}");
    }

    // Legacy v2 payload (flag bit 1 clear, no trailing u32) decodes with task_dispatcher = None.
    let legacy_enc = RuntimeMeta { task_dispatcher: None, ..RuntimeMeta::default() }.encode_v2(Some(digest));
    assert_eq!(legacy_enc[6] & 0x02, 0);
    let legacy_dec = decode(&legacy_enc).unwrap();
    assert_eq!(legacy_dec.meta.task_dispatcher, None);
    // Legacy v2 without $task is rejected if module calls buke.task_spawn.
    let err = validate_for_module(&legacy_dec.meta, &module).unwrap_err();
    assert!(err.contains("task_spawn") && err.contains("$task"), "{err}");

    // An eager importer that declares `buke.task_spawn` without calling it (the REPL) is accepted.
    let mut uncalled_md = md.clone();
    uncalled_md.functions[0].code = vec![Inst::new(Op::Ret, 0, 0, 0)];
    let uncalled = Module::new(uncalled_md).expect("valid uncalled module");
    assert!(validate_for_module(&legacy_dec.meta, &uncalled).is_ok());

    // Bad dispatcher indices: import, out of range, incompatible signature.
    assert!(
        validate_for_module(&RuntimeMeta { task_dispatcher: Some(0), ..RuntimeMeta::default() }, &module).unwrap_err().contains("import")
    );
    assert!(
        validate_for_module(&RuntimeMeta { task_dispatcher: Some(9), ..RuntimeMeta::default() }, &module)
            .unwrap_err()
            .contains("out of range")
    );
    assert!(
        validate_for_module(&RuntimeMeta { task_dispatcher: Some(2), ..RuntimeMeta::default() }, &module)
            .unwrap_err()
            .contains("incompatible signature")
    );

    // Module without buke.task_spawn accepts task_dispatcher = None, still validates Some(_).
    md.imports.clear();
    let plain = Module::new(md).expect("valid module without task_spawn");
    assert!(validate_for_module(&RuntimeMeta::default(), &plain).is_ok());
    assert!(validate_for_module(&RuntimeMeta { task_dispatcher: Some(1), ..RuntimeMeta::default() }, &plain).is_err());
}
