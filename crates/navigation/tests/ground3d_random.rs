//! Random scenes against the ground judge: every point of a baked polygon must be a place where the
//! agent can stand. `EFE_NAV_SCENE=kind:seed` runs one scene and prints everything.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;

use std::f64::consts::SQRT_2;
use std::fmt::Write as _;

use efeengine_core::math::Vec3;
use fixture::judge::{Findings, Kind, judge_mesh, judge_rebakes, judge_scene};
use fixture::judge_geom::{P, forbidden, rest_height};
use fixture::scenes::{KINDS, Scene, SplitMix, Wall, scene};
use fixture::{MeshBuilder, bake_ok};

const R: f64 = 0.4;
const H: f64 = 1.8;

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

/// Two triangles of a quad.
fn quad(a: P, b: P, c: P, d: P) -> [[P; 3]; 2] {
    [[a, b, c], [a, c, d]]
}

fn interval(tris: &[[P; 3]]) -> Option<(f64, f64)> {
    tris.iter().filter_map(|t| forbidden(t, 0.0, 0.0, R, H)).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

#[test]
fn capsule_interval_of_planes_walls_and_edges() {
    let flat = |y: f64| quad([-9.0, y, -9.0], [-9.0, y, 9.0], [9.0, y, 9.0], [9.0, y, -9.0]);
    let (lo, hi) = interval(&flat(0.0)).unwrap();
    near(hi, 0.0);
    near(lo, -H);
    // Ceiling: the mirror image of the floor case.
    let (lo, hi) = interval(&flat(2.5)).unwrap();
    near(lo, 2.5 - H);
    near(hi, 2.5);
    // 45 degree plane y = x through the origin.
    let slope = quad([-9.0, -9.0, -9.0], [-9.0, -9.0, 9.0], [9.0, 9.0, 9.0], [9.0, 9.0, -9.0]);
    let (lo, hi) = interval(&slope).unwrap();
    near(hi, R * (SQRT_2 - 1.0));
    near(lo, -H - R * (SQRT_2 - 1.0));
    let wall = |x: f64| quad([x, -1.0, -9.0], [x, -1.0, 9.0], [x, 1.0, 9.0], [x, 1.0, -9.0]);
    let (lo, hi) = interval(&wall(0.9 * R)).unwrap();
    assert!(lo < 0.0 && hi > 0.0);
    assert!(interval(&wall(1.1 * R)).is_none());
    // A horizontal edge at distance d and height e: a strip that reaches away from the point.
    let (d, e) = (0.25, 0.7);
    let strip = quad([d, e, -9.0], [d, e, 9.0], [d + 1.0, e, 9.0], [d + 1.0, e, -9.0]);
    let (lo, hi) = interval(&strip).unwrap();
    near(hi, e - R + (R * R - d * d).sqrt());
    near(lo, e + R - (R * R - d * d).sqrt() - H);
}

#[test]
fn capsule_interval_matches_brute_force_on_random_triangles() {
    let mut rng = SplitMix(42);
    let mut compared = 0;
    for case in 0..200 {
        let t: [P; 3] = std::array::from_fn(|_| [rng.range(-0.8, 0.8), rng.range(-1.0, 1.0), rng.range(-0.8, 0.8)]);
        let mut brute = f64::NEG_INFINITY;
        const N: u32 = 250;
        for i in 0..=N {
            for j in 0..=N - i {
                let (u, v) = (f64::from(i) / f64::from(N), f64::from(j) / f64::from(N));
                let p = [0, 1, 2].map(|k| t[0][k] + (t[1][k] - t[0][k]) * u + (t[2][k] - t[0][k]) * v);
                let d2 = p[0] * p[0] + p[2] * p[2];
                if d2 < R * R {
                    brute = brute.max(p[1] - R + (R * R - d2).sqrt());
                }
            }
        }
        if brute == f64::NEG_INFINITY {
            continue;
        }
        compared += 1;
        let hi = rest_height(&t, 0.0, 0.0, R).unwrap_or_else(|| panic!("case {case}: none, brute {brute}"));
        assert!(hi >= brute - 1e-9 && hi <= brute + 0.01, "case {case}: {hi} vs brute {brute}, {t:?}");
    }
    assert!(compared > 100, "{compared}");
}

/// A plain 6 x 6 m floor with 2 m tiles.
fn plain() -> Scene {
    let mut s = scene(0, 0);
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 6.0, 6.0, 0.0, 0.0);
    s.tris = m.tris;
    s.settings = s.settings.with_cell_sizes(0.125, 0.03125).with_tile_cells(16);
    s.settings.profile = efeengine_navigation::AgentProfile::ground_default();
    s.solids = Vec::new();
    s.ledge_window = f64::from(s.settings.profile.max_step) + 0.1;
    s.floor.x0 = 0.0;
    s.floor.z0 = 0.0;
    s.floor.x1 = 6.0;
    s.floor.z1 = 6.0;
    s.floor.y = 0.0;
    s
}

fn changed(edit: impl FnOnce(&mut MeshBuilder)) -> Scene {
    let mut s = plain();
    let mut m = MeshBuilder::new();
    edit(&mut m);
    let first = s.tris.len() as u64;
    s.tris.extend(m.tris.into_iter().map(|mut t| {
        t.source_id += first;
        t
    }));
    s
}

fn judged(s: &Scene) -> Findings {
    let good = plain();
    let baked = bake_ok(good.tris, good.settings);
    let mut out = Findings::default();
    judge_mesh(s, &baked, &mut out);
    out
}

#[track_caller]
fn expect(found: &Findings, kinds: &[Kind]) {
    for &k in kinds {
        assert!(found.has(k), "expected {k:?}, got {:?}", found.totals);
    }
}

#[test]
fn judge_reports_planted_faults() {
    let good = plain();
    let baked = bake_ok(good.tris.clone(), good.settings);
    let mut clean = Findings::default();
    judge_mesh(&good, &baked, &mut clean);
    judge_rebakes(&good, &baked, &mut clean);
    assert!(clean.violations.is_empty(), "{:#?}", clean.violations);

    // A thin wall across the middle, and one exactly on the tile seam at x = 2.
    let wall = |x: f32| changed(move |m| m.add_box(x - 0.01, 0.0, 0.0, x + 0.01, 2.5, 6.0));
    expect(&judged(&wall(3.1)), &[Kind::Body]);
    expect(&judged(&wall(2.0)), &[Kind::Body, Kind::Portal]);

    expect(&judged(&changed(|m| m.add_box(2.0, 1.5, 2.0, 4.0, 1.7, 4.0))), &[Kind::Body]);

    let mut holed = plain();
    let mut m = MeshBuilder::new();
    for (x0, z0, x1, z1) in [(0.0, 0.0, 6.0, 2.0), (0.0, 4.0, 6.0, 6.0), (0.0, 2.0, 2.0, 4.0), (4.0, 2.0, 6.0, 4.0)] {
        m.add_floor_slab(x0, z0, x1, z1, 0.0, 0.0);
    }
    holed.tris = m.tris;
    expect(&judged(&holed), &[Kind::Height, Kind::Ledge]);
    let mut tiling = Findings::default();
    judge_rebakes(&holed, &baked, &mut tiling);
    expect(&tiling, &[Kind::Tiling, Kind::Determinism]);

    let mut low = plain();
    for t in &mut low.tris {
        for v in [&mut t.a, &mut t.b, &mut t.c] {
            *v -= Vec3::new(0.0, 0.2, 0.0);
        }
    }
    expect(&judged(&low), &[Kind::Height]);

    // A closed box 2.5 m high around the centre, known as a solid.
    let mut boxed = changed(|m| m.add_box(2.0, 0.0, 2.0, 4.0, 2.5, 4.0));
    boxed.solids = vec![fixture::scenes::Solid::axis_box([2.0, 0.0, 2.0], [4.0, 2.5, 4.0])];
    expect(&judged(&boxed), &[Kind::Solid, Kind::Body]);

    let mut split = plain();
    split.separated = vec![Wall { point: [3.0, 0.0, 3.0], normal: [1.0, 0.0, 0.0] }];
    expect(&judged(&split), &[Kind::Separated]);

    let mut wide = plain().settings;
    wide.profile.radius = 1.2;
    wide.profile.height = 2.4;
    let mut out = Findings::default();
    judge_mesh(&good, &bake_ok(good.tris.clone(), wide), &mut out);
    expect(&out, &[Kind::Coverage]);
}

/// Judge the 12 kinds of one seed and fail once with every scene that has violations.
fn run(seed: u64) {
    let report = report(seed);
    assert!(report.is_empty(), "violations:\n{report}");
}

fn report(seed: u64) -> String {
    let only = std::env::var("EFE_NAV_SCENE").ok().map(|v| {
        let (k, s) = v.split_once(':').expect("EFE_NAV_SCENE=kind:seed");
        (k.parse::<u32>().expect("kind"), s.parse::<u64>().expect("seed"))
    });
    let mut report = String::new();
    for kind in 0..KINDS {
        if only.is_some_and(|o| o != (kind, seed)) {
            continue;
        }
        let s = scene(kind, seed);
        let found = judge_scene(&s);
        if only.is_some() {
            let f = &s.floor;
            println!("{} {:?}", s.name, s.settings);
            println!("floor x {}..{} z {}..{} y {}", f.x0, f.x1, f.z0, f.z1, f.y);
            for t in &s.tris {
                println!("tri {} {:?} {:?} {:?} flags {}", t.source_id, t.a, t.b, t.c, t.flags.0);
            }
            for v in &found.violations {
                println!("{v:?}");
            }
        }
        if found.violations.is_empty() {
            continue;
        }
        let _ = writeln!(report, "kind {kind} ({}) seed {seed}: {:?}", s.name, found.totals);
        for v in found.violations.iter().take(2) {
            let [x, y, z] = v.point;
            let _ = writeln!(report, "    {:?} region {:?} at ({x:.3}, {y:.3}, {z:.3}): {}", v.kind, v.region, v.detail);
        }
    }
    report
}

/// A wider search: `EFE_NAV_SEEDS=first..end` chooses the seeds, 6..66 without it.
#[test]
#[ignore = "takes about a minute in a debug build"]
fn random_scenes_many() {
    let seeds = std::env::var("EFE_NAV_SEEDS").unwrap_or_else(|_| "6..66".into());
    let (first, end) = seeds.split_once("..").expect("EFE_NAV_SEEDS=first..end");
    let seeds: Vec<u64> = (first.parse().expect("first")..end.parse().expect("end")).collect();
    let reports: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..4)
            .map(|w| {
                let seeds = &seeds;
                scope.spawn(move || seeds.iter().skip(w).step_by(4).map(|&s| report(s)).collect::<String>())
            })
            .collect();
        workers.into_iter().map(|w| w.join().expect("judge thread")).collect()
    });
    let report = reports.concat();
    assert!(report.is_empty(), "violations:\n{report}");
}

#[test]
fn random_scenes_0() {
    run(0);
}

#[test]
fn random_scenes_1() {
    run(1);
}

#[test]
fn random_scenes_2() {
    run(2);
}

#[test]
fn random_scenes_3() {
    run(3);
}

#[test]
fn random_scenes_4() {
    run(4);
}

#[test]
fn random_scenes_5() {
    run(5);
}

/// Prints one hash per scene, to compare the baked bytes before and after a refactoring:
/// `cargo test --test ground3d_random -- --ignored --nocapture print_scene_hashes`.
#[test]
#[ignore = "prints hashes, compares nothing"]
fn print_scene_hashes() {
    for seed in 0..6 {
        for kind in 0..KINDS {
            let s = scene(kind, seed);
            let other_tiles = if s.settings.tile_cells == 0 { 16 } else { 0 };
            for (label, settings) in [
                ("own", s.settings),
                ("tiles", s.settings.with_tile_cells(other_tiles)),
                ("triangles", s.settings.with_max_vertices_per_region(3).with_min_region_cells(12)),
            ] {
                println!("HASH kind {kind} seed {seed} {label}: {}", scene_hash(s.tris.clone(), settings));
            }
        }
    }
}

/// Hash of the asset bytes and the diagnostics of a bake, or its error.
fn scene_hash(tris: Vec<efeengine_navigation::Triangle3>, settings: efeengine_navigation::GroundBakeSettings) -> String {
    use efeengine_navigation::{AssetLimits, BakeBudget, BakeLimits, encode_navmesh};
    let limits = BakeLimits { max_cells: 1 << 22, max_scratch_bytes: 1 << 30, ..BakeLimits::default() };
    match fixture::bake_with_budget(tris, settings, limits, BakeBudget::unlimited()) {
        Err(error) => format!("error {error:?}"),
        Ok(map) => {
            let bytes = encode_navmesh(&map, &AssetLimits::default()).expect("encode");
            let notes: Vec<&str> = map.diagnostics.iter().map(|d| d.message.as_str()).collect();
            format!("{} {notes:?}", blake3::hash(&bytes).to_hex())
        }
    }
}
