//! Headless 3D physics example: stacked boxes, a stair-climbing character controller, and a
//! sensor trigger at the top of the stairs.

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{CharacterController3D, Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D, SensorEvent3D};

/// Observable summary of a simulation run (printed by `main` and asserted by `tests/smoke.rs`).
#[derive(Clone, Debug, Default)]
pub struct DemoState {
    pub boxes: Vec<Entity>,
    pub character_entity: Option<Entity>,
    pub controller: CharacterController3D,
    pub character_pos: Vec3,
    pub character_grounded: bool,
    pub sensor_entity: Option<Entity>,
    pub sensor_entries: usize,
    pub ticks: u32,
}

/// Build a headless engine running the physics3d demo scene.
pub fn build_demo() -> Result<Engine, Box<dyn std::error::Error>> {
    let mut engine = Engine::with_config(EngineConfig::headless())?;
    engine.add_plugin(Physics3DPlugin::new())?;

    // Floor at y = 0.
    engine.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(20.0, 0.5, 20.0)));

    // 3 stacked dynamic boxes off to the side.
    let mut boxes = Vec::new();
    for i in 0..3 {
        let e = engine.world_mut().spawn((
            Transform3D::from_position(vec3(-3.0, 0.5 + i as f32 * 1.02, 0.0)),
            RigidBody3D::dynamic(),
            Collider3D::cuboid(0.5, 0.5, 0.5).with_friction(0.8),
        ));
        boxes.push(e);
    }

    // 3-step staircase rising along +X (0.25m high per step) plus a top landing.
    for i in 0..3 {
        let h = 0.25 * (i + 1) as f32;
        engine.world_mut().spawn((
            Transform3D::from_position(vec3(1.5 + i as f32 * 0.6 + 0.3, h * 0.5, 0.0)),
            RigidBody3D::fixed(),
            Collider3D::cuboid(0.3, h * 0.5, 1.5),
        ));
    }
    engine.world_mut().spawn((
        Transform3D::from_position(vec3(4.8, 0.375, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(1.5, 0.375, 1.5),
    ));

    // Sensor trigger sitting on the top landing.
    let sensor = engine.world_mut().spawn((
        Transform3D::from_position(vec3(4.5, 1.25, 0.0)),
        RigidBody3D::fixed(),
        Collider3D::cuboid(0.6, 0.5, 1.0).with_sensor(true),
    ));

    // Kinematic proxy for the character so it triggers the sensor volume.
    let controller = CharacterController3D::default();
    let start_pos = vec3(0.0, controller.total_height() * 0.5, 0.0);
    let character_entity = engine.world_mut().spawn((
        Transform3D::from_position(start_pos),
        RigidBody3D::kinematic_position(),
        Collider3D::capsule_y(controller.half_height, controller.radius),
    ));

    engine.insert_resource(DemoState {
        boxes,
        character_entity: Some(character_entity),
        controller,
        character_pos: start_pos,
        character_grounded: false,
        sensor_entity: Some(sensor),
        sensor_entries: 0,
        ticks: 0,
    });

    // Move the character before physics steps in FixedUpdate.
    engine
        .add_system(Stage::FixedUpdate, |cx| {
            let dt = cx.time.fixed_delta();
            let (ctrl, pos, char_e) = {
                let state = cx.resources.get::<DemoState>().expect("DemoState");
                (state.controller, state.character_pos, state.character_entity)
            };
            let Some(char_e) = char_e else { return };
            let filter = QueryFilter3D::new().exclude(char_e);
            let moved = {
                let physics = cx.resources.get::<Physics3D>().expect("Physics3D");
                ctrl.move_pure(&physics, pos, vec3(1.8 * dt, -4.0 * dt, 0.0), dt, &filter)
            };
            if let Ok(res) = moved {
                if let Ok(mut t) = cx.world.get::<&mut Transform3D>(char_e) {
                    t.position = res.position.to_array();
                }
                if let Some(state) = cx.resources.get_mut::<DemoState>() {
                    state.character_pos = res.position;
                    state.character_grounded = res.grounded;
                    state.ticks += 1;
                }
            }
        })
        .order(order::PHYSICS - 10)
        .name("demo_character_move");

    // Count sensor entries emitted by Physics3DPlugin.
    engine.add_system(Stage::Update, |cx| {
        let events: Vec<SensorEvent3D> = cx.events::<SensorEvent3D>().iter().copied().collect();
        if let Some(state) = cx.resources.get_mut::<DemoState>() {
            for ev in events {
                if let SensorEvent3D::Entered { sensor, other, .. } = ev
                    && Some(sensor) == state.sensor_entity
                    && Some(other) == state.character_entity
                {
                    state.sensor_entries += 1;
                }
            }
        }
    });

    Ok(engine)
}
