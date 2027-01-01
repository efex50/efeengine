//! One fixed scene whose hashes must be the same on every platform.
//!
//! The browser example bakes it too and compares the result with the native values.

use efeengine_core::math::Vec3;

use crate::asset::{AssetLimits, encode_navmesh};
use crate::bake::ground3d::Ground3DJob;
use crate::bake::ground3d::types::{GroundBakeSettings, GroundInput, Triangle3};
use crate::bake::types::{BakeConfig, BakeKernel, BakeLimits};
use crate::config::AgentProfile;
use crate::graph::region::{ActionKind, LinkDirection, LinkSpec};
use crate::units::{NavExtent, NavPoint, Quantizer};

/// Work units of one step: small, so that the bake stops inside every phase.
const STEP_WORK: u64 = 97;

/// Convex solid between a bottom and a top ring, both counter-clockwise from above, outward faces.
fn solid(tris: &mut Vec<Triangle3>, bottom: [Vec3; 4], top: [Vec3; 4], area: u8) {
    let mut quad = |[a, b, c, d]: [Vec3; 4]| {
        for (a, b, c) in [(a, b, c), (a, c, d)] {
            let id = tris.len() as u64 + 1;
            tris.push(Triangle3::new(a, b, c, area, id));
        }
    };
    quad(top);
    quad([bottom[3], bottom[2], bottom[1], bottom[0]]);
    for i in 0..4 {
        let j = (i + 1) % 4;
        quad([bottom[i], bottom[j], top[j], top[i]]);
    }
}

/// Box over the corners `(x, z)`, given counter-clockwise from above, between `y[0]` and `y[1]`.
fn block(tris: &mut Vec<Triangle3>, corners: [(f32, f32); 4], y: [f32; 2], area: u8) {
    let ring = |y: f32| corners.map(|(x, z)| Vec3::new(x, y, z));
    solid(tris, ring(y[0]), ring(y[1]), area);
}

const fn rect(x0: f32, z0: f32, x1: f32, z1: f32) -> [(f32, f32); 4] {
    [(x0, z0), (x0, z1), (x1, z1), (x1, z0)]
}

/// Two floors joined by stairs and by a ramp, a turned wall, a pillar, a low beam and a jump link.
/// All numbers are written out: `sin` and `cos` may differ between platforms.
fn scene() -> GroundInput {
    let mut t = Vec::new();
    block(&mut t, rect(-6.3, -5.1, 6.2, 5.4), [-0.3, 0.0], 0);
    block(&mut t, rect(-6.3, 1.7, 6.2, 5.4), [2.3, 2.5], 1);
    for step in 0..10u8 {
        let z = -1.8 + 0.35 * f32::from(step);
        block(&mut t, rect(-5.9, z, -4.1, 1.7), [0.0, 0.25 * f32::from(step + 1)], 2);
    }
    let low = rect(3.6, -3.3, 5.7, 1.7).map(|(x, z)| Vec3::new(x, -0.2, z));
    let mut high = low;
    for p in &mut high {
        p.y = if p.z < 0.0 { 0.0 } else { 2.5 };
    }
    solid(&mut t, low, high, 3);
    block(&mut t, [(-2.4, -4.0), (-2.6, -3.8), (0.9, -0.7), (1.1, -0.9)], [0.0, 2.2], 0);
    block(&mut t, rect(1.9, -3.1, 2.37, -2.63), [-0.1, 2.9], 0);
    block(&mut t, rect(-3.2, -0.4, -0.6, 0.3), [1.4, 1.7], 0);
    let link = LinkSpec {
        id: 7,
        from: NavPoint::Three(Vec3::new(1.5, 2.5, 3.0)),
        to: NavPoint::Three(Vec3::new(1.5, 0.0, 0.2)),
        snap_extent: NavExtent { horizontal: 0.75, up: 0.5, down: 0.5 },
        direction: LinkDirection::Forward,
        kind: ActionKind::Jump,
        required_capabilities: 1,
        area: 4,
        traversal_cost: 5_000,
        user_tag: 11,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 30,
    };
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(0.125, 0.03125).with_tile_cells(24);
    GroundInput::new(t, settings).with_links(vec![link])
}

fn bake() -> Result<([u8; 32], Vec<u8>), String> {
    let config = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters()).with_input_revision(1);
    let mut job = Ground3DJob::from_raw(scene(), config, BakeLimits::default()).map_err(|e| e.to_string())?;
    loop {
        if let Some(map) = job.step(STEP_WORK, None).map_err(|e| e.to_string())? {
            let bytes = encode_navmesh(&map, &AssetLimits::default()).map_err(|e| e.to_string())?;
            return Ok((map.input_hash, bytes));
        }
    }
}

/// Bake the scene; `"<input hash>:<hash of the .efnav bytes>"`, both as 64 hex digits.
pub fn reference_hashes() -> Result<String, String> {
    let (input, asset) = bake()?;
    let input: String = input.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{input}:{}", blake3::hash(&asset).to_hex()))
}

/// The result of [`reference_hashes`] on every platform. It changes with the baker, the hash or
/// the asset format.
pub const REFERENCE_HASHES: &str =
    "ac917e629e47954c0b61da734710b4e11675cf2d2dffaadd7f778d0b68a7307a:75c7fcf4f3eb99bf7a13654281970acd88c6aa907a21fe7edbb3b27fd4c5d8e4";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset::decode_navmesh;
    use crate::graph::region::TransitionKind;

    #[test]
    fn the_reference_scene_has_the_fixed_hashes() {
        assert_eq!(reference_hashes().as_deref(), Ok(REFERENCE_HASHES));
    }

    /// The scene is only worth comparing when all its parts reach the mesh.
    #[test]
    fn the_reference_scene_uses_every_part() {
        let (_, bytes) = bake().expect("reference scene");
        let map = decode_navmesh(&bytes, &AssetLimits::default()).expect("decode");
        for area in 0..4 {
            assert!(map.mesh.regions().iter().any(|r| r.area == area), "area {area}");
        }
        assert_eq!(map.mesh.transitions().iter().filter(|t| t.kind == TransitionKind::Link).count(), 1);
    }
}
