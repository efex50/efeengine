use super::host::{A, I};
use super::*;
use efevm::ValType;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

#[test]
fn floats_round_trip() {
    for v in [0.0, 1.5, -2.25, f64::MAX, f64::MIN_POSITIVE, 5e-324, f64::INFINITY, f64::NEG_INFINITY] {
        let b = box_f64(v);
        assert!(is_f64(b));
        assert_eq!(decode(b), Value::F64(v));
        assert_eq!(f64::from_bits(b).to_bits(), v.to_bits());
    }
}

#[test]
fn negative_zero_and_infinities_are_floats() {
    let nz = box_f64(-0.0);
    assert_eq!(nz, 0x8000_0000_0000_0000);
    assert!(is_f64(nz));
    match decode(nz) {
        Value::F64(v) => assert!(v == 0.0 && v.is_sign_negative()),
        o => panic!("{o:?}"),
    }
    assert_eq!(box_f64(f64::NEG_INFINITY), 0xFFF0_0000_0000_0000);
    assert!(is_f64(box_f64(f64::NEG_INFINITY)));
}

#[test]
fn nan_is_canonical() {
    assert_eq!(box_f64(f64::NAN), CANON_NAN);
    // payloads, including ones that would collide with tags if left alone
    for bits in [
        0x7FF8_0000_0000_0001u64,
        0x7FF0_0000_0000_0001,
        0xFFF8_0000_0000_0000, // would look like null
        0xFFF9_0000_0000_0001, // would look like true
        0xFFFA_0000_0000_0005, // would look like int 5
        0xFFFF_FFFF_FFFF_FFFF, // would look like a strong handle
        0xFFF8_0000_DEAD_BEEF,
    ] {
        let v = f64::from_bits(bits);
        assert!(v.is_nan());
        assert_eq!(box_f64(v), CANON_NAN, "{bits:#x}");
    }
    assert!(is_f64(CANON_NAN));
}

#[test]
fn singletons() {
    assert_eq!(NULL, 0xFFF8_0000_0000_0000);
    assert_eq!(FALSE, 0xFFF9_0000_0000_0000);
    assert_eq!(TRUE, 0xFFF9_0000_0000_0001);
    assert_eq!(decode(NULL), Value::Null);
    assert_eq!(decode(TRUE), Value::Bool(true));
    assert_eq!(decode(FALSE), Value::Bool(false));
    assert_eq!(box_bool(true), TRUE);
    assert_eq!(box_bool(false), FALSE);
    assert!(!is_f64(NULL) && !is_f64(TRUE));
}

#[test]
fn int48_round_trip_and_bounds() {
    for v in [0i64, 1, -1, 42, -42, 1 << 40, -(1 << 40), INT48_MAX, INT48_MIN, INT48_MAX - 1, INT48_MIN + 1] {
        let b = box_int48(v).expect("in range");
        assert_eq!(tag(b), TAG_INT);
        assert_eq!(decode(b), Value::Int(v));
    }
    assert_eq!(INT48_MAX, 140_737_488_355_327);
    assert_eq!(INT48_MIN, -140_737_488_355_328);
    assert_eq!(box_int48(INT48_MAX + 1), None);
    assert_eq!(box_int48(INT48_MIN - 1), None);
    assert_eq!(box_int48(i64::MAX), None);
    assert_eq!(box_int48(i64::MIN), None);
    assert_eq!(box_int48(-1), Some(0xFFFA_FFFF_FFFF_FFFF));
}

#[test]
fn symbols_and_funcs() {
    for s in [0u32, 1, u32::MAX] {
        assert_eq!(decode(box_sym(s)), Value::Sym(s));
    }
    for (t, a) in [(0u32, 0u16), (7, 3), (u32::MAX, u16::MAX)] {
        assert_eq!(decode(box_func(t, a)), Value::Func { table: t, arity: a });
    }
}

#[test]
fn handle_layout() {
    assert_eq!(SLOT_BITS + GEN_BITS, 48);
    assert_eq!(MAX_SLOTS, 1_048_576);
    assert_eq!(MAX_GEN, 0x0FFF_FFFF);
    assert_eq!(handle(1, 1), (1 << 28) | 1);
    assert_eq!(handle(0xABCDE, 0x123_4567), (0xABCDE << 28) | 0x123_4567);
    let slot = MAX_SLOTS - 1;
    let b = box_obj(slot, MAX_GEN);
    assert_eq!(b, u64::MAX);
    assert_eq!(decode(b), Value::Obj { slot, gen_: MAX_GEN });
    let w = box_weak(5, 9);
    assert_eq!(tag(w), TAG_WEAK);
    assert_eq!(decode(w), Value::Weak { slot: 5, gen_: 9 });
    assert_eq!(decode(box_obj(5, 9)), Value::Obj { slot: 5, gen_: 9 });
    // out-of-range inputs are masked, never spill into the tag
    assert_eq!(tag(box_obj(u32::MAX, u32::MAX)), TAG_OBJ);
    assert_eq!(handle(MAX_SLOTS, 0), 0);
    assert_eq!(handle(0, MAX_GEN + 1), 0);
}

#[test]
fn decode_is_total() {
    assert_eq!(decode(0xFFFD_0000_0000_0007), Value::Reserved(7));
    for top in 0u64..=0xFFFF {
        let _ = decode((top << 48) | 0x1234_5678_9ABC);
    }
}

#[test]
fn host_table() {
    assert_eq!(HOST_FUNCS.len(), 77);
    let mut names: Vec<_> = HOST_FUNCS.iter().map(|d| d.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), HOST_FUNCS.len(), "duplicate names");
    assert_eq!(host_sig("binop"), Some((&[I, A, A][..], &[I, A][..])));
    assert_eq!(host_sig("to_f64"), Some((&[A][..], &[ValType::F64][..])));
    assert_eq!(host_sig("dict_iter_at").map(|s| s.1.len()), Some(3));
    assert_eq!(host_sig("value_box"), Some((&[I, A, I][..], &[A][..])));
    assert_eq!(host_sig("value_unpack"), Some((&[A, I, A][..], &[][..])));
    assert_eq!(host_sig("value_layout"), Some((&[A][..], &[I][..])));
    assert_eq!(host_sig("value_marshal"), Some((&[A, A, A][..], &[I][..])));
    assert_eq!(host_sig("get_attr"), Some((&[A, I][..], &[A][..])));
    assert_eq!(host_sig("with_attr"), Some((&[A, I, A][..], &[A][..])));
    assert_eq!(host_sig("bytes_new"), Some((&[A][..], &[A][..])));
    assert_eq!(host_sig("bytes_from_str"), Some((&[A][..], &[A][..])));
    assert_eq!(host_sig("bytes_import"), Some((&[A, A][..], &[A][..])));
    assert_eq!(host_sig("bytes_export"), Some((&[A, A, A][..], &[A][..])));
    assert_eq!(host_sig("bytes_update"), Some((&[A, A, A][..], &[][..])));
    assert_eq!(host_sig("task_spawn"), Some((&[A, A][..], &[][..])));
    assert_eq!(host_sig("sleep"), Some((&[ValType::F64][..], &[][..])));
    assert_eq!(host_sig("next_frame"), Some((&[][..], &[][..])));
    assert_eq!(host_sig("perm_push"), Some((&[I][..], &[][..])));
    assert_eq!(host_sig("perm_pop"), Some((&[][..], &[][..])));
    assert_eq!(host_sig("nope"), None);
}

#[test]
fn abi_descriptor_parity() {
    const EXPECTED_ORDER: &[&str] = &[
        "box_i64",
        "unbox_i64",
        "box_entity",
        "unbox_entity",
        "to_f64",
        "type_of",
        "truthy",
        "str_lit",
        "str_concat",
        "str_len",
        "str_slice",
        "str_export",
        "to_str",
        "repr",
        "print",
        "eq",
        "binop",
        "unop",
        "len",
        "get_item",
        "set_item",
        "iter_len",
        "iter_at",
        "list_new",
        "list_len",
        "list_get",
        "list_set",
        "list_push",
        "list_pop",
        "list_remove",
        "dict_new",
        "dict_len",
        "dict_get",
        "dict_set",
        "dict_has",
        "dict_remove",
        "dict_iter_at",
        "gc_collect",
        "trap",
        "int_of",
        "float_of",
        "list_copy",
        "list_remove_value",
        "dict_keys",
        "str_format",
        "value_box",
        "value_unpack",
        "value_layout",
        "value_marshal",
        "get_attr",
        "with_attr",
        "new_obj",
        "get_slot",
        "set_slot",
        "set_attr",
        "is_instance",
        "is_type",
        "resolve_method",
        "bind_method",
        "cell_new",
        "cell_get",
        "cell_set",
        "closure_new",
        "closure_set",
        "closure_get",
        "resolve_call",
        "resolve_attr_call",
        "bytes_new",
        "bytes_from_str",
        "bytes_import",
        "bytes_export",
        "bytes_update",
        "task_spawn",
        "sleep",
        "next_frame",
        "perm_push",
        "perm_pop",
    ];
    fn expected_result_is_any(name: &str, j: usize) -> bool {
        matches!(
            (name, j),
            (
                "box_i64"
                    | "box_entity"
                    | "str_lit"
                    | "str_concat"
                    | "str_slice"
                    | "str_format"
                    | "to_str"
                    | "repr"
                    | "get_item"
                    | "iter_at"
                    | "list_new"
                    | "list_get"
                    | "list_pop"
                    | "list_remove"
                    | "dict_new"
                    | "dict_get"
                    | "int_of"
                    | "float_of"
                    | "list_copy"
                    | "dict_keys"
                    | "value_box"
                    | "get_attr"
                    | "with_attr"
                    | "new_obj"
                    | "get_slot"
                    | "bind_method"
                    | "cell_new"
                    | "cell_get"
                    | "closure_new"
                    | "closure_get"
                    | "bytes_new"
                    | "bytes_from_str"
                    | "bytes_import",
                0
            ) | ("binop" | "unop" | "resolve_call" | "resolve_attr_call", 1)
                | ("dict_iter_at", 1 | 2)
        )
    }
    assert_eq!(HOST_FUNCS.len(), EXPECTED_ORDER.len());
    assert_eq!(HOST_FUNC_SIGS.len(), HOST_FUNCS.len());
    for (i, (desc, &(name, params, results))) in HOST_FUNCS.iter().zip(HOST_FUNC_SIGS.iter()).enumerate() {
        assert_eq!(desc.name, EXPECTED_ORDER[i], "append-only order changed at {i}");
        assert_eq!(desc.name, name);
        assert_eq!(desc.params, params);
        assert_eq!(desc.results, results);
        assert_eq!(host_desc(name), Some(desc));
        assert_eq!(host_sig(name), Some((params, results)));
        for (j, &res_ty) in results.iter().enumerate() {
            let any = expected_result_is_any(name, j);
            assert_eq!(desc.result_is_any(j), any, "result root bit mismatch for {name}[{j}]");
            if any {
                assert_eq!(res_ty, ValType::I64, "non-i64 result root for {name}[{j}]");
            }
        }
        // No stray root bits beyond `results.len()` (including past bit 31).
        let valid_mask = if results.len() >= 32 { u32::MAX } else { (1u32 << results.len()) - 1 };
        assert_eq!(desc.result_root_mask & !valid_mask, 0, "out-of-range mask bit for {name}");
        assert!(!desc.result_is_any(results.len()));
        assert!(!desc.result_is_any(64));
    }
    assert_eq!(host_desc("nope"), None);
}

#[test]
fn meta_required_table_and_helper() {
    for &name in META_REQUIRED_FUNCS {
        assert!(host_desc(name).is_some(), "META_REQUIRED_FUNCS entry `{name}` missing from HOST_FUNCS");
        assert!(host_requires_meta(name));
    }
    assert!(!host_requires_meta("box_i64"));
    assert!(!host_requires_meta("nope"));
    let synthetic = ["synthetic_meta_fn"];
    assert!(host_requires_meta_in("synthetic_meta_fn", &synthetic));
    assert!(!host_requires_meta_in("box_i64", &synthetic));
}

#[test]
fn trap_messages_are_distinct_and_prefixed() {
    let mut seen = std::collections::BTreeSet::new();
    for c in 1..=5 {
        let m = trap_message(c);
        assert!(m.starts_with("buke: "), "{m}");
        assert!(seen.insert(m), "duplicate message for code {c}");
    }
    assert_eq!(trap_message(99), "buke: trap (code 99)");
    assert_eq!(host_sig("trap"), Some((&[I][..], &[][..])));
}

#[test]
fn root_maps_default() {
    let r = RootMaps::default();
    assert!(r.sites.is_empty() && r.globals.is_empty());
    let mut r2 = r.clone();
    r2.sites.insert((1, 2), vec![0, 3]);
    assert_eq!(r2.sites[&(1, 2)], vec![0, 3]);
}
