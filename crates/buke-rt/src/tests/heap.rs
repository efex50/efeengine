use buke::abi::*;
use efevm::Trap;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use crate::heap::{BukeHeap, BukeQuota, GC_START_OBJECTS, OBJ_BASE, OUTPUT_CAP, OUTPUT_TRUNCATED, R};

fn heap() -> BukeHeap {
    BukeHeap::new(BukeQuota::default())
}

fn s(h: &mut BukeHeap, t: &str) -> u64 {
    h.alloc_str(t).unwrap()
}

fn i(v: i64) -> u64 {
    box_int48(v).unwrap()
}

fn msg(r: R<impl std::fmt::Debug>) -> String {
    match r {
        Err(Trap::Host(m)) => m,
        other => panic!("expected a host trap, got {other:?}"),
    }
}

#[test]
fn alloc_free_reuse_bumps_the_generation() {
    let mut h = heap();
    let a = s(&mut h, "one");
    let Value::Obj { slot, gen_ } = decode(a) else { panic!() };
    assert_eq!(gen_, 1, "generations start at 1");
    assert_eq!(h.collect([]), 1);
    assert_eq!(h.stats().live_objects, 0);
    let b = s(&mut h, "two");
    let Value::Obj { slot: s2, gen_: g2 } = decode(b) else { panic!() };
    assert_eq!((s2, g2), (slot, 2), "the slot is reused with the next generation");
    assert!(msg(h.str_of(a)).contains("stale"));
    assert_eq!(h.str_of(b).unwrap(), "two");
}

#[test]
fn stale_handle_traps_everywhere() {
    let mut h = heap();
    let a = h.list_new(0).unwrap();
    h.collect([]);
    let _fresh = h.list_new(0).unwrap();
    for r in [h.list_len(a).map(|_| ()), h.list_push(a, NULL), h.type_of(a).map(|_| ()), h.truthy(a).map(|_| ())] {
        assert!(msg(r).contains("stale"));
    }
    assert!(msg(h.repr_limited(a, 100)).contains("stale"));
    assert!(msg(h.eq(a, NULL)).contains("stale"));
    // a made-up handle to a slot that never existed
    assert!(msg(h.str_of(box_obj(999, 1))).contains("stale"));
    // generation 0 is never valid
    assert!(msg(h.str_of(box_obj(0, 0))).contains("stale"));
}

#[test]
fn generation_wrap_retires_the_slot() {
    let mut h = heap();
    let a = s(&mut h, "x");
    let Value::Obj { slot, .. } = decode(a) else { panic!() };
    h.slots[slot as usize].gen_ = MAX_GEN;
    let old = box_obj(slot, MAX_GEN);
    assert_eq!(h.str_of(old).unwrap(), "x");
    assert_eq!(h.collect([]), 1);
    assert_eq!(h.stats().retired_slots, 1);
    assert!(msg(h.str_of(old)).contains("stale"));
    // the retired slot is never handed out again, and the wrapped generation 0 is not valid
    for _ in 0..8 {
        let n = s(&mut h, "y");
        let Value::Obj { slot: s2, .. } = decode(n) else { panic!() };
        assert_ne!(s2, slot);
    }
    assert!(msg(h.str_of(box_obj(slot, 0))).contains("stale"));
    assert!(msg(h.str_of(box_obj(slot, 1))).contains("stale"));
}

#[test]
fn cycles_are_collected() {
    let mut h = heap();
    let l = h.list_new(0).unwrap();
    h.list_push(l, l).unwrap();
    let d1 = h.dict_new(0).unwrap();
    let d2 = h.dict_new(0).unwrap();
    let k = s(&mut h, "k");
    h.dict_set(d1, k, d2).unwrap();
    h.dict_set(d2, k, d1).unwrap();
    assert_eq!(h.stats().live_objects, 4);
    assert_eq!(h.collect([]), 4);
    assert_eq!(h.stats().live_objects, 0);
    assert_eq!(h.stats().bytes, 0);
}

#[test]
fn roots_and_pins_keep_values_alive() {
    let mut h = heap();
    let inner = s(&mut h, "inner");
    let l = h.list_new(0).unwrap();
    h.list_push(l, inner).unwrap();
    let junk = s(&mut h, "junk");
    assert_eq!(h.collect([l]), 1);
    assert_eq!(h.str_of(inner).unwrap(), "inner");
    assert!(msg(h.str_of(junk)).contains("stale"));
    h.pin(l);
    assert_eq!(h.collect([]), 0, "pinned");
    h.unpin(l);
    assert_eq!(h.collect([]), 2);
}

#[test]
fn weak_is_not_a_root() {
    let mut h = heap();
    let strong = s(&mut h, "obj");
    let weak = h.weak_of(strong).unwrap();
    assert_eq!(h.type_of(weak).unwrap(), T_WEAK);
    assert_eq!(h.str_of(weak).unwrap(), "obj", "a live weak reads through");
    assert_eq!(h.collect([weak]), 1, "a weak handle does not keep it alive");
    assert_eq!(h.type_of(weak).unwrap(), T_NULL, "a dead weak reads as null");
    assert!(!h.truthy(weak).unwrap());
    assert_eq!(h.repr(weak), "null");
}

#[test]
fn quotas_trap_cleanly() {
    let q = BukeQuota { max_heap_bytes: 4096, max_objects: 8, max_string_bytes: 64, max_collection_len: 4 };
    let mut h = BukeHeap::new(q);
    // string length
    assert!(msg(h.alloc_str(&"x".repeat(65))).contains("too long"));
    assert!(h.alloc_str(&"x".repeat(64)).is_ok());
    // collection length
    let l = h.list_new(0).unwrap();
    for k in 0..4 {
        h.list_push(l, i(k)).unwrap();
    }
    assert!(msg(h.list_push(l, i(9))).contains("too long"));
    let d = h.dict_new(0).unwrap();
    for k in 0..4 {
        h.dict_set(d, i(k), NULL).unwrap();
    }
    assert!(msg(h.dict_set(d, i(10), NULL)).contains("too long"));
    h.dict_set(d, i(0), i(1)).unwrap(); // overwriting an existing key is fine
    // concat / repeat results are checked before they are built
    let a = s(&mut h, &"a".repeat(40));
    assert!(msg(h.str_concat(a, a)).contains("too long"));
    assert!(msg(h.binop(BINOP_MUL, a, i(3))).contains("too long"));
    // objects: 4 so far (str, list, dict, str) + 64-char str = 5; fill up to 8
    h.collect([]);
    for _ in 0..8 {
        h.alloc_str("o").unwrap();
    }
    assert!(msg(h.alloc_str("o")).contains("heap limit"));
    // bytes
    let mut h = BukeHeap::new(BukeQuota { max_heap_bytes: 256, ..BukeQuota::default() });
    let mut last = Ok(0);
    for _ in 0..20 {
        last = h.alloc_str(&"z".repeat(100));
        if last.is_err() {
            break;
        }
    }
    assert!(msg(last).contains("heap limit"));
    assert!(h.stats().bytes <= 256);
}

#[test]
fn accounting_follows_mutation_and_collection() {
    let mut h = heap();
    let l = h.list_new(0).unwrap();
    let before = h.stats().bytes;
    for k in 0..100 {
        h.list_push(l, i(k)).unwrap();
    }
    assert_eq!(h.stats().bytes, before + 800);
    h.list_pop(l).unwrap();
    assert_eq!(h.stats().bytes, before + 792);
    h.list_remove(l, 0).unwrap();
    assert_eq!(h.stats().bytes, before + 784);
    h.collect([]);
    assert_eq!(h.stats().bytes, 0);
    assert_eq!(h.stats().live_objects, 0);
}

#[test]
fn soft_threshold_requests_a_collection() {
    let mut h = heap();
    assert!(!h.gc_pending());
    let big = "q".repeat(100_000);
    h.alloc_str(&big).unwrap();
    assert!(!h.gc_pending());
    h.alloc_str(&big).unwrap();
    h.alloc_str(&big).unwrap();
    assert!(h.gc_pending(), "over 256 KiB");
    h.collect([]);
    assert!(!h.gc_pending());
    // object-count threshold
    for _ in 0..GC_START_OBJECTS {
        h.alloc_str("").unwrap();
    }
    assert!(h.gc_pending());
    h.skip_collection();
    assert!(!h.gc_pending());
    assert_eq!(h.stats().skipped_collections, 1);
    assert_eq!(h.stats().live_objects, GC_START_OBJECTS, "a skip frees nothing");
}

#[test]
fn dict_keeps_insertion_order_across_removals() {
    let mut h = heap();
    let d = h.dict_new(0).unwrap();
    let names = ["a", "b", "c", "d", "e"];
    for (n, name) in names.iter().enumerate() {
        let k = s(&mut h, name);
        h.dict_set(d, k, i(n as i64)).unwrap();
    }
    let b = s(&mut h, "b");
    let d_key = s(&mut h, "d");
    assert!(h.dict_remove(d, b).unwrap());
    assert!(!h.dict_remove(d, b).unwrap());
    assert!(h.dict_remove(d, d_key).unwrap());
    let a = s(&mut h, "a");
    h.dict_set(d, a, i(100)).unwrap(); // existing key keeps its place
    let b2 = s(&mut h, "b");
    h.dict_set(d, b2, i(7)).unwrap(); // re-added goes last
    let mut keys = Vec::new();
    let mut pos = 0;
    while let Some((k, v)) = h.dict_iter_at(d, pos).unwrap() {
        keys.push((h.str_of(k).unwrap().to_string(), h.unbox_i64(v).unwrap()));
        pos += 1;
    }
    assert_eq!(keys, [("a".into(), 100), ("c".into(), 2), ("e".into(), 4), ("b".into(), 7)]);
    assert_eq!(h.dict_len(d).unwrap(), 4);
    let c = s(&mut h, "c");
    assert_eq!(h.dict_get(d, c, NULL).unwrap(), i(2));
    assert_eq!(h.dict_get(d, d_key, i(-1)).unwrap(), i(-1));
    assert!(h.dict_has(d, c).unwrap() && !h.dict_has(d, d_key).unwrap());
    assert_eq!(h.dict_iter_at(d, -1).unwrap(), None);
    assert_eq!(h.dict_iter_at(d, 4).unwrap(), None);
    assert_eq!(h.repr(d), "{'a': 100, 'c': 2, 'e': 4, 'b': 7}");
}

#[test]
fn dict_keys_follow_python_hashing() {
    let mut h = heap();
    let d = h.dict_new(0).unwrap();
    h.dict_set(d, i(1), i(10)).unwrap();
    assert_eq!(h.dict_get(d, box_f64(1.0), NULL).unwrap(), i(10), "1.0 is the key 1");
    h.dict_set(d, box_f64(1.0), i(11)).unwrap();
    assert_eq!(h.dict_len(d).unwrap(), 1);
    h.dict_set(d, box_f64(0.5), i(5)).unwrap();
    h.dict_set(d, box_f64(-0.0), i(6)).unwrap();
    h.dict_set(d, i(0), i(7)).unwrap();
    assert_eq!(h.dict_len(d).unwrap(), 3);
    let big = h.box_i64(1 << 60).unwrap();
    h.dict_set(d, big, i(8)).unwrap();
    let big2 = h.box_i64(1 << 60).unwrap();
    assert_ne!(big, big2);
    assert_eq!(h.dict_get(d, big2, NULL).unwrap(), i(8), "equal Int64 cells are one key");
    let l = h.list_new(0).unwrap();
    assert!(msg(h.dict_set(d, l, NULL)).contains("unhashable"));
    assert!(msg(h.get_item(d, i(99))).contains("key not found"));
}

#[test]
fn repr_of_nested_and_cyclic_values() {
    let mut h = heap();
    let l = h.list_new(0).unwrap();
    let name = s(&mut h, "it's");
    let nl = s(&mut h, "a\nb");
    let d = h.dict_new(0).unwrap();
    h.dict_set(d, name, box_f64(2.5)).unwrap();
    for v in [i(1), box_f64(1.0), TRUE, NULL, name, nl, d, box_f64(f64::NAN), box_f64(f64::INFINITY)] {
        h.list_push(l, v).unwrap();
    }
    assert_eq!(h.repr(l), "[1, 1.0, true, null, 'it\\'s', 'a\\nb', {'it\\'s': 2.5}, nan, inf]");
    // self-reference
    h.list_push(l, l).unwrap();
    assert!(h.repr(l).ends_with(", [...]]"), "{}", h.repr(l));
    h.dict_set(d, i(1), d).unwrap();
    assert!(h.repr(d).contains("{...}"));
    assert_eq!(h.repr(box_f64(-0.0)), "-0.0");
    assert_eq!(h.repr(box_f64(1e21)), "1e21");
    let big = h.box_i64(i64::MIN).unwrap();
    assert_eq!(h.repr(big), i64::MIN.to_string());
    // str() of a string is itself, of anything else its repr
    assert_eq!(h.to_str(name).unwrap(), name);
    let t = h.to_str(i(5)).unwrap();
    assert_eq!(h.str_of(t).unwrap(), "5");
    // a deeply nested list stops at the depth limit instead of overflowing the stack
    let mut cur = h.list_new(0).unwrap();
    for _ in 0..500 {
        let n = h.list_new(0).unwrap();
        h.list_push(n, cur).unwrap();
        cur = n;
    }
    assert!(h.repr(cur).contains("[...]"));
}

#[test]
fn repr_blowup_is_bounded() {
    // x = [y, y]; y = [z, z]; ... : the text is exponential in the depth
    let mut h = BukeHeap::new(BukeQuota { max_string_bytes: 4096, ..BukeQuota::default() });
    let mut cur = h.list_new(0).unwrap();
    for _ in 0..40 {
        let n = h.list_new(0).unwrap();
        h.list_push(n, cur).unwrap();
        h.list_push(n, cur).unwrap();
        cur = n;
    }
    assert!(msg(h.repr_obj(cur)).contains("too long"));
    assert!(h.repr(cur).starts_with("<error"));
    // and so is comparing it with a twin
    let mut twin = h.list_new(0).unwrap();
    for _ in 0..40 {
        let n = h.list_new(0).unwrap();
        h.list_push(n, twin).unwrap();
        h.list_push(n, twin).unwrap();
        twin = n;
    }
    let r = h.eq(cur, twin);
    assert!(r.is_err() || r == Ok(true));
}

#[test]
fn eq_semantics() {
    let mut h = heap();
    assert!(h.eq(i(1), box_f64(1.0)).unwrap());
    assert!(h.eq(TRUE, i(1)).unwrap());
    assert!(!h.eq(i(1), box_f64(1.5)).unwrap());
    assert!(!h.eq(box_f64(f64::NAN), box_f64(f64::NAN)).unwrap());
    assert!(h.eq(NULL, NULL).unwrap());
    assert!(!h.eq(NULL, i(0)).unwrap());
    let (a, b) = (s(&mut h, "abc"), s(&mut h, "abc"));
    assert_ne!(a, b);
    assert!(h.eq(a, b).unwrap());
    let c = s(&mut h, "abd");
    assert!(!h.eq(a, c).unwrap());
    assert!(!h.eq(a, i(1)).unwrap());
    let (l1, l2) = (h.list_new(0).unwrap(), h.list_new(0).unwrap());
    for l in [l1, l2] {
        h.list_push(l, a).unwrap();
        h.list_push(l, i(2)).unwrap();
    }
    assert!(h.eq(l1, l2).unwrap());
    h.list_push(l2, NULL).unwrap();
    assert!(!h.eq(l1, l2).unwrap());
    let (d1, d2) = (h.dict_new(0).unwrap(), h.dict_new(0).unwrap());
    let (ka, kb) = (s(&mut h, "x"), s(&mut h, "y"));
    h.dict_set(d1, ka, i(1)).unwrap();
    h.dict_set(d1, kb, l1).unwrap();
    h.dict_set(d2, kb, l2).unwrap(); // different insertion order, different list
    h.dict_set(d2, ka, i(1)).unwrap();
    assert!(!h.eq(d1, d2).unwrap());
    h.list_pop(l2).unwrap();
    assert!(h.eq(d1, d2).unwrap(), "dict equality ignores order");
    // a list is equal to itself even when cyclic; two distinct cycles trap instead of looping
    let c1 = h.list_new(0).unwrap();
    h.list_push(c1, c1).unwrap();
    let c2 = h.list_new(0).unwrap();
    h.list_push(c2, c2).unwrap();
    assert!(h.eq(c1, c1).unwrap());
    assert!(msg(h.eq(c1, c2)).contains("too deep"));
    let e1 = h.box_entity(0x1_0000_0002).unwrap();
    let e2 = h.box_entity(0x1_0000_0002).unwrap();
    assert!(h.eq(e1, e2).unwrap());
    assert_eq!(h.unbox_entity(e1).unwrap(), 0x1_0000_0002);
    assert!(msg(h.unbox_entity(a)).contains("entity"));
}

#[test]
fn arithmetic_semantics() {
    let mut h = heap();
    let op = |h: &mut BukeHeap, o, a, b| h.binop(o, a, b);
    let v = op(&mut h, BINOP_ADD, i(2), i(3)).unwrap();
    assert_eq!(v, i(5));
    assert_eq!(op(&mut h, BINOP_SUB, i(2), i(3)).unwrap(), i(-1));
    assert_eq!(op(&mut h, BINOP_MUL, i(6), TRUE).unwrap(), i(6), "bool is an int");
    assert_eq!(op(&mut h, BINOP_DIV, i(1), i(2)).unwrap(), box_f64(0.5), "int / int is a float");
    assert_eq!(op(&mut h, BINOP_DIV, i(4), i(2)).unwrap(), box_f64(2.0));
    assert_eq!(op(&mut h, BINOP_FLOORDIV, i(-7), i(2)).unwrap(), i(-4));
    assert_eq!(op(&mut h, BINOP_FLOORDIV, i(7), i(-2)).unwrap(), i(-4));
    assert_eq!(op(&mut h, BINOP_FLOORDIV, box_f64(7.5), i(2)).unwrap(), box_f64(3.0));
    assert_eq!(op(&mut h, BINOP_MOD, i(-7), i(3)).unwrap(), i(2));
    assert_eq!(op(&mut h, BINOP_MOD, i(7), i(-3)).unwrap(), i(-2));
    assert_eq!(op(&mut h, BINOP_MOD, box_f64(-7.5), i(2)).unwrap(), box_f64(0.5));
    assert_eq!(op(&mut h, BINOP_POW, i(2), i(10)).unwrap(), i(1024));
    assert_eq!(op(&mut h, BINOP_POW, i(2), i(-1)).unwrap(), box_f64(0.5));
    let huge = h.box_i64(i64::MAX).unwrap();
    assert_eq!(op(&mut h, BINOP_POW, i(-1), huge).unwrap(), i(-1));
    assert_eq!(op(&mut h, BINOP_ADD, i(1), box_f64(0.5)).unwrap(), box_f64(1.5));
    // overflow beyond i64 traps; beyond i48 is an Int64 cell that round-trips
    let max = h.box_i64(i64::MAX).unwrap();
    assert_eq!(tag(max), TAG_OBJ);
    assert_eq!(h.unbox_i64(max).unwrap(), i64::MAX);
    assert!(msg(op(&mut h, BINOP_ADD, max, i(1))).contains("overflow"));
    let min = h.box_i64(i64::MIN).unwrap();
    assert_eq!(op(&mut h, BINOP_MOD, min, i(-1)).unwrap(), i(0), "MIN % -1 is 0, not a panic");
    assert!(msg(op(&mut h, BINOP_SUB, min, i(1))).contains("overflow"));
    assert!(msg(op(&mut h, BINOP_MUL, max, i(2))).contains("overflow"));
    assert!(msg(op(&mut h, BINOP_POW, i(3), i(100))).contains("overflow"));
    assert!(msg(op(&mut h, BINOP_FLOORDIV, min, i(-1))).contains("overflow"));
    assert!(msg(h.unop(UNOP_NEG, min)).contains("overflow"));
    let r = op(&mut h, BINOP_ADD, i(INT48_MAX), i(1)).unwrap();
    assert_eq!(h.unbox_i64(r).unwrap(), INT48_MAX + 1);
    let r = op(&mut h, BINOP_SUB, r, i(1)).unwrap();
    assert_eq!(r, i(INT48_MAX), "results box small again when they fit");
    // division by zero
    for o in [BINOP_DIV, BINOP_FLOORDIV, BINOP_MOD] {
        assert!(msg(op(&mut h, o, i(1), i(0))).contains("division by zero"));
        assert!(msg(op(&mut h, o, box_f64(1.0), box_f64(0.0))).contains("division by zero"));
    }
    assert!(msg(op(&mut h, BINOP_POW, i(0), i(-1))).contains("division by zero"));
    // comparisons
    assert_eq!(op(&mut h, BINOP_LT, i(1), box_f64(1.5)).unwrap(), TRUE);
    assert_eq!(op(&mut h, BINOP_GE, i(1), i(2)).unwrap(), FALSE);
    assert_eq!(op(&mut h, BINOP_LT, box_f64(f64::NAN), i(2)).unwrap(), FALSE);
    assert_eq!(op(&mut h, BINOP_EQ, i(1), box_f64(1.0)).unwrap(), TRUE);
    assert_eq!(op(&mut h, BINOP_NE, i(1), NULL).unwrap(), TRUE);
    let (a, b) = (s(&mut h, "apple"), s(&mut h, "banana"));
    assert_eq!(op(&mut h, BINOP_LT, a, b).unwrap(), TRUE);
    assert!(msg(op(&mut h, BINOP_LT, a, i(1))).contains("cannot order"));
    assert!(msg(op(&mut h, BINOP_SUB, a, b)).contains("unsupported"));
    assert!(msg(op(&mut h, 99, i(1), i(1))).contains("unknown operator"));
    // unary
    assert_eq!(h.unop(UNOP_NEG, i(5)).unwrap(), i(-5));
    assert_eq!(h.unop(UNOP_NEG, box_f64(0.0)).unwrap(), box_f64(-0.0));
    assert_eq!(h.unop(UNOP_POS, TRUE).unwrap(), i(1));
    assert_eq!(h.unop(UNOP_NOT, i(0)).unwrap(), TRUE);
    assert_eq!(h.unop(UNOP_NOT, a).unwrap(), FALSE);
    assert!(msg(h.unop(UNOP_NEG, a)).contains("unsupported"));
    // NaN results are canonical
    let nan = op(&mut h, BINOP_SUB, box_f64(f64::INFINITY), box_f64(f64::INFINITY)).unwrap();
    assert_eq!(nan, CANON_NAN);
}

#[test]
fn bitwise_operators_and_errors() {
    let mut h = heap();
    let max = h.box_i64(i64::MAX).unwrap();
    let min = h.box_i64(i64::MIN).unwrap();
    assert_eq!(h.binop(BINOP_BIT_AND, i(0b1100), i(0b1010)).unwrap(), i(0b1000));
    assert_eq!(h.binop(BINOP_BIT_OR, i(0b1100), i(0b1010)).unwrap(), i(0b1110));
    assert_eq!(h.binop(BINOP_BIT_XOR, i(0b1100), i(0b1010)).unwrap(), i(0b0110));
    let shl63 = h.binop(BINOP_SHL, i(1), i(63)).unwrap();
    assert_eq!(h.unbox_i64(shl63).unwrap(), i64::MIN);
    assert_eq!(h.binop(BINOP_SHR, i(-8), i(1)).unwrap(), i(-4));
    assert_eq!(h.binop(BINOP_SHR, min, i(63)).unwrap(), i(-1));
    assert_eq!(h.unop(UNOP_BIT_NOT, i(0)).unwrap(), i(-1));
    assert_eq!(h.unop(UNOP_BIT_NOT, i(-1)).unwrap(), i(0));
    let not_max = h.unop(UNOP_BIT_NOT, max).unwrap();
    assert_eq!(h.unbox_i64(not_max).unwrap(), i64::MIN);
    let not_min = h.unop(UNOP_BIT_NOT, min).unwrap();
    assert_eq!(h.unbox_i64(not_min).unwrap(), i64::MAX);
    assert_eq!(h.binop(BINOP_BIT_AND, max, min).unwrap(), i(0));
    assert_eq!(h.binop(BINOP_BIT_OR, max, min).unwrap(), i(-1));
    // Shift count out of range traps.
    for bad in [i(-1), i(64), max, min] {
        assert!(msg(h.binop(BINOP_SHL, i(1), bad)).contains("shift count out of range"));
        assert!(msg(h.binop(BINOP_SHR, i(1), bad)).contains("shift count out of range"));
    }
    // Bools and floats are rejected (unlike arithmetic on Any).
    for o in [BINOP_BIT_AND, BINOP_BIT_OR, BINOP_BIT_XOR, BINOP_SHL, BINOP_SHR] {
        assert!(msg(h.binop(o, TRUE, i(1))).contains("bool"));
        assert!(msg(h.binop(o, i(1), FALSE)).contains("bool"));
        assert!(msg(h.binop(o, box_f64(1.0), i(1))).contains("only int"));
    }
    assert!(msg(h.unop(UNOP_BIT_NOT, TRUE)).contains("bool"));
    assert!(msg(h.unop(UNOP_BIT_NOT, box_f64(1.0))).contains("only int"));
}

#[test]
fn sequence_operators() {
    let mut h = heap();
    let (a, b) = (s(&mut h, "ab"), s(&mut h, "cd"));
    let ab = h.binop(BINOP_ADD, a, b).unwrap();
    assert_eq!(h.str_of(ab).unwrap(), "abcd");
    let r = h.binop(BINOP_MUL, a, i(3)).unwrap();
    assert_eq!(h.str_of(r).unwrap(), "ababab");
    let r = h.binop(BINOP_MUL, i(2), a).unwrap();
    assert_eq!(h.str_of(r).unwrap(), "abab");
    let r = h.binop(BINOP_MUL, a, i(-1)).unwrap();
    assert_eq!(h.str_of(r).unwrap(), "");
    let (l1, l2) = (h.list_new(0).unwrap(), h.list_new(0).unwrap());
    h.list_push(l1, i(1)).unwrap();
    h.list_push(l2, i(2)).unwrap();
    let l3 = h.binop(BINOP_ADD, l1, l2).unwrap();
    assert_eq!(h.repr(l3), "[1, 2]");
    let l4 = h.binop(BINOP_MUL, l3, i(2)).unwrap();
    assert_eq!(h.repr(l4), "[1, 2, 1, 2]");
    assert!(msg(h.binop(BINOP_ADD, l1, a)).contains("not a str"));
    // in
    assert_eq!(h.binop(BINOP_IN, a, ab).unwrap(), TRUE);
    assert_eq!(h.binop(BINOP_IN, b, a).unwrap(), FALSE);
    assert_eq!(h.binop(BINOP_IN, i(2), l3).unwrap(), TRUE);
    assert_eq!(h.binop(BINOP_IN, i(3), l3).unwrap(), FALSE);
    let d = h.dict_new(0).unwrap();
    h.dict_set(d, a, NULL).unwrap();
    assert_eq!(h.binop(BINOP_IN, a, d).unwrap(), TRUE);
    assert_eq!(h.binop(BINOP_IN, b, d).unwrap(), FALSE);
    assert!(msg(h.binop(BINOP_IN, i(1), i(2))).contains("'in'"));
}

#[test]
fn strings_and_indexing() {
    let mut h = heap();
    let t = s(&mut h, "héllo");
    assert_eq!(h.str_len(t).unwrap(), 5);
    assert_eq!(h.len(t).unwrap(), 5);
    for (a, b, want) in [(1, 3, "él"), (-3, 100, "llo"), (-100, 2, "hé"), (3, 1, ""), (2, 2, "")] {
        let r = h.str_slice(t, a, b).unwrap();
        assert_eq!(h.str_of(r).unwrap(), want, "[{a}:{b}]");
    }
    let c = h.get_item(t, i(1)).unwrap();
    assert_eq!(h.str_of(c).unwrap(), "é");
    let c = h.get_item(t, i(-1)).unwrap();
    assert_eq!(h.str_of(c).unwrap(), "o");
    assert!(msg(h.get_item(t, i(5))).contains("out of range"));
    assert!(msg(h.get_item(t, NULL)).contains("must be an int"));
    let (bytes, full) = h.str_export_bytes(t, 3).unwrap();
    assert_eq!((bytes.as_slice(), full), ("hé".as_bytes().get(..3).unwrap(), 6));
    assert_eq!(h.str_export_bytes(t, -1).unwrap(), (vec![], 6));
    assert_eq!(h.str_export_bytes(t, i64::MAX).unwrap().0.len(), 6);
    assert!(msg(h.str_of(i(1))).contains("not a str"));
    // lists
    let l = h.list_new(-5).unwrap();
    for k in 0..5 {
        h.list_push(l, i(k * 10)).unwrap();
    }
    assert_eq!(h.get_item(l, i(-1)).unwrap(), i(40));
    h.set_item(l, i(-5), i(-1)).unwrap();
    assert_eq!(h.list_get(l, 0).unwrap(), i(-1));
    assert_eq!(h.list_remove(l, 1).unwrap(), i(10));
    assert_eq!(h.list_pop(l).unwrap(), i(40));
    assert_eq!(h.list_len(l).unwrap(), 3);
    assert!(msg(h.list_get(l, 3)).contains("out of range"));
    assert!(msg(h.list_get(l, i64::MIN)).contains("out of range"));
    assert!(msg(h.list_set(l, -4, NULL)).contains("out of range"));
    assert!(msg(h.list_remove(l, 99)).contains("out of range"));
    let empty = h.list_new(0).unwrap();
    assert!(msg(h.list_pop(empty)).contains("empty"));
    assert!(msg(h.list_len(t)).contains("not a list"));
    assert_eq!(h.iter_len(l).unwrap(), 3);
    assert_eq!(h.iter_at(l, 2).unwrap(), i(30));
    let d = h.dict_new(0).unwrap();
    h.dict_set(d, t, i(1)).unwrap();
    assert_eq!(h.iter_at(d, 0).unwrap(), t);
    assert!(msg(h.iter_at(d, 1)).contains("out of range"));
}

#[test]
fn scalars_truthiness_and_type_codes() {
    let mut h = heap();
    let big = h.box_i64(1 << 50).unwrap();
    let st = s(&mut h, "");
    let l = h.list_new(0).unwrap();
    let ent = h.box_entity(7).unwrap();
    let cases: [(u64, i32, bool); 10] = [
        (NULL, T_NULL, false),
        (TRUE, T_BOOL, true),
        (i(0), T_INT, false),
        (big, T_INT, true),
        (box_f64(0.0), T_FLOAT, false),
        (st, T_STR, false),
        (l, T_LIST, false),
        (ent, T_ENTITY, true),
        (box_sym(3), T_SYMBOL, true),
        (box_func(1, 2), T_FUNC, true),
    ];
    for (v, t, truth) in cases {
        assert_eq!(h.type_of(v).unwrap(), t, "{v:#x}");
        assert_eq!(h.truthy(v).unwrap(), truth, "{v:#x}");
    }
    assert!(msg(h.type_of(0xFFFD_0000_0000_0001)).contains("reserved"));
    assert_eq!(h.to_f64(i(3)).unwrap(), 3.0);
    assert_eq!(h.to_f64(box_f64(2.5)).unwrap(), 2.5);
    assert!(msg(h.to_f64(st)).contains("expected float, got str"));
    assert!(msg(h.unbox_i64(box_f64(1.0))).contains("expected int, got float"));
    assert!(msg(h.unbox_i64(st)).contains("expected int, got str"));
    assert_eq!(h.unbox_i64(TRUE).unwrap(), 1);
}

#[test]
fn output_is_capped() {
    let mut h = heap();
    let t = s(&mut h, "hello");
    h.print(t).unwrap();
    h.print(i(42)).unwrap();
    assert_eq!(h.take_output(), "hello\n42\n");
    let line = "x".repeat(1000);
    for _ in 0..100 {
        h.write_output(&line);
    }
    let out = h.take_output();
    assert!(out.len() <= OUTPUT_CAP + OUTPUT_TRUNCATED.len());
    assert!(out.ends_with("[output truncated]\n"));
    assert!(!h.has_output());
    h.write_output("again");
    assert_eq!(h.take_output(), "again", "taking the output re-arms the cap");
}

#[test]
fn charges_scale_with_the_work() {
    let mut h = heap();
    let big = "z".repeat(64 * 1000);
    let a = h.alloc_str(&big).unwrap();
    assert!(h.take_charge() >= 1000);
    assert_eq!(h.take_charge(), 0);
    h.str_len(a).unwrap();
    assert!(h.take_charge() >= 1000);
}

#[test]
fn dict_removal_reindexes() {
    let mut h = heap();
    let d = h.dict_new(0).unwrap();
    for k in 0..50 {
        h.dict_set(d, i(k), i(k * 2)).unwrap();
    }
    for k in (0..50).step_by(3) {
        assert!(h.dict_remove(d, i(k)).unwrap());
    }
    for k in 0..50 {
        let want = if k % 3 == 0 { None } else { Some(i(k * 2)) };
        assert_eq!(h.dict_get(d, i(k), NULL).unwrap(), want.unwrap_or(NULL), "key {k}");
    }
    assert_eq!(h.dict_len(d).unwrap(), 33);
    // size accounting returns to the base after everything is removed
    for k in 0..50 {
        let _ = h.dict_remove(d, i(k));
    }
    assert_eq!(h.stats().bytes, 2 * OBJ_BASE);
}

#[test]
fn int_and_float_conversions() {
    let mut h = heap();
    let t = s(&mut h, " 12 ");
    let r = h.convert_int(t).unwrap();
    assert_eq!(h.unbox_i64(r).unwrap(), 12);
    let t = s(&mut h, "-9223372036854775808");
    let r = h.convert_int(t).unwrap();
    assert_eq!(h.unbox_i64(r).unwrap(), i64::MIN);
    assert_eq!(h.convert_int(box_f64(-2.9)).map(|r| h.unbox_i64(r).unwrap()).unwrap(), -2);
    assert_eq!(h.convert_int(TRUE).map(|r| h.unbox_i64(r).unwrap()).unwrap(), 1);
    assert_eq!(h.convert_int(i(5)).unwrap(), i(5));
    let bad = s(&mut h, "twelve");
    assert!(msg(h.convert_int(bad)).contains("cannot convert \"twelve\" to int"));
    let big = s(&mut h, "9223372036854775808");
    assert!(msg(h.convert_int(big)).contains("cannot convert"));
    assert!(msg(h.convert_int(box_f64(f64::NAN))).contains("cannot convert nan"));
    assert!(msg(h.convert_int(box_f64(1e300))).contains("out of range"));
    assert!(msg(h.convert_int(NULL)).contains("got null"));
    let l = h.list_new(0).unwrap();
    assert!(msg(h.convert_int(l)).contains("got list"));
    let t = s(&mut h, "2.5");
    assert_eq!(decode(h.convert_float(t).unwrap()), Value::F64(2.5));
    assert_eq!(decode(h.convert_float(i(3)).unwrap()), Value::F64(3.0));
    assert_eq!(decode(h.convert_float(TRUE).unwrap()), Value::F64(1.0));
    let bad = s(&mut h, "2,5");
    assert!(msg(h.convert_float(bad)).contains("cannot convert \"2,5\" to float"));
    assert!(msg(h.convert_float(NULL)).contains("got null"));
    // long strings are clipped in the message
    let long = s(&mut h, &"x".repeat(100));
    let m = msg(h.convert_int(long));
    assert!(m.contains("...") && m.len() < 120, "{m}");
}

#[test]
fn list_copy_remove_value_and_dict_keys() {
    let mut h = heap();
    let l = h.list_new(0).unwrap();
    for x in [5, 6, 5, 7] {
        h.list_push(l, i(x)).unwrap();
    }
    let c = h.list_copy(l).unwrap();
    assert_ne!(c, l);
    h.list_remove_value(l, i(5)).unwrap();
    assert_eq!(h.repr(l), "[6, 5, 7]");
    assert_eq!(h.repr(c), "[5, 6, 5, 7]", "the copy is independent");
    let st = s(&mut h, "k");
    let ls = h.list_new(0).unwrap();
    h.list_push(ls, st).unwrap();
    let again = s(&mut h, "k");
    h.list_remove_value(ls, again).unwrap();
    assert_eq!(h.list_len(ls).unwrap(), 0, "removal is by equality, not identity");
    assert!(msg(h.list_remove_value(ls, i(1))).contains("not in the list"));
    assert!(msg(h.list_copy(i(1))).contains("not a list"));
    let d = h.dict_new(0).unwrap();
    for (k, v) in [("b", 1), ("a", 2), ("c", 3)] {
        let k = s(&mut h, k);
        h.dict_set(d, k, i(v)).unwrap();
    }
    let ks = h.dict_keys(d).unwrap();
    assert_eq!(h.repr(ks), "['b', 'a', 'c']");
    assert_eq!(h.dict_len(d).unwrap(), 3);
    assert!(msg(h.dict_keys(l)).contains("not a dict"));
}

#[test]
fn heap_generation_retirement() {
    let mut h = heap();
    // Retire two slots while keeping a third live object alive across the sweep.
    let a = s(&mut h, "retire-a");
    let b = s(&mut h, "retire-b");
    let live = s(&mut h, "stay-live");
    let Value::Obj { slot: sa, .. } = decode(a) else { panic!() };
    let Value::Obj { slot: sb, .. } = decode(b) else { panic!() };
    let Value::Obj { slot: sl, .. } = decode(live) else { panic!() };
    h.slots[sa as usize].gen_ = MAX_GEN;
    h.slots[sb as usize].gen_ = MAX_GEN;
    let old_a = box_obj(sa, MAX_GEN);
    let old_b = box_obj(sb, MAX_GEN);
    let weak_a = h.weak_of(old_a).unwrap();
    assert_eq!(h.collect([live]), 2);
    assert_eq!(h.stats().retired_slots, 2);
    assert_eq!(h.stats().live_objects, 1);
    assert_eq!(h.str_of(live).unwrap(), "stay-live");
    assert!(msg(h.str_of(old_a)).contains("stale"));
    assert!(msg(h.str_of(old_b)).contains("stale"));
    assert_eq!(h.type_of(weak_a).unwrap(), T_NULL);
    // New allocations never reuse either retired slot or touch the live slot.
    let mut seen = Vec::new();
    for _ in 0..16 {
        let v = s(&mut h, "fresh");
        let Value::Obj { slot, gen_ } = decode(v) else { panic!() };
        assert_ne!(slot, sa);
        assert_ne!(slot, sb);
        assert_ne!(slot, sl);
        assert_eq!(gen_, 1);
        seen.push(v);
    }
    // Collecting those normal slots bumps their generation instead of retiring them.
    assert_eq!(h.collect([live]), 16);
    assert_eq!(h.stats().retired_slots, 2);
    for v in seen {
        assert!(msg(h.str_of(v)).contains("stale"));
    }
    assert!(msg(h.str_of(box_obj(sa, 0))).contains("stale"));
    assert!(msg(h.str_of(box_obj(sa, 1))).contains("stale"));
    assert!(msg(h.str_of(box_obj(sb, 0))).contains("stale"));
    assert!(msg(h.str_of(box_obj(sb, 1))).contains("stale"));
}

#[test]
fn value_marshal_preserves_high_bit_component_id() {
    use buke::metadata::{LayoutId, RuntimeMeta, ValueLayout};
    use efevm::{FieldDesc, Prim, StructDesc};

    let high_id: u32 = 0x8000_1234;
    let mut desc = StructDesc::new("HighIdComp", 4, 4).field(FieldDesc::new("x", 0, Prim::F32, 1));
    desc.component = Some(high_id);
    let meta = RuntimeMeta { layouts: vec![ValueLayout::from_struct_desc(&desc)], ..RuntimeMeta::default() };

    let mut h = BukeHeap::new(BukeQuota::default());
    let val = h.value_box(LayoutId(0), &2.5f64.to_le_bytes(), Some(&meta)).unwrap();
    let (cid_i32, bytes) = h.value_marshal_bytes(val, 64, Some(&meta)).unwrap();
    assert_eq!(cid_i32.cast_unsigned(), high_id);
    assert_eq!(bytes, 2.5f32.to_le_bytes());
}
