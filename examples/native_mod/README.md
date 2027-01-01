# native_mod

Minimal end-to-end example of an ABI v1 Rust native mod (`mods/fastmath`) with a portable EFVM fallback compiled from the **same Rust source**. The host (`src/lib.rs` / `src/main.rs`) runs with the approved in-process library (`NativeHostPlugin` + `BoundConsent`), with `--no-native` (`NativeMode::WasmOnly` EFVM fallback, no native approval), or in a browser (`web/index.html`, EFVM fallback with zero native dependencies). All three run the exact same Büke caller with no `cfg` checks and print `fastmath dot=32.0 add=42`.

## Security warning

In-process native mods run inside the game's process and get the same access to the computer as the game. Adding `NativeHostPlugin` alone does not approve any mod; each `.efmod` must be explicitly approved for its exact content hash and target. The EFVM fallback runs inside the VM under ordinary script permissions (`PresetPolicy::restricted()`) and needs no native approval.

## Layout

| Path | Role |
|---|---|
| `src/lib.rs` | Shared host logic (`run_package_bytes`, `run_package_path`, wasm32 `run_fastmath`), identical Büke caller across all three modes |
| `src/main.rs` | CLI binary accepting `[--no-native] <path/to/fastmath.efmod>` |
| `web/index.html` | Minimal browser page fetching `fastmath.efmod` and running `run_fastmath` |
| `tests/web/run.mjs` | Playwright script building, packing, serving, and asserting browser fallback parity |
| `mods/fastmath/Cargo.toml` | Standalone Rust `cdylib` (`[workspace]`, `panic = "unwind"` on native; `efe-native` gated off on `wasm32`) |
| `mods/fastmath/src/lib.rs` | Shared `Vec3`, `dot_impl`, `add_i32_impl`; native `efe_native` exports and `no_std` wasm32 `efe_provide_*` + `efe_scratch` exports |
| `mods/fastmath/fastmath.native.toml` | Declarative symbol table input for `efescript native-describe` |
| `mods/fastmath/mod.toml` | Format 3 mod manifest (`permissions.native = true`, `required = false`, `fallback = "fastmath.wasm"`, `[build] scratch = 1024`) |

## Build, pack, and run

Replace `<TARGET>` with your host target triple (for example `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, or `x86_64-pc-windows-msvc`) and `<LIB>` with the built shared library name (`libfastmath.so`, `libfastmath.dylib`, or `fastmath.dll`).

1. Build the native `cdylib` and the portable `wasm32-unknown-unknown` fallback from the same source (`RUSTFLAGS` overrides the workspace's `--shared-memory` flags):

```sh
cargo build --release --manifest-path examples/native_mod/mods/fastmath/Cargo.toml
RUSTFLAGS="-C panic=abort -C link-arg=--export=efe_scratch" \
  cargo build --release --target wasm32-unknown-unknown \
  --manifest-path examples/native_mod/mods/fastmath/Cargo.toml
```

2. Stage the mod folder and generate the declarative symbol table (`fastmath.efnative.json`) without loading the library (design S4):

```sh
mkdir -p target/fastmath_stage/native/<TARGET>
cp examples/native_mod/mods/fastmath/mod.toml target/fastmath_stage/
cp examples/native_mod/mods/fastmath/fastmath.native.toml target/fastmath_stage/
cp examples/native_mod/mods/fastmath/target/release/<LIB> target/fastmath_stage/native/<TARGET>/<LIB>
cp examples/native_mod/mods/fastmath/target/wasm32-unknown-unknown/release/fastmath.wasm target/fastmath_stage/

cargo run -p efescript --bin efescript -- native-describe \
  target/fastmath_stage/fastmath.native.toml \
  --target <TARGET> \
  --lib target/fastmath_stage/native/<TARGET>/<LIB> \
  --embedded native/<TARGET>/<LIB> \
  -o target/fastmath_stage/fastmath.efnative.json
```

3. Pack the format 3 `.efmod` (translates `fastmath.wasm` into `module.efvm` and checks exact descriptor parity):

```sh
cargo run -p efescript --bin efescript -- pack \
  target/fastmath_stage \
  -o target/fastmath.efmod
```

(To keep the library external instead of embedded, pass `--external <LIB>` to `native-describe` and place `<LIB>` beside `target/fastmath.efmod`.)

4. Open the consent screen. Choose Deny, Run fallback, or Allow native library and confirm. You can revoke the approval from the game window.

```sh
cargo run -p native_mod -- target/fastmath.efmod
```

Headless native runs use `cargo run --offline -p native_mod --no-default-features -- --approve target/fastmath.efmod`. Expected output includes `backend: in_process (approved_in_process, target <TARGET>)`, `fastmath dot=32.0 add=42`, and `mapped images: 1 (...)`.

5. Run with the portable EFVM fallback (no native loader, no native approval):

```sh
cargo run -p native_mod -- --no-native target/fastmath.efmod
```

Expected output includes `backend: efvm_fallback (wasm_only)` and `fastmath dot=32.0 add=42`.

6. Run in a browser (Playwright):

```sh
(cd xtask/pwa-e2e && npm ci) && node examples/native_mod/tests/web/run.mjs chromium
```

Expected output on the page includes `backend: efvm_fallback (wasm_only)` and `fastmath dot=32.0 add=42`.

## Custom launcher and captures

Run the custom launcher using the same approval store as the game:

```sh
cargo run --offline -p native_mod -- --launcher target
cargo run --offline -p native_mod --no-default-features -- --launcher-json target
```

The native store defaults to `config/mod-consent.json` under the game's platform
data directory. Set `EFE_CONSENT_STORE` to an explicit host-owned location to
share it with a separate launcher.

To capture the request and warning steps with the native fallback UI backend:

```sh
EFE_CAPTURE=target/consent-shots EFE_CAPTURE_SECONDS=2 \
  EFE_CAPTURE_INPUT="0.3 shot request; 0.5 key Right; 0.7 key Right; 0.9 key Enter; 1.4 shot warning" \
  cargo run --offline -p native_mod -- target/fastmath.efmod

EFE_CAPTURE=target/launcher-shot EFE_CAPTURE_SECONDS=1 EFE_CAPTURE_INPUT="0.5 shot launcher" \
  cargo run --offline -p native_mod -- --launcher target
```
