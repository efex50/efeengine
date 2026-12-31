//! Integration tests for `efe-native`, `efe-native-macros`, and `include/efe_native.h`.
//!
//! Verifies:
//! - Byte-for-byte identical ABI v1 descriptors across Rust, C11, C++17, and declarative JSON.
//! - Explicit create/destroy lifecycle, stateful mutations, and no calls accepted after destroy.
//! - Writebacks for `&mut [u8]` and `&mut Struct`, including deterministic zeroed padding bytes.
//! - Containment of Rust panics, Rust `trap(...)`, and C++ exceptions, plus slot poisoning.
//! - Version mismatch, `BufferTooSmall`, `UnknownFunction`, and malformed input rejections
//!   (including invalid `bool` byte inside a struct payload).
//! - Compile-time rejection of bad signatures in `#[derive(NativeStruct)]` and `#[export]`.
//! - C header validation rejections for duplicate layouts/fields/functions and overlapping fields.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use efe_native::abi::descriptor::NativeDescriptor;
use efe_native::abi::wire::{
    CallOutput, CallValue, Writeback, decode_call_output, decode_descriptor, encode_call_input, encode_descriptor,
};
use efe_native::abi::{ABI_VERSION, Status};
use efe_native::{Entity, NativeStruct, export, module, trap};

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, NativeStruct)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, NativeStruct)]
struct Flagged {
    flag: bool,
    #[efe_native(pad)]
    _pad1: [u8; 3],
    id: u32,
    owner: Entity,
    weights: [f32; 2],
}

struct CounterState {
    count: i32,
    accum: i64,
}

fn init_counter() -> CounterState {
    CounterState { count: 10, accum: 0 }
}

#[export(state, doc = "Return the dot product.")]
fn dot(_state: &CounterState, a: &Vec3, b: &Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

#[export(state_mut, doc = "Add delta to the instance counter.")]
fn add_count(state: &mut CounterState, delta: i32) -> i32 {
    state.count += delta;
    state.count
}

#[export(state_mut, doc = "Toggle flag, scale weights, and xor buf.")]
fn check_flag(_state: &mut CounterState, f: &mut Flagged, tag: &str, buf: &mut [u8]) -> bool {
    f.flag = !f.flag;
    f.id += u32::try_from(tag.len()).unwrap_or(0);
    f.weights[0] *= 2.0;
    f.weights[1] += 1.0;
    for b in buf.iter_mut() {
        *b ^= 0x5a;
    }
    f.flag
}

#[export(state_mut, doc = "Accumulate scaled values into state.")]
fn scale_all(state: &mut CounterState, k: f64, e: Entity, v: i64) {
    state.accum += v + e.to_bits() as i64 + k as i64;
}

#[export(state_mut, doc = "Raise an explicit trap.")]
fn trigger_trap(_state: &mut CounterState) {
    trap("intentional trap");
}

#[export(state_mut, doc = "Trigger a contained panic or exception.")]
fn trigger_panic(_state: &mut CounterState) {
    panic!("intentional panic");
}

module!(
    "fixture",
    "1.0.0",
    state = CounterState,
    init = init_counter,
    exports = [dot, add_count, check_flag, scale_all, trigger_trap, trigger_panic]
);

fn unique_temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("efe_native_sdk_{label}_{}_{id}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn rust_describe_bytes() -> Vec<u8> {
    let mut need: u32 = 0;
    // SAFETY: `written` points to a valid local `u32`; null `out` queries required size.
    let rc = unsafe { efe_native_describe_v1(std::ptr::null_mut(), 0, &mut need) };
    assert_eq!(rc, Status::BufferTooSmall.code());
    assert!(need > 0);
    let mut buf = vec![0u8; need as usize];
    let mut got: u32 = 0;
    // SAFETY: `buf` is writable for `need` bytes and `got` is a valid local `u32`.
    let rc = unsafe { efe_native_describe_v1(buf.as_mut_ptr(), need, &mut got) };
    assert_eq!(rc, Status::Ok.code());
    assert_eq!(got, need);
    buf
}

fn rust_call(handle: u64, fn_id: u32, args: &[CallValue]) -> Result<CallOutput, Status> {
    let input = encode_call_input(args).unwrap();
    let mut out = vec![0u8; 64 * 1024];
    let mut out_len: u32 = 0;
    // SAFETY: `input` is readable for `input.len()` bytes, `out` writable for `out.len()` bytes, `out_len` valid.
    let code = unsafe {
        efe_native_call_v1(
            handle,
            fn_id,
            input.as_ptr(),
            u32::try_from(input.len()).unwrap(),
            out.as_mut_ptr(),
            u32::try_from(out.len()).unwrap(),
            &mut out_len,
        )
    };
    let status = Status::from_u32(code).expect("known status code");
    if status == Status::Ok { Ok(decode_call_output(&out[..out_len as usize]).unwrap()) } else { Err(status) }
}

fn rust_create(version: u32) -> Result<u64, Status> {
    let mut handle: u64 = 12345;
    // SAFETY: `handle` is a valid local `u64`.
    let code = unsafe { efe_native_create_v1(version, &mut handle) };
    let status = Status::from_u32(code).expect("known status code");
    if status == Status::Ok {
        assert_ne!(handle, 0);
        Ok(handle)
    } else {
        assert_eq!(handle, 0);
        Err(status)
    }
}

fn flagged_bytes_with_garbage_pad(flag_byte: u8, id: u32, owner: u64, w0: f32, w1: f32) -> Vec<u8> {
    let mut bytes = vec![0xaau8; 24];
    bytes[0] = flag_byte;
    bytes[4..8].copy_from_slice(&id.to_le_bytes());
    bytes[8..16].copy_from_slice(&owner.to_le_bytes());
    bytes[16..20].copy_from_slice(&w0.to_le_bytes());
    bytes[20..24].copy_from_slice(&w1.to_le_bytes());
    bytes
}

fn vec3_bytes(x: f32, y: f32, z: f32) -> Vec<u8> {
    let mut b = Vec::with_capacity(12);
    b.extend_from_slice(&x.to_le_bytes());
    b.extend_from_slice(&y.to_le_bytes());
    b.extend_from_slice(&z.to_le_bytes());
    b
}

#[test]
fn rust_lifecycle_writebacks_padding_panic_trap_and_bad_inputs() {
    // Version mismatch on create.
    assert_eq!(rust_create(ABI_VERSION + 1), Err(Status::VersionMismatch));
    assert_eq!(rust_create(0), Err(Status::VersionMismatch));

    // Handle 0 is never valid.
    assert_eq!(rust_call(0, 1, &[CallValue::I32(1)]), Err(Status::InvalidState));
    assert_eq!(efe_native_destroy_v1(0), Status::InvalidState.code());

    // Normal stateful lifecycle.
    let h = rust_create(ABI_VERSION).unwrap();
    let dot_out = rust_call(
        h,
        0,
        &[
            CallValue::Struct { layout_hash: Vec3::LAYOUT_HASH, bytes: vec3_bytes(1.0, 2.0, 3.0) },
            CallValue::Struct { layout_hash: Vec3::LAYOUT_HASH, bytes: vec3_bytes(4.0, 5.0, 6.0) },
        ],
    )
    .unwrap();
    assert_eq!(dot_out.result, Some(CallValue::F32(32.0)));
    assert!(dot_out.writebacks.is_empty());

    assert_eq!(rust_call(h, 1, &[CallValue::I32(5)]).unwrap().result, Some(CallValue::I32(15)));
    assert_eq!(rust_call(h, 1, &[CallValue::I32(-3)]).unwrap().result, Some(CallValue::I32(12)));

    // Mutable struct + str + mutable bytes writeback; garbage padding must come back zeroed.
    let in_flagged = flagged_bytes_with_garbage_pad(0, 7, 999, 1.5, 2.0);
    let check_out = rust_call(
        h,
        2,
        &[
            CallValue::Struct { layout_hash: Flagged::LAYOUT_HASH, bytes: in_flagged },
            CallValue::Str("hey".into()),
            CallValue::Bytes(vec![0x00, 0xff, 0x5a]),
        ],
    )
    .unwrap();
    assert_eq!(check_out.result, Some(CallValue::Bool(true)));
    assert_eq!(check_out.writebacks.len(), 2);
    match &check_out.writebacks[0] {
        Writeback::Struct { param_index, layout_hash, bytes } => {
            assert_eq!(*param_index, 0);
            assert_eq!(*layout_hash, Flagged::LAYOUT_HASH);
            assert_eq!(bytes[0], 1);
            assert_eq!(&bytes[1..4], &[0, 0, 0], "padding bytes must be deterministic zeroes");
            assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 10);
            assert_eq!(u64::from_le_bytes(bytes[8..16].try_into().unwrap()), 999);
            assert_eq!(f32::from_le_bytes(bytes[16..20].try_into().unwrap()), 3.0);
            assert_eq!(f32::from_le_bytes(bytes[20..24].try_into().unwrap()), 3.0);
        }
        other => panic!("unexpected writeback: {other:?}"),
    }
    assert_eq!(check_out.writebacks[1], Writeback::Bytes { param_index: 2, bytes: vec![0x5a, 0xa5, 0x00] });

    // Unit return function.
    let unit_out = rust_call(h, 3, &[CallValue::F64(2.5), CallValue::Entity(42), CallValue::I64(100)]).unwrap();
    assert_eq!(unit_out, CallOutput { result: None, writebacks: vec![] });

    // Bad inputs: unknown fn, wrong arity, wrong type, wrong layout hash, wrong size, invalid bool inside struct.
    assert_eq!(rust_call(h, 99, &[]), Err(Status::UnknownFunction));
    assert_eq!(rust_call(h, 1, &[]), Err(Status::BadInput));
    assert_eq!(rust_call(h, 1, &[CallValue::F32(1.0)]), Err(Status::BadInput));
    assert_eq!(
        rust_call(
            h,
            2,
            &[
                CallValue::Struct { layout_hash: Flagged::LAYOUT_HASH ^ 1, bytes: vec![0; 24] },
                CallValue::Str("a".into()),
                CallValue::Bytes(vec![]),
            ]
        ),
        Err(Status::BadInput)
    );
    assert_eq!(
        rust_call(
            h,
            2,
            &[
                CallValue::Struct { layout_hash: Flagged::LAYOUT_HASH, bytes: vec![0; 12] },
                CallValue::Str("a".into()),
                CallValue::Bytes(vec![]),
            ]
        ),
        Err(Status::BadInput)
    );
    assert_eq!(
        rust_call(
            h,
            2,
            &[
                CallValue::Struct { layout_hash: Flagged::LAYOUT_HASH, bytes: flagged_bytes_with_garbage_pad(2, 1, 1, 1.0, 1.0) },
                CallValue::Str("a".into()),
                CallValue::Bytes(vec![]),
            ]
        ),
        Err(Status::BadInput),
        "invalid bool byte inside struct must be rejected before read_unaligned"
    );

    // State remains healthy after BadInput rejections.
    assert_eq!(rust_call(h, 1, &[CallValue::I32(1)]).unwrap().result, Some(CallValue::I32(13)));

    // BufferTooSmall reports exact output size.
    let small_in = encode_call_input(&[CallValue::I32(0)]).unwrap();
    let mut tiny_out = [0u8; 2];
    let mut need: u32 = 0;
    // SAFETY: valid local buffers.
    let rc = unsafe { efe_native_call_v1(h, 1, small_in.as_ptr(), small_in.len() as u32, tiny_out.as_mut_ptr(), 2, &mut need) };
    assert_eq!(rc, Status::BufferTooSmall.code());
    assert_eq!(need, 13); // 8-byte header + 1-byte tag + 4-byte i32

    // Destroy invalidates handle; double destroy and post-destroy calls fail cleanly.
    assert_eq!(efe_native_destroy_v1(h), Status::Ok.code());
    assert_eq!(efe_native_destroy_v1(h), Status::InvalidState.code());
    assert_eq!(rust_call(h, 1, &[CallValue::I32(1)]), Err(Status::InvalidState));

    // Trap is caught as Status::Trap and poisons the slot.
    let h_trap = rust_create(ABI_VERSION).unwrap();
    assert_eq!(rust_call(h_trap, 4, &[]), Err(Status::Trap));
    assert_eq!(rust_call(h_trap, 1, &[CallValue::I32(1)]), Err(Status::InvalidState));
    assert_eq!(efe_native_destroy_v1(h_trap), Status::Ok.code());

    // Panic is caught as Status::Panic and poisons the slot; a fresh instance works.
    let h_panic = rust_create(ABI_VERSION).unwrap();
    assert_eq!(rust_call(h_panic, 5, &[]), Err(Status::Panic));
    assert_eq!(rust_call(h_panic, 1, &[CallValue::I32(1)]), Err(Status::InvalidState));
    assert_eq!(efe_native_destroy_v1(h_panic), Status::Ok.code());

    let h_fresh = rust_create(ABI_VERSION).unwrap();
    assert_eq!(rust_call(h_fresh, 1, &[CallValue::I32(2)]).unwrap().result, Some(CallValue::I32(12)));
    assert_eq!(efe_native_destroy_v1(h_fresh), Status::Ok.code());
}

#[cfg(unix)]
#[test]
fn rust_c_cpp_and_json_descriptors_match_byte_for_byte() {
    let dir = unique_temp_dir("cross_lang");
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");

    let harness_bin = dir.join("harness");
    let c_so = dir.join("libfixture_c.so");
    let cpp_so = dir.join("libfixture_cpp.so");

    let status = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Wpedantic", "-Werror"])
        .arg(fixtures.join("harness.c"))
        .args(["-ldl", "-o"])
        .arg(&harness_bin)
        .status()
        .expect("cc must be installed");
    assert!(status.success(), "failed to compile harness.c");

    let status = Command::new("cc")
        .args(["-std=c11", "-shared", "-fPIC", "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"])
        .arg(&include)
        .arg(fixtures.join("sample.c"))
        .arg("-o")
        .arg(&c_so)
        .status()
        .expect("cc must be installed");
    assert!(status.success(), "failed to compile sample.c");

    let status = Command::new("c++")
        .args(["-std=c++17", "-shared", "-fPIC", "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"])
        .arg(&include)
        .arg(fixtures.join("sample.cpp"))
        .arg("-o")
        .arg(&cpp_so)
        .status()
        .expect("c++ must be installed");
    assert!(status.success(), "failed to compile sample.cpp");

    let rust_bytes = rust_describe_bytes();
    let rust_desc = efe_native_descriptor().unwrap();
    let json_roundtrip = NativeDescriptor::from_json(&rust_desc.to_json()).unwrap();
    let json_bytes = encode_descriptor(&json_roundtrip).unwrap();
    assert_eq!(rust_bytes, json_bytes, "Rust binary descriptor must match JSON round-trip bytes");

    let c_desc_path = dir.join("c.desc");
    let cpp_desc_path = dir.join("cpp.desc");
    assert!(
        Command::new(&harness_bin).args([c_so.to_str().unwrap(), "describe", c_desc_path.to_str().unwrap()]).status().unwrap().success()
    );
    assert!(
        Command::new(&harness_bin)
            .args([cpp_so.to_str().unwrap(), "describe", cpp_desc_path.to_str().unwrap()])
            .status()
            .unwrap()
            .success()
    );

    let c_bytes = std::fs::read(&c_desc_path).unwrap();
    let cpp_bytes = std::fs::read(&cpp_desc_path).unwrap();
    assert_eq!(c_bytes, rust_bytes, "C11 descriptor bytes must equal Rust descriptor bytes");
    assert_eq!(cpp_bytes, rust_bytes, "C++17 descriptor bytes must equal Rust descriptor bytes");
    assert_eq!(decode_descriptor(&c_bytes).unwrap(), decode_descriptor(&rust_bytes).unwrap());

    // Invoke C11 dot product, check_flag writebacks, version mismatch, and C++ exception containment.
    let dot_in = dir.join("dot.in");
    let dot_out = dir.join("dot.out");
    std::fs::write(
        &dot_in,
        encode_call_input(&[
            CallValue::Struct { layout_hash: Vec3::LAYOUT_HASH, bytes: vec3_bytes(1.0, 2.0, 3.0) },
            CallValue::Struct { layout_hash: Vec3::LAYOUT_HASH, bytes: vec3_bytes(4.0, 5.0, 6.0) },
        ])
        .unwrap(),
    )
    .unwrap();
    let out = Command::new(&harness_bin)
        .args([c_so.to_str().unwrap(), "call", "1", "0", dot_in.to_str().unwrap(), dot_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("call_rc=0") && stdout.contains("destroy1=0") && stdout.contains("destroy2=7"), "{stdout}");
    assert_eq!(decode_call_output(&std::fs::read(&dot_out).unwrap()).unwrap().result, Some(CallValue::F32(32.0)));

    // C11 check_flag writeback matches Rust output byte-for-byte.
    let flag_in = dir.join("flag.in");
    let flag_out = dir.join("flag.out");
    let flag_args = [
        CallValue::Struct { layout_hash: Flagged::LAYOUT_HASH, bytes: flagged_bytes_with_garbage_pad(0, 7, 999, 1.5, 2.0) },
        CallValue::Str("hey".into()),
        CallValue::Bytes(vec![0x00, 0xff, 0x5a]),
    ];
    std::fs::write(&flag_in, encode_call_input(&flag_args).unwrap()).unwrap();
    let out = Command::new(&harness_bin)
        .args([c_so.to_str().unwrap(), "call", "1", "2", flag_in.to_str().unwrap(), flag_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(out.status.success());
    let c_flag_out = decode_call_output(&std::fs::read(&flag_out).unwrap()).unwrap();
    let h = rust_create(ABI_VERSION).unwrap();
    let r_flag_out = rust_call(h, 2, &flag_args).unwrap();
    assert_eq!(efe_native_destroy_v1(h), Status::Ok.code());
    assert_eq!(c_flag_out, r_flag_out);

    // Version mismatch on C library.
    let ver_out = Command::new(&harness_bin)
        .args([c_so.to_str().unwrap(), "call", "9", "0", dot_in.to_str().unwrap(), dot_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(ver_out.status.success());
    assert!(String::from_utf8_lossy(&ver_out.stdout).contains("create_rc=6"));

    // C++ exception is caught as Status::Panic (5) and poisons the handle so the follow-up call returns InvalidState (7).
    let empty_in = dir.join("empty.in");
    std::fs::write(&empty_in, encode_call_input(&[]).unwrap()).unwrap();
    let cpp_exc = Command::new(&harness_bin)
        .args([cpp_so.to_str().unwrap(), "call", "1", "5", empty_in.to_str().unwrap(), dot_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(cpp_exc.status.success());
    let cpp_stdout = String::from_utf8_lossy(&cpp_exc.stdout);
    assert!(cpp_stdout.contains("call_rc=5") && cpp_stdout.contains("after_rc=7") && cpp_stdout.contains("destroy1=0"), "{cpp_stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn c_header_rejects_bad_descriptor_metadata() {
    let dir = unique_temp_dir("c_bad_meta");
    let include = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    let src = dir.join("bad_meta.c");
    let bin = dir.join("bad_meta");
    std::fs::write(
        &src,
        r#"
#define EFE_NATIVE_IMPLEMENTATION
#include "efe_native.h"
#include <assert.h>

int main(void) {
    uint8_t buf[4096];
    uint32_t written = 0;

    /* Duplicate layout names */
    const EfeNativeLayoutMeta dup_lays[2] = { { "A", 4u, 4u, NULL, 0u }, { "A", 4u, 4u, NULL, 0u } };
    const EfeNativeModuleMeta m_dup_lay = { "m", "1.0.0", 0u, dup_lays, 2u, NULL, 0u };
    assert(efe_native_encode_descriptor(&m_dup_lay, buf, sizeof(buf), &written) == EFE_NATIVE_STATUS_INVALID_ARG);

    /* Overlapping fields */
    const EfeNativeFieldMeta ov_fields[2] = {
        { "a", 0u, EFE_NATIVE_PRIM_U32, 1u },
        { "b", 2u, EFE_NATIVE_PRIM_U16, 1u },
    };
    const EfeNativeLayoutMeta ov_lay = { "Ov", 8u, 4u, ov_fields, 2u };
    const EfeNativeModuleMeta m_ov = { "m", "1.0.0", 0u, &ov_lay, 1u, NULL, 0u };
    assert(efe_native_encode_descriptor(&m_ov, buf, sizeof(buf), &written) == EFE_NATIVE_STATUS_INVALID_ARG);

    /* Field extending past struct size */
    const EfeNativeFieldMeta past_field = { "a", 4u, EFE_NATIVE_PRIM_U64, 1u };
    const EfeNativeLayoutMeta past_lay = { "P", 8u, 8u, &past_field, 1u };
    const EfeNativeModuleMeta m_past = { "m", "1.0.0", 0u, &past_lay, 1u, NULL, 0u };
    assert(efe_native_encode_descriptor(&m_past, buf, sizeof(buf), &written) == EFE_NATIVE_STATUS_INVALID_ARG);

    /* Whitespace-only doc */
    const EfeNativeFnMeta ws_fn = { 0u, "f", "  \t\n ", NULL, 0u, NULL, 0u, 0u };
    const EfeNativeModuleMeta m_ws = { "m", "1.0.0", 0u, NULL, 0u, &ws_fn, 1u };
    assert(efe_native_encode_descriptor(&m_ws, buf, sizeof(buf), &written) == EFE_NATIVE_STATUS_INVALID_ARG);

    /* Duplicate function names */
    const EfeNativeFnMeta dup_fns[2] = {
        { 0u, "f", "doc", NULL, 0u, NULL, 0u, 0u },
        { 1u, "f", "doc", NULL, 0u, NULL, 0u, 0u },
    };
    const EfeNativeModuleMeta m_dup_fn = { "m", "1.0.0", 0u, NULL, 0u, dup_fns, 2u };
    assert(efe_native_encode_descriptor(&m_dup_fn, buf, sizeof(buf), &written) == EFE_NATIVE_STATUS_INVALID_ARG);

    /* Oversized field_count in layout_hash returns 0 safely */
    const EfeNativeLayoutMeta huge = { "H", 4u, 4u, NULL, EFE_NATIVE_MAX_FIELDS + 1u };
    assert(efe_native_layout_hash(&huge) == 0u);
    return 0;
}
"#,
    )
    .unwrap();

    let st = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Wpedantic", "-Werror", "-I"])
        .arg(&include)
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .status()
        .unwrap();
    assert!(st.success());
    assert!(Command::new(&bin).status().unwrap().success());
    let _ = std::fs::remove_dir_all(&dir);
}

fn collect_newest_artifact(root: &Path, prefix: &str, ext: &str, best: &mut Option<(std::time::SystemTime, PathBuf)>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_newest_artifact(&path, prefix, ext, best);
            continue;
        }
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if name_s.starts_with(prefix) && name_s.ends_with(ext) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(mtime) = meta.modified() else {
                continue;
            };
            if best.as_ref().is_none_or(|(t, _)| mtime > *t) {
                *best = Some((mtime, path));
            }
        }
    }
}

fn find_newest_artifact(root: &Path, prefix: &str, ext: &str) -> PathBuf {
    let mut best = None;
    collect_newest_artifact(root, prefix, ext, &mut best);
    best.unwrap_or_else(|| panic!("could not find {prefix}*{ext} under {}", root.display())).1
}

#[test]
fn macros_refuse_bad_signatures_at_compile_time() {
    let exe = std::env::current_exe().unwrap();
    let search_root =
        exe.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build" || n == "deps")).unwrap_or_else(|| exe.parent().unwrap());
    let efe_native_rlib = find_newest_artifact(search_root, "libefe_native-", ".rlib");
    let efe_native_abi_rlib = find_newest_artifact(search_root, "libefe_native_abi-", ".rlib");
    let efe_native_macros_so = find_newest_artifact(search_root, "libefe_native_macros-", ".so");
    let dir = unique_temp_dir("compile_fail");

    let cases = [
        ("raw_ptr", "#[efe_native::export(doc = \"bad\")] fn f(p: *const u8) { let _ = p; }", "unsupported exported parameter type"),
        ("mut_str", "#[efe_native::export(doc = \"bad\")] fn f(s: &mut str) { let _ = s; }", "`&mut str` is not supported"),
        (
            "string_ret",
            "#[efe_native::export(doc = \"bad\")] fn f() -> String { String::new() }",
            "return type must be `()` or a single scalar",
        ),
        ("blank_doc", "#[efe_native::export(doc = \"  \")] fn f() {}", "requires a non-blank `doc"),
        ("unsafe_fn", "#[efe_native::export(doc = \"bad\")] unsafe fn f() {}", "cannot be `unsafe`"),
        (
            "packed_struct",
            "#[repr(C, packed)] #[derive(Clone, Copy, efe_native::NativeStruct)] struct Bad { a: u8, b: u32 }",
            "does not support `packed`",
        ),
        ("no_repr_c", "#[derive(Clone, Copy, efe_native::NativeStruct)] struct Bad { a: u32 }", "requires `#[repr(C)]`"),
        ("result_param_collision", "#[efe_native::export(doc = \"bad\")] fn f(result: i32) -> i32 { result }", "cannot be named `result`"),
        ("duplicate_param", "#[efe_native::export(doc = \"bad\")] fn f(a: i32, a: i32) { let _ = a; }", "duplicate parameter name"),
    ];

    for (name, snippet, expected_err) in cases {
        let rs = dir.join(format!("{name}.rs"));
        let out_lib = dir.join(format!("lib{name}.rlib"));
        std::fs::write(&rs, snippet).unwrap();
        let output = Command::new("rustc")
            .args(["--edition", "2024", "--crate-type", "lib"])
            .arg("-L")
            .arg(format!("dependency={}", efe_native_abi_rlib.parent().unwrap().display()))
            .arg("-L")
            .arg(format!("dependency={}", efe_native_macros_so.parent().unwrap().display()))
            .args(["--extern", &format!("efe_native={}", efe_native_rlib.display())])
            .args(["--extern", &format!("efe_native_abi={}", efe_native_abi_rlib.display())])
            .arg(&rs)
            .arg("-o")
            .arg(&out_lib)
            .output()
            .expect("rustc must run");
        assert!(!output.status.success(), "case `{name}` unexpectedly compiled");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(expected_err), "case `{name}` stderr lacked {expected_err:?}:\n{stderr}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
