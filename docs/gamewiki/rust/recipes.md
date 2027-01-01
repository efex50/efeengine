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

## Walk an FPS character

WASD moves relative to where you look, the mouse turns, Space jumps. Click to lock the mouse,
Escape releases it. `CharacterController3D` moves nothing by itself: `walk` keeps the vertical
speed (gravity and jump) and writes the new position. The camera is a child of the player at eye
height. See [3D physics](physics3d.md) and [3D](render/render3d.md).

```rust,no_run
use efeengine_core::input::MouseButton;
use efeengine_core::math::{Mat4, Quat};
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};
use efeengine_render3d::contract::{MaterialAsset, ModelAsset, ModelNode, ModelPart};
use efeengine_render3d::{Assets3D, DirectionalLight, Render3DPlugin, fixtures};

const SPEED: f32 = 5.0;
const JUMP: f32 = 6.0;
const GRAVITY: f32 = 18.0;
const EYE: f32 = 0.7; // above the capsule centre
const MOUSE: f32 = 0.002; // radians per pixel

struct Player {
    controller: CharacterController3D,
    camera: Entity,
    yaw: f32,
    pitch: f32,
    wish: Vec2, // x: right, y: forward
    jump: bool,
    vertical: f32, // m/s
    grounded: bool,
}

/// One fixed step of movement. Returns the new capsule centre.
fn walk(physics: &Physics3D, player: &mut Player, me: Entity, position: Vec3, dt: f32) -> Vec3 {
    let forward_is_minus_z = vec3(player.wish.x, 0.0, -player.wish.y);
    let run = (Quat::from_rotation_y(player.yaw) * forward_is_minus_z).normalize_or_zero() * SPEED;
    if player.grounded && player.vertical <= 0.0 {
        // On the ground the fall speed stays zero; `snap_to_ground` keeps the feet down.
        player.vertical = if player.jump { JUMP } else { 0.0 };
    } else {
        player.vertical -= GRAVITY * dt;
    }
    player.jump = false;
    let desired = (run + Vec3::Y * player.vertical) * dt;
    let filter = QueryFilter3D::new().exclude(me);
    let Ok(moved) = player.controller.move_pure(physics, position, desired, dt, &filter) else { return position };
    player.grounded = moved.grounded;
    if player.vertical > 0.0 && moved.translation.y < desired.y * 0.5 {
        player.vertical = 0.0; // hit the ceiling
    }
    moved.position
}

/// Mouse and keys, before the fixed steps of this frame.
fn controls(cx: &mut Ctx<'_>) {
    let input = cx.game_input();
    let axis = |neg, pos| input.pressed(pos) as i32 as f32 - input.pressed(neg) as i32 as f32;
    let wish = vec2(axis(KeyCode::A, KeyCode::D), axis(KeyCode::S, KeyCode::W));
    let jump = input.just_pressed(KeyCode::Space);
    let click = input.mouse_just_pressed(MouseButton::Left);
    let escape = input.just_pressed(KeyCode::Escape);
    let (dx, dy) = input.mouse_delta();
    if click {
        cx.commands.set_cursor_grab(true);
    }
    if escape {
        cx.commands.set_cursor_grab(false);
    }
    let locked = cx.input.is_cursor_grabbed();
    let mut look = None;
    for player in cx.world.query_mut::<&mut Player>() {
        if locked {
            player.yaw -= dx * MOUSE;
            player.pitch = (player.pitch - dy * MOUSE).clamp(-1.5, 1.5);
        }
        player.wish = wish;
        player.jump |= jump; // kept until a fixed step uses it
        look = Some((player.camera, Quat::from_rotation_y(player.yaw) * Quat::from_rotation_x(player.pitch)));
    }
    let Some((camera, rotation)) = look else { return };
    if let Ok(mut t) = cx.world.get::<&mut Transform3D>(camera) {
        t.set_rotation(rotation);
    }
}

fn movement(cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    let Some(physics) = cx.resources.get::<Physics3D>() else { return };
    for (me, t, player) in cx.world.query_mut::<(Entity, &mut Transform3D, &mut Player)>() {
        let position = Vec3::from_array(t.position);
        t.position = walk(&physics, player, me, position, dt).to_array();
    }
}

/// A grey cube with edges of length 1.
fn cube_model() -> ModelAsset {
    let grey = MaterialAsset { base_color: [0.6, 0.6, 0.6, 1.0], metallic: 0.0, roughness: 0.8, ..MaterialAsset::default() };
    ModelAsset {
        geometries: vec![fixtures::cube()],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![grey],
        ..ModelAsset::default()
    }
}

fn main() {
    let mut engine = Engine::new("walk").expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    engine.add_plugin(Render3DPlugin::default()).expect("render3d");
    let cube = engine.resources_mut().get_mut::<Assets3D>().expect("plugin").add_model(cube_model()).expect("model");

    let world = engine.world_mut();
    // Floor, a wall and a low step. The scale sizes the mesh and the collider together.
    for (position, size) in [
        (vec3(0.0, -0.5, 0.0), vec3(30.0, 1.0, 30.0)),
        (vec3(0.0, 1.5, -8.0), vec3(8.0, 3.0, 1.0)),
        (vec3(4.0, 0.15, -3.0), vec3(2.0, 0.3, 2.0)),
    ] {
        let mut at = Transform3D::from_position(position);
        at.scale = size.to_array();
        world.spawn((cube, at, RigidBody3D::fixed(), Collider3D::cuboid(0.5, 0.5, 0.5)));
    }
    let mut sun = Transform3D::default();
    sun.set_rotation(Quat::from_rotation_y(-0.6) * Quat::from_rotation_x(-0.9));
    world.spawn((DirectionalLight::default(), sun));

    let controller = CharacterController3D::default();
    let start = Transform3D::from_position(vec3(0.0, controller.total_height() * 0.5 + 0.02, 0.0));
    let camera = world.spawn((Camera::perspective_3d(), Transform3D::from_position(vec3(0.0, EYE, 0.0))));
    let player = world.spawn((
        start,
        PreviousTransform3D::new(start), // smooth drawing between fixed steps
        // A kinematic capsule, so that rays and sensors find the player.
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(controller.half_height, controller.radius),
        Player { controller, camera, yaw: 0.0, pitch: 0.0, wish: Vec2::ZERO, jump: false, vertical: 0.0, grounded: false },
    ));
    world.insert_one(camera, Parent::new(player)).expect("camera");

    engine.add_system(Stage::PreUpdate, controls);
    engine.add_system(Stage::FixedUpdate, movement).order(order::PHYSICS - 10);
    engine.game_loop();
}
```

## Shoot with a raycast

A hitscan shot: the ray finds the first collider, the hit body gets damage and a push, and it is
despawned at zero health. `exclude` keeps the shooter from hitting itself.

```rust
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

struct Health(f32);
struct Shot { shooter: Entity, from: Vec3, direction: Vec3 }
#[derive(Default)]
struct Shots(Vec<Shot>); // fill it from your input system

fn shoot(cx: &mut Ctx<'_>) {
    let Some(shots) = cx.resources.get_mut::<Shots>().map(|s| std::mem::take(&mut s.0)) else { return };
    for shot in shots {
        let filter = QueryFilter3D::new().exclude(shot.shooter);
        let hit = cx.resources.get::<Physics3D>().and_then(|p| p.cast_ray(shot.from, shot.direction, 100.0, true, &filter));
        let Some(hit) = hit else { continue };
        let target = hit.body.unwrap_or(hit.entity); // the body, also for a compound part
        if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
            // Err for a collider without a body; no effect on a fixed body.
            let _ = physics.apply_impulse(target, shot.direction.normalize_or_zero() * 3.0);
        }
        let Ok(mut health) = cx.world.get::<&mut Health>(target) else { continue };
        health.0 -= 40.0;
        if health.0 <= 0.0 {
            cx.commands.despawn(target);
        }
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    engine.insert_resource(Shots::default());
    engine.add_system(Stage::Update, shoot);

    let shooter = engine.world_mut().spawn((
        Transform3D::default(),
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(0.5, 0.3),
        Health(100.0),
    ));
    let target = engine.world_mut().spawn((
        Transform3D::from_position(vec3(0.0, 0.0, -5.0)),
        RigidBody3D::dynamic().with_gravity_scale(0.0),
        Collider3D::cuboid(0.5, 0.5, 0.5),
        Health(100.0),
    ));

    let fire = |engine: &mut Engine| {
        let shot = Shot { shooter, from: Vec3::ZERO, direction: Vec3::NEG_Z };
        engine.resources_mut().get_mut::<Shots>().expect("inserted").0.push(shot);
        engine.run_frames(5, 1.0 / 60.0);
    };
    engine.run_frames(1, 1.0 / 60.0); // the bodies reach the physics world

    fire(&mut engine);
    assert_eq!(engine.world().get::<&Health>(target).expect("alive").0, 60.0);
    assert!(engine.world().get::<&Transform3D>(target).expect("alive").position[2] < -5.0, "pushed away");
    assert_eq!(engine.world().get::<&Health>(shooter).expect("alive").0, 100.0);

    fire(&mut engine);
    fire(&mut engine);
    assert!(!engine.world().contains(target), "despawned at zero health");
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

## Walk a 2D platformer character

A/D move, Space jumps, S drops through the green one-way platform. `CharacterController2D` moves
nothing by itself: keep `vy` (gravity and jump), call `move_pure`, and write the new position back
to `Transform`. See [2D physics](physics2d.md).

```rust
use efeengine_core::prelude::*;
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, Physics2DPlugin, QueryFilter2D, RigidBody2D};

const SPEED: f32 = 160.0;
const JUMP: f32 = 300.0;
const GRAVITY: f32 = 620.0;

struct Player {
    controller: CharacterController2D,
    vy: f32,
    grounded: bool,
    wish_x: f32,
    jump: bool,
    drop: bool,
    one_way: Entity,
}

fn step_player(cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    let Some(physics) = cx.resources.get::<Physics2D>() else { return };
    for (me, t, p) in &mut cx.world.query::<(Entity, &mut Transform, &mut Player)>() {
        if p.grounded && p.vy <= 0.0 {
            p.vy = if p.jump { JUMP } else { 0.0 };
        } else {
            p.vy = (p.vy - GRAVITY * dt).max(-650.0);
        }
        p.jump = false;
        let desired = vec2(p.wish_x * SPEED * dt, p.vy * dt);
        let mut filter = QueryFilter2D::new().exclude(me);
        if p.drop {
            filter = filter.exclude(p.one_way);
        }
        if let Ok(res) = p.controller.move_pure(&physics, t.position, desired, dt, &filter) {
            p.grounded = res.grounded;
            if p.vy > 0.0 && res.translation.y < desired.y * 0.5 {
                p.vy = 0.0;
            }
            t.position = res.position;
        }
    }
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::default())).expect("physics2d");
    engine.world_mut().spawn((Transform::from_position(vec2(0.0, -16.0)), RigidBody2D::fixed(), Collider2D::cuboid(320.0, 16.0)));
    let plat = engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, 80.0)),
        RigidBody2D::fixed(),
        Collider2D::cuboid(96.0, 8.0).with_one_way(true),
    ));
    let controller = CharacterController2D::new(16.0, 12.0);
    let me = engine.world_mut().spawn((
        Transform::from_position(vec2(0.0, 28.0 + controller.offset)),
        RigidBody2D::kinematic_position(),
        Collider2D::capsule_y(16.0, 12.0),
        Player { controller, vy: 0.0, grounded: true, wish_x: 1.0, jump: false, drop: false, one_way: plat },
    ));
    engine.add_system(Stage::FixedUpdate, step_player).order(order::PHYSICS - 1);
    engine.run_frames(60, 1.0 / 60.0);
    let pos = engine.world().get::<&Transform>(me).expect("alive").position;
    assert!(pos.x > 100.0 && pos.y >= 27.0, "moved across floor: {pos:?}");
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

## Enemy follows the player

Updates `NavGoal` from the player position each fixed tick and moves the enemy along
`NavSteering::direction`. See [navigation](navigation.md).

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, NavAgent, NavGoal,
    NavPoint, NavPosition, NavSteering, Navigation, NavigationPlugin, Polygon2, Quantizer,
    TopDownInput,
};

struct Player;
struct Enemy;

fn follow_player(cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    let Some(goal_pos) = cx.world.query_mut::<(&Transform, &Player)>().into_iter().next().map(|(t, _)| t.position) else {
        return;
    };
    for (t, pos, goal, steer, _) in cx.world.query_mut::<(&mut Transform, &mut NavPosition, &mut NavGoal, &NavSteering, &Enemy)>() {
        goal.position = NavPoint::Two(goal_pos);
        let dir = steer.direction.as_two().unwrap_or(Vec2::ZERO);
        t.position += dir * 4.0 * dt;
        pos.feet = NavPoint::Two(t.position);
    }
}

fn main() {
    let input = TopDownInput {
        walkable: vec![Polygon2::rect(0.0, 0.0, 12.0, 8.0, 0, 1)],
        obstacles: vec![Polygon2::rect(5.0, 2.5, 7.0, 5.5, 0, 2)],
        ..Default::default()
    };
    let cfg = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters());
    let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("arena", baked.mesh).expect("map");
    engine.world_mut().spawn((Player, Transform::from_position(vec2(10.0, 4.0))));
    let enemy = engine.world_mut().spawn((
        Enemy,
        Transform::from_position(vec2(1.0, 4.0)),
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(vec2(1.0, 4.0)), grounded: true },
        NavGoal { position: NavPoint::Two(vec2(10.0, 4.0)), allow_partial: false },
    ));
    engine.add_system(Stage::FixedUpdate, follow_player).order(order::EARLY + 41);
    engine.run_frames(90, 1.0 / 60.0);
    let x = engine.world().get::<&Transform>(enemy).expect("alive").position.x;
    assert!(x > 3.0, "enemy should advance toward player, x = {x}");
}
```

## Door closes the way

Joins two rooms with a `Door` link (`link_id = 10`) and toggles it with `set_link_enabled`. Changes
take effect at the next `nav_publish` tick (`FixedUpdate`, `order::EARLY + 10`).

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, NavExtent, NavGraphBuilder, NavMode, NavPoint, Navigation,
    NavigationPlugin, PathQuery, Quantizer, RequestStatus, TransitionSpec,
};

fn door_map() -> efeengine_navigation::NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35)).with_quantizer(Quantizer::meters());
    let a = b.add_polygon(&[NavPoint::Two(vec2(0.0, 0.0)), NavPoint::Two(vec2(4.0, 0.0)), NavPoint::Two(vec2(4.0, 4.0)), NavPoint::Two(vec2(0.0, 4.0))], 0).expect("a");
    let c = b.add_polygon(&[NavPoint::Two(vec2(6.0, 0.0)), NavPoint::Two(vec2(10.0, 0.0)), NavPoint::Two(vec2(10.0, 4.0)), NavPoint::Two(vec2(6.0, 4.0))], 0).expect("c");
    b.connect_both(a, c, TransitionSpec::Link {
        kind: ActionKind::Door,
        takeoff: NavPoint::Two(vec2(4.0, 2.0)),
        landing: NavPoint::Two(vec2(6.0, 2.0)),
        area: 0,
        traversal_cost: 500,
        required_capabilities: 0,
        link_id: 10,
        initial_velocity: None,
        duration_ticks: 0,
        user_tag: 0,
        enabled: true,
    }).expect("link");
    b.build().expect("mesh")
}

fn main() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("rooms", door_map()).expect("map");
    let q = PathQuery::new(map, NavPoint::Two(vec2(1.0, 2.0)), NavPoint::Two(vec2(9.0, 2.0)), FilterId::INVALID, NavExtent::uniform(1.0));

    engine.resources_mut().get_mut::<Navigation>().expect("nav").set_link_enabled(map, 10, false).expect("close");
    engine.run_frames(2, 1.0 / 60.0);
    let closed = engine.resources_mut().get_mut::<Navigation>().expect("nav").request_path(q).expect("req");
    engine.run_frames(5, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<Navigation>().expect("nav").status(closed), Ok(RequestStatus::NoPath));
    engine.resources_mut().get_mut::<Navigation>().expect("nav").release(closed).expect("release");

    engine.resources_mut().get_mut::<Navigation>().expect("nav").set_link_enabled(map, 10, true).expect("open");
    engine.run_frames(2, 1.0 / 60.0);
    let open = engine.resources_mut().get_mut::<Navigation>().expect("nav").request_path(q).expect("req");
    engine.run_frames(5, 1.0 / 60.0);
    assert_eq!(engine.resources().get::<Navigation>().expect("nav").status(open), Ok(RequestStatus::Complete));
    engine.resources_mut().get_mut::<Navigation>().expect("nav").release(open).expect("release");
}
```

## Platformer enemy that jumps and climbs

Bakes a `Platform2D` stage with a jumpable gap and a ladder to an upper ledge, then asks for a path
from the left floor to the upper platform. Handle `NavActionStarted` to trigger jump velocity and
ladder climbing animations.

```rust
use efeengine_core::prelude::*;
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, FilterId,
    LinkDirection, NavActionStarted, NavAgent, NavExtent, NavGoal, NavPoint, NavPosition,
    NavSteering, Navigation, NavigationPlugin, PathQuery, PlatformBakeConfig, PlatformInput,
    PlatformLadder, PlatformProfile, PlatformSolid, PlatformSurfaceInput, RequestStatus,
};

fn main() {
    let profile = PlatformProfile::default_meters();
    let input = PlatformInput {
        surfaces: vec![
            PlatformSurfaceInput::solid(vec2(-4.0, 0.0), vec2(2.0, 0.0), 0, 1),
            PlatformSurfaceInput::solid(vec2(3.5, 0.0), vec2(9.0, 0.0), 0, 2),
            PlatformSurfaceInput::one_way(vec2(5.0, 2.5), vec2(9.0, 2.5), 0, 3),
        ],
        solids: vec![
            PlatformSolid::rect(-4.0, -1.0, 2.0, 0.0, 0, 1),
            PlatformSolid::rect(3.5, -1.0, 9.0, 0.0, 0, 2),
        ],
        ladders: vec![PlatformLadder {
            id: 7,
            bottom: vec2(7.0, 0.0),
            top: vec2(7.0, 2.5),
            half_width: 0.4,
            direction: LinkDirection::Both,
            required_capabilities: 0,
        }],
        ..Default::default()
    };
    let cfg = BakeConfig::platformer(PlatformBakeConfig::new(profile));
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).expect("job");
    let baked = loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited()).expect("step") {
            break map;
        }
    };

    let mut engine = Engine::with_config(EngineConfig::headless()).expect("engine");
    engine.add_plugin(NavigationPlugin::new().with_agents()).expect("nav");
    let map = engine.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("level", baked.mesh).expect("map");
    let q = PathQuery::new(map, NavPoint::Two(vec2(-2.0, 0.0)), NavPoint::Two(vec2(7.0, 2.5)), FilterId::INVALID, NavExtent::uniform(1.0));
    let req = engine.resources_mut().get_mut::<Navigation>().expect("nav").request_path(q).expect("req");
    engine.run_frames(5, 1.0 / 60.0);
    let nav = engine.resources().get::<Navigation>().expect("nav");
    assert_eq!(nav.status(req), Ok(RequestStatus::Complete));
    let kinds: Vec<ActionKind> = nav.path(req).expect("path").actions().iter().map(|a| a.kind).collect();
    assert!(kinds.contains(&ActionKind::Jump) && kinds.contains(&ActionKind::Ladder), "got {kinds:?}");
    drop(nav);

    engine.world_mut().spawn((
        NavAgent::new(1, map),
        NavPosition { feet: NavPoint::Two(vec2(-2.0, 0.0)), grounded: true },
        NavGoal { position: NavPoint::Two(vec2(7.0, 2.5)), allow_partial: false },
    ));
    engine.add_system(Stage::FixedUpdate, |cx| {
        for ev in cx.events::<NavActionStarted>() {
            let _anim = match ev.action.kind {
                ActionKind::Jump => "jump",
                ActionKind::Ladder => "climb",
                _ => "walk",
            };
        }
        for _st in cx.world.query_mut::<&NavSteering>() { /* drive CharacterController2D */ }
    }).order(order::EARLY + 41);
    engine.run_frames(5, 1.0 / 60.0);
}
```

Full signatures: [engine](../reference/rust/core/engine.md), [schedule](../reference/rust/core/schedule.md),
[audio](../reference/rust/audio/index.md), [ui](../reference/rust/ui/index.md), [storage](../reference/rust/storage/index.md),
[physics3d](../reference/rust/physics3d/index.md), [navigation](../reference/rust/navigation/index.md).
Neighbours: [start](start.md), [core](core/index.md).
