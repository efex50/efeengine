# Rust recipes

Short complete answers to common tasks. Each block is a whole program. Programs using
`Engine::new` open a window; the ones using `EngineConfig::headless()` run without one.

## Move a player with the keys, camera follows

```rust,no_run
use efeengine_core::prelude::*;

struct Player;

fn main() {
    let mut engine = Engine::new("move").expect("engine");
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((Player, Transform::default(), Velocity::default(), Sprite::default().with_size(vec2(16.0, 16.0))));
    engine.add_system(Stage::Update, |cx| {
        let axis = |neg, pos| cx.input.pressed(pos) as i32 as f32 - cx.input.pressed(neg) as i32 as f32;
        let dir = vec2(axis(KeyCode::A, KeyCode::D), axis(KeyCode::S, KeyCode::W));
        let mut at = Vec2::ZERO;
        for (t, v, _) in cx.world.query_mut::<(&Transform, &mut Velocity, &Player)>() {
            v.linear = dir.normalize_or_zero() * 120.0; // the engine moves it in FixedUpdate
            at = t.position;
        }
        let k = 1.0 - (-8.0 * cx.time.delta()).exp();
        for (t, _) in cx.world.query_mut::<(&mut Transform, &Camera)>() {
            t.position = t.position.lerp(at, k);
        }
    });
    engine.game_loop();
}
```

## Animate a sprite from an atlas

```rust,no_run
use efeengine_core::prelude::*;

struct Anim { frames: u32, fps: f32 }

fn main() {
    let mut engine = Engine::new("anim").expect("engine");
    let sheet = engine.textures_mut().load_png("assets/run.png").expect("png"); // one row of frames
    engine.world_mut().spawn((Camera::new_2d(), Transform::default()));
    engine.world_mut().spawn((Transform::default(), Sprite::new(sheet).with_size(vec2(32.0, 32.0)), Anim { frames: 4, fps: 8.0 }));
    engine.add_system(Stage::Update, |cx| {
        let time = cx.time.elapsed() as f32;
        for (s, a) in cx.world.query_mut::<(&mut Sprite, &Anim)>() {
            let frame = (time * a.fps) as u32 % a.frames;
            let w = 1.0 / a.frames as f32;
            s.uv_min = vec2(frame as f32 * w, 0.0);
            s.uv_max = vec2((frame + 1) as f32 * w, 1.0);
        }
    });
    engine.game_loop();
}
```

## Circle collision

```rust
use efeengine_core::prelude::*;

struct Player;
struct Coin;

fn pickup(cx: &mut Ctx<'_>) {
    let Some(p) = cx.world.query_mut::<(&Transform, &Player)>().into_iter().next().map(|(t, _)| t.position) else { return };
    for (e, t, _) in cx.world.query_mut::<(Entity, &Transform, &Coin)>() {
        if t.position.distance(p) < 5.0 + 6.0 {
            cx.commands.despawn(e); // applied after the stage
        }
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.world_mut().spawn((Player, Transform::default()));
    let near = engine.world_mut().spawn((Coin, Transform::from_position(vec2(8.0, 0.0))));
    let far = engine.world_mut().spawn((Coin, Transform::from_position(vec2(50.0, 0.0))));
    engine.add_system(Stage::Update, pickup);
    engine.run_frames(2, 1.0 / 60.0);
    assert!(!engine.world().contains(near) && engine.world().contains(far));
}
```

## Timer resource and spawner

```rust
use efeengine_core::prelude::*;

struct Spawner { left: f32, every: f32 }
struct Enemy;

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.insert_resource(Spawner { left: 0.5, every: 0.5 });
    engine.add_system(Stage::Update, |cx| {
        let Some(s) = cx.resources.get_mut::<Spawner>() else { return };
        s.left -= cx.time.delta();
        if s.left <= 0.0 {
            s.left += s.every;
            cx.spawn((Enemy, Transform::default()));
        }
    });
    engine.run_frames(100, 1.0 / 60.0);
    assert_eq!(engine.world().query::<&Enemy>().iter().count(), 3);
}
```

## Restart the level and switch screens

Mark what belongs to the level, despawn it, spawn it again. For scene files use
`load_scene_file`, which replaces the previous scene (see [scenes](core/scenes.md)).

```rust
use efeengine_core::prelude::*;

#[derive(Clone, Copy, PartialEq)]
enum Screen { Title, Play }
struct Level;
struct Request(Option<Screen>);

fn switch(cx: &mut Ctx<'_>) {
    let Some(next) = cx.resources.get_mut::<Request>().and_then(|r| r.0.take()) else { return };
    for (e, _) in cx.world.query_mut::<(Entity, &Level)>() {
        cx.commands.despawn(e);
    }
    if next == Screen::Play {
        cx.spawn((Level, Transform::default()));
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.insert_resource(Request(Some(Screen::Play)));
    engine.add_system(Stage::Update, switch);
    engine.run_frames(1, 1.0 / 60.0);
    engine.insert_resource(Request(Some(Screen::Play))); // restart
    engine.run_frames(1, 1.0 / 60.0);
    assert_eq!(engine.world().query::<&Level>().iter().count(), 1);
    engine.insert_resource(Request(Some(Screen::Title)));
    engine.run_frames(1, 1.0 / 60.0);
    assert_eq!(engine.world().query::<&Level>().iter().count(), 0);
}
```

## Pause the game

`run_if` gates your own systems. The engine's `Velocity` integration is a separate system named
`velocity`: disable it too. Scripts keep running (their system is `script_system`).

```rust
use efeengine_core::prelude::*;

struct Paused(bool);

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    let e = engine.world_mut().spawn((Transform::default(), Velocity { linear: vec2(60.0, 0.0), angular: 0.0 }));
    engine.insert_resource(Paused(true));
    engine.set_system_enabled("velocity", false).expect("system");
    engine
        .add_system(Stage::Update, |_cx| panic!("gameplay ran while paused"))
        .run_if(|cx| !cx.res::<Paused>().is_some_and(|p| p.0));
    engine.run_frames(10, 1.0 / 60.0);
    assert_eq!(engine.world().get::<&Transform>(e).expect("alive").position, Vec2::ZERO);
}
```

From inside a system use `cx.schedule().set_enabled("velocity", on)`.

## Score label in the UI, sound on an event

```rust,no_run
use efeengine_audio::{Audio, AudioPlugin, ClipHandle, Clips, PlayParams};
use efeengine_core::prelude::*;
use efeengine_ui::{Anchor, Layer, UiPlugin, UiTree, WidgetId};

struct Scored;
struct Hud { label: WidgetId, score: u32, ding: ClipHandle }

fn main() {
    let mut engine = Engine::new("score").expect("engine");
    engine.add_plugin(AudioPlugin::new()).expect("audio");
    engine.add_plugin(UiPlugin::new()).expect("ui");
    engine.add_event::<Scored>();
    let bytes = std::fs::read("assets/ding.ogg").expect("Ogg Vorbis or Opus");
    let ding = engine.resources_mut().get_mut::<Clips>().expect("plugin").add_bytes(bytes).expect("clip");
    let tree = engine.resources_mut().get_mut::<UiTree>().expect("plugin");
    let root = tree.layer("hud", Layer::anchored(10, Anchor::TopLeft));
    let label = tree.text(root, "Score 0").id();
    engine.insert_resource(Hud { label, score: 0, ding });
    engine.add_system(Stage::Update, |cx| {
        if cx.input.just_pressed(KeyCode::Space) {
            cx.send(Scored); // readable next frame
        }
        let n = cx.events::<Scored>().iter().count() as u32;
        let Some(hud) = cx.resources.get_mut::<Hud>() else { return };
        if n == 0 {
            return;
        }
        hud.score += n;
        let (label, text, ding) = (hud.label, format!("Score {}", hud.score), hud.ding);
        if let Some(tree) = cx.resources.get_mut::<UiTree>() {
            tree.set_text(label, text);
        }
        if let Some(audio) = cx.resources.get::<Audio>() {
            audio.play(ding, PlayParams::new().volume(0.8));
        }
    });
    engine.game_loop();
}
```

## Save a high score

Storage loads and writes asynchronously: wait for `is_ready()`, and `get` returns a new value only
once it is stored.

```rust
use efeengine_core::prelude::*;
use efeengine_storage::{Saves, Storage, StoragePlugin};

fn main() {
    let dir = std::env::temp_dir().join(format!("efe-highscore-{}", std::process::id()));
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(StoragePlugin::with_root("my_game", &dir).expect("root")).expect("storage");
    let wait = |engine: &mut Engine, done: &dyn Fn(&Engine) -> bool| {
        for _ in 0..500 {
            engine.run_frames(1, 1.0 / 60.0);
            if done(engine) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("storage did not finish");
    };
    wait(&mut engine, &|e| e.resources().get::<Storage>().is_some_and(|s| s.is_ready()));

    let saves = engine.resources().get::<Saves>().expect("plugin").clone();
    let best: u32 = saves.get_ron("best").expect("readable").unwrap_or(0);
    saves.set_ron("best", &best.max(42)).expect("queued");
    wait(&mut engine, &|e| e.resources().get::<Saves>().expect("plugin").get_ron::<u32>("best").ok().flatten() == Some(42));
    let _ = std::fs::remove_dir_all(dir);
}
```

A game normally uses `engine.add_plugin(efeengine_storage::plugin!()?)?` instead of `with_root`.

Full signatures: [engine](../reference/rust/core/engine.md), [schedule](../reference/rust/core/schedule.md),
[audio](../reference/rust/audio/index.md), [ui](../reference/rust/ui/index.md), [storage](../reference/rust/storage/index.md).
Neighbours: [start](start.md), [core](core/index.md).
