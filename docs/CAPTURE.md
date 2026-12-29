# Capture: see and hear a game without a display

Runs a game on a machine without a window system (a server, CI, an SSH session) and saves
screenshots, a video and the sound. Native only.

```bash
cargo xtask capture ruin_blade                                  # 5 s, end.png
cargo xtask capture ruin_blade --seconds 9 --size 1280x720 --video --shots 0.5,2 \
    --input "0.5 click 640 420; 1.2 key D 3; 2 key Space; 3 key K; 6.6 shot fight"
```

Files go to `target/capture/<example>/` (or `-o DIR`):

| File | What |
|---|---|
| `end.png` | the last frame (always) |
| `shot_002.00s.png`, `<name>.png` | `--shots` times and `shot` commands of the script |
| `video.mp4` | with `--video`: every frame, with the sound (needs `ffmpeg`) |
| `audio.wav` | with `--video`, when the game uses `AudioPlugin`: 16-bit stereo |
| `report.json` | frames, adapter, entity count, files, and the sound's peak and RMS per second |

Files of earlier runs are overwritten, not deleted: `report.json` lists the ones of this run.

## Choosing the backend

`WGPU_BACKEND` picks it (`vulkan`, `gl`, `metal`, `dx12`); unset, the first of Vulkan / Metal /
DX12. GL also works with no X server or Wayland (EGL surfaceless), which is how to check the GL
renderer on a CI machine:

```bash
env -u DISPLAY -u WAYLAND_DISPLAY LIBGL_ALWAYS_SOFTWARE=1 WGPU_BACKEND=gl \
    cargo xtask capture ruin_blade
```

`report.json` names the adapter and its backend. `LIBGL_ALWAYS_SOFTWARE=1` is Mesa's software GL
(llvmpipe); leave it out to use the GPU.

## How it works

The game is not changed. `EFE_CAPTURE=<dir>` makes `Engine::with_config` set
`EngineConfig::offscreen` and `Engine::game_loop` run `capture::run` instead of the window loop.
`offscreen` differs from `headless`: the GPU renders into a texture, and the UI (iced or the
fallback) and video plugins use their normal backends. Only the window and the audio device are missing.

Time is synthetic: every frame is exactly `1 / fps` s and exactly that much sound is mixed, so
picture and sound stay in sync however slow the machine is. Work on other threads (async clip
decoding, video decoding) does not follow that clock; use `--realtime` for it.

| Variable | xtask flag | Default |
|---|---|---|
| `EFE_CAPTURE` | `-o` | off |
| `EFE_CAPTURE_SECONDS` | `--seconds` | 5 |
| `EFE_CAPTURE_FPS` | `--fps` | 60 |
| `EFE_CAPTURE_SIZE` | `--size` | the game's window size |
| `EFE_CAPTURE_SHOTS` | `--shots` | none |
| `EFE_CAPTURE_INPUT` | `--input` (also a file) | none |
| `EFE_CAPTURE_VIDEO` | `--video` | off |
| `EFE_CAPTURE_REALTIME` | `--realtime` | off |
| `EFE_CAPTURE_SOFTWARE` | `--software` | off: the default GPU, or the CPU adapter when it is the only one |

## Input script

`<seconds> <command>`, one per line or separated by `;`; `#` starts a comment. Positions are
pixels from the top-left. Take a screenshot first to find the buttons.

| Command | |
|---|---|
| `key NAME [SECS]` | press and hold (0.1 s); `KeyCode` names: `A`, `1`, `Space`, `Enter`, `Left`, `F1`; `ctrl+shift+S` |
| `move X Y` | move the pointer |
| `click X Y [left\|right\|middle]` | |
| `drag X1 Y1 X2 Y2 [SECS]` | left button, 0.5 s |
| `look DX DY [SECS]` | relative motion, no button held; spread at 60 Hz when `SECS` is given, exact sum `(DX, DY)` |
| `wheel LINES` | positive is up |
| `text ...` | typed text, up to the end of the command |
| `shot NAME` | save `NAME.png` |

## From code

```rust
use efeengine_core::capture::{self, CaptureConfig, Script};

let mut engine = Engine::with_config(EngineConfig { offscreen: true, ..EngineConfig::new("test") })?;
// ... set the game up ...
let mut cfg = CaptureConfig::new("out");
cfg.script = Script::parse("0.5 key Space")?;
let report = capture::run(&mut engine, &cfg)?;
```

`capture::screenshot(&engine)` returns the pixels of the last frame. A custom audio backend can
be recorded by inserting a `capture::AudioTap` resource.

## Letting a model look at it

`agy` has models that take video and sound directly. `--mode plan` keeps them read-only:

```bash
agy --model gemini-4-neon-medium --mode plan --add-dir "$PWD/target/capture/ruin_blade" \
    -p "Use only your file viewing tool. Watch $PWD/target/capture/ruin_blade/video.mp4 and list what happens, with timestamps, and any glitches."
```

They are good at what happens and what it looks like, not at timing sound: in a test one reported sound
0.5 s ahead of the picture where the samples matched to the frame. Check timing against the
script and `audio.wav`.

## Limits

- `cargo xtask capture colour_check` shows the cells `examples/colour_check` checks for colour.
- Secondary windows are not drawn (they need a surface). SDL mode (`EFE_GPU_MODE=sdl`) is not
  captured; wgpu is used instead.
- No gamepad input in scripts.
- A game that uses real randomness or the wall clock differs from run to run.
