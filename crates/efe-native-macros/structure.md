# efe-native-macros

Procedural macros for `efe-native` (package D1): `#[derive(NativeStruct)]`, `#[export]`, and `module!`. Zero linker-section tricks and zero global constructors, so exported native mods behave uniformly on Linux, macOS, Windows, and `wasm32-unknown-unknown`.

## At a glance
| | |
|---|---|
| Path | `crates/efe-native-macros` |
| Kind | proc-macro (`efe-native-macros`, `edition = "2024"`) |
| Depends on (workspace) | none |
| Key external deps | `proc-macro2` 1.0.107, `syn` 3.0.10 (`full`), `quote` 1.0.47 |
| Used by | `efe-native` |
| Targets | host proc-macro (expands into code targeting native and `wasm32-unknown-unknown`) |

## Layout
```text
crates/efe-native-macros/
├── Cargo.toml             package efe-native-macros 0.1.0 (edition 2024)
├── structure.md
└── src/
    ├── lib.rs             entry points for NativeStruct derive, #[export], and module!
    ├── native_struct.rs   #[repr(C)] checks (rejects packed), raw-ident unwrapping, FieldMeta + const layout hash, size/align/offset asserts
    ├── export.rs          signature validation, raw-ident unwrapping, doc extraction, safe wire decode/writeback shim
    └── module.rs          efe_native_descriptor() and the four ABI v1 C exports with OnceLock state table
```
