# Video

Plays WebM files (AV1 video, Opus or Vorbis sound) into a texture that a sprite or a UI image shows.

```rust,no_run
use efeengine_audio::AudioPlugin;
use efeengine_core::prelude::*;
use efeengine_video::{Cutscene, PlayVideo, VideoEvent, VideoPlugin, Videos};

fn main() {
    let mut engine = Engine::new("video").unwrap();
    engine.add_plugin(AudioPlugin::new()).unwrap(); // first
    engine.add_plugin(VideoPlugin::new()).unwrap();

    // Or `include_bytes!`, which also works on the web.
    let bytes = std::fs::read("intro.webm").unwrap();
    let clip = engine.resources_mut().get_mut::<Videos>().unwrap().add_bytes(bytes).unwrap();

    engine.add_system(Stage::Startup, move |cx: &mut Ctx<'_>| {
        let videos = cx.resources.get_mut::<Videos>().unwrap();
        let player = videos.play_cutscene(clip, PlayVideo::new(), Cutscene::new().min_secs(1.0));
        let texture = videos.texture(player);
        cx.world.spawn((Transform::default(), Camera::orthographic_2d()));
        cx.world.spawn((Transform::default(), Sprite::new(texture).with_size(Vec2::new(640.0, 360.0))));
    });

    engine.add_system(Stage::Update, |cx: &mut Ctx<'_>| {
        for event in cx.events::<VideoEvent>().iter() {
            match event {
                VideoEvent::Finished(_) | VideoEvent::Skipped(_) => global_info("start the game"),
                VideoEvent::Error(_, e) => global_warn(&format!("video: {e}")),
                VideoEvent::Started(_) => {}
            }
        }
    });
    engine.game_loop();
}
```

## `Videos` resource

| Call | Does |
|---|---|
| `add_bytes(bytes)` | validate and register; `Err` for anything but WebM with AV1 (VP9 is refused) |
| `play(handle, PlayVideo)` / `play_bytes(bytes, params)` | start; returns a `PlayerId` |
| `texture(player)` | its `TextureHandle`, `TextureHandle::NONE` if unknown; for UI use `texture.image_id()` (trait `efeengine_ui::TextureExt`, [tree](../ui/tree.md)) |
| `pause`, `resume`, `seek(secs)`, `stop`, `set_looping`, `set_volume` | control |
| `position(player)`, `state(player)` | `Option`; `PlaybackState` is `Playing`, `Paused`, `Finished`, `Stopped` |
| `info(handle)` | `VideoInfo`: size, `fps`, `duration_secs`, `has_audio` |

`PlayVideo::new()` with `.looping(true) .bus(Bus::MUSIC) .volume(v) .muted(true) .start(secs)`. The sound goes through that audio bus.

## Rules

- Commands are applied at the end of the frame (`PostUpdate`); `state` and `position` change after that.
- A player that fails to start, or an unknown handle, gives `VideoEvent::Error`, not a panic.
- `stop` and `skip` forget the player: `texture` then returns `NONE`, and no `Finished` follows. Despawn or hide the sprite yourself.
- A finished player stays (`Finished`, last frame shown) until you `stop` it.
- At most 32 new players in one frame get a texture.

## Cutscenes

`play_cutscene` never loops and can be skipped by the player: a skip stops it and sends `Skipped` instead of `Finished`. `Cutscene::new()` accepts any key, mouse button, touch or gamepad button; narrow it with `.keys([KeyCode::Escape])` (only these keys), `.any_key(false)`, `.pointer(false)`, `.gamepad(false)`, delay it with `.min_secs(s)`. `Cutscene::unskippable()` ignores input. `videos.skip(player)` skips from code.

## Platforms and tests

- Native decoding is software AV1 (`native` feature); `asm` makes it faster and needs `nasm` to build. In the browser the browser's own video element decodes.
- `VideoPlugin::headless()` needs no audio plugin, reads packets without decoding, and still sends `Finished`: use it in tests with `engine.run_frames`.

## Scripts and mods

The plugin registers the `video` namespace. Register game videos for scripts with the resource `VideoScripts` (`add_asset("intro.webm", bytes)`); a mod's own `.webm` assets are loaded for it. A game script may also read native files. A mod has at most 8 players (`set_mod_player_limit`). Grant `video` in the [mod policy](../scripting/mods.md).

A full example: `examples/video_demo`.

Full signatures: [player](../../reference/rust/video/player.md), [backend](../../reference/rust/video/backend.md), [cutscene](../../reference/rust/video/cutscene.md), [scripting](../../reference/rust/video/scripting.md).
See also: [audio.md](audio.md).
