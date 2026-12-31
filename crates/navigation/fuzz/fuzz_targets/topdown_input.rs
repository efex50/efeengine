#![no_main]
//! Feeds arbitrary structured bytes to `TopDownInput` normalization, hashing and `BakeJob`
//! under tight resource limits. Must never panic or run unbounded work.

use efeengine_core::math::Vec2;
use efeengine_navigation::{
    BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, NormalizedTopDown, Polygon2, Quantizer, TopDownBakeConfig,
    TopDownInput, Zone2, validate_mesh,
};
use libfuzzer_sys::fuzz_target;

fn take_u8(cur: &mut &[u8]) -> u8 {
    if let Some((&b, rest)) = cur.split_first() {
        *cur = rest;
        b
    } else {
        0
    }
}

fn take_coord(cur: &mut &[u8]) -> f32 {
    let lo = take_u8(cur);
    let hi = take_u8(cur);
    let v = i16::from_le_bytes([lo, hi]);
    f32::from(v) / 64.0
}

fn take_ring(cur: &mut &[u8], max_len: usize) -> Vec<Vec2> {
    let n = (take_u8(cur) as usize) % (max_len + 1);
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(Vec2::new(take_coord(cur), take_coord(cur)));
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let mut cur = data;
    let walk_count = (take_u8(&mut cur) as usize) % 3;
    let obs_count = (take_u8(&mut cur) as usize) % 3;
    let zone_count = (take_u8(&mut cur) as usize) % 3;

    let mut walkable = Vec::with_capacity(walk_count);
    for i in 0..walk_count {
        let outer = take_ring(&mut cur, 6);
        let hole_count = (take_u8(&mut cur) as usize) % 2;
        let mut holes = Vec::with_capacity(hole_count);
        for _ in 0..hole_count {
            holes.push(take_ring(&mut cur, 5));
        }
        walkable.push(Polygon2 { outer, holes, area: take_u8(&mut cur) % 32, source_id: i as u64 + 1 });
    }

    let mut obstacles = Vec::with_capacity(obs_count);
    for i in 0..obs_count {
        let outer = take_ring(&mut cur, 6);
        obstacles.push(Polygon2 { outer, holes: Vec::new(), area: 0, source_id: 100 + i as u64 });
    }

    let mut zones = Vec::with_capacity(zone_count);
    for i in 0..zone_count {
        let outer = take_ring(&mut cur, 6);
        zones.push(Zone2 { outer, holes: Vec::new(), area: take_u8(&mut cur) % 32, priority: i as i32, source_id: 200 + i as u64 });
    }

    let input = TopDownInput { walkable, obstacles, zones, links: Vec::new() };
    let radius = 0.25 + f32::from(take_u8(&mut cur) % 16) * 0.25;
    let q = Quantizer::pixels();
    let cfg = TopDownBakeConfig::new(radius).with_cell_sizes(1.0, 4.0);
    let limits = BakeLimits {
        max_input_points: 128,
        max_input_rings: 32,
        max_cells: 512,
        max_regions: 256,
        max_vertices: 1024,
        max_transitions: 1024,
        max_scratch_bytes: 2 * 1024 * 1024,
    };

    if let Ok(norm) = NormalizedTopDown::new(&input, q, cfg, limits) {
        let bake_cfg = BakeConfig::top_down(radius).with_quantizer(q).with_top_down(cfg);
        if let Ok(mut job) = BakeJob::new(BakeInput::NormalizedTopDown(norm), bake_cfg, limits) {
            for _ in 0..1024 {
                match job.step(BakeBudget::work(16)) {
                    Ok(BakeProgress::Pending(_)) => {}
                    Ok(BakeProgress::Complete(map)) => {
                        validate_mesh(&map.mesh).expect("baked mesh must validate");
                        break;
                    }
                    Err(_) => break,
                }
            }
        }
    }
});
