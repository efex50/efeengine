# Rust API

How to write a game with efeengine in Rust. A game is an `Engine`, a world of entities, systems that run every frame, and plugins that add features.

## Pick a branch

| You want to | Read |
|---|---|
| make a new game from nothing | [start.md](start.md) |
| world, systems, resources, input, time, scenes, windows, threads | [core/index.md](core/index.md) |
| sprites, textures, 2D drawing, 3D, shaders, your own renderer | [render/index.md](render/index.md) |
| menus, HUD, themes, labels in the world | [ui/index.md](ui/index.md) |
| sound, music, video | [media/index.md](media/index.md) |
| run Büke scripts, give them an API, load mods | [scripting/index.md](scripting/index.md) |
| saves, platform services, multiplayer | [online/index.md](online/index.md) |
| 2D physics, one-way platforms, character movement, raycasts, sensors | [physics2d.md](physics2d.md) |
| 3D physics, character movement, raycasts, sensors | [physics3d.md](physics3d.md) |
| pathfinding, agents, obstacles, carving, `.efnav` | [navigation.md](navigation.md) |
| test without a window, take screenshots | [testing.md](testing.md) |
| capture video, audio and scripted input (`EFE_CAPTURE*`) | [capture.md](capture.md) |
| build, run, package for web or Android | [tools.md](tools.md) |
| copy a short solution | [recipes.md](recipes.md) |

## Facts for every note

- Start a file with `use efeengine_core::prelude::*;`. Other front doors of the crate: `render`, `input`, `ecs`, `math`, `window`, `scripting`, `mods`, `log`, `thread`.
- `glam` (math) and `hecs` (entities) are re-exported by the core. Use those, not your own copies.
- 2D world: y is up, the camera is at the centre of the window, angles are radians counter-clockwise. Pointer positions are pixels with y down.
- Add a feature as a resource plus a `Plugin`. `add_plugin`, `register` and the other API registrations work only before the game loop starts.

## Crates and plugins

`efeengine-core` is the engine. Its default features are `client` (window, GPU, rendering), `buke` and `efa` (scripts). Without `client` the engine is always headless. Each other crate is a dependency of its own.

| Crate | Add | Gives | Needs |
|---|---|---|---|
| `efeengine-core` | (built in) | sprites through `SpriteRenderer` (already installed), input, scenes, scripts | |
| `efeengine-ui` | `UiPlugin` | menus and HUD | backend feature: `iced` (default) or `fallback` |
| `efeengine-ui` | `UiView` | one view function of the UI | after `UiPlugin` |
| `efeengine-ui` | `DebugMenuPlugin` | debug menu, log, console | after `UiPlugin` |
| `efeengine-ui` | `EditorPlugin` | in-game editor | feature `editor`, after `UiPlugin` |
| `efeengine-world-ui` | `WorldUiPlugin` | text and bars anchored in the world | |
| `efeengine-text2d` | `Text2DPlugin` | world-space 2D text pushed via `Quads2D` | |
| `efeengine-particles` | `Particles2DPlugin` | 2D CPU particle emitters pushed via `Quads2D` | |
| `efeengine-audio` | `AudioPlugin` | sound | |
| `efeengine-video` | `VideoPlugin` | WebM video | after `AudioPlugin` when it requires audio |
| `efeengine-render3d` | `Render3DPlugin` | 3D models, lights | |
| `efeengine-physics2d` | `Physics2DPlugin` | 2D physics, one-way platforms, character controller, queries | |
| `efeengine-physics3d` | `Physics3DPlugin` | 3D physics, character controller, queries | |
| `efeengine-navigation` | `NavigationPlugin` | 2D/3D pathfinding, agents, obstacles, carving | features: `scripts`, `draw2d`, `draw3d`, `physics2d`, `physics3d`, `scene3d` |
| `efeengine-sprite-shaders` | `SpriteShaderPlugin` | custom sprite shaders | |
| `efeengine-storage` | `StoragePlugin` | player saves | |
| `efeengine-multiplayer` | `MultiplayerPlugin` | replication, prediction | |
| `efeengine-net-physics` | `NetPhysics2dPlugin`, `NetPhysics3dPlugin` | authoritative physics replication and character prediction | features: `dim2`, `dim3` |
| `efe-net-protocol` | (library) | multiplayer wire codecs and message types | |
| `efe-native-host` | `NativeHostPlugin` | opt-in in-process loader for approved native mods | native only |
| `efemod` | (library) | `.efmod` package reader, manifest, inspection | feature: `write` |
| `efe-native` | (library) | Rust SDK for native mods (ABI v1) | |
| `efe-guest` | (library) | guest runtime for Rust wasm mods | |
| `efeengine-editor-link` | `EditorLink` | link to the standalone editor | |
| `efeengine-platform` | (library) | files, network, time, threads on every target | |
| `efeengine-shaders` | (library) | shader registry used by the renderers | |
| `efeengine-project` | (library) | the `.efproj` file | |

A plugin that is added twice, or before one it depends on, returns `PluginError` and adds nothing.

Full signatures: [core plugin](../reference/rust/core/plugin.md), [all crates](../reference/rust/index.md).
