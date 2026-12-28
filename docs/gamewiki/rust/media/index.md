# Audio and video

| You want to | Read |
|---|---|
| play sounds and music, synthesize effects, mix buses, position sounds | [audio.md](audio.md) |
| play WebM videos on sprites or UI, make cutscenes | [video.md](video.md) |

Facts both need:

- Crates `efeengine-audio` and `efeengine-video`. Each is a plugin: `engine.add_plugin(..)`. Video needs audio added first.
- Add the plugins before loading scripts that use the `audio` or `video` namespaces, and before loading mods with sound or video assets.
- With a headless engine both use headless backends: nothing is heard or drawn, timing and events still work.
- From Büke: [audio](../../buke/audio.md), [video](../../buke/video.md).
