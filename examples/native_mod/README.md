# native_mod

Minimal end-to-end example of an ABI v1 Rust native mod (`mods/fastmath`) loaded by a headless game (`src/main.rs`) that opts in visibly with `NativeHostPlugin` and an explicit content-bound `BoundConsent`.

## Security warning

In-process native mods run inside the game's process and get the same access to the computer as the game. Adding `NativeHostPlugin` alone does not approve any mod; each `.efmod` must be explicitly approved for its exact content hash and target.

## Layout

| Path | Role |
|---|---|
| `src/main.rs` | Headless host adding `NativeHostPlugin`, inspecting the `.efmod`, building `BoundConsent`, loading `fastmath.efmod`, and calling it from Büke |
| `mods/fastmath/Cargo.toml` | Standalone Rust `cdylib` (`[workspace]`, `panic = "unwind"`) depending on `crates/efe-native` |
| `mods/fastmath/src/lib.rs` | `Vec3` (`#[derive(NativeStruct)]`), `dot(a, b) -> f32`, `add_i32(a, b) -> i32`, `module!` |
| `mods/fastmath/fastmath.native.toml` | Declarative symbol table input for `efescript native-describe` |
| `mods/fastmath/mod.toml` | Format 3 mod manifest (`permissions.native = true`, `[native]`) |

## Build, pack, and run

Replace `<TARGET>` with your host target triple (for example `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, or `x86_64-pc-windows-msvc`) and `<LIB>` with the built shared library name (`libfastmath.so`, `libfastmath.dylib`, or `fastmath.dll`).

1. Build the Rust `cdylib`:

```sh
cargo build --release --manifest-path examples/native_mod/mods/fastmath/Cargo.toml
```

2. Generate the declarative symbol table (`fastmath.efnative.json`) and hash the library bytes without loading it (design S4):

```sh
cargo run -p efescript --bin efescript -- native-describe \
  examples/native_mod/mods/fastmath/fastmath.native.toml \
  --target <TARGET> \
  --lib examples/native_mod/mods/fastmath/target/release/<LIB> \
  --embedded native/<TARGET>/<LIB> \
  -o examples/native_mod/mods/fastmath/fastmath.efnative.json
```

3. Pack the format 3 `.efmod` (the packer reads `fastmath.efnative.json` and embeds the library bytes from `native/<TARGET>/<LIB>`, or from a `[[native.library]]` path override in `mod.toml`):

```sh
mkdir -p examples/native_mod/mods/fastmath/native/<TARGET>
cp examples/native_mod/mods/fastmath/target/release/<LIB> \
  examples/native_mod/mods/fastmath/native/<TARGET>/<LIB>
cargo run -p efescript --bin efescript -- pack \
  examples/native_mod/mods/fastmath \
  -o target/fastmath.efmod
```

(To keep the library external instead of embedded, pass `--external <LIB>` to `native-describe` and place `<LIB>` beside `target/fastmath.efmod`.)

4. Run the host game:

```sh
cargo run -p native_mod -- target/fastmath.efmod
```

Expected output includes `fastmath dot=32.0 add=42` and `mapped images: 1 (...)`.
