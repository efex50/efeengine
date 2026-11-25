# Audio plan

> Status: **in progress** (2026-11-25). A.1 to A.9 are built (A.9: per-bus low-pass / reverb, 2D positional audio, script functions; the editor inspector for voices and buses is left for later): `crates/audio`, native
> SDL3 output, headless backend, the web backend (AudioWorklet + shared ring, mixer on a Web Worker, post
> fallback, WebCodecs Opus), `examples/audio_demo` on native and web, the `audio` script/mod namespace
> (`coin_dash_mods` plays a coin sound from a mod on native and web), and rodio is gone. Replaces the "Audio: `kira` or `cpal`" row in
> `ROADMAP.md` "Later: missing parts". The video plan (`docs/VIDEO_PLAN.md`) depends on this one.

A new crate `crates/audio` (`efeengine-audio`), modular in the same way as `crates/ui`: an
`AudioPlugin` drives an `AudioBackend` trait, the way `UiPlugin` drives `UiBackend` and
`GameWindowManager` drives `InnerWindow`. The mixer is pure Rust and the same on every target.
Backends only move finished samples to the speakers.

## Scope

- **Formats: Ogg Opus (`.opus`, `.ogg`) and Ogg Vorbis (`.ogg`) only.** No WAV, MP3, FLAC or AAC.
  Games convert their sound once: `ffmpeg -i in.wav -c:a libopus -b:a 96k out.opus` (sfx/voice) or
  `-c:a libvorbis -q:a 5 out.ogg`. ffmpeg runs only on the developer's machine.
- **Only current browsers are supported on the web** (current Chrome/Edge, Firefox and Safari; no
  fallbacks for older versions). Opus is decoded by the browser there, and Vorbis by the same Rust
  decoder as on native. Everything after the decoder (the mixer and buses) is the same on every target.
- Out of scope: 3D/HRTF spatial audio, microphone input, MIDI. (A per-bus effect slot with a
  low-pass and a reverb, and 2D positional audio, came with A.9.)

## Layout

```
crates/audio
  src/lib.rs            re-exports
  src/plugin.rs         AudioPlugin (new / with_backend / headless), backend selection, systems
  src/backend.rs        AudioBackend trait, AudioBackendCx, OutputFormat, MixDrive, AudioOutput, ManualMixer
  src/audio.rs          Audio resource: play, stop, fades, buses, position (sends AudioCommands)
  src/clip.rs           Clips resource, ClipMode; probes decoders and prepares clips on the caller's thread
  src/types.rs          VoiceId, ClipHandle, Bus, PlayParams, AudioEvent
  src/decode/stream.rs  PcmDecoder / PreparedClip / PcmStream traits, MemoryStream, PcmClip, decode_all
  src/decode/ogg.rs     Ogg page demuxer (packets, CRC, granule positions, page index)
  src/decode/ogg_stream.rs  generic Ogg PcmStream: pre-skip, end trimming, sample-accurate seek
  src/decode/opus.rs    Opus packets -> f32 PCM: libopus natively
  src/decode/opus_web.rs  web Opus: WebCodecs `AudioDecoder` behind `AsyncPacketCodec`; webcodecs_util.rs: pure helpers
  src/decode/async_ogg.rs  async Ogg PcmStream (Pending while the browser decodes; same trimming/seek as ogg_stream)
  src/decode/vorbis.rs  Vorbis packets -> f32 PCM (lewton)
  src/mixer.rs          voices, buses, volume/pan, fades, resampling, voice limit, VoicePositions
  src/host.rs           MixerHost (commands + mixer -> ring), native MixerThread
  src/ring.rs           lock-free SPSC f32 ring buffer (u32 indices; the web worklet reads it from wasm shared memory)
  src/commands.rs       AudioCommand (game thread -> mixer)
  src/headless.rs       HeadlessBackend + HeadlessHandle (records samples; tests, CI), NullBackend
  src/sdl_backend.rs    native: SDL3 audio stream          (feature `sdl`, cfg not wasm)
  src/scripting.rs      the `audio` host namespace for scripts and mods   (A.7)
  src/web_backend.rs    web: AudioWorklet + shared ring    (feature `web`, cfg wasm)
templates/web/audio-worklet.js   the worklet processor (copied into dist/ by the web build)
```

## Threads and data flow

```
game systems / scripts ──AudioCommand──▶ mixer ──f32 frames──▶ ring ──▶ backend output
   (play, stop, volume)    (flume)        (decode + mix)         (SPSC)    (SDL thread / AudioWorklet)
                     ◀──AudioEvent── (voice finished, clip error)
```

- **The game thread never mixes.** It sends `AudioCommand`s and reads `Events<AudioEvent>`.
- **The mixer runs on its own thread**: a native thread, or a Web Worker from the engine's web
  thread pool (`thread_pool/web.rs`). It keeps the ring about 20–40 ms ahead of the output.
- **The output side only copies.** The SDL audio stream callback and the AudioWorklet's
  `process()` read from the ring. If the ring is short they output silence and count an underrun.
  They never wait and never allocate.
- **Web with one core / no shared memory:** the mixer runs on the main thread once per frame
  and fills a bigger ring (about 100 ms). The worklet receives the samples by `postMessage` instead of
  shared memory. This is slower and has more latency, but it works.

## API

```rust
use efeengine_audio::{AudioPlugin, Clips, Audio, PlayParams, Bus};

engine.add_plugin(AudioPlugin::new());                   // native SDL / web worklet; headless when cfg.headless
let coin = engine.resources_mut().get_mut::<Clips>().unwrap().add_bytes(&include_bytes!("coin.opus")[..])?;  // ClipHandle

// in a system
let audio = cx.resources.get::<Audio>().unwrap();
let v = audio.play(coin, PlayParams::new().volume(0.8).pan(-0.2).bus(Bus::SFX));
audio.set_bus_volume(Bus::MUSIC, 0.5);
audio.fade_out(v, 0.3);                                   // seconds
```

### Modularity (same shape as `crates/ui`)

- **Backends:** `AudioPlugin::new()` picks one automatically (headless when `cfg.headless`, SDL3 on
  native with the `sdl` feature, the web worklet on wasm with `web`; if the
  device cannot be opened, a `NullBackend` that drains the ring in real time so voices still finish).
  `AudioPlugin::with_backend(impl AudioBackend)` takes a custom or test backend; `AudioPlugin::headless()`
  forces the recording backend and its `HeadlessHandle` resource (`render(frames)` mixes exactly that
  many frames, deterministic tests).
- **Cargo features:** `default = ["sdl", "web", "opus", "vorbis"]`. `sdl` = the native SDL3 backend
  (the `sdl3` dependency, same version as core, sits under a non-wasm target table), `web` = the web
  backend, `opus` = libopus natively / WebCodecs on the web, `vorbis` = lewton. The headless
  backend, the Ogg demuxer, the mixer and the ring are always built.
- **Codecs are swappable and mockable:** `PcmDecoder` (`probe`, `prepare(bytes) -> PreparedClip`),
  `PreparedClip` (`info`, `open() -> PcmStream`; header parse and page index happen once when the clip
  is added, never on the mixer thread), `PcmStream` (`read -> Frames(n) | Pending | End`, `seek`).
  `Clips::add_decoder` registers a codec probed before the built-in ones; `Clips::add_pcm` and
  `Audio::play_stream(Box<dyn PcmStream>)` play PCM that does not come from a file (procedural sound,
  video audio in V.6). `PacketCodec` (`OpusPacketDecoder`, `VorbisPacketDecoder`) is public so the video
  crate can feed packets from its own demuxer. `Pending` is what the async WebCodecs decoder returns
  when it has nothing ready; native decoders never return it.

- **`ClipHandle`**: an encoded clip held in memory. A clip is decoded **when played**, by
  streaming. Short clips marked `ClipMode::Preload` are decoded once into PCM and cached. That fits
  frequent sound effects, while music and voice stay compressed in memory.
- **`VoiceId`**: one playing instance. Operations: `stop`, `pause`, `resume`, `set_volume`,
  `set_pan`, `set_speed` (pitch via resampling), `seek`, `fade_to`, `fade_out`, `set_looping`, and
  `position` (seconds of what is being heard: the mixer position minus the audio still in the ring).
- **`Bus`**: `MASTER`, `MUSIC`, `SFX`, `VOICE`, `UI`, plus game-defined buses (`Bus::new("ambience")`).
  Each bus has volume and mute, and every bus feeds `MASTER`. A bus id is the FNV-1a hash of its
  name, so no registry is needed; the mixer creates a bus on first use (at most 32).
- **`AudioEvent`**: `Ready(ClipHandle)`, `Finished(VoiceId)` (once per voice, however it ended),
  `Error(Option<ClipHandle>, msg)`, `Underrun(count)`.
- **Pan law:** unity at the centre and never above 1 (`L = sqrt(1 - max(pan, 0))`,
  `R = sqrt(1 + min(pan, 0))`), the same for mono and stereo sources, so a centred clip plays bit-exact.

### AudioBackend trait

```rust
pub trait AudioBackend: 'static {
    fn name(&self) -> &str;
    /// Open the device. Returns the format and how the mixer is driven
    /// (`MixDrive::Thread { ahead_frames }`, `MixDrive::Manual` for headless tests, or
    /// `MixDrive::External { ahead_frames }`: the backend gets the `MixerHost` in `AudioOutput::host`
    /// and runs it itself, e.g. on a Web Worker).
    fn init(&mut self, cx: &mut AudioBackendCx) -> Result<OutputFormat, AudioError>;
    /// The ring the output side reads from (created by the plugin, handed over once).
    /// The device may start pulling only from here on.
    fn attach(&mut self, output: AudioOutput);
    /// Main thread, once per frame: device lost, web autoplay unlock, etc.
    fn update(&mut self, cx: &mut AudioBackendCx) {}
    fn suspend(&mut self) {}          // unused so far: the engine has no minimize/hidden event,
    fn resume(&mut self) {}           // and focus loss must not stop game audio
    /// Close the device (Stage::Shutdown, before SDL quits); idempotent, Drop calls it too.
    fn shutdown(&mut self) {}
}
```

Native drive: the plugin runs the mixer on a thread (`efe-audio-mixer`) that keeps the ring about
2048 frames (43 ms) ahead, more if the device period is long (PipeWire/Bluetooth ask for 1024-2048
frames per callback). The ring holds 8192 frames.

The mixer produces **f32 stereo at the backend's `OutputFormat::sample_rate`** (48 kHz for every
backend today, because Opus is 48 kHz). Every voice is resampled to that rate, so when a device or
`AudioContext` cannot do 48 kHz the backend reports its rate and the mixer runs there (the ring
grows with the rate: 16384 frames at 96 kHz). SDL3's audio stream still converts when the
device differs from what was asked.

## Focus and minimize

What keeps playing when the game loses focus or is minimized is a per-voice **background policy**.
Example (CS2): you alt-tab while queueing for a match; the "match found" sound still plays at full
volume while the music and effects go quiet. Here that sound is on `Bus::NOTIFY`. Game audio is
silent whenever the game is not focused (unfocused or hidden); only `NOTIFY` is still heard.

- **`WindowActivity`** (`efeengine_core::ecs`): `Focused`, `Unfocused` (visible but behind another
  window) and `Hidden` (minimized, hidden, or a hidden browser tab). `cx.windows.activity()` is the app
  as a whole. The plugin reads it each frame (PreUpdate, `audio_events`); on a change it sends
  `AudioCommand::SetActivity`, stores it for `Audio::activity()` and logs `[efeengine-audio] activity: Hidden`.
  Headless engines stay `Focused` unless a test injects `WindowEvent::Focused` / `Hidden`.
- **`BackgroundAction`**: `Keep`; `Duck(g)` (play on at gain g); `Mute` (play on silently, the position
  keeps advancing so it is in sync on return); `Pause` (hold the position, resume where it was);
  `Stop` (ramp out, `Finished`, does not come back). **`BackgroundPolicy { unfocused, hidden }`**
  picks one per state; Focused is always `Keep`. `BackgroundPolicy::KEEP` (Keep / Keep) and `DEFAULT` (Mute / Mute).
- **Resolution** for a voice, in order: its `PlayParams::background` override; else the most
  permissive action among its tags that have a policy (Keep > Duck (higher gain first) > Mute > Pause >
  Stop); else its bus's policy. Voices on MASTER use MASTER's policy.
- **Defaults**:

  | Bus | unfocused | hidden |
  |---|---|---|
  | MASTER, MUSIC, SFX, VOICE, UI and game buses | Mute | Mute |
  | `Bus::NOTIFY` | Keep | Keep |

  `Audio::set_bus_background(bus, policy)` and `set_tag_background(tag, policy)` change them (a policy
  for a bus that does not exist yet creates it and counts toward `max_buses`).
- **Mixer**: a separate background gain ramp per voice (100 ms, `BACKGROUND_RAMP_FRAMES`) and a
  `bg_paused` flag independent of the user's pause: a voice is held if `user_paused || bg_paused`, so a
  user `resume` does not un-hold a background-paused voice. A voice started while in the background gets
  its action at once (no ramp from full volume; `Pause` creates it held; `Stop` finishes it immediately).
  User `stop` on a held voice finishes it at once; fades multiply with the background gain.
- **Tags**: `PlayParams::tag("name")` (up to 4 per voice; more are ignored), `Audio::stop_tag`,
  `pause_tag`, `resume_tag`, `set_tag_volume` (0..=16; the product of a voice's tags). The mixer keeps
  at most 64 tags with a policy or volume; beyond that the command is ignored with one `Error` per tag.
- **Priority is unrelated.** `PlayParams::priority` (`u8`, a few fixed levels, default 0 = lowest) only decides which voice is stolen when the voice
  limit is hit; it does not influence the background policy.
- **Device**: it stays open while unfocused or hidden. `AudioBackend::suspend()` / `resume()` stay unused
  (a possible later optimisation for when nothing could be heard; on the web the AudioContext keeps
  running anyway).
- **Web**: a hidden tab keeps the AudioContext and the mixer worker running while `requestAnimationFrame`
  is throttled; this is why the mixer is not frame-driven. Only the activity update itself waits for frames
  (visibility events come through the engine's window events).

## Decoders (decided in A.1)

**Decision (A.1, 2026-11-24):** own Ogg demuxer (`decode/ogg.rs`, CRC-checked, page index for
seeking) for both codecs; Vorbis = `lewton` 0.10 low-level API (no `ogg` crate) on all targets;
native Opus = the `opus` crate 0.4 (`opusic-sys`, which builds the bundled libopus with CMake and
links it statically, so no system libopus and it works with MSVC); web Opus = WebCodecs (built in A.6, `decode/opus_web.rs`). lewton and
the demuxer compile for `wasm32-unknown-unknown` (`--no-default-features --features vorbis`; with `opus`
on wasm the libopus dependency is simply absent). Fixtures and their ffmpeg commands are in
`crates/audio/tests/fixtures/`.

| Codec | Candidate | License | Notes |
|---|---|---|---|
| Ogg container | custom demuxer (~300 lines), or the `ogg` crate | own / MIT-Apache | Pages, packets, granule positions for seeking. |
| Vorbis | `lewton` | MIT/Apache | Pure Rust, builds for wasm32-unknown-unknown with no changes. |
| Opus (native) | `libopus` through `audiopus_sys`/`opus` | BSD | C99, built by the crate. Never built for wasm. |
| Opus (web) | the browser: WebCodecs `AudioDecoder` (`codec: "opus"`) | — | Works inside a Web Worker, so it runs next to the mixer. The Ogg demuxer feeds it packets and the Opus header as `description`. No C code in the wasm build. |

On the web, `decode/opus_web.rs` (built) sends packets to `AudioDecoder` and copies the decoded `AudioData`
(in its native format, converted to f32) into wasm memory as PCM, which the mixer reads like any other `PcmStream`. Decoding is
asynchronous, so a streamed voice keeps about 200 ms of decoded PCM ready, and a `Preload` clip is
decoded in the background by the mixer (`AudioCommand::Preload`, polled with a budget so the
worker's event loop keeps running): `Clips::add_bytes_with` returns at once, a `Play` before it
is done streams the encoded clip, and the mixer emits `AudioEvent::Ready(ClipHandle)` when the
PCM is in place. Native decodes synchronously in `add_bytes_with` (`Ready` comes from `Clips`)
behind the same trait. Older browsers without WebCodecs are not supported.

The browser gets a copy of `OpusHead` with pre-skip zeroed, so it decodes every frame and trims nothing; the
stream layer (`decode/async_ogg.rs`, `AsyncPacketCodec`) applies pre-skip, seek skipping and end trimming
like the sync stream, and calls `flush` at the end of input.

## Web details

Implemented in `crates/audio/src/web_backend.rs` and `templates/web/audio-worklet.js` (details in
`crates/audio/structure.md`, "Web backend").

- **Two modes.** *Shared* (cross-origin isolated, shared wasm memory, wasm JS path known): the mixer runs on an
  event worker (`efeengine_core::thread::spawn_event_worker`: a worker that runs a closure once and returns to the
  JS event loop; the pool's job-loop workers cannot take timers or messages). It ticks on `setInterval(5 ms)` plus
  a kick `MessagePort` the worklet pings when its ring is below half of `ahead`. The `AudioWorkletProcessor`
  (`efe-ring-player`) reads the ring from the wasm `SharedArrayBuffer` (`Uint32Array` + `Atomics`, never `Int32Array`).
  *Post* (fallback): the mixer runs on the main thread once per frame, keeps about 100 ms queued, and posts
  `Float32Array`s to the worklet. A hidden tab runs no frames, so post mode is silent and its voices freeze. `?efe_audio=post` in the
  page URL forces it (testing). Note: without cross-origin isolation the engine itself currently stops after
  graphics init (its pool workers cannot receive the shared memory), so post mode is reached in practice
  only on one-core setups, a failed worker, or the override.
- **Autoplay policy:** an `AudioContext` starts suspended. Capture listeners on `window` (`pointerdown`, `pointerup`,
  `touchend`, `click`, `keydown`) call `resume()` while it is not `running` (Safari may go `interrupted` later, so they
  stay). Until the context runs, voices advance silently (`render_discard`) and stay in sync.
- **Hidden tab:** the shared-mode worker is not tied to `requestAnimationFrame`, so it keeps filling the ring. No
  frames run in a hidden tab, so the backend listens for `focus`/`blur`/`visibilitychange` itself and sends
  `SetActivity`.
- **Shutdown:** the worker stops cooperatively (never `terminate()`), the ring reader is leaked so the worklet cannot
  touch freed memory.
- The web build copies `audio-worklet.js` with the rest of `templates/web` (`scripts/web.py`, `xtask/src/web.rs`).

## Scripts and mods

The `audio` namespace in `src/scripting.rs`, registered like `ui` (`crates/ui/src/scripting.rs:668`):

- `audio.play(path: str, volume: f32, bus: str) -> i64` returns a voice handle or a negative status.
  `path` is relative to the mod's folder or package, and is read through the mod source
  (`efa::asm::FileSource` / `BytesSource`), so it works for packaged mods and on the web.
- `audio.stop(v)`, `audio.set_volume(v, x)`, `audio.set_pan(v, x)`, `audio.fade(v, to, secs)`,
  `audio.set_bus_volume(bus, x)`.
- Step A.7 also adds `audio.play(path, volume, bus, tag)` (the optional `tag` is a string) and the tag
  operations (`audio.stop_tag`, `pause_tag`, `resume_tag`, `set_tag_volume`).
- Event `audio.finished` (payload: the voice handle).
- Needs `audio` in the mod's grant. A mod can only control voices it started, and the game sets a
  per-mod voice limit.

As built (A.7):

- Functions: `play`, `play_tagged(path, volume, bus, tag)` (the VM has no overloads), `stop`, `pause`, `resume`,
  `set_volume`, `set_pan`, `fade`, `set_looping`, `set_bus_volume`, `stop_tag`, `pause_tag`, `resume_tag`,
  `set_tag_volume`. Status codes: 0 ok, 1 bad handle, 2 not found, 3 limit, 4 denied, 5 bad argument, 6 bad clip;
  `play` returns `-code`. A handle of another mod is "bad handle" for a mod, so it learns nothing about it.
- Like video, host functions check and queue; a `PostUpdate` pump applies the ops. It handles this frame's
  `Finished` first, then the ops in (module, call order) order.
- Paths are the mod's own `assets/` files (`*.ogg`, `*.opus`, taken by an `AssetHandler` at package load and
  registered with `Clips`: Preload up to 2 MiB decoded and 32 MiB per mod, else Stream), then game assets from
  `AudioScripts::add_asset`. Trusted game scripts may also read native files; mods never can.
- Limits: 8 voices per mod (`set_mod_voice_limit[_for]`), 256 ops per mod per frame, 8 tags per mod. A mod's tag
  `x` is `Tag::new("mod:<name>:x")`, so tag calls reach only its own voices.
- Buses: mods play on `music`, `sfx`, `voice`, `ui`; `notify` only with `allow_mod_notify`; never `master`; unknown
  names are refused (the mixer's bus table is shared). `set_bus_volume` is denied to mods unless
  `allow_mod_bus_volume`, and never for `master`. Mod volumes are clamped to 0..=1.
- `audio.finished` (payload `AudioFinished { voice: i64 }`) goes only to the owner (`Ctx::send_script_event_to`)
  and is host-only: a script that sends it traps. It fires once per voice, however it ended. Unloading or
  reloading a mod stops its voices and forgets its state; handles are never reused.

## Steps

- [x] **A.1 Decoder spike.** (Native half done in A.1; the WebCodecs/browser half was done in A.6: the Opus
  `Preload` of `audio_demo` decodes through WebCodecs on the mixer worker in headless Firefox 160; Chrome and Safari
  still to be checked by hand.) Native: libopus + lewton decode a test `.opus` and `.ogg`. Web: the Ogg
  demuxer feeds WebCodecs `AudioDecoder` from a worker, and lewton runs in the wasm build. Check current
  Chrome, Firefox and Safari. _Done when_ both formats decode in a headless native test and in the
  headless-browser test.
- [x] **A.2 Crate skeleton.** `crates/audio`, `AudioPlugin`, `AudioBackend`, headless backend, `Clips`,
  `AudioCommand` / `AudioEvent`. Add it to the workspace and to `structure.md`. _Done when_ a headless test
  plays a clip and the recorded samples match the decoder output.
- [x] **A.3 Ogg demuxer + `PcmStream`**, streaming decode, seek by granule position, looping
  without gaps (pre-roll handled for Opus). _Done when_ seek and loop tests pass on fixture files.
- [x] **A.4 Mixer.** Voices, buses, volume/pan with per-block ramps so changes don't click, fades,
  per-voice resampling (linear first, a better filter later), the voice limit. _Done when_ unit tests
  cover mix sums, ramps, bus mute and finish events.
- [x] **A.5 SDL3 backend (native).** `SDL_OpenAudioDeviceStream` at 48 kHz stereo f32, the callback reads the
  ring, and the device is reopened when the default output changes (SDL3 moves default-device streams
  by itself; the backend only reopens a lost device). _Done when_ `examples/audio_demo`
  plays sound natively with no underruns at 60 fps.
- [x] **A.6 Web backend.** The AudioWorklet, the shared ring, the mixer on a web worker, autoplay unlock, the
  single-thread fallback, and `audio-worklet.js` in the web build. _Done when_ `audio_demo` plays in Firefox and
  Chrome from `dist/`, and the headless-browser test sees audio frames being processed. (2026-11-25: headless
  Firefox 160 sees the worklet's output and played-frame counters advance with 0 underruns in both modes, shared
  ring and `?efe_audio=post`; listening in Firefox and Chrome by hand is still to be confirmed.)
- [x] **A.7 Scripts and mods.** The `audio` namespace, the grant check, per-mod voice limits, paths through the mod
  source. _Done when_ `coin_dash_mods` plays a coin sound from a mod on native and web. (2026-11-25: `src/scripting.rs`,
  `AudioScripts`; core gained targeted script events (`Ctx::send_script_event_to`) and host-only events
  (`Scripting::set_host_only_event`). The new mod `dash_sfx` plays `coin.ogg` when the score rises: headless test
  natively, and headless Firefox 160 on the web dist (mods fetched from `mods/index.txt`, `?autoplay=1`), where every
  pickup logs started and finished, in shared-ring and post mode.)
- [x] **A.8 Remove the old path.** `efescript`'s `audio` feature (rodio, `crates/efescript/src/host.rs:36`)
  is replaced or deleted. Drop rodio from the workspace and update `THIRD_PARTY_NOTICES.md`. (2026-11-25: the
  feature and the dependency are deleted; the standalone runner's `std.play_sound` returns an error pointing to the
  engine's `audio` namespace. `cargo tree -i rodio` matches nothing; rodio, symphonia and their helpers are gone from
  `Cargo.lock`. `THIRD_PARTY_NOTICES.md` never listed rodio, so it is unchanged.)
- [x] **A.9 Effects and positional audio.** Built 2026-11-25; the editor inspector for voices and buses stays
  **left for later** (the editor lives in `crates/ui`, which this step did not touch).
  - **Bus effect slot** (`src/effects.rs`): one optional effect per bus (master included), applied to the bus
    mix before the bus volume. `BusEffect::LowPass(LowPass { cutoff_hz, q, mix })` is an RBJ biquad (TDF-II,
    per channel); `BusEffect::Reverb(Reverb { room_size, damping, mix })` is Freeverb (8 damped combs + 4
    allpasses per channel, stereo spread, tuned at 44.1 kHz and scaled to the mixer rate). Parameters
    are linear `Ramp`s (50 ms) re-evaluated every 32 frames, `mix` per frame, so changes do not step; setting
    an effect crossfades its wet amount in over 50 ms (the state runs meanwhile), removing it fades out and
    drops it, replacing it by another kind fades the old one out in series with the new one fading in. A bus with
    an effect keeps rendering after its last voice until the tail is over (0.25 s low-pass, 20 s reverb).
    Denormals are flushed and a non-finite state is reset. **Allocation:** the game thread builds
    `EffectState::new(&effect, rate)` (the reverb's delay lines, about 120 KB) and sends it boxed in
    `AudioCommand::SetBusEffect`; `render` never allocates. There is no off-thread free in the codebase, so
    finished effects go to a pre-sized `retired` list inside the mixer that `apply` / `poll_preloads`
    clear (like a stopped voice, whose stream is dropped inside `render`, a full list falls back to a drop
    in place). API on `Audio`: `set_bus_effect(bus, Option<BusEffect>)` (same kind as the bus already has:
    only a `SetBusEffectParams` is sent, so it may be called every frame), `set_bus_effect_params`,
    `clear_bus_effect`.
  - **2D positional audio** (`src/spatial.rs`): `AudioListener` (marker; `GlobalTransform` else `Transform`;
    else the active 2D `Camera`; else positional voices are not spatialised) and `AudioEmitter { voice, spatial }`
    components, fed by the `audio_spatial` PostUpdate system (after transform propagation) into `Audio`.
    Model: distance `d` from listener to source; `Spatial { min_distance, max_distance, rolloff, rolloff_factor }`;
    gain 1 inside `min`, `Rolloff::Inverse` = `min / (min + k (min(d, max) - min))` (stops falling at `max`),
    `Rolloff::Linear` = `1 - k (min(d, max) - min) / (max - min)` (silent at `max` with k = 1); pan = the
    offset on the listener's right axis divided by `max(d, min)` (the sine of the angle, soft inside `min`).
    The mixer gets it as `AudioCommand::SetSpatial { voice, pan, gain }`: separate ramps (20 ms) that multiply
    the user volume and add to the user pan, so `set_volume` / `set_pan` are never overwritten and a voice
    that never gets one stays bit-exact. `Audio::set_voice_position` / `set_voice_spatial` /
    `clear_voice_position` / `set_listener` / `set_default_spatial` work without entities, `Audio::play_at`
    starts a voice already positioned (`PlayParams::spatial_mix`).
  - **Scripts and mods:** `audio.set_position(voice, x, y)` (own voices; foreign -> BAD_HANDLE; non-finite ->
    BAD_ARG; clamped to 1e6), `audio.set_bus_lowpass(bus, cutoff, q, mix)`, `set_bus_reverb(bus, room, damping,
    mix)`, `clear_bus_effect(bus)` with the `set_bus_volume` rules: a mod needs `allow_mod_bus_volume`,
    `master` DENIED, `notify` DENIED for mods, unknown names BAD_ARG, non-finite BAD_ARG, ranges clamped,
    each call counts toward the 256 ops per frame.
  - **Demo:** `examples/audio_demo` (WASD moves an emitter sprite around the listener, F low-pass on the
    master bus, R reverb on the sfx bus).
  - Tests: mixer (low-pass attenuates 8 kHz and passes 200 Hz, -3 dB at the cutoff, mix, no step on enable /
    parameter jump / disable, reverb tail finite and decaying, stable at room 1, kind replacement, rate
    mismatch refused, master effect, spatial pan/gain stacking and ramping), spatial math units, headless
    plugin tests with listener and emitter entities (pan, distance, camera fallback, `play_at`), scripting units.
    Not verified: listening by ear (reverb voicing, the demo's feel), the browser build of the demo.
  - **Web smoke (2026-11-25, headless Firefox 159, `examples/audio_demo` release wasm build):** with COOP/COEP the output and played frame counters advanced (about 92k to 579k frames in 12 s), 0 underruns, no panics or console errors, and F/R (low-pass / reverb toggles, sent as BiDi key actions) switched on and off without errors. Without cross-origin isolation the page starts without an error screen, but the `global_info` logs are lost (logger worker unavailable), so the counters cannot be read there; not a regression.

## Tests

- Fixtures in `crates/audio/tests/fixtures/`: a few small (<20 KB) `.opus` and `.ogg` files made with
  ffmpeg, plus the command line that made them, in a README.
- The headless backend records the mix, and tests compare it with expected PCM within a tolerance.
  No sound device is needed in CI.
- Web: the existing headless Firefox setup (as used for the UI web backend) runs `audio_demo` and checks that
  the worklet's processed-frame counter advances.
