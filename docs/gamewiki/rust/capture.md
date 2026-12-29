# Capture, video, and input scripts

Offscreen capture (native only) runs any game that calls `Engine::game_loop` without a window, renders on a real GPU (or software adapter), feeds scripted input, and saves screenshots, video and audio.

```sh
cargo xtask capture coin_dash --seconds 6 --size 1280x720 --video --shots 1,3 \
    --input "0.5 click 640 420; 1.2 key D 2; 3.5 look 180 -30 0.5; 4.5 shot after"
```

Files go to `target/capture/<example>/` (or `-o DIR`): `end.png` (always), `shot_001.00s.png` / `<name>.png`, `report.json`, and with `EFE_CAPTURE_VIDEO`, `video.mp4` and `audio.wav`.

## Environment variables

Setting `EFE_CAPTURE=<dir>` turns on offscreen mode in `Engine::with_config` and makes `Engine::game_loop` run `capture::run`. Empty or whitespace-only values are treated as unset. Boolean flags are on for any value other than `"0"`.

| Variable | `cargo xtask capture` | Default | Meaning |
|---|---|---|---|
| `EFE_CAPTURE` | `-o` | off | output directory (created if missing) |
| `EFE_CAPTURE_SECONDS` | `--seconds` | `5` | game seconds to run (finite, `>= 0`) |
| `EFE_CAPTURE_FPS` | `--fps` | `60` | simulated and video FPS (`1..=1000`) |
| `EFE_CAPTURE_SIZE` | `--size` | game window size | `WIDTHxHEIGHT`, each in `1..=8192` |
| `EFE_CAPTURE_SHOTS` | `--shots` | none | comma-separated screenshot times in seconds |
| `EFE_CAPTURE_INPUT` | `--input` (also reads a file) | none | input script (see below) |
| `EFE_CAPTURE_VIDEO` | `--video` | off | record `video.mp4` and `audio.wav` |
| `EFE_CAPTURE_REALTIME` | `--realtime` | off | sleep so capture does not run faster than real time |
| `EFE_CAPTURE_SOFTWARE` | `--software` | off | request the software GPU adapter |

Time is synthetic: every frame advances by exactly `1 / fps` seconds and mixes that much audio. Work on background threads (such as async decoding) does not follow that clock; enable `EFE_CAPTURE_REALTIME=1` for it.

## `EFE_CAPTURE_VIDEO`

When `EFE_CAPTURE_VIDEO` is set to any value other than `"0"`:

- Every frame's RGBA8 image is piped to `ffmpeg` (must be on `PATH`) and encoded to `video.mp4` (`yuv420p`, padded to even dimensions).
- If an `AudioTap` resource is installed (automatically done by `AudioPlugin` in offscreen mode), the mixer output is saved as 16-bit stereo PCM in `audio.wav` and muxed into `video.mp4` as AAC at `192k`.
- `report.json` records `video` plus `audio` (`file`, `seconds`, `peak`, and `rms_per_second`).
- Changing the render size during a video capture returns an error.

## `EFE_CAPTURE_INPUT`

A script is `<seconds> <command> ...`, separated by newlines or `;`. Text after `#` is a comment. Times and durations must be finite and `>= 0`. Positions and deltas are physical pixels from the top-left corner (`+y` down).

| Command | Arguments | Behaviour |
|---|---|---|
| `key` | `NAME [SECS]` | press and release a key (default hold `0.1` s). Uses `KeyCode` names (`A`, `1`, `Space`, `Enter`, `Left`, `LShift`, `F1`). Prefix modifiers with `+`: `ctrl`, `shift`, `alt`, `meta` (for example `ctrl+shift+S`). |
| `move` | `X Y` | move the pointer to `(X, Y)`; delta is computed from the previous absolute pointer position in time order. |
| `click` | `X Y [left\|right\|middle]` | move to `(X, Y)` `0.05` s early (for hover), press the button (default `left`), release `0.1` s later. |
| `drag` | `X1 Y1 X2 Y2 [SECS]` | move to `(X1, Y1)` `0.05` s early, hold left button, move smoothly at `60` Hz (default `0.5` s), release at `(X2, Y2)`. |
| `look` | `DX DY [SECS]` | relative mouse motion with no button held, matching real pointer-lock motion (`MouseMotion.delta`). Without `SECS` (or `0`), emits one step at `time`. With `SECS > 0`, spreads steps smoothly at `60` Hz like `drag` (clamped to `1..=10_000` steps). The deltas sum to `(DX, DY)` exactly in `f32`, and `pos` stays at the last absolute pointer position (or `(0, 0)` before any `move`). |
| `wheel` | `LINES` | scroll by `LINES` (`WheelUnit::Line`); positive scrolls up / away. |
| `text` | `...` | typed text (`InputEventKind::Text`), taking the rest of the command including internal spaces. |
| `shot` | `NAME` | save `NAME.png` (`NAME` may contain only ASCII letters, digits, `_` and `-`). |

An unknown command fails to parse and lists all valid commands (`key, move, click, drag, look, wheel, text, shot`).

## From code

```rust,no_run
use efeengine_core::capture::{self, CaptureConfig, Script};
use efeengine_core::prelude::*;

fn main() -> Result<(), String> {
    let cfg = EngineConfig { offscreen: true, ..EngineConfig::new("shot") };
    let mut engine = Engine::with_config(cfg).map_err(|e| e.to_string())?;
    let mut capture = CaptureConfig::new("target/shots");
    capture.seconds = 2.0;
    capture.video = true;
    capture.script = Script::parse("0.5 look 90 -15 0.5; 1.2 shot turned")?;
    let report = capture::run(&mut engine, &capture)?;
    println!("{} frames on {}", report.frames, report.adapter);
    Ok(())
}
```

## Limits

- Native only (`offscreen` rendering needs a GPU adapter, or a software one with `EFE_CAPTURE_SOFTWARE=1`).
- Secondary windows are not drawn in captures.
- SDL GPU mode (`EFE_GPU_MODE=sdl`) is not captured; wgpu is used.
- No gamepad commands in scripts.

Full signatures: [capture](../reference/rust/core/capture.md). Neighbours: [testing](testing.md), [tools](tools.md), [input](core/input.md). Longer guide: [CAPTURE.md](../../CAPTURE.md).
