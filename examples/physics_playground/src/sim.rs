//! Headless 3D physics playground: world setup, FPS character movement, shooting raycast,
//! ball throwing, trigger tracking, seesaw joint, Büke script bridge, and clean reset.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use efeengine_core::efa::asm::MemSource;
use efeengine_core::efevm::{ApiType, HostFn, HostOk};
use efeengine_core::engine::types::entity_to_bits;
use efeengine_core::input::MouseButton;
use efeengine_core::math::{Quat, Vec2, Vec3, vec2, vec3};
use efeengine_core::mods::{LoadError, LoadInput};
use efeengine_core::prelude::*;
use efeengine_core::scripting::ModuleId;
use efeengine_physics3d::rapier3d::dynamics::RevoluteJointBuilder;
use efeengine_physics3d::rapier3d::math::Vector;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D, SensorEvent3D};

use crate::bot::{Autopilot, BotInput};
use crate::controls::Controls;
use crate::level::{
    ARENA_HALF, BALL_POSITIONS, BALL_RADIUS, BOX_HALF, DOMINO_HALF, FLOOR_THICKNESS, FOUNTAIN_BASE, FOUNTAIN_SPAWN, MAX_THROWN_BALLS,
    PLATFORM_CENTER, PLATFORM_HALF, PLAYER_EYE_OFFSET, PLAYER_HALF_HEIGHT, PLAYER_RADIUS, PLAYER_START, PLAYER_START_PITCH,
    PLAYER_START_YAW, RAMP_X, SEESAW_CENTER, SEESAW_FULCRUM_HALF, SEESAW_PIVOT_Y, SEESAW_PLANK_HALF, THROW_BALL_RADIUS, TRIGGER_CENTER,
    TRIGGER_HALF, domino_positions, pyramid_positions, ramp_vertices, stair_steps, wall_specs,
};

pub const GAME: &str = "physics_playground";
pub const SCRIPT_NAME: &str = "main";
pub const SCRIPT_SOURCE: &str = include_str!("../scripts/main.buke");

const MOVE_SPEED: f32 = 5.4;
const JUMP_SPEED: f32 = 6.2;
const PLAYER_GRAVITY: f32 = 18.0;
const MOUSE_SENS: f32 = 0.0022;
const SHOT_IMPULSE: f32 = 26.0;
/// Most speed one shot may give, so light bodies tip over instead of flying away (m/s).
const SHOT_MAX_SPEED: f32 = 7.0;
const SHOT_RANGE: f32 = 80.0;
const THROW_SPEED: f32 = 14.0;
const TRACER_LIFETIME: f32 = 0.16;

/// Marker component exposed to Büke scripts so the renderer attaches matching meshes.
#[script_component]
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptVisual {
    /// `1` = fountain ball, `2` = patrolling capsule character.
    pub kind: u32,
    pub radius: f32,
    pub half_height: f32,
}

/// Tag identifying which physics entities are cleared on reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArenaTag {
    Static,
    PyramidBox,
    LooseBall,
    Domino,
    SeesawFulcrum,
    SeesawPlank,
    ThrownBall,
    TriggerZone,
}

/// Short-lived shot tracer segment (world space, linear RGBA).
#[derive(Clone, Copy, Debug)]
pub struct ShotTracer {
    pub start: Vec3,
    pub end: Vec3,
    pub ttl: f32,
    pub color: [f32; 4],
}

/// One-shot spark event emitted at raycast hit points (read by `look.rs`).
#[derive(Clone, Copy, Debug)]
pub struct HitSpark {
    pub position: Vec3,
}

/// Player FPS state (capsule center is on the entity's `Transform3D`).
#[derive(Clone, Debug)]
pub struct Player {
    pub controller: CharacterController3D,
    pub camera: Entity,
    pub yaw: f32,
    pub pitch: f32,
    pub wish: Vec2,
    pub jump: bool,
    pub vertical: f32,
    pub grounded: bool,
}

/// Lock-free bridge between `playground.*` Büke host functions and [`Playground`].
#[derive(Clone, Default)]
pub struct ScriptBridge {
    trigger_bits: Arc<AtomicU64>,
    reset_gen: Arc<AtomicI64>,
    script_balls: Arc<AtomicI64>,
    script_reactions: Arc<AtomicI64>,
    bot_x_bits: Arc<AtomicU32>,
    bot_y_bits: Arc<AtomicU32>,
}

impl ScriptBridge {
    pub fn script_balls(&self) -> i64 {
        self.script_balls.load(Ordering::Relaxed)
    }

    pub fn script_reactions(&self) -> i64 {
        self.script_reactions.load(Ordering::Relaxed)
    }

    pub fn bot_position(&self) -> (f32, f32) {
        (f32::from_bits(self.bot_x_bits.load(Ordering::Relaxed)), f32::from_bits(self.bot_y_bits.load(Ordering::Relaxed)))
    }
}

/// Main simulation resource shared by input, fixed-step physics, renderer bridge, and HUD.
pub struct Playground {
    pub player: Entity,
    pub camera: Entity,
    pub trigger: Entity,
    pub pyramid_boxes: Vec<Entity>,
    pub dominoes: Vec<Entity>,
    pub seesaw_fulcrum: Entity,
    pub seesaw_plank: Entity,
    pub seesaw_joined: bool,
    pub thrown_balls: VecDeque<Entity>,
    pub trigger_inside: Vec<Entity>,
    pub trigger_entries: u32,
    pub wireframe: bool,
    pub autoplay: bool,
    pub bot: Autopilot,
    pub tracers: Vec<ShotTracer>,
    pub pending_shots: u32,
    pub pending_throws: u32,
    pub pending_reset: bool,
    pub sparks: Vec<HitSpark>,
    pub bridge: ScriptBridge,
    pub reset_count: i64,
    pub body_count: usize,
    pub fps: f32,
    pub fps_smooth_timer: f32,
    pub fps_frames: u32,
}

impl Playground {
    pub fn is_trigger_active(&self) -> bool {
        !self.trigger_inside.is_empty()
    }

    pub fn camera_pose(&self, world: &World) -> (Vec3, Vec3) {
        let player_pos = world.get::<&Transform3D>(self.player).map_or(PLAYER_START, |t| Vec3::from_array(t.position));
        let (yaw, pitch) = world.get::<&Player>(self.player).map_or((0.0, 0.0), |p| (p.yaw, p.pitch));
        let eye = player_pos + vec3(0.0, PLAYER_EYE_OFFSET, 0.0);
        let dir = (Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch)) * Vec3::NEG_Z;
        (eye, dir.normalize_or_zero())
    }
}

/// Register `ScriptVisual` and the `playground` Büke namespace.
pub fn register_script_api(engine: &mut Engine) -> ScriptBridge {
    engine.set_game_name(GAME);
    engine.register::<ScriptVisual>().expect("register ScriptVisual");
    engine
        .define_namespace("playground", 1, GAME, "Bridge helpers for the physics_playground Büke script.")
        .expect("define namespace playground");
    let bridge = ScriptBridge::default();

    let tb = bridge.trigger_bits.clone();
    engine
        .register_host_fn(
            HostFn::new("playground", "trigger_entity").doc("Current trigger zone entity.").result("entity", ApiType::Entity),
            move |_c, _a, r| {
                r.set_entity(0, tb.load(Ordering::Relaxed))?;
                Ok(HostOk::Continue)
            },
        )
        .expect("register trigger_entity");

    let rg = bridge.reset_gen.clone();
    engine
        .register_host_fn(
            HostFn::new("playground", "reset_gen").doc("Monotonic reset counter.").result("gen", ApiType::I64),
            move |_c, _a, r| {
                r.set_i64(0, rg.load(Ordering::Relaxed))?;
                Ok(HostOk::Continue)
            },
        )
        .expect("register reset_gen");

    for (name, val) in [("fountain_x", FOUNTAIN_SPAWN.x), ("fountain_y", FOUNTAIN_SPAWN.y), ("fountain_z", FOUNTAIN_SPAWN.z)] {
        engine
            .register_host_fn(
                HostFn::new("playground", name).doc("Fountain spawn coordinate.").result("v", ApiType::F32),
                move |_c, _a, r| {
                    r.set_f32(0, val)?;
                    Ok(HostOk::Continue)
                },
            )
            .expect("register fountain coord");
    }

    let sb = bridge.clone();
    engine
        .register_host_fn(
            HostFn::new("playground", "report")
                .doc("Publish script fountain ball count, sensor reactions, and patrol bot X/Y.")
                .param("balls", ApiType::I64)
                .param("reactions", ApiType::I64)
                .param("bot_x", ApiType::F32)
                .param("bot_y", ApiType::F32),
            move |_c, a, _r| {
                sb.script_balls.store(a.i64(0)?, Ordering::Relaxed);
                sb.script_reactions.store(a.i64(1)?, Ordering::Relaxed);
                sb.bot_x_bits.store(a.f32(2)?.to_bits(), Ordering::Relaxed);
                sb.bot_y_bits.store(a.f32(3)?.to_bits(), Ordering::Relaxed);
                Ok(HostOk::Continue)
            },
        )
        .expect("register report");

    bridge
}

/// Compile and load the embedded Büke script.
pub fn load_script(engine: &mut Engine) -> Result<ModuleId, LoadError> {
    let files = MemSource::new().with("main.buke", SCRIPT_SOURCE);
    Ok(engine.load_input(LoadInput::Buke { name: SCRIPT_NAME, files: &files, root: "main.buke" })?.id())
}

/// Spawn all static arena geometry (floor, walls, stairs, ramp, platform, fountain pedestal).
fn spawn_arena(world: &mut World) {
    // Floor with top at y = 0.0.
    world.spawn((
        ArenaTag::Static,
        Transform3D::from_position(vec3(0.0, -FLOOR_THICKNESS * 0.5, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(ARENA_HALF, FLOOR_THICKNESS * 0.5, ARENA_HALF).with_friction(0.75),
    ));

    for (pos, half) in wall_specs() {
        world.spawn((
            ArenaTag::Static,
            Transform3D::from_position(pos),
            RigidBody3D::fixed(),
            Collider3D::cuboid(half.x, half.y, half.z).with_friction(0.6),
        ));
    }

    for (pos, half) in stair_steps() {
        world.spawn((
            ArenaTag::Static,
            Transform3D::from_position(pos),
            RigidBody3D::fixed(),
            Collider3D::cuboid(half.x, half.y, half.z).with_friction(0.75),
        ));
    }

    // Shared elevated platform.
    world.spawn((
        ArenaTag::Static,
        Transform3D::from_position(PLATFORM_CENTER),
        RigidBody3D::fixed(),
        Collider3D::cuboid(PLATFORM_HALF.x, PLATFORM_HALF.y, PLATFORM_HALF.z).with_friction(0.75),
    ));

    // Ramp wedge matching exact convex hull vertices.
    let ramp_pts = ramp_vertices().to_vec();
    world.spawn((
        ArenaTag::Static,
        Transform3D::from_position(vec3(RAMP_X, 0.0, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::convex_hull(ramp_pts).with_friction(0.75),
    ));

    // Fountain pedestal rim + spout column (script spawns balls above FOUNTAIN_SPAWN).
    world.spawn((
        ArenaTag::Static,
        Transform3D::from_position(FOUNTAIN_BASE + vec3(0.0, 0.2, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cylinder(0.2, 1.35).with_friction(0.6),
    ));
    world.spawn((
        ArenaTag::Static,
        Transform3D::from_position(FOUNTAIN_BASE + vec3(0.0, 1.2, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cylinder(1.0, 0.28).with_friction(0.5),
    ));
}

/// Spawn dynamic props (pyramid boxes, loose balls, dominoes, seesaw, trigger sensor).
fn spawn_dynamic_props(world: &mut World) -> (Entity, Vec<Entity>, Vec<Entity>, Entity, Entity) {
    let mut pyramid_boxes = Vec::new();
    for pos in pyramid_positions() {
        let e = world.spawn((
            ArenaTag::PyramidBox,
            Transform3D::from_position(pos),
            RigidBody3D::dynamic().with_damping(0.08, 0.12),
            Collider3D::cuboid(BOX_HALF, BOX_HALF, BOX_HALF).with_friction(0.72).with_restitution(0.08).with_density(1.2),
        ));
        pyramid_boxes.push(e);
    }

    for pos in BALL_POSITIONS {
        world.spawn((
            ArenaTag::LooseBall,
            Transform3D::from_position(pos),
            RigidBody3D::dynamic().with_damping(0.06, 0.1),
            Collider3D::ball(BALL_RADIUS).with_friction(0.5).with_restitution(0.65).with_density(1.0),
        ));
    }

    let mut dominoes = Vec::new();
    for pos in domino_positions() {
        let e = world.spawn((
            ArenaTag::Domino,
            Transform3D::from_position(pos),
            RigidBody3D::dynamic().with_damping(0.05, 0.05),
            Collider3D::cuboid(DOMINO_HALF.x, DOMINO_HALF.y, DOMINO_HALF.z).with_friction(0.55).with_restitution(0.05).with_density(1.0),
        ));
        dominoes.push(e);
    }

    let seesaw_fulcrum = world.spawn((
        ArenaTag::SeesawFulcrum,
        Transform3D::from_position(vec3(SEESAW_CENTER.x, SEESAW_FULCRUM_HALF.y, SEESAW_CENTER.z)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(SEESAW_FULCRUM_HALF.x, SEESAW_FULCRUM_HALF.y, SEESAW_FULCRUM_HALF.z).with_friction(0.6),
    ));
    let seesaw_plank = world.spawn((
        ArenaTag::SeesawPlank,
        Transform3D::from_position(vec3(SEESAW_CENTER.x, SEESAW_PIVOT_Y, SEESAW_CENTER.z)),
        RigidBody3D::dynamic().with_can_sleep(false).with_damping(0.15, 0.35),
        Collider3D::cuboid(SEESAW_PLANK_HALF.x, SEESAW_PLANK_HALF.y, SEESAW_PLANK_HALF.z).with_friction(0.6).with_density(1.0),
    ));

    // Drop a small ball off-center onto the seesaw left side so it visibly responds.
    world.spawn((
        ArenaTag::LooseBall,
        Transform3D::from_position(vec3(SEESAW_CENTER.x - 1.5, SEESAW_PIVOT_Y + 0.65, SEESAW_CENTER.z)),
        RigidBody3D::dynamic().with_damping(0.06, 0.1),
        Collider3D::ball(0.28).with_friction(0.6).with_restitution(0.35).with_density(2.2),
    ));

    let trigger = world.spawn((
        ArenaTag::TriggerZone,
        Transform3D::from_position(TRIGGER_CENTER),
        RigidBody3D::fixed(),
        Collider3D::cuboid(TRIGGER_HALF.x, TRIGGER_HALF.y, TRIGGER_HALF.z).with_sensor(true),
    ));

    (trigger, pyramid_boxes, dominoes, seesaw_fulcrum, seesaw_plank)
}

fn spawn_player(world: &mut World) -> (Entity, Entity) {
    let controller = CharacterController3D {
        half_height: PLAYER_HALF_HEIGHT,
        radius: PLAYER_RADIUS,
        step_height: Some(0.35),
        max_slope_climb_angle: 45.0f32.to_radians(),
        min_slope_slide_angle: 45.0f32.to_radians(),
        snap_to_ground: Some(0.25),
        ..CharacterController3D::default()
    };
    let start = Transform3D::from_position(PLAYER_START);
    let mut cam_t = Transform3D::from_position(vec3(0.0, PLAYER_EYE_OFFSET, 0.0));
    cam_t.set_rotation(Quat::from_rotation_y(PLAYER_START_YAW) * Quat::from_rotation_x(PLAYER_START_PITCH));
    let camera = world.spawn((Camera::perspective_3d(), cam_t));
    let player = world.spawn((
        start,
        PreviousTransform3D::new(start),
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(PLAYER_HALF_HEIGHT, PLAYER_RADIUS),
        Player {
            controller,
            camera,
            yaw: PLAYER_START_YAW,
            pitch: PLAYER_START_PITCH,
            wish: Vec2::ZERO,
            jump: false,
            vertical: 0.0,
            grounded: true,
        },
    ));
    world.insert_one(camera, Parent::new(player)).expect("attach camera to player");
    (player, camera)
}

/// Install physics, arena, player, Büke script, and simulation systems (headless-safe).
pub fn setup_headless(engine: &mut Engine, controls: &Controls) {
    if !engine.has_plugin("efeengine-physics3d") {
        engine.add_plugin(Physics3DPlugin::new()).expect("physics3d");
    }
    let bridge = register_script_api(engine);
    spawn_arena(engine.world_mut());
    let (trigger, pyramid_boxes, dominoes, seesaw_fulcrum, seesaw_plank) = spawn_dynamic_props(engine.world_mut());
    let (player, camera) = spawn_player(engine.world_mut());
    bridge.trigger_bits.store(entity_to_bits(trigger), Ordering::Relaxed);

    engine.insert_resource(Playground {
        player,
        camera,
        trigger,
        pyramid_boxes,
        dominoes,
        seesaw_fulcrum,
        seesaw_plank,
        seesaw_joined: false,
        thrown_balls: VecDeque::new(),
        trigger_inside: Vec::new(),
        trigger_entries: 0,
        wireframe: controls.wireframe,
        autoplay: controls.autoplay,
        bot: Autopilot::default(),
        tracers: Vec::new(),
        pending_shots: 0,
        pending_throws: 0,
        pending_reset: false,
        sparks: Vec::new(),
        bridge,
        reset_count: 0,
        body_count: 0,
        fps: 0.0,
        fps_smooth_timer: 0.0,
        fps_frames: 0,
    });

    if let Err(e) = load_script(engine) {
        global_error(&format!("[{GAME}] failed to load scripts/main.buke: {e}"));
    }

    engine.add_system(Stage::PreUpdate, gather_input).name("pp_input");
    engine.add_system(Stage::FixedUpdate, move_player).name("pp_move_player").order(order::PHYSICS - 10);
    // Run outside the script lending window (`order::SCRIPTS - 1 ..= order::SCRIPTS + 1`).
    engine.add_system(Stage::Update, physics_actions).name("pp_actions").order(order::EARLY);
    engine.add_system(Stage::PostUpdate, post_step_updates).name("pp_post");
}

fn gather_input(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    let input = cx.game_input();
    let toggle_wireframe = input.just_pressed(KeyCode::F1);
    let reset = input.just_pressed(KeyCode::R);
    let jump = input.just_pressed(KeyCode::Space);
    let lmb = input.mouse_just_pressed(MouseButton::Left);
    let rmb = input.mouse_just_pressed(MouseButton::Right);
    let throw_key = input.just_pressed(KeyCode::F);
    let escape = input.just_pressed(KeyCode::Escape);
    let (dx, dy) = input.mouse_delta();
    let axis = |neg, pos| input.pressed(pos) as i32 as f32 - input.pressed(neg) as i32 as f32;
    let wish = vec2(
        axis(KeyCode::A, KeyCode::D) + axis(KeyCode::Left, KeyCode::Right),
        axis(KeyCode::S, KeyCode::W) + axis(KeyCode::Down, KeyCode::Up),
    );
    let was_locked = cx.input.is_cursor_grabbed();

    let (autoplay, player_e, cam_e) = match cx.resources.get::<Playground>() {
        Some(pg) => (pg.autoplay, pg.player, pg.camera),
        None => return,
    };

    if !autoplay {
        if lmb && !was_locked {
            cx.commands.set_cursor_grab(true);
        }
        if escape && was_locked {
            cx.commands.set_cursor_grab(false);
        }
    }

    let player_pos = cx.world.get::<&Transform3D>(player_e).map_or(PLAYER_START, |t| Vec3::from_array(t.position));
    let bot_out: Option<BotInput> =
        if autoplay { cx.resources.get_mut::<Playground>().map(|pg| pg.bot.step(dt, player_pos)) } else { None };

    if let Some(pg) = cx.resources.get_mut::<Playground>() {
        if toggle_wireframe {
            pg.wireframe = !pg.wireframe;
        }
        if reset {
            pg.pending_reset = true;
        }
        if let Some(bot) = bot_out {
            pg.wireframe = bot.wireframe;
            if bot.shoot {
                pg.pending_shots += 1;
            }
            if bot.throw_ball {
                pg.pending_throws += 1;
            }
        } else {
            if lmb && was_locked {
                pg.pending_shots += 1;
            }
            if rmb || throw_key {
                pg.pending_throws += 1;
            }
        }
    }

    let mut look = None;
    if let Ok(mut player) = cx.world.get::<&mut Player>(player_e) {
        if let Some(bot) = bot_out {
            player.yaw = bot.yaw;
            player.pitch = bot.pitch;
            player.wish = bot.wish;
            player.jump |= bot.jump;
        } else {
            if was_locked {
                player.yaw -= dx * MOUSE_SENS;
                player.pitch = (player.pitch - dy * MOUSE_SENS).clamp(-1.48, 1.48);
            }
            player.wish = wish.clamp_length_max(1.0);
            player.jump |= jump;
        }
        look = Some(Quat::from_rotation_y(player.yaw) * Quat::from_rotation_x(player.pitch));
    }
    if let Some(rot) = look
        && let Ok(mut cam_t) = cx.world.get::<&mut Transform3D>(cam_e)
    {
        cam_t.set_rotation(rot);
    }
}

fn move_player(cx: &mut Ctx<'_>) {
    let dt = cx.time.fixed_delta();
    let Some(player_e) = cx.resources.get::<Playground>().map(|p| p.player) else { return };
    let Some(physics) = cx.resources.get::<Physics3D>() else { return };
    let (Ok(mut tr), Ok(mut player)) = (cx.world.get::<&mut Transform3D>(player_e), cx.world.get::<&mut Player>(player_e)) else {
        return;
    };
    let forward_local = vec3(player.wish.x, 0.0, -player.wish.y);
    let run = (Quat::from_rotation_y(player.yaw) * forward_local).normalize_or_zero() * MOVE_SPEED;
    if player.grounded && player.vertical <= 0.0 {
        player.vertical = if player.jump { JUMP_SPEED } else { 0.0 };
    } else {
        player.vertical -= PLAYER_GRAVITY * dt;
    }
    player.jump = false;
    let desired = (run + Vec3::Y * player.vertical) * dt;
    let filter = QueryFilter3D::new().exclude(player_e);
    let position = Vec3::from_array(tr.position);
    if let Ok(moved) = player.controller.move_pure(&physics, position, desired, dt, &filter) {
        player.grounded = moved.grounded;
        if player.vertical > 0.0 && moved.translation.y < desired.y * 0.5 {
            player.vertical = 0.0;
        }
        tr.position = moved.position.to_array();
    }
}

/// Apply reset, attach the seesaw revolute joint once handles exist, fire queued shots/throws,
/// and update trigger sensor counts. Runs before `order::SCRIPTS - 1`.
fn physics_actions(cx: &mut Ctx<'_>) {
    let (do_reset, shots, throws, player_e, seesaw_pair, trigger_e) = match cx.resources.get_mut::<Playground>() {
        Some(pg) => {
            let r = std::mem::take(&mut pg.pending_reset);
            let s = std::mem::take(&mut pg.pending_shots);
            let th = std::mem::take(&mut pg.pending_throws);
            (r, s, th, pg.player, (!pg.seesaw_joined).then_some((pg.seesaw_fulcrum, pg.seesaw_plank)), pg.trigger)
        }
        None => return,
    };

    if do_reset {
        reset_scene(cx);
        return;
    }

    // Create the seesaw hinge once both bodies are registered in Rapier.
    if let Some((fulcrum, plank)) = seesaw_pair {
        let joined = if let Some(physics) = cx.resources.get_mut::<Physics3D>() {
            if let (Some(a), Some(b)) = (physics.body_handle(fulcrum), physics.body_handle(plank)) {
                let offset_y = SEESAW_PIVOT_Y - SEESAW_FULCRUM_HALF.y;
                let joint = RevoluteJointBuilder::new(Vector::Z).local_anchor1(Vector::new(0.0, offset_y, 0.0)).local_anchor2(Vector::ZERO);
                physics.impulse_joints_mut().insert(a, b, joint, true);
                true
            } else {
                false
            }
        } else {
            false
        };
        if joined && let Some(pg) = cx.resources.get_mut::<Playground>() {
            pg.seesaw_joined = true;
        }
    }

    // Raycast shots.
    if shots > 0 {
        let (eye, dir) = cx.resources.get::<Playground>().map_or((Vec3::ZERO, Vec3::NEG_Z), |pg| pg.camera_pose(cx.world));
        for _ in 0..shots {
            let filter = QueryFilter3D::new().exclude(player_e);
            let hit = cx.resources.get::<Physics3D>().and_then(|p| p.cast_ray(eye, dir, SHOT_RANGE, true, &filter));
            let end = hit.map_or(eye + dir * 24.0, |h| h.point);
            let tracer_start = eye + dir * 0.6 + vec3(0.0, -0.15, 0.0);
            if let Some(hit) = hit {
                let target = hit.body.unwrap_or(hit.entity);
                if let Some(physics) = cx.resources.get_mut::<Physics3D>()
                    && let Some(handle) = physics.body_handle(target)
                    && let Some(body) = physics.bodies_mut().get_mut(handle)
                    && body.is_dynamic()
                {
                    let imp = dir * SHOT_IMPULSE.min(body.mass() * SHOT_MAX_SPEED);
                    let pt = hit.point;
                    body.apply_impulse_at_point(Vector::new(imp.x, imp.y, imp.z), Vector::new(pt.x, pt.y, pt.z), true);
                }
                if let Some(pg) = cx.resources.get_mut::<Playground>() {
                    pg.sparks.push(HitSpark { position: hit.point });
                }
            }
            if let Some(pg) = cx.resources.get_mut::<Playground>() {
                pg.tracers.push(ShotTracer { start: tracer_start, end, ttl: TRACER_LIFETIME, color: [1.0, 0.85, 0.25, 1.0] });
            }
        }
    }

    // Thrown dynamic balls (capped at MAX_THROWN_BALLS).
    if throws > 0 {
        let (eye, dir) = cx.resources.get::<Playground>().map_or((Vec3::ZERO, Vec3::NEG_Z), |pg| pg.camera_pose(cx.world));
        for _ in 0..throws {
            let spawn_pos = eye + dir * 1.1;
            let ball = cx.world.spawn((
                ArenaTag::ThrownBall,
                Transform3D::from_position(spawn_pos),
                RigidBody3D::dynamic().with_linear_velocity(dir * THROW_SPEED).with_ccd(true).with_damping(0.04, 0.08),
                Collider3D::ball(THROW_BALL_RADIUS).with_friction(0.45).with_restitution(0.62).with_density(1.4),
            ));
            if let Some(pg) = cx.resources.get_mut::<Playground>() {
                pg.thrown_balls.push_back(ball);
                while pg.thrown_balls.len() > MAX_THROWN_BALLS {
                    if let Some(old) = pg.thrown_balls.pop_front() {
                        cx.commands.despawn(old);
                    }
                }
            }
        }
    }

    // Process sensor events for the trigger zone.
    let sensor_events: Vec<SensorEvent3D> = cx.events::<SensorEvent3D>().iter().copied().collect();
    if let Some(pg) = cx.resources.get_mut::<Playground>() {
        for ev in sensor_events {
            match ev {
                SensorEvent3D::Entered { sensor, other, .. } if sensor == trigger_e => {
                    if !pg.trigger_inside.contains(&other) {
                        pg.trigger_inside.push(other);
                        pg.trigger_entries += 1;
                    }
                }
                SensorEvent3D::Exited { sensor, other, .. } if sensor == trigger_e => {
                    pg.trigger_inside.retain(|&e| e != other);
                }
                _ => {}
            }
        }
        pg.trigger_inside.retain(|&e| cx.world.contains(e));
    }
}

/// Despawn dynamic + script entities, respawn props cleanly, reset player pose and counters.
fn reset_scene(cx: &mut Ctx<'_>) {
    let mut to_despawn: Vec<Entity> =
        cx.world.query::<(Entity, &ArenaTag)>().iter().filter(|(_, tag)| **tag != ArenaTag::Static).map(|(e, _)| e).collect();
    let parents: Vec<u64> = to_despawn.iter().map(|&e| entity_to_bits(e)).collect();
    for (child, parent) in cx.world.query::<(Entity, &Parent)>().iter() {
        if parents.contains(&parent.entity) {
            to_despawn.push(child);
        }
    }
    to_despawn.extend(cx.world.query::<(Entity, &ScriptVisual)>().iter().map(|(e, _)| e));
    for e in to_despawn {
        let _ = cx.world.despawn(e);
    }

    let (trigger, pyramid_boxes, dominoes, seesaw_fulcrum, seesaw_plank) = spawn_dynamic_props(cx.world);
    let (player_e, cam_e) = match cx.resources.get::<Playground>() {
        Some(pg) => (pg.player, pg.camera),
        None => return,
    };

    if let Ok(mut tr) = cx.world.get::<&mut Transform3D>(player_e) {
        tr.position = PLAYER_START.to_array();
    }
    if let Ok(mut prev) = cx.world.get::<&mut PreviousTransform3D>(player_e) {
        *prev = PreviousTransform3D::new(Transform3D::from_position(PLAYER_START));
    }
    if let Ok(mut player) = cx.world.get::<&mut Player>(player_e) {
        player.yaw = PLAYER_START_YAW;
        player.pitch = PLAYER_START_PITCH;
        player.wish = Vec2::ZERO;
        player.jump = false;
        player.vertical = 0.0;
        player.grounded = true;
    }
    if let Ok(mut cam_t) = cx.world.get::<&mut Transform3D>(cam_e) {
        cam_t.set_rotation(Quat::from_rotation_y(PLAYER_START_YAW) * Quat::from_rotation_x(PLAYER_START_PITCH));
    }

    if let Some(pg) = cx.resources.get_mut::<Playground>() {
        pg.trigger = trigger;
        pg.pyramid_boxes = pyramid_boxes;
        pg.dominoes = dominoes;
        pg.seesaw_fulcrum = seesaw_fulcrum;
        pg.seesaw_plank = seesaw_plank;
        pg.seesaw_joined = false;
        pg.thrown_balls.clear();
        pg.trigger_inside.clear();
        pg.trigger_entries = 0;
        pg.tracers.clear();
        pg.sparks.clear();
        pg.bot.reset();
        pg.reset_count += 1;
        pg.bridge.trigger_bits.store(entity_to_bits(trigger), Ordering::Relaxed);
        pg.bridge.reset_gen.store(pg.reset_count, Ordering::Relaxed);
    }
}

fn post_step_updates(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    let count = cx.resources.get::<Physics3D>().map_or(0, |p| p.body_count());
    let Some(pg) = cx.resources.get_mut::<Playground>() else { return };
    pg.body_count = count;
    for tr in &mut pg.tracers {
        tr.ttl -= dt;
    }
    pg.tracers.retain(|tr| tr.ttl > 0.0);
    pg.fps_frames += 1;
    pg.fps_smooth_timer += dt;
    if pg.fps_smooth_timer >= 0.25 {
        pg.fps = pg.fps_frames as f32 / pg.fps_smooth_timer;
        pg.fps_frames = 0;
        pg.fps_smooth_timer = 0.0;
    }
}
