# Give scripts your own API

Scripts can only call and see what is registered: the engine's `engine.*`, plugin namespaces, and what your game adds here.

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use efeengine_core::efevm::{ApiType, EventDesc, FieldDesc, HostFn, HostOk, Prim, StructDesc};
use efeengine_core::prelude::*;

#[script_component]
#[derive(Default)]
struct Health {
    hp: f32,
}

const SRC: &str = "
from engine import world, events
from game import Health, Scored, score_add

func init():
    var e := world.spawn()
    world.insert(e, Health(hp = 10.0))

func frame(dt: float):
    for ev in events.read(Scored):
        score_add(\"bonus\", ev.points)
";

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).unwrap();
    engine.set_game_name("demo");
    engine.register::<Health>().unwrap();
    engine.define_namespace("game", 1, "demo", "Functions of the demo game.").unwrap();

    let score = Arc::new(AtomicI64::new(0));
    let s = score.clone();
    engine
        .register_host_fn(
            HostFn::new("game", "score_add")
                .doc("Add `points` to the score and return the total.")
                .param("reason", ApiType::Str)
                .param("points", ApiType::I32)
                .result("total", ApiType::I64),
            move |c, a, r| {
                let reason = c.read_str(a.str(0)?)?;
                let points = i64::from(a.i32(1)?);
                c.host().log(efeengine_core::scripting::LogLevel::Info, reason);
                r.set_i64(0, s.fetch_add(points, Ordering::Relaxed) + points)?;
                Ok(HostOk::Continue)
            },
        )
        .unwrap();

    let mut scored = StructDesc::new("Scored", 4, 4)
        .field(FieldDesc::new("points", 0, Prim::I32, 1))
        .doc("Someone scored.");
    scored.owner = "demo".into();
    engine.register_struct(scored).unwrap();
    engine.register_event(EventDesc::new("game", "scored").payload("Scored").doc("Points to add.")).unwrap();

    engine.load_buke("main", SRC).unwrap();
    engine.send_script_event("game.scored", &5i32.to_le_bytes()).unwrap();
    engine.run_frames(2, 1.0 / 60.0);
    assert_eq!(score.load(Ordering::Relaxed), 5);
}
```

## Calls

| Call | Does |
|---|---|
| `engine.set_game_name(name)` | the game name in the API index; mods with `game = "..."` must match it (default: window title) |
| `engine.define_namespace(name, version, owner, doc)` | required before any function or event in `name`; `engine` is reserved |
| `engine.register_host_fn(HostFn, closure)` | adds a function; the doc must not be empty |
| `engine.register::<T>()` | registers a `#[script_component]` type (or a Rust-only `#[derive(Component)]`) |
| `engine.register_struct(StructDesc)` | a layout without a component, for event payloads and `&Name` parameters; returns its id |
| `engine.register_event(EventDesc)` | a script event; `.payload(struct_name)` is optional |

## Host functions

- Parameter types (`ApiType`): `I32 I64 F32 F64 Bool Entity Ptr Str Bytes Struct(name)`. Results cannot be `Str`, `Bytes` or `Struct`.
- Read arguments by index with `a.i32(i)`, `a.i64`, `a.f32`, `a.f64`, `a.bool`, `a.entity`, `a.ptr`, `a.str`, `a.bytes`; read the text with `c.read_str(..)`, bytes with `c.read_bytes(..)`. Set results with `r.set_i32(0, v)` and friends. A type mismatch is a trap, not a panic.
- The closure must be `Send + Sync` and may run on a worker thread: share state with `Arc` plus atomics or a `Mutex`.
- `c.host()` is the `ScriptHost`: `world()` (snapshot, read), `set_component`, `commands_mut()`, `spawn()`, `time()`, `input()`, `send_event()`, `events_named()`, `log()`, `current_module()`, `is_mod(id)`. Use `is_mod` to refuse calls from mods.

## Components

`#[script_component]` (in the prelude) makes a plain-data struct visible to scripts: `world.get/insert/set/query`. Fields may be integers, `f32`, `f64`, `ScriptBool` (not `bool`), glam vectors and fixed arrays of these. No enums, generics, `String` or `Vec`, and no padding bytes (add fields such as `_pad: [u8; 3]`). `#[script_component(name = "Hp")]` renames it, `(readonly)` forbids script writes.

## Events

- A script names an event by its payload struct: `events.read(Scored)`, `events.send(Scored(points = 1))`. So from Büke an event needs a payload, and each event needs its own struct.
- From Rust: `engine.send_script_event(name, bytes)`, or in a system `cx.send_script_event(name, bytes)`, `cx.send_script_event_to(module, name, bytes)` (only that module receives it) and `cx.script_events(name)` (the payloads, as bytes). `name` is `namespace.name`.
- Bytes must be exactly the struct's size, little-endian at the field offsets; otherwise `ScriptEventError` and nothing is sent.
- An event is readable in the next frame only.
- `engine.scripting_mut().set_host_only_event("game.scored")` makes a script that sends it trap.

## Traps

- Registration closes when the first frame runs: later calls return an error. Do it in setup or `Plugin::build`.
- Modules are linked against what exists when they load. Register first, then load.

## The API index (`.efapi`)

A JSON description of everything registered. Mod tools compile against it.

- `engine.export_api_index()` returns the text; `engine.write_api_index(path)` writes it (native).
- Running the game with `EFE_API_EXPORT=game.efapi` (or `--efe-api-export=game.efapi`) makes it headless; `game_loop` writes the index and returns. So do all registration before `game_loop`, independent of script files. `EngineConfig::api_export = false` turns this off.

Full signatures: [engine](../../reference/rust/core/engine.md), [scripting](../../reference/rust/core/scripting.md), [types](../../reference/rust/core/types.md), [schedule](../../reference/rust/core/schedule.md).
See also: [host.md](host.md), [mods.md](mods.md), [events in Büke](../../buke/events.md).
