//! Small top-down scene authored as synchronized physics colliders.

use efeengine_core::math::Vec2;
use efeengine_core::prelude::{Transform, World};
use efeengine_navigation::adapters::physics2d::{Capture2D, capture};
use efeengine_navigation::adapters::{AdapterLimits, SourceFilter, SourceSelection};
use efeengine_navigation::{BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, Polygon2, TopDownBakeConfig};
use efeengine_physics2d::{Collider2D, Physics2D, Physics2DConfig};

/// Return the uncarved bake input, config and limits for the `colliders2d` demo scene.
pub(crate) fn source() -> Result<(BakeInput, BakeConfig, BakeLimits), Box<dyn std::error::Error>> {
    let mut world = World::new();
    for (collider, position, rotation) in [
        (Collider2D::cuboid(2.1, 0.75), Vec2::new(-3., -1.), 0.52),
        (Collider2D::ball(1.65), Vec2::new(1., 3.), 0.),
        (Collider2D::capsule_y(1.7, 0.7), Vec2::new(4., -2.), -0.78),
    ] {
        world.spawn((collider, Transform { position, rotation, ..Transform::default() }));
    }
    let mut physics = Physics2D::new(Physics2DConfig::top_down());
    physics.sync(&world);
    let cfg = BakeConfig::top_down(0.3).with_top_down(TopDownBakeConfig::new(0.3).with_cell_sizes(0.125, 1.));
    let filter = SourceFilter {
        select: Some(&|_| Some(SourceSelection { required: true, ..SourceSelection::default() })),
        ..SourceFilter::default()
    };
    let geometry = capture(&world, &physics, Capture2D::new(cfg.quantizer, 0.025), AdapterLimits::default(), filter)?.finish()?;
    let input = geometry.into_top_down(vec![Polygon2::rect(-10., -10., 10., 10., 0, 0)]);
    Ok((BakeInput::TopDown2D(input), cfg, BakeLimits::default()))
}

pub(crate) fn bake() -> Result<BakedMap, Box<dyn std::error::Error>> {
    let (input, cfg, limits) = source()?;
    let mut job = BakeJob::new(input, cfg, limits)?;
    loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited())? {
            return Ok(map);
        }
    }
}

#[cfg(any(test, target_arch = "wasm32"))]
fn bake_hash() -> String {
    bake().expect("bake collider fixture").input_hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(target_arch = "wasm32")]
#[efeengine_core::wasm_bindgen::prelude::wasm_bindgen(wasm_bindgen = efeengine_core::wasm_bindgen)]
/// Bake the collider room and return its normalized input hash for the browser fixture.
pub fn collider_room_hash() -> String {
    bake_hash()
}

#[test]
fn collider_room_hash_matches_browser_fixture() {
    assert_eq!(bake_hash(), "94c6d5d9008772dc6ac7ee7f29b2a10e85d0e515bb997f91329a0dd14b3f3479");
}
