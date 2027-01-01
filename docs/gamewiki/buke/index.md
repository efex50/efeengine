# The engine API from Büke

What a `.buke` game script or mod can call. The language itself is in the
[Büke language guide](../../buke/SKILL.md): read [pitfalls](../../buke/pitfalls.md) first, it is not Python.

| You want to | Read |
|---|---|
| spawn, read and change entities and components | [world](world.md) |
| read keys and mouse, time, random numbers, math, logging | [frame](frame.md) |
| send and receive events, run code per entity (`@script`) | [events](events.md) |
| play sounds and music | [audio](audio.md) |
| make HUD and menus | [ui](ui.md) |
| play a video | [video](video.md) |
| emit and burst 2D particles | [particles2d](particles2d.md) |
| set or remove world-space 2D text | [text2d](text2d.md) |
| simulate 2D physics, one-way platforms, rays, characters and triggers | [physics2d](physics2d.md) |
| simulate 3D physics, rays, characters and triggers | [physics3d](physics3d.md) |
| pathfinding, agents, obstacles and mod-owned maps | [navigation](navigation.md) |
| draw with a mod's own shader | [shader](shader.md) |
| write a mod, permissions, share data between mods | [mods](mods.md) |
| write a command line program (`std.*`) | [std](std.md) |
| copy a ready solution | [recipes](recipes.md) |

## Imports

`audio`, `ui`, `video`, `physics2d`, `physics3d` and `nav` are top-level namespaces, not part of `engine`. `from engine import audio` does not compile.

```buke script
from engine import world, events, script, input, time, random, math, log
from engine import Transform, Sprite, Velocity     # components by name
import audio
import ui
import video
import physics2d
import physics3d
import nav
from audio import AudioFinished                    # event structs
from ui import UiSignal
from physics2d import SensorEntered2D
from physics3d import SensorEntered

func init():
    log.info("loaded")
```

A game adds its own functions and components, usually under `from game import ...`
([game API](../rust/scripting/game-api.md)).

## What the game must install

Add the plugin before loading any script or mod, or the import does not compile.

| Namespace | Rust |
|---|---|
| `engine.*` except `shader` | nothing, built in |
| `audio` | `efeengine_audio::AudioPlugin` |
| `ui` | `efeengine_ui::UiPlugin` |
| `video` | `efeengine_video::VideoPlugin` |
| `engine.particles2d` | `efeengine_particles::Particles2DPlugin` |
| `engine.text2d` | `efeengine_text2d::Text2DPlugin` |
| `physics2d` | `efeengine_physics2d::Physics2DPlugin` |
| `physics3d` | `efeengine_physics3d::Physics3DPlugin` |
| `nav` | `efeengine_navigation::NavigationPlugin::new().with_scripts()` (feature `scripts`) |
| `engine.shader` | `SpriteShaderPlugin` (2D) or `Render3DPlugin` with feature `shader-mods` |

## Script or mod

A **game script** is trusted: it may import everything and has no node, voice or player limits.
A **mod** lists every namespace it uses in `mod.toml` and gets only what the game grants
([mods](mods.md)). Each module may use 1,000,000 budget units per frame by default; a script that goes over is
stopped for that frame.

## Calls that fail

Engine calls do not stop the script: they return a status number or a negative handle, and the
value may be ignored. `0` is ok. Check it when something "does nothing".

Full signatures: [Büke reference](../reference/buke/index.md). In that reference, `status` numbers
written for `world.get` and `events.read` describe the VM's form, not what Büke sees.
