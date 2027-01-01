//! Proves with the real `physics3d` capsule character controller that baked 3D ground paths can be
//! walked without teleporting or position correction.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;
#[path = "fixtures/ground3d/walk.rs"]
mod walk;
#[path = "fixtures/ground3d/walk_checks.rs"]
mod walk_checks;

use std::fmt::Write as _;

use efeengine_core::math::Vec3;
use efeengine_navigation::{AgentProfile, GroundBakeSettings, PathOutcome, Triangle3};
use fixture::{MeshBuilder, bake_ok};
use walk::{build_physics, find_path, make_controller, parse_navsrc, walk_path};

struct HandmadeScene {
    name: &'static str,
    tris: Vec<Triangle3>,
    settings: GroundBakeSettings,
    pairs: Vec<(Vec3, Vec3)>,
}

fn default_settings() -> GroundBakeSettings {
    GroundBakeSettings::new(AgentProfile::ground_default()).with_tile_cells(16)
}

fn rotate_y(p: Vec3, yaw: f32) -> Vec3 {
    let (s, c) = yaw.sin_cos();
    Vec3::new(p.x * c + p.z * s, p.y, -p.x * s + p.z * c)
}

fn rotate_tris_y(tris: &mut [Triangle3], yaw: f32) {
    for t in tris {
        t.a = rotate_y(t.a, yaw);
        t.b = rotate_y(t.b, yaw);
        t.c = rotate_y(t.c, yaw);
    }
}

fn flat_floor_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    let pairs = vec![
        (Vec3::new(1.0, 0.0, 1.0), Vec3::new(7.0, 0.0, 7.0)),
        (Vec3::new(1.0, 0.0, 7.0), Vec3::new(7.0, 0.0, 1.0)),
        (Vec3::new(1.0, 0.0, 4.0), Vec3::new(7.0, 0.0, 4.0)),
        (Vec3::new(4.0, 0.0, 1.0), Vec3::new(4.0, 0.0, 7.0)),
        (Vec3::new(1.2, 0.0, 2.0), Vec3::new(6.8, 0.0, 5.5)),
        (Vec3::new(2.0, 0.0, 6.5), Vec3::new(6.5, 0.0, 2.5)),
    ];
    HandmadeScene { name: "flat_floor", tris: m.tris, settings: default_settings(), pairs }
}

fn stairs_scene(name: &'static str, rise: f32, tread: f32, steps: usize) -> HandmadeScene {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 3.0, 0.0, 0.3);
    m.add_staircase_z(0.5, 3.5, 3.0, 0.0, steps, rise, tread);
    let end_z = 3.0 + steps as f32 * tread;
    let top_y = steps as f32 * rise;
    m.add_floor_slab(0.0, end_z, 4.0, end_z + 3.0, top_y, top_y + 0.3);
    let pairs = vec![
        (Vec3::new(2.0, 0.0, 1.0), Vec3::new(2.0, top_y, end_z + 2.0)),
        (Vec3::new(1.2, 0.0, 1.2), Vec3::new(2.8, top_y, end_z + 1.8)),
        (Vec3::new(2.8, 0.0, 1.2), Vec3::new(1.2, top_y, end_z + 1.8)),
        (Vec3::new(1.5, 0.0, 2.0), Vec3::new(2.5, top_y, end_z + 1.2)),
        (Vec3::new(2.5, 0.0, 0.9), Vec3::new(1.5, top_y, end_z + 2.1)),
        (Vec3::new(2.0, 0.0, 0.8), Vec3::new(2.0, top_y, end_z + 1.5)),
    ];
    HandmadeScene { name, tris: m.tris, settings: default_settings(), pairs }
}

fn ramp_scene(name: &'static str, degrees: f32, yaw: f32) -> HandmadeScene {
    let len = 4.0f32;
    let rise = len * degrees.to_radians().tan();
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 4.0, 3.0, 0.0, 0.3);
    m.add_ramp_z(0.5, 3.5, 3.0, 3.0 + len, 0.0, rise);
    m.add_floor_slab(0.0, 3.0 + len, 4.0, 6.0 + len, rise, rise + 0.3);
    rotate_tris_y(&mut m.tris, yaw);
    let end_z = 3.0 + len;
    let raw_pairs = [
        (Vec3::new(2.0, 0.0, 1.0), Vec3::new(2.0, rise, end_z + 2.0)),
        (Vec3::new(1.2, 0.0, 1.2), Vec3::new(2.8, rise, end_z + 1.8)),
        (Vec3::new(2.8, 0.0, 1.2), Vec3::new(1.2, rise, end_z + 1.8)),
        (Vec3::new(1.5, 0.0, 2.0), Vec3::new(2.5, rise, end_z + 1.2)),
        (Vec3::new(2.0, 0.0, 1.5), Vec3::new(2.0, rise, end_z + 1.5)),
        (Vec3::new(1.3, 0.0, 1.0), Vec3::new(1.3, rise, end_z + 2.0)),
    ];
    let pairs = raw_pairs.into_iter().map(|(a, b)| (rotate_y(a, yaw), rotate_y(b, yaw))).collect();
    HandmadeScene { name, tris: m.tris, settings: default_settings(), pairs }
}

fn ramp_floor_transitions_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    let y1 = 3.0 * 25.0f32.to_radians().tan();
    let y2 = y1 + 3.0 * 30.0f32.to_radians().tan();
    m.add_floor_slab(0.0, 0.0, 4.0, 2.5, 0.0, 0.3);
    m.add_ramp_z(0.5, 3.5, 2.5, 5.5, 0.0, y1);
    m.add_floor_slab(0.0, 5.5, 4.0, 8.5, y1, y1 + 0.3);
    m.add_ramp_z(0.5, 3.5, 8.5, 11.5, y1, y2);
    m.add_floor_slab(0.0, 11.5, 4.0, 14.5, y2, y2 + 0.3);
    let pairs = vec![
        (Vec3::new(2.0, 0.0, 1.0), Vec3::new(2.0, y1, 7.0)),
        (Vec3::new(2.0, y1, 7.0), Vec3::new(2.0, y2, 13.0)),
        (Vec3::new(1.2, 0.0, 1.2), Vec3::new(2.8, y2, 13.2)),
        (Vec3::new(2.8, 0.0, 1.2), Vec3::new(1.2, y2, 13.2)),
        (Vec3::new(1.5, 0.0, 1.5), Vec3::new(2.5, y1, 6.8)),
        (Vec3::new(1.5, y1, 7.2), Vec3::new(2.5, y2, 12.8)),
    ];
    HandmadeScene { name: "ramp_floor_transitions", tris: m.tris, settings: default_settings(), pairs }
}

fn tight_door_scene() -> HandmadeScene {
    // Radius = 0.35, skin = 0.01, cs = 0.125: walls at x = 3.5 and x = 4.5 give a 1.0 m gap
    // (8 cells; eroding 3 cells from each side leaves 2 open cells in the middle).
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    m.add_box(0.0, 0.0, 3.75, 3.5, 2.5, 4.25);
    m.add_box(4.5, 0.0, 3.75, 8.0, 2.5, 4.25);
    let pairs = vec![
        (Vec3::new(4.0, 0.0, 1.5), Vec3::new(4.0, 0.0, 6.5)),
        (Vec3::new(1.5, 0.0, 1.5), Vec3::new(6.5, 0.0, 6.5)),
        (Vec3::new(6.5, 0.0, 1.5), Vec3::new(1.5, 0.0, 6.5)),
        (Vec3::new(2.0, 0.0, 2.5), Vec3::new(6.0, 0.0, 5.5)),
        (Vec3::new(1.2, 0.0, 3.0), Vec3::new(6.8, 0.0, 5.0)),
        (Vec3::new(6.0, 0.0, 2.5), Vec3::new(2.0, 0.0, 5.5)),
    ];
    HandmadeScene { name: "tight_door", tris: m.tris, settings: default_settings(), pairs }
}

fn l_corner_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    // Block the upper-left quadrant except a narrow outer corridor so paths wrap tightly around (4, 4).
    m.add_box(0.0, 0.0, 0.0, 4.0, 2.5, 4.0);
    m.add_box(5.8, 0.0, 0.0, 8.0, 2.5, 8.0);
    let pairs = vec![
        (Vec3::new(1.5, 0.0, 6.0), Vec3::new(4.9, 0.0, 1.5)),
        (Vec3::new(2.5, 0.0, 5.2), Vec3::new(4.9, 0.0, 2.5)),
        (Vec3::new(1.0, 0.0, 5.0), Vec3::new(4.9, 0.0, 1.0)),
        (Vec3::new(3.0, 0.0, 6.8), Vec3::new(4.9, 0.0, 2.0)),
        (Vec3::new(2.0, 0.0, 7.0), Vec3::new(4.9, 0.0, 3.0)),
        (Vec3::new(1.2, 0.0, 6.8), Vec3::new(4.9, 0.0, 1.2)),
    ];
    HandmadeScene { name: "l_corner", tris: m.tris, settings: default_settings(), pairs }
}

fn bridge_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    let deck_y = 2.6f32;
    m.add_floor_slab(0.0, 0.0, 12.0, 10.0, 0.0, 0.3);
    // Approach ramps starting at z = 1.5 (leaving a 1.5 m landing on the ground floor).
    m.add_ramp_z(1.0, 3.0, 1.5, 5.5, 0.0, deck_y);
    m.add_floor_slab(1.0, 5.5, 3.0, 8.0, deck_y, 0.2);
    m.add_floor_slab(3.0, 5.5, 9.0, 8.0, deck_y, 0.2);
    m.add_floor_slab(9.0, 5.5, 11.0, 8.0, deck_y, 0.2);
    // Second ramp back down on the east side.
    m.add_ramp_z(9.0, 11.0, 1.5, 5.5, 0.0, deck_y);
    // Side walls framing the passage under the bridge without blocking it.
    m.add_box(2.8, 0.0, 5.5, 3.2, 2.4, 8.0);
    m.add_box(8.8, 0.0, 5.5, 9.2, 2.4, 8.0);
    let pairs = vec![
        // Over the bridge west <-> east
        (Vec3::new(2.0, deck_y, 6.75), Vec3::new(10.0, deck_y, 6.75)),
        // Ground west -> up ramp -> over bridge -> down ramp -> ground east (and shorter via ground)
        (Vec3::new(2.0, 0.0, 0.8), Vec3::new(10.0, 0.0, 0.8)),
        // Through the passage under the bridge
        (Vec3::new(6.0, 0.0, 1.5), Vec3::new(6.0, 0.0, 9.0)),
        (Vec3::new(4.5, 0.0, 2.0), Vec3::new(7.5, 0.0, 9.0)),
        // Underpass -> out -> up ramp -> bridge deck
        (Vec3::new(6.0, 0.0, 9.0), Vec3::new(6.0, deck_y, 6.75)),
        // Lower floor west to east through the passage under the bridge
        (Vec3::new(5.0, 0.0, 1.5), Vec3::new(7.0, 0.0, 9.0)),
    ];
    HandmadeScene { name: "bridge", tris: m.tris, settings: default_settings(), pairs }
}

fn crack_2cm_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 3.99, 0.0, 0.3);
    m.add_floor_slab(0.0, 4.01, 8.0, 8.0, 0.0, 0.3);
    let pairs = vec![
        (Vec3::new(4.0, 0.0, 1.5), Vec3::new(4.0, 0.0, 6.5)),
        (Vec3::new(1.5, 0.0, 1.5), Vec3::new(6.5, 0.0, 6.5)),
        (Vec3::new(6.5, 0.0, 1.5), Vec3::new(1.5, 0.0, 6.5)),
        (Vec3::new(2.0, 0.0, 2.5), Vec3::new(6.0, 0.0, 5.5)),
        (Vec3::new(3.0, 0.0, 2.0), Vec3::new(5.0, 0.0, 6.0)),
        (Vec3::new(5.5, 0.0, 1.8), Vec3::new(2.5, 0.0, 6.2)),
    ];
    HandmadeScene { name: "crack_2cm", tris: m.tris, settings: default_settings(), pairs }
}

fn curb_5cm_scene() -> HandmadeScene {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    // 5 cm tall, 0.40 m wide curb running across the floor (wider than min_step_width = 0.15 m).
    m.add_box(0.0, 0.0, 3.8, 8.0, 0.05, 4.2);
    let pairs = vec![
        (Vec3::new(4.0, 0.0, 1.5), Vec3::new(4.0, 0.0, 6.5)),
        (Vec3::new(1.5, 0.0, 1.5), Vec3::new(6.5, 0.0, 6.5)),
        (Vec3::new(6.5, 0.0, 1.5), Vec3::new(1.5, 0.0, 6.5)),
        (Vec3::new(2.0, 0.0, 2.5), Vec3::new(6.0, 0.0, 5.5)),
        (Vec3::new(3.0, 0.0, 2.0), Vec3::new(5.0, 0.0, 6.0)),
        (Vec3::new(5.5, 0.0, 1.8), Vec3::new(2.5, 0.0, 6.2)),
    ];
    HandmadeScene { name: "curb_5cm", tris: m.tris, settings: default_settings(), pairs }
}

fn two_floors_navsrc_scene() -> HandmadeScene {
    let raw = include_str!("../../../examples/navigation/assets/navigation/ground3d-two-floors.navsrc");
    let (tris, settings) = parse_navsrc(raw);
    let pairs = vec![
        (Vec3::new(1.5, 0.0, 2.5), Vec3::new(1.5, 2.5, 2.5)),
        (Vec3::new(7.0, 0.0, 2.5), Vec3::new(1.2, 2.5, 1.2)),
        (Vec3::new(7.0, 0.0, 0.8), Vec3::new(1.0, 2.5, 3.0)),
        (Vec3::new(6.8, 0.0, 3.0), Vec3::new(2.0, 2.5, 2.8)),
        (Vec3::new(4.0, 0.0, 3.0), Vec3::new(1.5, 2.5, 0.8)),
        (Vec3::new(7.2, 0.0, 1.0), Vec3::new(1.8, 2.5, 1.8)),
    ];
    HandmadeScene { name: "two_floors_navsrc", tris, settings, pairs }
}

fn handmade_scenes() -> Vec<HandmadeScene> {
    vec![
        flat_floor_scene(),
        stairs_scene("stairs_010", 0.10, 0.35, 8),
        stairs_scene("stairs_020", 0.20, 0.35, 8),
        stairs_scene("stairs_034", 0.34, 0.35, 6),
        ramp_scene("ramp_10", 10.0, 0.0),
        ramp_scene("ramp_25", 25.0, 0.0),
        ramp_scene("ramp_40", 40.0, 0.0),
        ramp_scene("ramp_limit_44_5", 44.5, 0.0),
        ramp_scene("ramp_diag_30", 30.0, std::f32::consts::FRAC_PI_4),
        ramp_floor_transitions_scene(),
        tight_door_scene(),
        l_corner_scene(),
        bridge_scene(),
        crack_2cm_scene(),
        curb_5cm_scene(),
        two_floors_navsrc_scene(),
    ]
}

#[test]
fn handmade_scenes_walk_both_ways() {
    let mut failures = String::new();
    let mut total_walks = 0usize;
    for s in handmade_scenes() {
        let baked = bake_ok(s.tris.clone(), s.settings);
        let physics = build_physics(&s.tris);
        let ctrl = make_controller(s.settings.profile);
        for (pair_idx, &(a, b)) in s.pairs.iter().enumerate() {
            for (dir_name, start, goal) in [("fwd", a, b), ("rev", b, a)] {
                total_walks += 1;
                let Some(path) = find_path(&baked.mesh, start, goal) else {
                    let _ = writeln!(failures, "{} pair {pair_idx} ({dir_name}): path query returned None ({start:?} -> {goal:?})", s.name);
                    continue;
                };
                if path.outcome != PathOutcome::Complete {
                    let _ = writeln!(
                        failures,
                        "{} pair {pair_idx} ({dir_name}): path outcome {:?} ({start:?} -> {goal:?})",
                        s.name, path.outcome
                    );
                    continue;
                }
                if let Err(err) = walk_path(s.name, pair_idx as u64, &physics, &ctrl, s.settings.profile, &path) {
                    let _ = writeln!(failures, "[{dir_name}] {err}");
                }
            }
        }
    }
    assert!(failures.is_empty(), "{total_walks} walks attempted; failures:\n{failures}");
}

/// Sample walkable points from all regions of a baked 3D ground mesh (centroids and near-edge
/// interior points so polygon borders, seams and corners are exercised).
fn sample_walkable_points(mesh: &efeengine_navigation::NavMesh, seed: u64) -> Vec<Vec3> {
    use efeengine_navigation::NavMode;
    let q = mesh.quantizer();
    let mut rng = fixture::scenes::SplitMix(seed ^ 0x5A17_C0DE);
    let mut pts = Vec::new();
    for r in mesh.regions() {
        let verts: Vec<Vec3> =
            mesh.region_vertices(r).iter().map(|&qp| q.dequantize_point(NavMode::Ground3D, qp).as_three().expect("3d")).collect();
        if verts.is_empty() {
            continue;
        }
        let c = verts.iter().copied().fold(Vec3::ZERO, |acc, v| acc + v) / verts.len() as f32;
        pts.push(c);
        for &v in &verts {
            pts.push(c.lerp(v, 0.85));
        }
        if verts.len() >= 3 {
            let t1 = rng.range(0.05, 0.9) as f32;
            let t2 = rng.range(0.05, (1.0 - t1 as f64).max(0.06)) as f32;
            let k = 1 + rng.below(verts.len() - 2);
            let p = verts[0] + (verts[k] - verts[0]) * t1 + (verts[k + 1] - verts[0]) * t2;
            pts.push(p);
        }
    }
    // Fisher-Yates shuffle.
    for i in (1..pts.len()).rev() {
        let j = rng.below(i + 1);
        pts.swap(i, j);
    }
    pts
}

fn run_random_scene(kind: u32, seed: u64, verbose: bool) -> (usize, usize, String) {
    let s = fixture::scenes::scene(kind, seed);
    let baked = bake_ok(s.tris.clone(), s.settings);
    let physics = build_physics(&s.tris);
    let ctrl = make_controller(s.settings.profile);
    let candidates = sample_walkable_points(&baked.mesh, (u64::from(kind) << 32) ^ seed);
    if verbose {
        println!(
            "scene kind={kind} ({}) seed={seed} regions={} candidates={} settings={:?}",
            s.name,
            baked.mesh.regions().len(),
            candidates.len(),
            s.settings
        );
    }
    if candidates.len() < 2 {
        return (0, 0, String::new());
    }
    let mut rng = fixture::scenes::SplitMix((u64::from(kind) << 32) ^ seed ^ 0xBEEF_CAFE);
    let mut walked = 0usize;
    let mut failed = 0usize;
    let mut report = String::new();
    let max_attempts = 200usize;
    for attempt in 0..max_attempts {
        if walked >= 10 {
            break;
        }
        let i = rng.below(candidates.len());
        let j = rng.below(candidates.len());
        if i == j {
            continue;
        }
        let a = candidates[i];
        let b = candidates[j];
        if attempt < 120 && a.distance(b) < 0.35 {
            continue;
        }
        let Some(path) = find_path(&baked.mesh, a, b) else {
            continue;
        };
        if path.outcome != PathOutcome::Complete || path.points().is_empty() {
            continue;
        }
        walked += 1;
        if let Err(err) = walk_path(s.name, seed, &physics, &ctrl, s.settings.profile, &path) {
            failed += 1;
            let _ = writeln!(report, "[kind={kind}] {err}");
            if verbose {
                println!("  FAIL #{walked}: {err}");
                for (k, pt) in path.points().iter().enumerate() {
                    let p = pt.position.as_three().expect("3d");
                    println!("    pt[{k}]: ({:.4}, {:.4}, {:.4}) area={}", p.x, p.y, p.z, pt.area);
                }
                walk::trace_walk(&physics, &ctrl, s.settings.profile, &path, &s.tris);
            }
        }
    }
    (walked, failed, report)
}

#[test]
fn random_scenes_walk() {
    let mut total_scenes = 0usize;
    let mut total_walks = 0usize;
    let mut total_failed = 0usize;
    let mut failures = String::new();
    for seed in 0..4u64 {
        for kind in 0..fixture::scenes::KINDS {
            total_scenes += 1;
            let (w, f, rep) = run_random_scene(kind, seed, false);
            total_walks += w;
            total_failed += f;
            failures.push_str(&rep);
        }
    }
    assert!(total_scenes >= 40, "expected >= 40 scenes, ran {total_scenes}");
    assert!(total_walks >= total_scenes * 8, "too few walks: {total_walks} across {total_scenes} scenes");
    assert!(failures.is_empty(), "{total_failed}/{total_walks} walks failed across {total_scenes} scenes:\n{failures}");
}

/// Wider random walk test: `EFE_NAV_SEEDS=first..end` (default `0..167`, 2004 scenes across 12 kinds).
/// `EFE_NAV_SCENE=kind:seed` runs and prints a single scene.
#[test]
#[ignore = "long random physics sweep; run in release with EFE_NAV_SEEDS=0..167"]
fn random_scenes_walk_many() {
    if let Ok(one) = std::env::var("EFE_NAV_SCENE") {
        let (k, s) = one.split_once(':').expect("EFE_NAV_SCENE=kind:seed");
        let kind: u32 = k.parse().expect("kind");
        let seed: u64 = s.parse().expect("seed");
        let (w, f, rep) = run_random_scene(kind, seed, true);
        println!("ONE SCENE: {w} walks, {f} failed");
        assert!(rep.is_empty(), "{rep}");
        return;
    }
    let seeds_str = std::env::var("EFE_NAV_SEEDS").unwrap_or_else(|_| "0..167".into());
    let (first, end) = seeds_str.split_once("..").expect("EFE_NAV_SEEDS=first..end");
    let seeds: Vec<u64> = (first.parse().expect("first")..end.parse().expect("end")).collect();
    let workers = 4usize;
    let results: Vec<(usize, usize, usize, String)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|wi| {
                let seeds = &seeds;
                scope.spawn(move || {
                    let mut sc = 0usize;
                    let mut w = 0usize;
                    let mut f = 0usize;
                    let mut rep = String::new();
                    for &seed in seeds.iter().skip(wi).step_by(workers) {
                        for kind in 0..fixture::scenes::KINDS {
                            sc += 1;
                            let (sw, sf, srep) = run_random_scene(kind, seed, false);
                            w += sw;
                            f += sf;
                            rep.push_str(&srep);
                        }
                    }
                    (sc, w, f, rep)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("worker")).collect()
    });
    let mut total_scenes = 0usize;
    let mut total_walks = 0usize;
    let mut total_failed = 0usize;
    let mut failures = String::new();
    for (sc, w, f, rep) in results {
        total_scenes += sc;
        total_walks += w;
        total_failed += f;
        failures.push_str(&rep);
    }
    println!("SUMMARY: scenes={total_scenes} walks={total_walks} failed={total_failed}");
    assert!(failures.is_empty(), "{total_failed}/{total_walks} walks failed across {total_scenes} scenes:\n{failures}");
}

#[test]
fn ecs_agents_walk_handmade() {
    let scenes = vec![
        stairs_scene("stairs_010", 0.10, 0.35, 8),
        stairs_scene("stairs_020", 0.20, 0.35, 8),
        stairs_scene("stairs_034", 0.34, 0.35, 6),
        ramp_scene("ramp_25", 25.0, 0.0),
        ramp_scene("ramp_40", 40.0, 0.0),
        ramp_scene("ramp_diag_30", 30.0, std::f32::consts::FRAC_PI_4),
        ramp_floor_transitions_scene(),
        tight_door_scene(),
        bridge_scene(),
    ];
    let mut failures = String::new();
    let mut total = 0usize;
    let mut max_searches = 0u64;
    for s in scenes {
        let baked = bake_ok(s.tris.clone(), s.settings);
        let physics = build_physics(&s.tris);
        let ctrl = make_controller(s.settings.profile);
        for (pair_idx, &(a, b)) in s.pairs.iter().enumerate() {
            for (dir_name, start, goal) in [("fwd", a, b), ("rev", b, a)] {
                total += 1;
                let Some(path) = find_path(&baked.mesh, start, goal) else {
                    let _ = writeln!(failures, "{} pair {pair_idx} ({dir_name}): baseline path None", s.name);
                    continue;
                };
                if path.outcome != PathOutcome::Complete {
                    let _ = writeln!(failures, "{} pair {pair_idx} ({dir_name}): baseline outcome {:?}", s.name, path.outcome);
                    continue;
                }
                match walk_checks::walk_with_ecs_agent(
                    s.name,
                    pair_idx,
                    dir_name,
                    &baked.mesh,
                    &physics,
                    &ctrl,
                    s.settings.profile,
                    start,
                    goal,
                    path.length,
                ) {
                    Ok(searches) => max_searches = max_searches.max(searches),
                    Err(err) => {
                        let _ = writeln!(failures, "{err}");
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{total} ECS agent walks attempted (max_searches={max_searches}); failures:\n{failures}");
}

#[test]
fn reverse_direction_walk_fan_covered_by_map() {
    let mut total_connected = 0usize;
    let mut total_tested = 0usize;
    let mut all_misses = String::new();
    for s in handmade_scenes() {
        let baked = bake_ok(s.tris.clone(), s.settings);
        let physics = build_physics(&s.tris);
        let ctrl = make_controller(s.settings.profile);
        let (c, t, misses) = walk_checks::reverse_check_scene(s.name, &s.tris, s.settings, &baked.mesh, &physics, &ctrl);
        total_connected += c;
        total_tested += t;
        if !misses.is_empty() {
            let _ = write!(all_misses, "{misses}");
        }
    }
    if !all_misses.is_empty() {
        println!("reverse check misses ({} / {total_tested}):\n{all_misses}", total_tested - total_connected);
    }
    println!("reverse check connected {total_connected} / {total_tested}");
    assert!(total_tested > 100, "too few reverse-check walks: {total_tested}");
    assert!(
        total_connected * 100 >= total_tested * 97,
        "reverse check coverage below 97%: {total_connected} / {total_tested}\n{all_misses}"
    );
}

#[test]
fn ceiling_clearance_requires_top_and_bottom_skin() {
    // Regression test for mixture seed=57: with height = 1.80, skin = 0.01 and cell_height = 0.03125,
    // `KinematicCharacterController` needs `height + 2 * skin = 1.82 m` (both floor and ceiling skin).
    // A 1.8125 m gap (old `ceil(1.81 / 0.03125) * 0.03125`) must NOT be baked as walkable, while a
    // 1.84375 m gap (`ceil(1.82 / 0.03125) * 0.03125`) must be walkable by the physics character.
    let settings = default_settings();
    let mut blocked = MeshBuilder::new();
    blocked.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    blocked.add_box(2.0, 1.8125, 2.0, 6.0, 2.0, 6.0);
    let baked_blocked = bake_ok(blocked.tris, settings);
    assert!(
        !fixture::has_region_near(&baked_blocked.mesh, Vec3::new(4.0, 0.0, 4.0), 0.1, 0.1),
        "1.8125 m ceiling must not be walkable for height=1.80 skin=0.01 (needs 1.82 m)"
    );

    let mut clear = MeshBuilder::new();
    clear.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.3);
    clear.add_box(2.0, 1.84375, 2.0, 6.0, 2.0, 6.0);
    let baked_clear = bake_ok(clear.tris.clone(), settings);
    let physics = build_physics(&clear.tris);
    let ctrl = make_controller(settings.profile);
    let path = find_path(&baked_clear.mesh, Vec3::new(4.0, 0.0, 1.0), Vec3::new(4.0, 0.0, 7.0)).expect("path");
    assert_eq!(path.outcome, PathOutcome::Complete);
    walk_path("ceiling_1_84375", 0, &physics, &ctrl, settings.profile, &path).expect("character walks under 1.84375 m ceiling");
}
