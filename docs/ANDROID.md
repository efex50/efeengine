# Android

## How the engine runs on Android

- **Entry point (`#[main]`):** On Android, `efeengine-macros` also emits `#[unsafe(no_mangle)] pub extern "C" fn SDL_main(argc, argv) -> c_int`, which delegates to `efeengine_core::engine::config::__start_from_android`. It reads `argv[1]` (APK path), `argv[2]` (`getFilesDir()`), `argv[3]` (`getCacheDir()`), applies any `KEY=VALUE` entries in `argv[4..]` before any Rust thread exists, calls `efeengine_platform::android::init(apk, files_dir, cache_dir)`, and runs `run()` inside `std::panic::catch_unwind`, returning `0` on clean exit and `1` on bad arguments or panic.
- **Platform bootstrap (`efeengine_platform::android`):** Records the calling SDL game thread as main (`thread::is_main_thread()`), stores the APK, data and cache directories for `fs::native::{data_dir, cache_dir, mount}`, installs a `log::Log` backend writing to logcat under tag `"efeengine"` (messages split at 3800 bytes on line/UTF-8 boundaries; defaults to `warn` globally and `info` for `efeengine*`, overridden by `RUST_LOG`), and installs a panic hook that logs directly to logcat at fatal priority. `core`'s `NewDefaultLogger()` uses `LogCrateLogger` on Android and `init_log_crate_logger()` skips `env_logger`, so engine logs reach logcat with matching severities.
- **APK assets (`ApkAssets`):** `fs::mount(game_id, None)` opens the APK directly with a bounds-checked zip central directory parser (`fs/apk_zip.rs`). Only `STORED` entries below `assets/` are readable (`mods/x.efmod` maps to `assets/mods/x.efmod`); payload offsets are resolved from each entry's local file header to handle `zipalign` padding. Reads use positioned `pread` calls (`fetch` runs on the I/O thread like `DirAssets`, `stream` reads 64 KiB chunks). Compressed entries return an `Unsupported` error naming the entry.
- **Window, input and safe area:** `SdlWindowManager` sets `SDL_ANDROID_TRAP_BACK_BUTTON=1` (Android Back arrives as `AcBack`, mapped to `KeyCode::BrowserBack` / `NamedKey::BrowserBack`), creates the main window fullscreen, resizable and high-pixel-density, and refuses secondary windows with an error. `WindowState::safe_insets` exposes `[left, top, right, bottom]` cutout/system-bar insets in physical pixels (zero on other backends), queried via `SDL_GetWindowSafeArea` and refreshed on startup, resize, resume and `SDL_EVENT_WINDOW_SAFE_AREA_CHANGED` (delivered by `sdl3` as `Event::Unknown`).
- **Surface lifecycle (`render/android_surface.rs`):** SDL3's `window_handle()` is never called on Android because it is UB when the native window pointer is null. `MainTarget::Surface` holds an `AndroidSurface` pairing `wgpu::Surface` with its own `ANativeWindow` reference acquired under `SDL_LockProperties` and released after the surface drops. On `WindowEvent::Hidden(true)` the main surface is dropped while keeping the `Instance`, `Device`, pipelines and buffers alive. Rendering skips the main surface while hidden; on resume or after `Lost` (which drops the surface), `GpuContext::ensure_main_surface` recreates and reconfigures a surface from the same `Instance`, skipping the frame quietly if no native window exists yet.
- **GL limits:** `base_limits_for` in `render/gpu.rs` selects `Limits::downlevel_webgl2_defaults()` on WebGL2 and on any native GL adapter lacking `DownlevelFlags::COMPUTE_SHADERS` (such as GLES 3.0).
- **Pause and resume:** `InputState::apply` releases held keys, mouse buttons, modifiers and touches on main `WindowEvent::Hidden(true)` (Android may pause without `FocusLost`). After resume, `Time::advance` (`crates/core/src/engine/time.rs`) clamps the frame delta to `MAX_DELTA` (0.25 s) and caps catch-up to `MAX_FIXED_STEPS` (8), dropping any remaining backlog.

## Building an APK

`build.py` builds plain, signed Android APKs without Gradle or Google Play. Target API is 36, minimum API is 26, and supported ABIs are `arm64-v8a` (phones, default) and `x86_64` (emulator). Output is written to `dist/android/<example>.apk` so it does not collide with the web folder `dist/<example>/`.

```sh
./build.py build coin_dash_3d android                         # arm64-v8a, debuggable, opt-level 2
./build.py build coin_dash_3d android --abi all               # arm64-v8a + x86_64
./build.py build coin_dash_3d android --release               # release profile, not debuggable
./build.py build coin_dash_3d android --podman                # build inside localhost/efeengine-android
./build.py run   coin_dash_3d android                         # build for device ABI, adb install -r, start, logcat
```

Without `--release`, the Cargo build uses the `dev` profile with `CARGO_PROFILE_DEV_OPT_LEVEL=2`, `CARGO_PROFILE_DEV_DEBUG=0` and `CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false`, so debuggable APKs run fast enough to play on phones; set any of them in the environment to override. With debug assertions on, wgpu embeds the shader source in the SPIR-V, which crashes the emulator's SwiftShader. `MainActivity` passes the phone's language as `LANG` (for example `tr-TR`). Without `--release`, `android:debuggable="true"` is set and `MainActivity` forwards intent extra `"env"` entries (`KEY=VALUE;KEY2=VALUE2`) into `SDL_main`. With `--release`, the Cargo `release` profile is used, `d8 --release` runs, `android:debuggable` is omitted, and intent extras are ignored.

Examples that declare a `fallback` Cargo feature are built with `--no-default-features --features fallback`; other examples use their default features.

### Way 1: tools on this machine

`scripts/android_tools.py` reads these environment variables and checks common locations when unset:

- `JAVA_HOME`: JDK with `bin/javac` and `bin/keytool` (falls back to `~/Android/jdk*`, `/opt`, `/usr/lib/jvm`, and `javac` on `PATH`).
- `ANDROID_HOME` (or `ANDROID_SDK_ROOT`): Android SDK containing `platforms/android-36/android.jar` and `build-tools/36.0.0` (falls back to `~/Android/Sdk`, `/opt/android-sdk`, `/opt/android/sdk`).
- `ANDROID_NDK_HOME` (or `ANDROID_NDK_ROOT`, `ANDROID_NDK`): NDK path (falls back to the newest NDK under `$ANDROID_HOME/ndk/`).
- `cmake` and `ninja` on `PATH`, plus `cargo`/`rustup` with the toolchain in `rust-toolchain` and targets `aarch64-linux-android` / `x86_64-linux-android`.
- `adb` on `PATH` or in `$ANDROID_HOME/platform-tools/` (only needed for `./build.py run`).

`./build.py doctor` prints an optional Android section listing what is found and what is missing; missing Android tools never make `doctor` fail. Missing tools during a build are reported all at once with exact fixes.

To install the SDK and JDK without `sudo`:

```sh
./build.py android-setup                    # prompts you via sdkmanager --licenses
./build.py android-setup --accept-licenses  # accept Google's SDK licenses non-interactively
```

This installs Temurin JDK 21 into `~/Android/jdk-21` if no JDK with `javac` is found, downloads the SHA-256-checked Android command-line tools into `$ANDROID_HOME/cmdline-tools/latest` (default `~/Android/Sdk`), and installs `platform-tools`, `platforms;android-36`, `build-tools;36.0.0` and `ndk;28.2.13676358`.

### Way 2: Podman (or Docker)

Pass `--podman` (either before or after the subcommand) to run the same `build.py` inside `localhost/efeengine-android`, built from `templates/android/Containerfile` (Fedora 43 with OpenJDK 21, SDK 36, build-tools 36.0.0, NDK `28.2.13676358`, `cmake`, `ninja`, `SDL3-devel` and `rustup` with both Android targets). Set `EFE_CONTAINER=docker` to use Docker instead. The image is built once; after a change to the Containerfile or `rust-toolchain` remove it with `podman rmi localhost/efeengine-android`.

The first `--podman` run builds the image and requires Google's Android SDK licenses to be accepted interactively or with `--accept-licenses`. The repository is mounted read-only at `/work` (`:ro,z` for SELinux enforcing), `dist/android/` is mounted read-write (`:rw,z`), and Cargo registry, build outputs and the container's debug keystore live in named volumes (`efeengine-android-cargo`, `efeengine-android-target`, `efeengine-android-home`). Rootless Podman runs with `--userns=keep-id` so generated APKs belong to the calling user.

Note: the container's debug keystore is separate from `~/.android/debug.keystore` on the host; installing a host-built debug APK over a container-built one (or vice versa) requires uninstalling first or signing both with `EFE_ANDROID_KEYSTORE`.

### Signing

- Debug signing uses `~/.android/debug.keystore` (created automatically if missing, alias `androiddebugkey`), kept outside the repo so rebuilds update in place.
- Release signing reads `EFE_ANDROID_KEYSTORE`, `EFE_ANDROID_KEYSTORE_PASS`, `EFE_ANDROID_KEY_ALIAS` and optional `EFE_ANDROID_KEY_PASS` (defaults to the keystore password). Passwords are passed through environment variables to `keytool` and `apksigner`, never on the command line or in output. If `--release` is used without `EFE_ANDROID_KEYSTORE`, the build warns and signs with the debug key.

### Running on a device

`./build.py run <example> android` checks for `adb` and an attached device (`ANDROID_SERIAL` when several are attached), detects the device ABI via `ro.product.cpu.abilist`, builds the APK, installs it with `adb install -r`, launches `<application_id>/<application_id>.MainActivity`, and streams `adb logcat` for tag `efeengine` and crashes (`AndroidRuntime`, `DEBUG`, `libc`) until Ctrl-C.

### How the APK is assembled

1. **SDL3**: builds `libSDL3.so` from the locked `sdl3-src` crate source (found via `cargo metadata --locked`, running `cargo fetch --locked` if absent) with `cmake` + `ninja` per ABI, cached in `target/android/sdl-<version>-<abi>/`.
2. **Game library**: compiles the example's `cdylib` (`libcoin_dash_3d.so`, etc.) with NDK Clang/AR/linker flags, strips both `libSDL3.so` and `libgame.so` with `llvm-strip`, and warns if `libgame.so` does not export `SDL_main`.
3. **Java and DEX**: generates `<package>.MainActivity` from `templates/android/MainActivity.java`, compiles SDL's Java sources and `MainActivity` with `javac --release 17`, and runs `d8`.
4. **Resources and icons**: copies `templates/android/res/` (fullscreen theme with `shortEdges` cutout mode on API 28+), generates legacy and adaptive launcher icons for all mipmap densities from `<Pwa><Icon>` and `<Pwa><BackgroundColor>` in Python (falling back to copying the image to `mipmap-xxxhdpi/ic_launcher.png` if it is not an 8-bit non-interlaced PNG), and renders `templates/android/AndroidManifest.xml` using the `<Android>` section of `.efproj` (see `docs/PROJECT_FILE.md`).
5. **Assets**: stages the same `assets/`, `scenes/` and `prefabs/` files as the web build, packs any `examples/<example>/mods/*/mod.toml` via `cargo xtask mods <example>` into `assets/mods/*.efmod`, and assembles any `scripts/*.efa` if an `.efapi` index exists. Everything under `lib/`, `classes.dex` and `assets/` is appended uncompressed (`ZIP_STORED`).
6. **Align and sign**: runs `zipalign -f -P 16 4` for 16 KiB native library page alignment, then signs with `apksigner`.

### Verifying an APK

```sh
$ANDROID_HOME/build-tools/36.0.0/aapt2 dump badging dist/android/coin_dash_3d.apk
$ANDROID_HOME/build-tools/36.0.0/apksigner verify --verbose dist/android/coin_dash_3d.apk
$ANDROID_HOME/build-tools/36.0.0/zipalign -c -P 16 4 dist/android/coin_dash_3d.apk
unzip -v dist/android/coin_dash_3d.apk
```
