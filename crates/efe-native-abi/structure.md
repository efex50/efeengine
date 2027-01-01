# efe-native-abi

Stable C ABI v1 contract for efeengine native mods (package D1). It is `#![no_std]` (with `alloc`), has zero external dependencies, and forbids `unsafe`. Both the Rust SDK (`efe-native`), the binding/descriptor generators (`efescript`), and later the package format (`efemod`, D2) and host loader (`efe-native-host`, D4) share these exact constants, wire layouts, hashes, and validation rules.

## At a glance
| | |
|---|---|
| Path | `crates/efe-native-abi` |
| Kind | library (`efe-native-abi`, `edition = "2024"`, `#![no_std]`, `#![forbid(unsafe_code)]`) |
| Depends on (workspace) | none |
| Key external deps | none (`core` + `alloc` only) |
| Used by | `efe-native`, `efescript` (native binding and descriptor generators) |
| Targets | native and `wasm32-unknown-unknown` |
| Tests | integration tests in `tests/abi.rs` (5 tests: layout, wire round-trips, call frames, JSON security/path rules, version mismatch, merge) |

## Layout
```text
crates/efe-native-abi/
├── Cargo.toml             package efe-native-abi 0.9.0 (edition 2024); zero deps
├── structure.md
├── src/
│   ├── lib.rs             ABI_VERSION (1), DESCRIPTOR_MAGIC, MAX_* caps (incl. MAX_DESCRIPTOR_JSON_BYTES), Status, EXPORT_*_V1, MODULE_FLAG_*, C header structs + layout asserts
│   ├── types.rs           Prim (12 primitives matching efevm), ApiType, ParamDesc, FieldDesc, LayoutDesc, FunctionDesc, Fnv1a64, compute_layout_hash, compute_signature_hash
│   ├── wire/
│   │   ├── mod.rs         re-exports call/codec/desc
│   │   ├── codec.rs       WireError, checked little-endian Reader/Writer
│   │   ├── desc.rs        canonical encode_descriptor / strict decode_descriptor
│   │   └── call.rs        CallValue, CallInput, Writeback, CallOutput, encode/decode call frames
│   ├── descriptor/
│   │   ├── mod.rs         NativeDescriptor finalize/validate/schema_eq/merge_platforms/to_json/from_json
│   │   ├── model.rs       DescriptorError, HashAlgorithm, LibraryLocation, AbiExports, PlatformEntry, PlatformExport, NativeDescriptor
│   │   ├── json_io.rs     strict bounded JSON parser integration (rejects > MAX_DESCRIPTOR_JSON_BYTES)
│   │   └── validate.rs    validation for mod ids, SemVer, targets, embedded paths, external filenames, hashes, layouts, signatures, platforms
│   └── json.rs            dependency-free bounded JSON parser (max depth 64, rejects duplicate keys and floats) and canonical string quoter
└── tests/
    └── abi.rs             ABI v1 layout, wire, descriptor, security, and error tests
```

## Public API
- **Constants & C structs (`lib.rs`)**: `ABI_VERSION = 1`, `DESCRIPTOR_MAGIC = *b"EFEN"`, `MAX_*` caps (64 KiB binary descriptor, 256 KiB JSON descriptor, 256 functions, 32 params, 256 layouts, 64 fields, 1 MiB input/output), `EXPORT_{DESCRIBE,CREATE,DESTROY,CALL}_V1`, `MODULE_FLAG_STATEFUL`, `Status` (`0..=11`), and pointer-free `#[repr(C)]` structs `EfeNativeModule` (48B), `EfeNativeFn` (48B), `EfeNativeParam` (24B), `EfeNativeLayout` (32B), `EfeNativeField` (24B).
- **Types & hashing (`types.rs`)**: `Prim` (12 primitives matching `efevm`), `ApiType` (`i32`, `i64`, `f32`, `f64`, `bool`, `entity`, `str`, `bytes`, `&Struct`; no `ptr`), `Fnv1a64`, `compute_layout_hash`, `compute_layout_hash_const`, `compute_signature_hash`.
- **Wire encoding (`wire/`)**: canonical little-endian descriptor encoding/decoding and tagged call input/output frames with strictly ascending writeback entries (`bytes` and `&Struct` only; `str` is input-only).
- **Declarative symbol table (`descriptor/`)**: `NativeDescriptor` JSON parser/writer (`*.efnative.json`) supporting `LibraryLocation::Embedded { path: "native/<target>/<file>" }` and `LibraryLocation::External { file: "<plain-name>" }`, versioned `HashAlgorithm::Blake3`, `validate_embedded_path`, `validate_external_file`, `schema_eq` (field-order independent), and `merge_platforms`.
