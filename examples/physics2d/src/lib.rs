//! physics2d example: a 2D platformer room with crates to push, a walkable ramp,
//! a one-way platform, a coin trigger sensor, and a bouncy ball spawned by a Büke script.
//!
//! Controls: A/D or Left/Right move, Space/W/Up jump, S/Down drop through one-way platform.

use efeengine_core::efa::asm::MemSource;
use efeengine_core::mods::LoadInput;
use efeengine_core::prelude::*;
use efeengine_physics2d::{
    CharacterController2D, Collider2D, DebugRenderFlags2D, Physics2D, Physics2DConfig, Physics2DPlugin, QueryFilter2D, RigidBody2D,
    SensorEvent2D,
};

pub const GAME: &str = "physics2d";
pub const SCRIPT_SOURCE: &str = include_str!("../scripts/main.buke");

const MOVE_SPEED: f32 = 190.0;
const JUMP_SPEED: f32 = 430.0;
const GRAVITY: f32 = 620.0;

struct Player {
    entity: Entity,
    controller: CharacterController2D,
    vy: f32,
    grounded: bool,
    wish_x: f32,
    drop: bool,
    jump_pressed: bool,
    one_way_platform: Entity,
    coins: u32,
}

struct Coin {
    entity: Entity,
}

fn spawn_box_prop(world: &mut World, pos: Vec2, half: Vec2, rot: f32, color: [f32; 4], layer: i32) -> Entity {
    world.spawn((
        Transform { position: pos, rotation: rot, scale: Vec2::ONE },
        Sprite { color, layer, ..Sprite::default().with_size(half * 2.0) },
    ))
}

fn spawn_solid(world: &mut World, pos: Vec2, half: Vec2, rot: f32, color: [f32; 4], one_way: bool) -> Entity {
    let e = spawn_box_prop(world, pos, half, rot, color, 0);
    let _ = world.insert(e, (RigidBody2D::fixed(), Collider2D::cuboid(half.x, half.y).with_one_way(one_way)));
    e
}

pub fn setup(engine: &mut Engine) {
    engine.set_game_name(GAME);
    engine.add_plugin(Physics2DPlugin::with_config(Physics2DConfig::default())).expect("physics2d plugin");

    let world = engine.world_mut();
    world.spawn((Camera { zoom: 1.0, clear_color: [0.09, 0.12, 0.17, 1.0], ..Camera::new_2d() }, Transform::default()));

    // Room floor and walls.
    spawn_solid(world, vec2(0.0, -190.0), vec2(380.0, 20.0), 0.0, [0.22, 0.28, 0.36, 1.0], false);
    spawn_solid(world, vec2(-360.0, 20.0), vec2(20.0, 230.0), 0.0, [0.22, 0.28, 0.36, 1.0], false);
    spawn_solid(world, vec2(360.0, 20.0), vec2(20.0, 230.0), 0.0, [0.22, 0.28, 0.36, 1.0], false);

    // Left elevated ledge and 22-degree walkable ramp leading up to it.
    spawn_solid(world, vec2(-255.0, -100.0), vec2(85.0, 14.0), 0.0, [0.28, 0.38, 0.50, 1.0], false);
    spawn_solid(world, vec2(-95.0, -138.0), vec2(96.0, 10.0), -22.0_f32.to_radians(), [0.35, 0.50, 0.64, 1.0], false);

    // One-way platform (jump up through from below, land from above, hold S/Down to drop through).
    let one_way = spawn_solid(world, vec2(115.0, -55.0), vec2(95.0, 9.0), 0.0, [0.25, 0.72, 0.45, 1.0], true);

    // Two dynamic crates to push around.
    for (x, y) in [(55.0, -145.0), (145.0, -145.0)] {
        let e = spawn_box_prop(world, vec2(x, y), vec2(18.0, 18.0), 0.0, [0.85, 0.58, 0.24, 1.0], 1);
        let _ = world.insert(e, (RigidBody2D::dynamic(), Collider2D::cuboid(18.0, 18.0).with_density(0.45).with_friction(0.6)));
    }

    // Coin sensor trigger above the one-way platform.
    let coin_e = world.spawn((
        Transform::from_position(vec2(115.0, 20.0)),
        Sprite { color: [1.0, 0.85, 0.20, 1.0], layer: 2, ..Sprite::default().with_size(vec2(24.0, 24.0)) },
        Collider2D::ball(14.0).with_sensor(true),
    ));

    // Player capsule (kinematic position body so it triggers sensors and pushes crates).
    let ctrl = CharacterController2D {
        half_height: 16.0,
        radius: 12.0,
        push_dynamic_bodies: true,
        mass: 80.0,
        ..CharacterController2D::new(16.0, 12.0)
    };
    let player_e = world.spawn((
        Transform::from_position(vec2(-20.0, -120.0)),
        Sprite { color: [0.35, 0.78, 0.98, 1.0], layer: 3, ..Sprite::default().with_size(vec2(24.0, 56.0)) },
        RigidBody2D::kinematic_position(),
        Collider2D::capsule_y(16.0, 12.0),
    ));

    engine.insert_resource(Player {
        entity: player_e,
        controller: ctrl,
        vy: 0.0,
        grounded: false,
        wish_x: 0.0,
        drop: false,
        jump_pressed: false,
        one_way_platform: one_way,
        coins: 0,
    });
    engine.insert_resource(Coin { entity: coin_e });

    // Load the embedded Büke script (creates the bouncy magenta ball).
    let files = MemSource::new().with("main.buke", SCRIPT_SOURCE);
    if let Err(e) = engine.load_input(LoadInput::Buke { name: "main", files: &files, root: "main.buke" }) {
        global_warn(&format!("[{GAME}] failed to load main.buke: {e}"));
    }

    engine.add_system(Stage::Update, read_input);
    engine.add_system(Stage::Update, collect_coins_and_draw_debug);
    engine.add_system(Stage::FixedUpdate, step_player).order(order::PHYSICS - 1);
}

fn read_input(cx: &mut Ctx<'_>) {
    let input = cx.game_input();
    let left = input.pressed(KeyCode::A) || input.pressed(KeyCode::Left);
    let right = input.pressed(KeyCode::D) || input.pressed(KeyCode::Right);
    let down = input.pressed(KeyCode::S) || input.pressed(KeyCode::Down);
    let jump = input.just_pressed(KeyCode::Space) || input.just_pressed(KeyCode::W) || input.just_pressed(KeyCode::Up);
    if let Some(p) = cx.resources.get_mut::<Player>() {
        p.wish_x = (right as i32 - left as i32) as f32;
        p.drop = down;
        p.jump_pressed |= jump;
    }
}

fn step_player(cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    let Some(mut p) = cx.resources.remove::<Player>() else { return };
    if let Ok(cur_pos) = cx.world.get::<&Transform>(p.entity).map(|t| t.position) {
        if p.grounded && p.vy <= 0.0 {
            p.vy = if p.jump_pressed { JUMP_SPEED } else { 0.0 };
        } else {
            p.vy = (p.vy - GRAVITY * dt).max(-650.0);
        }
        p.jump_pressed = false;
        let desired = vec2(p.wish_x * MOVE_SPEED * dt, p.vy * dt);
        let mut filter = QueryFilter2D::new().exclude(p.entity);
        if p.drop {
            filter = filter.exclude(p.one_way_platform);
        }
        if let Some(physics) = cx.resources.get_mut::<Physics2D>()
            && let Ok(res) = physics.move_character(&p.controller, cur_pos, desired, dt, &filter)
        {
            p.grounded = res.grounded;
            if p.vy > 0.0 && res.translation.y < desired.y * 0.5 {
                p.vy = 0.0;
            }
            if let Ok(mut t) = cx.world.get::<&mut Transform>(p.entity) {
                t.position = res.position;
            }
        }
    }
    cx.resources.insert(p);
}

fn collect_coins_and_draw_debug(cx: &mut Ctx<'_>) {
    let mut picked = false;
    let (player_e, coin_e) = (cx.resources.get::<Player>().map(|p| p.entity), cx.resources.get::<Coin>().map(|c| c.entity));
    if let (Some(pe), Some(ce)) = (player_e, coin_e) {
        for ev in cx.events::<SensorEvent2D>() {
            if let SensorEvent2D::Entered { sensor, other, .. } = *ev
                && sensor == ce
                && other == pe
            {
                picked = true;
            }
        }
        if picked {
            cx.commands.despawn(ce);
            if let Some(p) = cx.resources.get_mut::<Player>() {
                p.coins += 1;
            }
            global_info(&format!("[{GAME}] collected coin!"));
        }
    }

    // Draw Rapier physics wireframes on top of sprites using the `debug-draw` feature.
    let lines = cx.resources.get_mut::<Physics2D>().map(|p| p.debug_lines(DebugRenderFlags2D::COLLIDERS)).unwrap_or_default();
    if let Some(dd) = cx.resources.get_mut::<DebugDraw2D>() {
        dd.set_width(1.5);
        for line in lines {
            dd.line(line.start, line.end, line.color);
        }
    }
}

#[main]
fn main() {
    match Engine::new(GAME) {
        Ok(mut engine) => {
            setup(&mut engine);
            engine.set_renderer_2d(SpriteRenderer::new());
            global_info(&format!("[{GAME}] A/D move, Space jump, S drop through green platform"));
            engine.game_loop();
        }
        Err(e) => eprintln!("engine init failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
        setup(&mut engine);
        engine
    }

    fn position(engine: &Engine, e: Entity) -> Vec2 {
        engine.world().get::<&Transform>(e).expect("transform").position
    }

    #[test]
    fn a_jump_from_the_floor_reaches_the_one_way_platform_and_the_coin() {
        let mut engine = engine();
        let player = engine.resources().get::<Player>().unwrap().entity;
        engine.world().get::<&mut Transform>(player).unwrap().position = vec2(100.0, -140.0);
        engine.run_frames(30, 1.0 / 60.0);
        assert!(position(&engine, player).y < -130.0, "starts on the floor");

        engine.resources_mut().get_mut::<Player>().unwrap().jump_pressed = true;
        engine.run_frames(120, 1.0 / 60.0);
        let y = position(&engine, player).y;
        assert!(y > -46.0, "should stand on the platform: y = {y}");
        assert_eq!(engine.resources().get::<Player>().unwrap().coins, 1);
    }

    #[test]
    fn the_script_ball_falls_to_the_floor_and_hops() {
        let mut engine = engine();
        let (mut low, mut hopped) = (false, false);
        for _ in 0..600 {
            engine.run_frames(1, 1.0 / 60.0);
            let ball = engine
                .world()
                .query::<(&Transform, &Sprite)>()
                .iter()
                .find(|(_, s)| s.color[0] > 0.9 && s.color[2] > 0.7)
                .map(|(t, _)| t.position.y);
            let y = ball.expect("script ball");
            low |= y < -150.0;
            hopped |= low && y > -100.0;
        }
        assert!(low && hopped, "low = {low}, hopped = {hopped}");
    }
}
