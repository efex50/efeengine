# video: play a video

`import video`. Needs `VideoPlugin`. Files are WebM with AV1 video (Opus or Vorbis sound).

```buke script
import video
import ui

var player := 0
var view := 0
var shown := false

func init():
    player = video.play("intro.webm", false)          # > 0 handle, < 0 status
    if player < 0:
        print(f"no video: {-player}")

func frame(dt: float):
    if player <= 0 or shown:
        return
    var tex := video.texture(player)                  # 0 until the player exists
    if tex != 0:
        shown = true
        view = ui.image(ui.layer("cinema", 50, 0, false), tex, 0)
```

## Calls

| Call | |
|---|---|
| `play(path, looping)` | handle, or -2 not found, -3 player limit, -5 bad argument |
| `texture(p)` | texture id, 0 if not ready or not yours |
| `pause(p)`, `resume(p)` | status |
| `seek(p, secs)` | status; `secs >= 0` |
| `stop(p)` | stops and frees it |
| `skip(p)` | like `stop`, but the engine reports it as skipped |

Status: 0 ok, 1 bad handle, 2 not found, 3 limit, 5 bad argument.

## Showing it

The texture id goes into `ui.image` or into `Sprite.texture` (with `uv_max = Vec2(1.0, 1.0)`, and
`auto_size = 1` or a `size`). The picture is not drawn by itself.

## Traps

- Read `VideoFinished` and `VideoSkipped` (`from video import VideoFinished, VideoSkipped`) with
  `events.read(...)` to learn when a player ended or was skipped (see [events](events.md)).
  Both are host-only (scripts cannot send them) and delivered only to the owning module.
- A finished player still counts until you `stop` it.
- Paths: the mod's `assets/`, then assets registered with `VideoScripts::add_asset`; game scripts
  may also read a file from disk (not on the web).
- A mod has at most 8 players and 256 video calls per frame, controls only its own, and needs
  `"video"` in `permissions.namespaces`. There is no volume argument.

Full signatures: [video](../reference/buke/engine/video.md). Rust side: [video](../rust/media/video.md).
Neighbours: [ui](ui.md), [events](events.md).
