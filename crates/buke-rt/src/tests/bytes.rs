//! Tests for `bytes` heap operations, quotas, charges, UTF-8 strictness and atomic updates.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::wasm_bindgen_test as test;

use crate::{BukeHeap, BukeQuota};
use buke::abi::{T_BYTES, Value, box_int48, decode};

fn int(v: i64) -> u64 {
    box_int48(v).unwrap()
}

#[test]
fn bytes_alloc_index_write_iter_and_equality() {
    let mut h = BukeHeap::new(BukeQuota::default());
    let b = h.bytes_new(4).unwrap();
    assert_eq!(h.type_of(b).unwrap(), T_BYTES);
    assert_eq!(h.type_name(b), "bytes");
    assert_eq!(h.len(b).unwrap(), 4);
    assert_eq!(h.iter_len(b).unwrap(), 4);
    assert!(h.truthy(b).unwrap());

    let empty = h.bytes_new(0).unwrap();
    assert!(!h.truthy(empty).unwrap());
    assert_eq!(h.len(empty).unwrap(), 0);

    h.set_item(b, int(0), int(b'a' as i64)).unwrap();
    h.set_item(b, int(-1), int(b'z' as i64)).unwrap();
    assert_eq!(decode(h.get_item(b, int(0)).unwrap()), Value::Int(b'a' as i64));
    assert_eq!(decode(h.get_item(b, int(-1)).unwrap()), Value::Int(b'z' as i64));
    assert_eq!(decode(h.iter_at(b, 0).unwrap()), Value::Int(b'a' as i64));
    assert_eq!(decode(h.iter_at(b, 3).unwrap()), Value::Int(b'z' as i64));

    assert!(h.set_item(b, int(0), int(-1)).unwrap_err().to_string().contains("0..=255"));
    assert!(h.set_item(b, int(0), int(256)).unwrap_err().to_string().contains("0..=255"));
    assert!(h.set_item(b, int(4), int(1)).unwrap_err().to_string().contains("out of range"));
    assert!(h.set_item(b, int(-5), int(1)).unwrap_err().to_string().contains("out of range"));
    let s = h.alloc_str("x").unwrap();
    assert!(h.set_item(b, int(0), s).unwrap_err().to_string().contains("int"));
    assert_eq!(h.bytes_of(b).unwrap(), b"a\0\0z");

    let c = h.bytes_import(b"a\0\0z".to_vec()).unwrap();
    let d = h.bytes_import(b"a\0\0y".to_vec()).unwrap();
    assert!(h.eq(b, c).unwrap());
    assert!(!h.eq(b, d).unwrap());
}

#[test]
fn bytes_utf8_roundtrip_and_repr() {
    let mut h = BukeHeap::new(BukeQuota::default());
    let s = h.alloc_str("merhaba 🚀").unwrap();
    let b = h.bytes_from_str(s).unwrap();
    assert_eq!(h.bytes_of(b).unwrap(), "merhaba 🚀".as_bytes());
    let back = h.to_str(b).unwrap();
    assert_eq!(h.str_of(back).unwrap(), "merhaba 🚀");
    assert_eq!(h.text_of(b).unwrap(), "merhaba 🚀");

    let bad = h.bytes_import(vec![0xff, 0xfe, 0x41]).unwrap();
    assert!(h.to_str(bad).unwrap_err().to_string().contains("UTF-8"));
    assert!(h.text_of(bad).unwrap_err().to_string().contains("UTF-8"));
    assert_eq!(h.repr(bad), "b'\\xff\\xfeA'");
}

#[test]
fn bytes_quotas_charges_and_no_partial_writes() {
    let q = BukeQuota { max_heap_bytes: 512, max_objects: 64, max_string_bytes: 256, max_collection_len: 64 };
    let mut h = BukeHeap::new(q);

    assert!(h.bytes_new(-1).unwrap_err().to_string().contains("negative"));
    assert!(h.bytes_new(257).unwrap_err().to_string().contains("too long"));

    let _ = h.take_charge();
    let b = h.bytes_new(192).unwrap();
    assert!(h.take_charge() >= 3);

    // Overflow export returns full length with empty write slice so nothing is partially written.
    let (empty, full) = h.bytes_export_slice(b, 10).unwrap();
    assert!(empty.is_empty());
    assert_eq!(full, 192);
    assert!(h.bytes_export_slice(b, -1).unwrap_err().to_string().contains("negative"));

    let (data, full) = h.bytes_export_slice(b, 192).unwrap();
    assert_eq!(data.len(), 192);
    assert_eq!(full, 192);
    assert!(h.take_charge() >= 3);

    // Quota failure in bytes_update leaves the existing buffer intact.
    h.set_item(b, int(0), int(42)).unwrap();
    assert!(h.bytes_update(b, vec![9u8; 257]).unwrap_err().to_string().contains("too long"));
    assert_eq!(h.bytes_of(b).unwrap().len(), 192);
    assert_eq!(h.bytes_of(b).unwrap()[0], 42);

    // Heap byte cap rejects growth before mutating.
    let _b2 = h.bytes_new(200).unwrap();
    assert!(h.bytes_update(b, vec![7u8; 256]).unwrap_err().to_string().contains("heap limit"));
    assert_eq!(h.bytes_of(b).unwrap().len(), 192);
    assert_eq!(h.bytes_of(b).unwrap()[0], 42);

    // Content equality charges proportional to length.
    let mut h_eq = BukeHeap::new(BukeQuota::default());
    let x = h_eq.bytes_import(vec![1u8; 192]).unwrap();
    let y = h_eq.bytes_import(vec![1u8; 192]).unwrap();
    let _ = h_eq.take_charge();
    assert!(h_eq.eq(x, y).unwrap());
    assert!(h_eq.take_charge() >= 3);

    // Huge repr fails fast at quota limit.
    let mut h2 = BukeHeap::new(BukeQuota { max_string_bytes: 32, ..BukeQuota::default() });
    let esc = h2.bytes_import(vec![0xffu8; 20]).unwrap();
    assert!(h2.repr_limited(esc, 32).unwrap_err().to_string().contains("string too long"));
}
