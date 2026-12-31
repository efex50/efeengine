//! ABI v1 layout, wire encoding, descriptor JSON, hashing, and security validation tests.

use core::mem::{align_of, offset_of, size_of};

use efe_native_abi::descriptor::{
    AbiExports, DescriptorError, HashAlgorithm, LibraryLocation, NativeDescriptor, PlatformEntry, PlatformExport, format_hex_u64,
    is_valid_blake3_hex, validate_embedded_path, validate_external_file, validate_mod_id, validate_semver, validate_target,
};
use efe_native_abi::types::{
    ApiType, FieldDesc, FunctionDesc, LayoutDesc, ParamDesc, Prim, compute_layout_hash, compute_layout_hash_const, compute_signature_hash,
    fnv1a64, is_ident,
};
use efe_native_abi::wire::{
    CallOutput, CallValue, WireError, Writeback, decode_call_input, decode_call_output, decode_descriptor, encode_call_input,
    encode_call_output, encode_descriptor,
};
use efe_native_abi::{
    ABI_VERSION, DESCRIPTOR_MAGIC_U32, EXPORT_CALL_V1, EXPORT_CREATE_V1, EXPORT_DESCRIBE_V1, EXPORT_DESTROY_V1, EfeNativeField,
    EfeNativeFn, EfeNativeLayout, EfeNativeModule, EfeNativeParam, FIELD_ENTRY_SIZE, FN_ENTRY_SIZE, LAYOUT_ENTRY_SIZE,
    MAX_CALL_INPUT_BYTES, MAX_CALL_OUTPUT_BYTES, MAX_DESCRIPTOR_BYTES, MAX_DESCRIPTOR_JSON_BYTES, MAX_PARAMS, MODULE_FLAG_STATEFUL,
    MODULE_HEADER_SIZE, PARAM_ENTRY_SIZE, Status,
};

fn sample_blake3() -> String {
    "0123456789abcdef".repeat(4)
}

fn sample_descriptor() -> NativeDescriptor {
    let vec3 = LayoutDesc::new(
        "Vec3",
        12,
        4,
        vec![FieldDesc::new("z", 8, Prim::F32, 1), FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("y", 4, Prim::F32, 1)],
    );
    let mut desc = NativeDescriptor {
        abi: ABI_VERSION,
        id: "fastmath".into(),
        version: "1.2.3".into(),
        flags: MODULE_FLAG_STATEFUL,
        layouts: vec![vec3],
        functions: vec![
            FunctionDesc {
                id: 0,
                name: "dot".into(),
                doc: "Return the dot product.".into(),
                params: vec![ParamDesc::new("a", ApiType::Struct("Vec3".into())), ParamDesc::new("b", ApiType::Struct("Vec3".into()))],
                results: vec![ParamDesc::new("result", ApiType::F32)],
                flags: 0,
                signature_hash: 0,
            },
            FunctionDesc {
                id: 1,
                name: "tag".into(),
                doc: "Tag a byte buffer.".into(),
                params: vec![ParamDesc::new("label", ApiType::Str), ParamDesc::new("buf", ApiType::Bytes)],
                results: vec![],
                flags: 0,
                signature_hash: 0,
            },
        ],
        platforms: vec![
            PlatformEntry {
                target: "x86_64-unknown-linux-gnu".into(),
                library: LibraryLocation::Embedded { path: "native/x86_64-unknown-linux-gnu/libfastmath.so".into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: sample_blake3(),
                size: Some(4096),
                abi_exports: AbiExports::default(),
                exports: vec![],
            },
            PlatformEntry {
                target: "x86_64-pc-windows-msvc".into(),
                library: LibraryLocation::External { file: "fastmath.dll".into() },
                hash_algorithm: HashAlgorithm::Blake3,
                hash: "fedcba9876543210".repeat(4),
                size: None,
                abi_exports: AbiExports::default(),
                exports: vec![],
            },
        ],
    };
    desc.finalize().unwrap();
    desc
}

#[test]
fn c_struct_layouts_match_wire_spec() {
    assert_eq!(size_of::<EfeNativeModule>(), MODULE_HEADER_SIZE);
    assert_eq!(align_of::<EfeNativeModule>(), 4);
    assert_eq!(offset_of!(EfeNativeModule, magic), 0);
    assert_eq!(offset_of!(EfeNativeModule, abi_version), 4);
    assert_eq!(offset_of!(EfeNativeModule, layouts_offset), 44);

    assert_eq!(size_of::<EfeNativeFn>(), FN_ENTRY_SIZE);
    assert_eq!(align_of::<EfeNativeFn>(), 8);
    assert_eq!(offset_of!(EfeNativeFn, signature_hash), 40);

    assert_eq!(size_of::<EfeNativeParam>(), PARAM_ENTRY_SIZE);
    assert_eq!(align_of::<EfeNativeParam>(), 4);
    assert_eq!(offset_of!(EfeNativeParam, reserved), 20);

    assert_eq!(size_of::<EfeNativeLayout>(), LAYOUT_ENTRY_SIZE);
    assert_eq!(align_of::<EfeNativeLayout>(), 8);
    assert_eq!(offset_of!(EfeNativeLayout, layout_hash), 24);

    assert_eq!(size_of::<EfeNativeField>(), FIELD_ENTRY_SIZE);
    assert_eq!(align_of::<EfeNativeField>(), 4);
    assert_eq!(offset_of!(EfeNativeField, reserved), 20);

    assert_eq!(ABI_VERSION, 1);
    assert_eq!(DESCRIPTOR_MAGIC_U32, 0x4E45_4645);
    assert_eq!(EXPORT_DESCRIBE_V1, "efe_native_describe_v1");
    assert_eq!(EXPORT_CREATE_V1, "efe_native_create_v1");
    assert_eq!(EXPORT_DESTROY_V1, "efe_native_destroy_v1");
    assert_eq!(EXPORT_CALL_V1, "efe_native_call_v1");

    for code in 0..=11u32 {
        let s = Status::from_u32(code).unwrap();
        assert_eq!(s.code(), code);
        assert!(!s.message().is_empty());
    }
    assert_eq!(Status::from_u32(12), None);
}

#[test]
fn types_and_hashes_are_deterministic_and_reject_raw_ptr() {
    assert_eq!(ApiType::parse("ptr"), None);
    assert_eq!(ApiType::parse("&1bad"), None);
    assert_eq!(ApiType::parse("&Vec3"), Some(ApiType::Struct("Vec3".into())));
    assert_eq!(ApiType::Struct("Vec3".into()).spelling(), "&Vec3");
    assert!(ApiType::Entity.is_scalar());
    assert!(!ApiType::Str.is_scalar());
    assert!(!ApiType::Bytes.is_scalar());
    assert!(ApiType::Bytes.supports_writeback());
    assert!(ApiType::Struct("Vec3".into()).supports_writeback());
    assert!(!ApiType::Str.supports_writeback());

    for p in Prim::ALL {
        assert_eq!(Prim::from_tag(p.tag()), Some(p));
        assert_eq!(Prim::parse(p.name()), Some(p));
    }
    assert_eq!(Prim::from_tag(12), None);
    assert!(is_ident("_ok_1"));
    assert!(!is_ident("1bad"));
    assert_eq!(fnv1a64(b"hello"), 0xa430_d846_80aa_bd0b);

    let a = LayoutDesc::new(
        "Vec3",
        12,
        4,
        vec![FieldDesc::new("y", 4, Prim::F32, 1), FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("z", 8, Prim::F32, 1)],
    );
    let b = LayoutDesc::new(
        "Vec3",
        12,
        4,
        vec![FieldDesc::new("x", 0, Prim::F32, 1), FieldDesc::new("y", 4, Prim::F32, 1), FieldDesc::new("z", 8, Prim::F32, 1)],
    );
    assert_eq!(a.layout_hash, b.layout_hash);
    assert_eq!(
        a.layout_hash,
        compute_layout_hash_const(
            "Vec3",
            12,
            4,
            &[("x", 0, Prim::F32.tag(), 1), ("y", 4, Prim::F32.tag(), 1), ("z", 8, Prim::F32.tag(), 1)]
        )
    );

    let mut different = a.clone();
    different.fields[2].ty = Prim::I32;
    assert_ne!(compute_layout_hash(&different), a.layout_hash);

    let f1 = FunctionDesc {
        id: 0,
        name: "dot".into(),
        doc: "Doc A".into(),
        params: vec![ParamDesc::new("a", ApiType::Struct("Vec3".into()))],
        results: vec![ParamDesc::new("result", ApiType::F32)],
        flags: 0,
        signature_hash: 0,
    };
    let mut f2 = f1.clone();
    f2.doc = "Doc B (changed docs do not change signature hash)".into();
    assert_eq!(compute_signature_hash(&f1, core::slice::from_ref(&a)), compute_signature_hash(&f2, &[b]));
    assert_ne!(compute_signature_hash(&f1, &[a]), compute_signature_hash(&f1, &[different]));
    assert_eq!(compute_signature_hash(&f1, &[]), None);
}

#[test]
fn descriptor_wire_roundtrip_and_rejections() {
    let desc = sample_descriptor();
    let bytes = encode_descriptor(&desc).unwrap();
    let decoded = decode_descriptor(&bytes).unwrap();
    assert_eq!(decoded.abi, desc.abi);
    assert_eq!(decoded.id, desc.id);
    assert_eq!(decoded.version, desc.version);
    assert_eq!(decoded.flags, desc.flags);
    assert_eq!(decoded.layouts, desc.layouts);
    assert_eq!(decoded.functions, desc.functions);
    assert!(decoded.platforms.is_empty());

    // Canonical encoding ignores input order of layouts and fields.
    let mut reordered = desc.clone();
    reordered.layouts[0].fields.reverse();
    assert_eq!(encode_descriptor(&reordered).unwrap(), bytes);

    // Version mismatch.
    let mut bad_ver = bytes.clone();
    bad_ver[4..8].copy_from_slice(&2u32.to_le_bytes());
    assert_eq!(decode_descriptor(&bad_ver), Err(WireError::VersionMismatch { found: 2, expected: ABI_VERSION }));

    // Bad magic.
    let mut bad_magic = bytes.clone();
    bad_magic[0..4].copy_from_slice(b"NOPE");
    assert!(matches!(decode_descriptor(&bad_magic), Err(WireError::Malformed(_))));

    // Wrong total size / trailing byte.
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(decode_descriptor(&trailing), Err(WireError::Malformed(_))));

    // Truncated header.
    assert!(matches!(decode_descriptor(&bytes[..12]), Err(WireError::Malformed(_))));

    // Misaligned functions_offset.
    let mut bad_align = bytes.clone();
    bad_align[40..44].copy_from_slice(&49u32.to_le_bytes());
    assert!(matches!(decode_descriptor(&bad_align), Err(WireError::Malformed(_))));

    // Unknown module flag.
    let mut bad_flag = bytes.clone();
    bad_flag[20..24].copy_from_slice(&0x80u32.to_le_bytes());
    assert!(matches!(decode_descriptor(&bad_flag), Err(WireError::Malformed(_))));

    // Oversized buffer.
    let huge = vec![0u8; MAX_DESCRIPTOR_BYTES as usize + 1];
    assert!(matches!(decode_descriptor(&huge), Err(WireError::TooLarge(_))));

    // Non-scalar result rejected.
    let mut bad_ret = sample_descriptor();
    bad_ret.functions[0].results = vec![ParamDesc::new("out", ApiType::Str)];
    assert!(encode_descriptor(&bad_ret).is_err());

    // Blank doc rejected.
    let mut blank_doc = sample_descriptor();
    blank_doc.functions[0].doc = "   \t\n ".into();
    assert!(encode_descriptor(&blank_doc).is_err());
}

#[test]
fn call_input_and_output_wire_roundtrip_and_rejections() {
    let args = vec![
        CallValue::I32(-42),
        CallValue::I64(-9_000_000_000),
        CallValue::F32(1.5),
        CallValue::F64(-2.25),
        CallValue::Bool(true),
        CallValue::Entity(0x1234_5678_9abc_def0),
        CallValue::Str("merhaba dünya".into()),
        CallValue::Bytes(vec![1, 2, 3, 255]),
        CallValue::Struct { layout_hash: 0xdead_beef, bytes: vec![0; 12] },
    ];
    let frame = encode_call_input(&args).unwrap();
    let decoded = decode_call_input(&frame).unwrap();
    assert_eq!(decoded.args, args);

    // Trailing bytes rejected.
    let mut extra = frame.clone();
    extra.push(9);
    assert!(matches!(decode_call_input(&extra), Err(WireError::Malformed(_))));

    // Invalid reserved field rejected.
    let mut bad_res = frame.clone();
    bad_res[4..8].copy_from_slice(&1u32.to_le_bytes());
    assert!(matches!(decode_call_input(&bad_res), Err(WireError::Malformed(_))));

    // Invalid bool byte rejected.
    let mut b_frame = encode_call_input(&[CallValue::Bool(true)]).unwrap();
    b_frame[9] = 2;
    assert!(matches!(decode_call_input(&b_frame), Err(WireError::Malformed(_))));

    // Invalid UTF-8 rejected.
    let mut s_frame = encode_call_input(&[CallValue::Str("ab".into())]).unwrap();
    s_frame[13] = 0xff;
    assert!(matches!(decode_call_input(&s_frame), Err(WireError::Malformed(_))));

    // Too many args and oversized input rejected.
    assert!(matches!(encode_call_input(&vec![CallValue::I32(0); MAX_PARAMS + 1]), Err(WireError::TooLarge(_))));
    assert!(matches!(encode_call_input(&[CallValue::Bytes(vec![0; MAX_CALL_INPUT_BYTES as usize])]), Err(WireError::TooLarge(_))));

    // Call output with result and ascending writebacks.
    let out = CallOutput {
        result: Some(CallValue::Bool(false)),
        writebacks: vec![
            Writeback::Bytes { param_index: 1, bytes: vec![9, 8] },
            Writeback::Struct { param_index: 3, layout_hash: 42, bytes: vec![1, 2, 3, 4] },
        ],
    };
    let out_bytes = encode_call_output(&out).unwrap();
    assert_eq!(decode_call_output(&out_bytes).unwrap(), out);

    // Non-scalar result rejected.
    let bad_out = CallOutput { result: Some(CallValue::Str("no".into())), writebacks: vec![] };
    assert!(encode_call_output(&bad_out).is_err());

    // Unordered/duplicate writeback indices rejected.
    let dup_wb = CallOutput {
        result: None,
        writebacks: vec![Writeback::Bytes { param_index: 2, bytes: vec![] }, Writeback::Bytes { param_index: 2, bytes: vec![] }],
    };
    assert!(encode_call_output(&dup_wb).is_err());
    assert!(matches!(
        encode_call_output(&CallOutput {
            result: None,
            writebacks: vec![Writeback::Bytes { param_index: 0, bytes: vec![0; MAX_CALL_OUTPUT_BYTES as usize] }],
        }),
        Err(WireError::TooLarge(_))
    ));
}

#[test]
fn declarative_json_roundtrip_merge_and_security_rules() {
    let desc = sample_descriptor();
    let json = desc.to_json();
    let parsed = NativeDescriptor::from_json(&json).unwrap();
    assert_eq!(parsed.to_json(), json);
    assert!(is_valid_blake3_hex(&sample_blake3()));
    assert!(!is_valid_blake3_hex(&sample_blake3().to_ascii_uppercase()));

    // schema_eq ignores field order and platforms.
    let mut alt = desc.clone();
    alt.layouts[0].fields.reverse();
    alt.platforms = vec![PlatformEntry {
        target: "aarch64-apple-darwin".into(),
        library: LibraryLocation::Embedded { path: "native/aarch64-apple-darwin/libfastmath.dylib".into() },
        hash_algorithm: HashAlgorithm::Blake3,
        hash: "abcdef0123456789".repeat(4),
        size: Some(2048),
        abi_exports: AbiExports::default(),
        exports: alt
            .functions
            .iter()
            .map(|f| PlatformExport { id: f.id, name: f.name.clone(), signature_hash: f.signature_hash })
            .collect(),
    }];
    assert!(desc.schema_eq(&alt).is_ok());

    let mut merged = desc.clone();
    merged.merge_platforms(&alt).unwrap();
    assert_eq!(merged.platforms.len(), 3);
    assert!(merged.merge_platforms(&alt).is_err());

    // Version mismatch in JSON.
    let wrong_abi = json.replace("\"abi\": 1", "\"abi\": 99");
    assert_eq!(NativeDescriptor::from_json(&wrong_abi), Err(DescriptorError::VersionMismatch { found: 99, expected: ABI_VERSION }));

    // Unknown field, duplicate key, float, negative number, deep nesting, oversized JSON rejected.
    let with_extra = json.replace("\"abi\": 1,", "\"abi\": 1, \"evil\": 1,");
    assert!(NativeDescriptor::from_json(&with_extra).is_err());
    assert!(NativeDescriptor::from_json("{\"abi\": 1, \"abi\": 1}").is_err());
    assert!(NativeDescriptor::from_json("{\"abi\": 1.0}").is_err());
    assert!(NativeDescriptor::from_json("{\"abi\": -1}").is_err());
    let deep = format!("{}{}", "[".repeat(65), "]".repeat(65));
    assert!(NativeDescriptor::from_json(&deep).is_err());
    assert!(NativeDescriptor::from_json(&" ".repeat(MAX_DESCRIPTOR_JSON_BYTES + 1)).is_err());

    // Embedded path and external plain-filename rules.
    assert!(validate_embedded_path("x86_64-unknown-linux-gnu", "native/x86_64-unknown-linux-gnu/libfoo.so").is_ok());
    assert!(validate_embedded_path("x86_64-unknown-linux-gnu", "native/aarch64-apple-darwin/libfoo.so").is_err());
    assert!(validate_embedded_path("x86_64-unknown-linux-gnu", "native/x86_64-unknown-linux-gnu/../libfoo.so").is_err());
    assert!(validate_external_file("libfoo.so").is_ok());
    for bad in ["", ".", "..", "a/b.so", "a\\b.dll", "C:foo.dll", "CON.dll", "nul", "foo.dll.", " foo.so", "foo\u{202e}.so", "a\0b.so"] {
        assert!(validate_external_file(bad).is_err(), "expected rejection for {bad:?}");
    }

    assert!(validate_mod_id("fastmath_1").is_ok());
    assert!(validate_mod_id("engine").is_err());
    assert!(validate_mod_id("BadId").is_err());
    assert!(validate_semver("1.0.0-alpha.1").is_ok());
    assert!(validate_semver("1.0.0+meta").is_err());
    assert!(validate_target("x86_64-unknown-linux-gnu").is_ok());
    assert!(validate_target("justone").is_err());

    // Tampered platform export signature hash rejected.
    let mut bad_export = desc.clone();
    bad_export.platforms[0].exports[0].signature_hash ^= 1;
    let tampered_json = bad_export.to_json();
    assert!(NativeDescriptor::from_json(&tampered_json).is_err());

    // Tampered abi_exports name rejected.
    let bad_abi_exp = json.replace("\"describe\": \"efe_native_describe_v1\"", "\"describe\": \"init\"");
    assert!(NativeDescriptor::from_json(&bad_abi_exp).is_err());

    // Hash hex formatter round-trips 16 lowercase hex chars.
    assert_eq!(format_hex_u64(0x1a), "000000000000001a");
}
