//! A character that stands on the floor and touches the tip of an overhang with its side stays grounded.

use efeengine_core::hecs::World;
use efeengine_core::math::Vec2;
use efeengine_core::prelude::Transform;
use efeengine_physics2d::{CharacterController2D, Collider2D, Physics2D, Physics2DConfig, QueryFilter2D, RigidBody2D};

const DT: f32 = 1.0 / 60.0;

#[test]
fn touching_an_overhang_does_not_hide_the_floor() {
    for tip_y in [0.3f32, 0.5, 0.7, 0.8, 0.85, 0.88, 0.95] {
        let mut world = World::new();
        world.spawn((Transform::from_position(Vec2::new(0.0, -0.5)), RigidBody2D::fixed(), Collider2D::cuboid(10.0, 0.5)));
        let overhang = Collider2D::segment(Vec2::new(1.0, tip_y), Vec2::new(3.0, tip_y + 0.1));
        world.spawn((Transform::default(), RigidBody2D::fixed(), overhang));
        let mut physics = Physics2D::new(Physics2DConfig { gravity: Vec2::new(0.0, -20.0), ..Physics2DConfig::meters() });
        physics.sync(&world);
        let character = CharacterController2D { half_height: 0.3, radius: 0.2, offset: 0.0056, ..Default::default() };
        for i in 0..100u8 {
            let mut pos = Vec2::new(0.2 + 0.002 * f32::from(i), 0.9);
            let vx = 2.0 + 0.006 * f32::from(i);
            let mut vy = 0.0f32;
            for tick in 0..90 {
                vy -= 20.0 * DT;
                let moved = character.move_pure(&physics, pos, Vec2::new(vx, vy) * DT, DT, &QueryFilter2D::new()).unwrap();
                pos = moved.position;
                if moved.grounded {
                    vy = 0.0;
                }
                assert!(moved.grounded || tick < 60, "tip at {tip_y}, run {i}, tick {tick}: in the air at {pos:?}");
            }
        }
    }
}
