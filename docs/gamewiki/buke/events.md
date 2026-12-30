# Events and per-entity scripts

Events carry messages between modules and from the engine. `@script` classes run code for one entity.

```buke mod
from engine import world, events, script

@event
class Scored:
    points: i32

var total := 0

@script
class Ticker:
    var age := 0.0

    func ready(e: Entity):
        print("attached")

    func update(e: Entity, dt: float):
        self.age += dt
        if self.age >= 1.0:
            self.age = 0.0
            events.send(Scored(points = 1))

func init():
    var e := world.spawn()
    script.attach(e, "Ticker")

func frame(dt: float):
    for ev in events.read(Scored):
        total += ev.points
        print(total)
```

## events

| Call | |
|---|---|
| `events.send(Scored(points = 1))` | queues it |
| `for ev in events.read(Scored):` | the only way to read; not a normal function |
| `events.count(Scored)` | `int` |

- An event sent in frame N is readable in frame N+1, by every module including the sender, then it is gone.
  Skip reading for a frame and you lose it.
- At most 4096 events per frame; the rest are dropped with a warning.
- `@event` compiles only in a mod. A game script can use events of the game or the engine.
  Using another mod's event: [mods](mods.md). Events from Rust: [game API](../rust/scripting/game-api.md).
- Prefer sending from `frame`, not `init`: a mod loaded later would miss it.

## Events from the engine

| Struct | Fields | Sent to | Readable |
|---|---|---|---|
| `AudioFinished` (`from audio`) | `voice` | the module that started the voice | next frame |
| `UiSignal` (`from ui`) | `widget`, `kind`, `value` | the module that owns (or, for a game script, found) the widget | the same frame |
| `VideoFinished` (`from video`) | `player` | the module that started the player | next frame |
| `VideoSkipped` (`from video`) | `player` | the module that started the player | next frame |
| `CollisionStarted` (`from physics3d`) | `a`, `b` | all modules | same frame (from `FixedUpdate`) |
| `CollisionStopped` (`from physics3d`) | `a`, `b` | all modules | same frame (from `FixedUpdate`) |
| `SensorEntered` (`from physics3d`) | `sensor`, `other` | all modules | same frame (from `FixedUpdate`) |
| `SensorExited` (`from physics3d`) | `sensor`, `other` | all modules | same frame (from `FixedUpdate`) |

Only the module that owns the widget (or a game script that found it with `ui.find`) receives its
`UiSignal`; compare `widget` when you have several widgets ([ui](ui.md)). You cannot `send` these
events: it compiles, then traps.

```buke script
from engine import events
from audio import AudioFinished
from ui import UiSignal
from video import VideoFinished, VideoSkipped

var music := 0
var button := 0
var cutscene := 0

func frame(dt: float):
    for a in events.read(AudioFinished):
        if a.voice == music:
            music = 0
    for s in events.read(UiSignal):
        if s.widget == button and s.kind == 1:
            print("clicked")
    for v in events.read(VideoFinished):
        if v.player == cutscene:
            cutscene = 0
    for v in events.read(VideoSkipped):
        if v.player == cutscene:
            cutscene = 0
```

## script.attach and @script

- `script.attach(entity, "ClassName")` returns 0 ok, 1 stale entity, 2 no such `@script` class in
  this module (a typo is otherwise silent), 3 no module running.
- One script per entity: attaching again replaces it.
- `ready(e)` runs at the first script run after the attach is applied (attached in `frame`: next
  frame). `update(e, dt)` starts the frame after `ready`. Both are optional.
- Each frame the module's `frame` runs before its `@script` updates.
- Fields live per entity. A reload of the module resets them and calls `ready` again.
- `update` and `frame` cannot `await`; use `spawn_task` ([recipes](recipes.md)).

Full signatures: [events](../reference/buke/engine/engine.events.md),
[script](../reference/buke/engine/engine.script.md), [types](../reference/buke/engine/types.md).
