# Video playback plan

> Status: **V.1–V.9 implemented** (2026-11-24/25; the editor preview of V.9 is left for later). Native, headless, web (compile-checked for `wasm32`), GPU-owned textures, A/V sync, scripting, tests, and `examples/video_demo` are built; web runtime smoke test passed in headless Firefox 159 on 2026-11-25 (see V.7; Chrome/Safari untested); V.9 is done except the editor preview. Depends on `docs/AUDIO_PLAN.md`: the video's sound track plays through the audio crate's mixer.

A new crate `crates/video` (`efeengine-video`) that plays video files **inside the game**
(intros, cutscenes, video on a sprite or a UI image). It has the same modular shape as `ui` and
audio: a `VideoPlugin` drives a `VideoBackend` trait, with a native decoder backend, a browser
backend and a headless one.

## Scope

- **Container: WebM only.**
- **Video codec: AV1 only.** No VP8 or VP9, so libvpx is never needed.
- **Audio track: Opus or Vorbis only**, decoded by the audio crate's decoders.
- No ffmpeg in the engine. Games encode once on the developer's machine:
  `ffmpeg -i in.mov -c:v libsvtav1 -crf 35 -preset 6 -c:a libopus -b:a 128k out.webm`
- The file is refused with a clear error if it has another codec, more than one video track,
  or an unsupported pixel format. Accepted: 8-bit 4:2:0 (`yuv420p`) and 10-bit 4:2:0 (`yuv420p10le`, `av1C` high_bitdepth). 12-bit, 4:2:2, 4:4:4 and monochrome are refused with a clear `Unsupported` error.
- Out of scope: encoding or recording, streaming from a URL (files come through the mod source or
  `include_bytes!`), subtitles (a game can draw them with the UI), and alpha video.

## Layout

```
crates/video
  src/lib.rs            VideoPlugin, re-exports
  src/backend.rs        VideoBackend trait, VideoInfo, VideoError
  src/player.rs         Player state: play/pause/seek/loop, clock, frame queue
  src/webm.rs           Matroska/EBML demuxer: tracks, SimpleBlock/BlockGroup, Cues (seek)
  src/av1.rs            AV1 decoder wrapper -> YUV planes               (cfg not wasm)
  src/native_backend.rs demux + decode on the thread pool               (cfg not wasm)
  src/web_backend.rs    HTMLVideoElement -> texture                     (cfg wasm)
  src/headless.rs       demux only, emits frame timestamps; tests
  src/yuv.wgsl          GPU YUV 4:2:0 -> RGBA conversion
  src/scripting.rs      the `video` host namespace
```

## Backends

### Native: own demuxer + AV1 decoder

```
bytes ─▶ webm demux ─┬─ AV1 packets  ─▶ AV1 decoder (pool worker) ─▶ YUV frame queue ─▶ GPU upload
                     └─ Opus/Vorbis  ─▶ audio crate PcmStream ─▶ mixer voice (bus VIDEO/MUSIC)
```

- **Demuxer:** a custom EBML parser (about 500 lines, no dependency). It reads EBML header, Segment, Info,
  Tracks, Cluster, SimpleBlock, BlockGroup and Cues. Lacing is only needed for audio blocks. The
  `matroska-demuxer` crate is the fallback if the custom one turns out larger than expected.
- **AV1 decoder (decide in V.1):**

  | Candidate | Language | License | Notes |
  |---|---|---|---|
  | `rav1d` | Rust port of dav1d | BSD-2 | No C toolchain. Speed close to dav1d. Check its crate API and how much `unsafe` it has. |
  | `dav1d` via `dav1d-sys` | C + asm | BSD-2 | The reference; fastest. Needs meson/nasm or a system library, and the Windows static build has to be handled like SDL3 (vcpkg). |

  Prefer `rav1d` when V.1 shows it decodes 1080p30 in real time on 2–4 worker threads. Either way it sits behind
  `src/av1.rs`, so swapping is local.
- **Threads:** demux and decode run as jobs on the engine thread pool (`thread_pool.rs`). The decoder
  stays 3–8 frames ahead in a bounded queue, and the game thread only picks the frame for the current time.
- **Clock:** when the video has sound, **the audio voice's play position is the master clock**
  (the audio crate exposes `Audio::position(voice)`). With no sound, the engine `Time` is the clock.
  Frames that are late get dropped, and when a frame comes early the previous one stays on screen.

### Web: the browser decodes

- An `HTMLVideoElement` that is not attached to the page (`muted = false`, `playsInline`) gets a
  `blob:` URL made from the file's bytes. That way the file comes through the same mod source as
  on native, with no extra HTTP path.
- Each frame where `requestVideoFrameCallback` reports a new frame, wgpu's
  `Queue::copy_external_image_to_texture` copies it into the video's texture. This works with WebGPU and,
  through wgpu, with WebGL2.
- **Sound:** `AudioContext.createMediaElementSource(video)` sends the video's sound into the audio crate's
  web graph through a `GainNode` that follows the chosen bus volume. Bus volume and mute therefore apply to
  video sound as well, but on the web the samples never pass through the Rust mixer.
- **Clock:** `video.currentTime`. Play, pause, seek and loop map directly onto the element.
- **Browser support:** AV1 in WebM plays in Chrome, Edge and Firefox. **Safari plays AV1 only on devices with
  hardware AV1 decoding** (recent Apple chips). The backend checks with `video.canPlayType('video/webm;
  codecs="av01.0.08M.08, opus"')` (adjusted for the track's codec string) and reports
  `VideoError::Unsupported` so the game can skip the video. This is a known limit of the WebM/AV1-only
  rule, and nothing transcodes in the engine.

### Headless

Demuxes only and emits frame timestamps plus a solid placeholder frame. Tests check timing, seek, loop
and end events without any decoder or GPU.

## GPU path

- The native decoder gives three planes (Y, U, V) as R8 textures (10-bit: R16Float, see V.9). `yuv.wgsl` converts them into
  the video's `Rgba8UnormSrgb` render target, using BT.709 coefficients, limited range by default and
  full range if the stream says so. No CPU colour conversion.
- The video's output is a normal engine texture, so sprites, UI image nodes and full-screen quads use it
  like any other texture. **Core change needed:** `Textures` (`crates/core/src/engine/render/textures.rs`)
  only holds CPU `Image`s today. Add a GPU-owned texture kind: a `TextureHandle` whose content a plugin
  writes on the GPU each frame. It lives in the renderer's texture table next to the CPU-backed textures.
- **SDL render mode** (`GraphicsMode` SDL, `sdl_draw2d.rs`) has no wgpu. There the native backend converts
  YUV to RGBA on the CPU and uses `Textures::replace`. It's slower but correct, and `SDL_UpdateYUVTexture`
  is used when the video plugin turns it on (V.9).

## API

```rust
use efeengine_video::{VideoPlugin, Videos, PlayVideo};

engine.add_plugin(VideoPlugin::new());          // needs AudioPlugin first (dependency)
let intro = engine.resource_mut::<Videos>().add_bytes(include_bytes!("intro.webm"))?;  // VideoHandle

// in a system
let p = cx.res_mut::<Videos>().play(intro, PlayVideo::new().looping(false).bus(Bus::MUSIC));
let tex: TextureHandle = cx.res::<Videos>().texture(p);   // put on a Sprite or a UI image
cx.res_mut::<Videos>().pause(p);  cx.res_mut::<Videos>().seek(p, 12.5);
// Events<VideoEvent>: Started(p), Finished(p), Error(p, VideoError)
```

`VideoInfo` (read after demux): size, duration, frame rate, whether it has sound, the codec strings.

## Scripts and mods

The `video` namespace: `video.play(path, loop) -> i64`, `video.texture(p) -> texture id`, `video.pause`,
`video.resume`, `video.seek`, `video.stop`, and the event `video.finished`. It needs `video` in the mod's
grant, and a mod controls only the players it started (another module's handle is `BAD_HANDLE`, same as a missing one, so mods cannot probe). Mods are capped at 256 queued calls per frame (`STATUS_LIMIT`), paths are <= 256 bytes and seek times finite. `video.finished` is host-only (scripts cannot send it) and goes only to the owning module. Paths go through the mod source, as in audio A.7.

## Steps

- [x] **V.1 Decoder spike (native).** Originally prototyped with `rav1d-safe` 0.6.0 (AGPL-3.0-only or commercial); **replaced with `rav1d` 1.1.0 (BSD-2-Clause)** behind `src/av1/{mod,ffi}.rs` (`default-features = false`, `bitdepth_8`, `bitdepth_16`; optional `asm` feature enables `rav1d/asm` and needs `nasm >= 2.14.0` on x86/x86_64 or `cc` on arm/aarch64; all `unsafe` isolated in `av1/ffi.rs`, `#![deny(unsafe_code)]` on the crate, 120 MP `frame_size_limit`, silenced logger, `max_frame_delay = 1`, lenient strictness). Re-measured on 1080p30 SVT-AV1 (`--release`, `bench_1080p30_av1_decode`, best of 3 runs, load avg ~6–8 on 16 logical CPUs): old `rav1d-safe` 1/2/4/8 threads = 80.4 / 59.6 / 53.0 / 51.3 fps; new `rav1d` (no `asm`) = 47.7 / **75.7** / 70.6 / 66.7 fps (real-time at 1080p30 without `asm`); new `rav1d` (`--features asm`, `nasm` 3.02) = 186.6 / **207.7** / 181.2 / 182.0 fps. Default set to **2** decode threads per player (fastest both with and without `asm`). Note: upstream `rav1d` 1.1.0 only lists Linux targets in its CI/README; Windows and macOS are untested here.
- [x] **V.2 WebM demuxer.** Custom EBML/WebM parser (`crates/video/src/webm.rs`) with `av1C` 8-bit 4:2:0 validation, Opus/Vorbis tracks, Cues + fallback cluster index seek, Xiph/Fixed/EBML lacing, `DiscardPadding`, and fuzz-mutation panic-freedom tests.
- [x] **V.3 Crate skeleton + headless backend.** `VideoPlugin`, `Videos`, `VideoBackend`, `VideoEvent`, `HeadlessVideoBackend` (`crates/video/src/{backend,player,headless}.rs`).
- [x] **V.4 Core: GPU-owned textures.** `Textures::add_gpu` / `resize_gpu` (ids + sizes only: no wgpu object lives in `Textures` or `TextureChanges`, so workers can never drop one), main-thread `GpuAttachments` (an `Engine` field, not a resource) handed to the `GpuPrepare::prepare(gpu, textures, attach)` pre-render hook, forwarded by the engine on the main thread to `Renderer2D/3D/CustomRenderer::attach_gpu_texture` (`SpriteRenderer` -> `GpuTextures::attach`) and the 2D overlays; removing a GPU handle emits `removed`, so the render side drops the texture on the main thread (`crates/core/src/engine/render/{textures,draw2d_wgpu,mod,offscreen}.rs`, `engine.rs`), verified with offscreen sprite rendering test.
- [x] **V.5 Native backend.** `Av1Decoder` (`av1.rs`), per-player background decode thread with 6-frame bounded queue (`native_backend.rs`), `yuv.wgsl` GPU BT.709/BT.601 converter, CPU `YuvFrame::to_rgba8` fallback for SDL mode, and `examples/video_demo`.
- [x] **V.6 Sound track + sync.** `WebmAudioStream` (`audio_stream.rs`, Opus/Vorbis `PcmStream` with pre-skip, discard padding, and sample-accurate seek), `Audio::position` master clock with frame dropping/holding, tested against headless `AudioPlugin` for both Opus and Vorbis.
- [x] **V.7 Web backend.** `WebVideoBackend` (`web_backend.rs`: detached `HTMLVideoElement` + `blob:` URL, `canPlayType` check, `copy_external_image_to_texture`, `createMediaElementSource` + `GainNode`); compiles cleanly for `wasm32-unknown-unknown --features web` (live smoke test **passed 2026-11-25**: headless Firefox 159 (WebDriver BiDi, software GL, `examples/video_demo` release wasm build), with COOP/COEP and with no cross-origin isolation. The AV1+Opus WebM fixture (~2 s, looping) emitted `Started`, state stayed `Playing`, position advanced and wrapped on every loop (e.g. 0.84, 1.86, 0.85, 1.86, ...), `copy_external_image_to_texture` ran 240 times in 10 s (160x90), no console errors or panics. Without COI the `global_info` logs are lost (logger worker unavailable), so the backend also logs `[efeengine-video] web: started/texture copies=N t=..` straight to the console; video still plays. No bugs found. Added the periodic `[video_demo] state=.. pos=..` log and those console lines. Checker: `web_video_check.py` (scratchpad). Chrome and Safari are untested.
- [x] **V.8 Scripts and mods.** `video` host namespace (`play`, `texture`, `pause`, `resume`, `seek`, `stop`), `video.finished` script event, mod package `.webm` asset isolation and per-mod player limits (`scripting.rs`), tested end-to-end with an `efevm` bytecode module. Audio-A.7-level permissions: foreign handle = `BAD_HANDLE`, 256 calls/frame cap, host-only targeted `video.finished`, argument validation.
- [x] **V.9 Later (done 2026-11-25, except the editor preview).**
  1. **10-bit 4:2:0.** `webm.rs` accepts `av1C` high_bitdepth (codec string `av01.P.LLT.10`); 12-bit, 4:2:2/4:4:4 and monochrome stay `Unsupported`. `Av1Decoder` packs 10-bit planes as little-endian `u16` bytes and `YuvFrame` has a `bit_depth` (8 or 10) field (`bytes_per_sample`, `to_8bit`, `into_yuv_image`; `to_rgba8` handles both). GPU: 10-bit planes are uploaded as **`R16Float` holding the raw integer sample as a half float** (exact up to 2048) and `yuv.wgsl` rescales with two uniforms (`raw_scale`, `depth_k`); `R16Unorm` needs the native-only `TEXTURE_FORMAT_16BIT_NORM` feature and `R16Uint` is not filterable (the shader needs bilinear chroma), while `R16Float` is filterable in core wgpu on Vulkan, Metal, DX12, GL and WebGPU. Cost: one CPU `u16 -> f16` pass per plane per frame. Fixture `av1_10bit.webm` (35 999 bytes, same lavfi source as the 8-bit clips); tests: demux, first-frame decode (range, >8-bit precision, pinned Y checksum), CPU conversion within a mean error of 6/255 of the 8-bit fixture, GPU 10-bit vs CPU, `u16 -> f16` exactness, av1C cases.
  2. **`SDL_UpdateYUVTexture`.** Core got `YuvImage` (8-bit I420), `Textures::replace_yuv` and `TextureChanges::yuv`; `SdlDraw2D::sync` creates an `IYUV` streaming texture (colour space from BT.601/709 and limited/full range) and uploads with `SDL_UpdateYUVTexture`; wgpu renderers ignore `yuv`. `NativeVideoBackend::set_sdl_yuv(true)` (the plugin sets it when graphics resolve to SDL mode) sends frames this way, 10-bit narrowed to 8 bits first (`P010` was not used: SDL's software renderer path and `UpdateYUVTexture` only cover the 8-bit planar formats, and a 10-bit display texture gives nothing on an 8-bit SDL target). Tested headlessly with the offscreen software renderer (core) and the backend (video).
  3. **Cutscene skipping.** `Videos::skip`, `Videos::play_cutscene` + `Cutscene` rules (`cutscene.rs`), new `VideoEvent::Skipped(PlayerId)` (a new variant: exhaustive matches on `VideoEvent` need an arm; chosen over a `skipped` flag on `Finished` so existing `Finished` handlers keep meaning "played to the end"). Scripts: `video.skip(player)` (stop rules, ownership -> `BAD_HANDLE`, counts toward the 256 ops/frame cap, refusals use no quota) and the owner-only host event `video.skipped` (payload `VideoFinished`); a skipped player never reports `video.finished`.
  4. **Editor preview: left for later.** The in-game editor lives in `crates/ui` (and the editor crate), which this step did not touch.
  5. Cleanup: the web backend's console line `texture copies=N` is now logged for the first copy and every 300th (was every 30th); `web_video_check.py` only needs the first copy line and skips the position/loop-wrap checks when the `[video_demo]` state lines are missing (no cross-origin isolation).

## Tests

- Fixtures: a few tiny WebMs (2–3 s, 160x90, AV1 + Opus, AV1 + Vorbis, AV1 without sound, and one VP9 file
  to check rejection), with the ffmpeg command lines in a README.
- Native: decode the first N frames and compare checksums of the Y plane. Render the converted frame offscreen
  and compare it with a reference PNG within a tolerance.
- Web: headless Firefox plays the fixture and checks that `Started` and `Finished` arrive and the texture changes.
