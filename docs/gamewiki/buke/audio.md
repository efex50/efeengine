# audio: sounds and music

`import audio`. Needs `AudioPlugin`. Files are Ogg Opus or Ogg Vorbis.

```buke script
import audio
from engine import events, input
from audio import AudioFinished

var music := 0

func init():
    music = audio.play("music.ogg", 0.6, "music")     # > 0 handle, < 0 status
    if music < 0:
        print(f"no music: {-music}")
    else:
        audio.set_looping(music, true)

func frame(dt: float):
    if input.key_pressed("Space"):
        audio.play("jump.ogg", 1.0, "sfx")
    if input.key_pressed("M"):
        audio.fade(music, 0.0, 1.5)
    for f in events.read(AudioFinished):
        if f.voice == music:
            music = 0
```

## Calls

| Call | |
|---|---|
| `play(path, volume, bus)` | voice handle, or minus a status |
| `play_tagged(path, volume, bus, tag)` | same, controllable as a group |
| `stop(v)`, `pause(v)`, `resume(v)` | status |
| `set_volume(v, x)`, `set_pan(v, -1..1)`, `set_looping(v, on)` | status |
| `fade(v, to, secs)` | status; does not stop at 0, call `stop` when done |
| `set_position(v, x, y)` | 2D positional sound (follows `AudioListener` / 2D camera); repeat to move it |
| `set_position_3d(v, x, y, z)` | 3D positional sound (follows `AudioListener3D` / 3D camera); repeat to move it |
| `stop_tag(t)`, `pause_tag(t)`, `resume_tag(t)`, `set_tag_volume(t, x)` | status |
| `set_bus_volume(bus, x)` | status |
| `set_bus_lowpass(bus, cutoff_hz, q, mix)`, `set_bus_reverb(bus, room, damping, mix)`, `clear_bus_effect(bus)` | status |

Buses: `master`, `music`, `sfx`, `voice`, `ui`, `notify` (audible in the background). A game
script may also name buses the game defines.

Status: 0 ok, 1 bad handle (unknown, finished or not yours), 2 path not found, 3 limit,
4 denied, 5 bad argument, 6 not decodable.

## Paths

Looked up in this order: the mod's own package `assets/` (`"coin.ogg"` means `assets/coin.ogg`),
assets the game registered with `AudioScripts::add_asset`, and for game scripts only, a file on
disk (not on the web).

## Limits of a mod

- Own voices and tags only; at most 8 voices at once, 8 distinct tags, 256 audio calls per frame.
  The game can change the voice limit.
- Volume is clamped to `0..1` (game script: up to 4).
- `master` is denied; `notify` needs `AudioScripts::allow_mod_notify`; `set_bus_volume` and bus
  effects need `AudioScripts::allow_mod_bus_volume`. An unknown bus name is status 5.
- Needs `"audio"` in `permissions.namespaces`.

A stopped voice frees its slot one frame later, and `AudioFinished` follows (also after the clip
ends, a stop or being stolen). A refused call is logged once per function and status.

Full signatures: [audio](../reference/buke/engine/audio.md). Rust side: [audio](../rust/media/audio.md).
Neighbours: [events](events.md), [mods](mods.md).
