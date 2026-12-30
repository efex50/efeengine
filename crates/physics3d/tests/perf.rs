//! Incremental sync correctness (non-physics ancestors) and ignored release timing benchmarks.

use std::time::Instant;

use efeengine_core::engine::config::EngineConfig;
use efeengine_core::prelude::*;
use efeengine_physics3d::{Collider3D, Physics3D, Physics3DPlugin, QueryFilter3D, RigidBody3D};

const DT: f64 = 1.0 / 60.0;

fn engine() -> Engine {
    let mut e = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    e.add_plugin(Physics3DPlugin::new()).expect("plugin");
    e.run_frames(1, DT);
    e
}

// Finding A correctness: moving/reparenting/despawning ancestors without physics must update physics descendants.
#[test]
fn non_physics_ancestor_moves_and_reparents_update_physics_descendants() {
    let mut e = engine();
    let root = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)),));
    let mid = e.world_mut().spawn((Parent::new(root), Transform3D::from_position(vec3(1.0, 0.0, 0.0))));
    let leaf = e.world_mut().spawn((Parent::new(mid), Transform3D::from_position(vec3(0.0, 2.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(2, DT);

    // Move root (no physics components on root or mid).
    e.world_mut().get::<&mut Transform3D>(root).unwrap().position = [10.0, 0.0, 0.0];
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let hit = p.cast_ray(vec3(11.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).expect("moved descendant");
        assert_eq!(hit.entity, leaf);
    }

    // Add a grandparent above root by inserting Parent onto root.
    let grand = e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 5.0)),));
    e.world_mut().insert_one(root, Parent::new(grand)).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let hit = p.cast_ray(vec3(11.0, 5.0, 5.0), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).expect("grandparented descendant");
        assert_eq!(hit.entity, leaf);
    }

    // Despawn grand -> root becomes root again (at 10,0,0), so leaf returns to (11,2,0).
    e.world_mut().despawn(grand).unwrap();
    e.run_frames(2, DT);
    {
        let p = e.resources().get::<Physics3D>().unwrap();
        let hit =
            p.cast_ray(vec3(11.0, 5.0, 0.0), Vec3::NEG_Y, 10.0, true, &QueryFilter3D::new()).expect("detached grandparent descendant");
        assert_eq!(hit.entity, leaf);
    }
}

#[test]
#[ignore = "timing; run with --release --nocapture"]
fn sleeping_dynamic_bodies_idle_cost() {
    let mut e = engine();
    e.world_mut().spawn((Transform3D::from_position(vec3(0.0, -0.5, 0.0)), RigidBody3D::fixed(), Collider3D::cuboid(500.0, 0.5, 500.0)));
    for i in 0..5000 {
        let x = (i % 100) as f32 * 2.0 - 100.0;
        let z = (i / 100) as f32 * 2.0 - 50.0;
        e.world_mut().spawn((Transform3D::from_position(vec3(x, 0.5, z)), RigidBody3D::dynamic(), Collider3D::cuboid(0.4, 0.4, 0.4)));
    }
    e.run_frames(240, DT);
    let t = Instant::now();
    e.run_frames(200, DT);
    println!("5000 sleeping dynamic bodies: {:?} per frame", t.elapsed() / 200);
}

#[test]
#[ignore = "timing; run with --release --nocapture"]
fn non_physics_transforms_idle_cost() {
    let mut base = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    for i in 0..20_000 {
        base.world_mut().spawn((Transform3D::from_position(vec3((i % 200) as f32, 0.0, (i / 200) as f32)),));
    }
    base.run_frames(10, DT);
    let tb = Instant::now();
    base.run_frames(200, DT);
    let without_plugin = tb.elapsed() / 200;

    let mut e = engine();
    for i in 0..20_000 {
        e.world_mut().spawn((Transform3D::from_position(vec3((i % 200) as f32, 0.0, (i / 200) as f32)),));
    }
    e.world_mut().spawn((Transform3D::from_position(vec3(0.0, 0.0, 0.0)), Collider3D::ball(0.5)));
    e.run_frames(10, DT);
    let t = Instant::now();
    e.run_frames(200, DT);
    let with_plugin = t.elapsed() / 200;
    println!("20000 non-physics Transform3D entities: without={without_plugin:?}, with={with_plugin:?} per frame");
}
