# efe-native

Author SDK for efeengine native mods (ABI v1, package D1). Provides the Rust SDK (`src/lib.rs`, `src/state.rs`) and the header-only C/C++ SDK (`include/efe_native.h`).

## At a glance
| | |
|---|---|
| Path | `crates/efe-native` |
| Kind | library (`efe-native`, `edition = "2024"`) plus C/C++ header (`include/efe_native.h`) |
| Depends on (workspace) | `efe-native-abi`, `efe-native-macros` |
| Key external deps | none (`std` only) |
| Used by | external native mod crates in Rust, and C/C++ mods via `include/efe_native.h` |
| Targets | native and `wasm32-unknown-unknown` (compiles cleanly; standalone `cdylib` links with zero imports, default `wasm32` uses `panic = "abort"`, see `docs/NATIVE_MODS.md`) |
| Tests | `tests/native_sdk.rs` (4 tests: Rust lifecycle/writebacks/padding/panic/trap/bad inputs, cross-language byte-identical descriptors for Rust + C11 + C++17 + JSON + C++ exception guard, C header metadata rejections, 9 macro compile-fail rejections via `rustc`) |

## Layout
```text
crates/efe-native/
├── Cargo.toml             package efe-native 0.9.0 (edition 2024)
├── structure.md
├── include/
│   └── efe_native.h       header-only C/C++ SDK (ABI v1 structs + layout asserts, EFE_NATIVE_FIELD, validated encoder, reader/writer, FNV-1a, handle table with poison)
├── src/
│   ├── lib.rs             re-exports abi + macros, Entity, FieldMeta, NativeStruct, trap, __private ABI wrappers (validates bool fields in structs; copies non-padding fields only)
│   └── state.rs           StateTable<T> generation-tagged u64 handle table with remove-before-drop and poison-on-panic
└── tests/
    ├── native_sdk.rs      integration tests across Rust, C11, C++17, and rustc compile-fail cases
    └── fixtures/
        ├── sample.c       C11 fixture implementing the shared test schema
        ├── sample.cpp     C++17 fixture with exception-guard test
        └── harness.c      tiny POSIX dlopen driver used only by tests (no workspace loader dep)
```
