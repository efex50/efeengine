# efe-native-host

Opt-in in-process loader for explicitly approved format 3 native mods (ABI v1, package D4). It implements `ExternalProviderFactory` from `efeengine-core` without adding any dependency to `crates/core`. Games that do not add `NativeHostPlugin` link no dynamic-loading code, and on `wasm32` this crate compiles empty with zero native dependencies.

## At a glance
| | |
|---|---|
| Path | `crates/efe-native-host` |
| Kind | library (`efe-native-host`, `edition = "2024"`) |
| Depends on (workspace) | `efeengine-core` (default-features off), `efemod`, `efe-native-abi` |
| Key external deps (non-wasm32) | `blake3` 1.8.7, `libloading` 0.8.9 (ISC, already in `Cargo.lock`), `rustix` 1.1 (Unix), `windows-sys` 0.61 (Windows) |
| Used by | desktop games opting in with `NativeHostPlugin` (example: `examples/native_mod`) |
| Targets | Linux (`x86_64`/`aarch64`, gnu/musl), macOS (`x86_64`/`aarch64`), Windows (`x86_64` msvc/gnu, `aarch64` msvc); clear refusal on Android; empty on `wasm32-unknown-unknown` |
| Tests | `cargo test -p efe-native-host`: unit tests in `src/{image,target}.rs`, `tests/native_host.rs` (Rust SDK cdylib, Büke/EFA, interpreter vs JIT parity, reload & refused interface change, constructor marker, `PrivateDir` mode check), `tests/c_mods.rs` (C11 header mod & 12 faulty ABI variants; skips loudly without a C compiler), `tests/image_limits.rs` (count/byte limits & no double mapping), `tests/metadata_and_glue.rs` (request metadata checks, fat Mach-O non-recursion, `engine.native` unload/reload glue) |

## Layout
```text
crates/efe-native-host/
├── Cargo.toml             package efe-native-host 0.9.0 (edition 2024); native-only deps
├── structure.md
├── src/
│   ├── lib.rs             crate docs (libloading justification, uncaught in-process faults), re-exports; empty on wasm32
│   ├── plugin.rs          NativeHostPlugin inserting NativeHost resource + ExternalProviderFactory
│   ├── loader.rs          NativeHost, NativeHostConfig, StagingMode, metadata/hash checks, ExternalProviderFactory impl (including `host_target`)
│   ├── image.rs           process-global pinned ImagePool (no dlclose/FreeLibrary), MappedImageStats, count/byte limits
│   ├── ffi.rs             isolated unsafe ABI v1 symbol lookup/calls, descriptor probe/comparison, NativeProvider + Drop
│   ├── target.rs          HOST_TARGET / host_target (Android refusal), ELF64 / Mach-O / PE DLL header pre-checks
│   └── platform/
│       ├── mod.rs         OpenedLibrary handle, read_external_once, stage_and_open dispatch
│       ├── unix.rs        O_NOFOLLOW external read, owner-only 0o700 dir, 0o500 staged file + re-hash, RTLD_NOW|RTLD_LOCAL
│       ├── linux.rs       sealed memfd (F_SEAL_WRITE|SHRINK|GROW|SEAL) via /proc/self/fd/<fd> with PrivateDir fallback
│       ├── macos.rs       owner-only staging dir + held fd across dlopen (same-UID pathname race documented)
│       └── windows.rs     reparse-safe read/lock, protected owner-only DACL dir, single-link check, LOAD_LIBRARY_SEARCH_SYSTEM32
└── tests/
    ├── support/mod.rs     temp dirs, C/Rust fixture builders, format 3 packer, approval helpers
    ├── native_host.rs     Rust SDK e2e, Büke/EFA, JIT parity, reload, ctor marker, PrivateDir permissions
    ├── c_mods.rs          C11 header mod e2e and 12 faulty ABI variant checks
    ├── image_limits.rs    dedicated process testing mapped-image count/byte limits and no double mapping
    ├── metadata_and_glue.rs  request/descriptor mismatch checks, Mach-O fat recursion refusal, engine.native glue
    ├── fallback.rs        D5 parity tests (one Rust source -> cdylib + wasm32 fallback; scalars, structs, strings/bytes writeback), reload library <-> fallback, readable stub traps, no silent fallback, ordinary permissions & user_provided JIT restriction
    └── fixtures/
        ├── sample_c.c     C11 ABI v1 fixture
        ├── bad_mods.c     parameterized faulty ABI v1 fixture
        └── ctor_marker.c  constructor side-effect marker proving unapproved libraries never open
```

## Public API
- `NativeHostPlugin` (`new`, `with_config`, `config`): `Plugin` that inserts `NativeHost` as a resource and installs it via `Scripting::set_external_provider_factory`. Adding the plugin does not approve any mod.
- `NativeHost` (`new`, `config`, `stats`, `is_image_mapped`): `Clone` handle implementing `ExternalProviderFactory`.
- `NativeHostConfig` (`staging_dir`, `max_mapped_images`, `max_mapped_bytes`, `staging_mode`), `StagingMode::{Auto, PrivateDir}`, `DEFAULT_MAX_MAPPED_IMAGES` (64), `DEFAULT_MAX_MAPPED_BYTES` (256 MiB).
- `MappedImageStats` (`count`, `total_bytes`, `max_images`, `max_bytes`, `restart_required`, `at_limit`).
- `HOST_TARGET`, `host_target`: supported target triple or explicit refusal error (Android, unknown targets).
