# efeengine-video

In-game video playback for the engine (plan: `docs/VIDEO_PLAN.md`). Plays WebM containers with 8-bit or 10-bit 4:2:0 AV1 video and optional Opus or Vorbis audio tracks behind `VideoPlugin` and the `Videos` resource, exposing each active player as a normal `TextureHandle` usable on sprites and UI image widgets.

## At a glance
| | |
|---|---|
| Path | `crates/video` (package `efeengine-video`) |
| Kind | library (rlib) |
| Depends on (workspace) | `efeengine-core` (`default-features = false`), `efeengine-audio` (`opus`, `vorbis`, no SDL), `efeengine-platform` (decode threads, native files) |
| External deps | `thiserror`, `flume` (`spin`), `wgpu`, `bytemuck`, `rav1d` 1.1.0 (BSD-2-Clause, feature `native`, non-wasm; default-features off, `bitdepth_8` + `bitdepth_16`; optional `asm` feature turns on `rav1d/asm`), `wasm-bindgen` / `js-sys` / `web-sys` (feature `web`, wasm32) |
| Features | default = `native`, `web`; optional = `asm` (enables `rav1d/asm`; requires `nasm >= 2.14.0` on x86/x86_64, `cc` on arm/aarch64) |
| Targets | native (wgpu GPU YUV shader + SDL CPU fallback); `wasm32-unknown-unknown` (`HTMLVideoElement` + `copy_external_image_to_texture`) |
| Tests | unit tests in `src/`, integration tests in `tests/video.rs` (including 1 `#[ignore]` 1080p30 benchmark) and `tests/texture_cleanup.rs` (default features), fixtures in `tests/fixtures/` |
| Example | `examples/video_demo` |

## Layout
```text
crates/video
├── src
│   ├── lib.rs             modules and re-exports
│   ├── webm.rs            module docs & re-exports of `webm/` (`types.rs`, `ebml.rs`, `demux.rs`, `tests.rs`): custom EBML/WebM demuxer (AV1 + Opus/Vorbis, av1C validation: 8-bit and 10-bit 4:2:0 only, Cues + cluster fallback seek, Xiph/Fixed/EBML lacing)
│   ├── backend.rs         VideoBackend trait, VideoInfo, PlayVideo, VideoEvent (`Started`/`Finished`/`Skipped`/`Error`), VideoError, YuvFrame (8- or 10-bit planes, `bit_depth`; CPU BT.709/BT.601 `to_rgba8`, `to_8bit`, `into_yuv_image`)
│   ├── player.rs          Videos resource (with pre-allocated TextureHandle pool; `skip`, `play_cutscene`) and VideoPlugin
│   ├── cutscene.rs        `Cutscene` skip rules (keys / any key / pointer / gamepad, `min_secs`) checked by a `Stage::Update` system
│   ├── headless.rs        HeadlessVideoBackend (demux-only timestamps + placeholder texture for deterministic tests)
│   ├── av1/
│   │   ├── mod.rs         Av1Decoder wrapper (native only, safe Rust; 8-bit and 10-bit planes, bounded EAGAIN/frame loops)
│   │   └── ffi.rs         sole unsafe module: owning Context/Data/Picture wrappers over rav1d's dav1d C API and checked strided PlaneRows (positive and negative stride)
│   ├── audio_stream.rs    WebmAudioStream: WebM Opus/Vorbis -> efeengine_audio::PcmStream (pre-skip, discard padding, sample-accurate seek)
│   ├── native_backend.rs  module docs & re-exports of `native_backend/` (`gpu.rs`, `worker.rs`, `backend.rs`, `tests.rs`): NativeVideoBackend, decode worker, Audio::position master clock, YuvGpuConverter (`yuv.wgsl`) + SDL CPU fallback
│   ├── yuv.wgsl           GPU YUV 4:2:0 -> Rgba8UnormSrgb shader (BT.709 / BT.601, limited & full range, 8-bit `R8Unorm` or 10-bit `R16Float` planes)
│   ├── web_backend.rs     WebVideoBackend (wasm32 HTMLVideoElement + Blob URL + canPlayType + copy_external_image_to_texture + GainNode)
│   └── scripting.rs       module docs & re-exports of `scripting/` (`state.rs`, `register.rs`, `tests.rs`): `video` host namespace (`play`, `texture`, `pause`, `resume`, `seek`, `stop`, `skip`), `video.finished` / `video.skipped` events, per-mod ownership & limits
└── tests
    ├── video.rs           integration tests (audio decode/seek, offscreen GPU sprite render, headless plugin, VM script e2e, 1080p30 benchmark)
    ├── texture_cleanup.rs bug 004 tests (native stop/skip texture & state cleanup, paused/finished last frame retention, sprite rendering after texture removal)
    └── fixtures/          ffmpeg-generated WebM test clips (av1_opus, av1_vorbis, av1_red, av1_10bit, vp9_reject)
```

## Host access
Decode threads and native files go through `efeengine_platform` (`docs/PLATFORM.md`). A game script's native video path is read with `platform::fs::native::read`, at most 512 MiB (larger is not found, with a warning). `web_backend.rs` uses the browser media APIs (`HTMLVideoElement`, `Blob` URL, Web Audio) directly; the platform does not cover them. Tests use `std`.

## Flow
- **Registration & playback:** `Videos::add_bytes` validates the WebM container synchronously via `WebmFile::parse`. `Videos::play` pops a pre-allocated `TextureHandle` from the pool (replenished every frame in `PreUpdate`) so `Videos::texture(player)` is immediately valid for sprites/UI on the same frame.
- **Native path:** Each player runs a background decode thread owning `WebmDemuxer` + `Av1Decoder` (`threads = 2`, `max_frame_delay = 1`: 75.7 fps without `asm`, 207.7 fps with `--features asm` at 1080p30 in release) feeding a 6-frame bounded queue. Audio plays via `Audio::play_stream(WebmAudioStream)` and `Audio::position(voice)` drives the master clock (dropping late frames, holding early frames). In wgpu mode, `GpuPrepare` uploads R8 (8-bit) or R16Float (10-bit, raw integer sample as a half float, exact up to 2048; no wgpu feature needed, filterable, works on GL/WebGPU) Y/U/V planes and renders `yuv.wgsl` into the player's GPU-owned `Rgba8UnormSrgb` texture before `SpriteRenderer` draws, handing the texture to `GpuAttachments` only when the target was (re)allocated (the engine forwards it to the renderers on the main thread); in SDL mode (`set_cpu_mode(true)`) the plugin also calls `set_sdl_yuv(true)`: frames (10-bit narrowed to 8) go to `Textures::replace_yuv` and core's `SdlDraw2D` uploads them with `SDL_UpdateYUVTexture` into an `IYUV` texture; with `set_sdl_yuv(false)` (the backend default, used by headless tests) frames convert via `YuvFrame::to_rgba8()` and `Textures::replace`.
- **Web path:** `WebVideoBackend` validates via `WebmFile::parse` + `video.canPlayType`, streams bytes via a detached `HTMLVideoElement` + `blob:` URL, routes sound through `AudioContext.createMediaElementSource` + `GainNode`, and copies frames in `GpuPrepare` with `Queue::copy_external_image_to_texture` (attaching via `GpuAttachments` on create/resize).
- **Scripting:** `VideoPlugin` registers the `video` namespace and the `video.finished` (`VideoFinished`) and `video.skipped` (`VideoSkipped`) events (both host-only: scripts cannot send them; delivered with `send_script_event_to` to the owning module only, so scripts read them in `Stage::Update` and Rust systems never see them). Untrusted mods are limited to their own `.webm` package assets (or game-registered `VideoScripts::add_asset`), capped at 8 active players by default and 256 queued calls per frame (`STATUS_LIMIT`), and another module's handle is `STATUS_BAD_HANDLE` (same as a missing one). Same rules as audio A.7: paths <= 256 bytes, finite seek times, violation ring of 64.
- **Skipping:** `Videos::skip(player)` stops a playing/paused player and emits `VideoEvent::Skipped` (never also `Finished`; a finished or unknown player returns `false`). `Videos::play_cutscene(handle, params, Cutscene)` plays a non-looping clip and a `Stage::Update` system (`video_cutscene_skip`) skips it on fresh key / mouse / touch / gamepad presses after `min_secs` of playback, ignoring input of the frame that started it and events a UI captured. Scripts: `video.skip(player)` follows the `stop` rules (ownership, one op against the 256/frame cap) and the owner gets `video.skipped` (`VideoSkipped`) instead of `video.finished`.
- **Cleanup:** `video_update` removes each player's `TextureHandle` from `Textures` on `Stop`, `Skip`, `Play` error, and when a backend reports `state(player) == None`, so every backend releases textures without duplicating the removal logic.
