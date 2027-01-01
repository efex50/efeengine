//! Browser performance harness mirroring the table 19.1 rows that carry browser targets.
//!
//! Exposed to `examples/navigation/tests/browser_perf.html` on `wasm32` as [`nav_perf_report`].
//! Uses `efeengine_platform::time::Instant` so timing runs through `performance.now()` on the web.

#[cfg(any(test, target_arch = "wasm32"))]
#[allow(dead_code)]
mod inner {
    use std::f32::consts::FRAC_PI_4;

    use efeengine_core::math::{Vec2, Vec3};
    use efeengine_core::prelude::*;
    use efeengine_navigation::{
        AgentProfile, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, FilterId, GroundBakeSettings, GroundInput,
        NavAgent, NavConfig, NavExtent, NavGoal, NavGraphBuilder, NavMesh, NavMode, NavPoint, NavPosition, Navigation, NavigationPlugin,
        PathQuery, PlatformBakeConfig, PlatformInput, PlatformLadder, PlatformLimits, PlatformProfile, PlatformSolid, PlatformSurfaceInput,
        PlatformZone, PlatformZoneEffect, Quantizer, RegionId, RequestStatus, SurfaceRole, TransitionSpec, Triangle3,
    };
    use efeengine_platform::time::Instant;

    const DT: f64 = 1.0 / 60.0;
    const WARMUP: usize = 300;
    const FRAMES: usize = 3000;

    pub(super) fn dist_line(label: &str, mut samples: Vec<u64>, extra: &str) -> String {
        samples.sort_unstable();
        let n = samples.len();
        let q = |num: usize, den: usize| {
            let idx = (n * num).div_ceil(den).saturating_sub(1).min(n - 1);
            samples[idx] as f64 / 1000.0
        };
        let med = q(1, 2);
        let p95 = q(95, 100);
        let p99 = q(99, 100);
        let max = samples[n - 1] as f64 / 1000.0;
        if extra.is_empty() {
            format!("{label}: n={n} median={med:.2}us p95={p95:.2}us p99={p99:.2}us max={max:.2}us")
        } else {
            format!("{label}: n={n} median={med:.2}us p95={p95:.2}us p99={p99:.2}us max={max:.2}us {extra}")
        }
    }

    fn open_floor_mesh() -> NavMesh {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
        for iz in 0..10usize {
            for ix in 0..10usize {
                let (x0, y0) = (ix as f32 * 10.0, iz as f32 * 10.0);
                b.add_polygon(
                    &[
                        NavPoint::Two(Vec2::new(x0, y0)),
                        NavPoint::Two(Vec2::new(x0 + 10.0, y0)),
                        NavPoint::Two(Vec2::new(x0 + 10.0, y0 + 10.0)),
                        NavPoint::Two(Vec2::new(x0, y0 + 10.0)),
                    ],
                    0,
                )
                .expect("poly");
            }
        }
        b.connect_shared_edges().expect("connect");
        b.build().expect("mesh")
    }

    fn straight_corridors() -> (NavMesh, Vec<(NavPoint, NavPoint)>) {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
        let mut pairs = Vec::with_capacity(128);
        for c in 0..32usize {
            let y = c as f32 * 4.0;
            let mut ids = Vec::with_capacity(16);
            for s in 0..16usize {
                ids.push(b.add_waypoint(NavPoint::Two(Vec2::new(s as f32 * 2.0, y)), 0).expect("wp"));
            }
            for w in ids.windows(2) {
                b.connect_both(w[0], w[1], TransitionSpec::waypoint_edge()).expect("edge");
            }
            for q in 0..4usize {
                let s0 = q * 2;
                pairs.push((NavPoint::Two(Vec2::new(s0 as f32 * 2.0, y)), NavPoint::Two(Vec2::new((s0 + 8) as f32 * 2.0, y))));
            }
        }
        (b.build().expect("mesh"), pairs)
    }

    fn maze_10k() -> (NavMesh, Vec<Vec2>, Vec2) {
        let mut seed = 0x5EED_0003u64;
        let mut next = || {
            seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let n = 100usize;
        let mut blocked = vec![false; n * n];
        for z in 1..(n - 1) {
            for x in 1..(n - 1) {
                let r = ((next() >> 40) as f32) / ((1u32 << 24) as f32);
                if (x % 2 == 1 && z % 2 == 1 && r < 0.75) || r < 0.10 {
                    blocked[z * n + x] = true;
                }
            }
        }
        blocked[0] = false;
        blocked[50 * n + 50] = false;
        blocked[97 * n + 97] = true;
        blocked[97 * n + 98] = true;
        blocked[97 * n + 99] = true;
        blocked[98 * n + 97] = true;
        blocked[99 * n + 97] = true;
        blocked[98 * n + 98] = false;
        blocked[99 * n + 99] = false;
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.35));
        let mut ids: Vec<RegionId> = Vec::with_capacity(n * n);
        let mut open = Vec::with_capacity(n * n);
        for z in 0..n {
            for x in 0..n {
                let (x0, y0) = (x as f32 * 2.0, z as f32 * 2.0);
                let id = b
                    .add_polygon(
                        &[
                            NavPoint::Two(Vec2::new(x0, y0)),
                            NavPoint::Two(Vec2::new(x0 + 2.0, y0)),
                            NavPoint::Two(Vec2::new(x0 + 2.0, y0 + 2.0)),
                            NavPoint::Two(Vec2::new(x0, y0 + 2.0)),
                        ],
                        0,
                    )
                    .expect("poly");
                ids.push(id);
                if !blocked[z * n + x] && !(x >= 98 && z >= 98) {
                    open.push(Vec2::new(x0 + 1.0, y0 + 1.0));
                }
            }
        }
        for z in 0..n {
            for x in 0..n {
                if blocked[z * n + x] {
                    continue;
                }
                let u = ids[z * n + x];
                if x + 1 < n && !blocked[z * n + (x + 1)] {
                    b.connect_both(u, ids[z * n + (x + 1)], TransitionSpec::shared_edge()).expect("edge");
                }
                if z + 1 < n && !blocked[(z + 1) * n + x] {
                    b.connect_both(u, ids[(z + 1) * n + x], TransitionSpec::shared_edge()).expect("edge");
                }
            }
        }
        (b.build().expect("mesh"), open, Vec2::new(199.0, 199.0))
    }

    fn warehouse_input() -> (GroundInput, BakeConfig) {
        let mut tris = Vec::new();
        let quad = |tris: &mut Vec<Triangle3>, a, b, c, d, role| {
            tris.push(Triangle3::new(a, b, c, 0, 0).with_role(role));
            tris.push(Triangle3::new(a, c, d, 0, 0).with_role(role));
        };
        let box3 = |tris: &mut Vec<Triangle3>, x0: f32, y0: f32, z0: f32, x1: f32, y1: f32, z1: f32, role| {
            let p = Vec3::new;
            quad(tris, p(x0, y1, z0), p(x0, y1, z1), p(x1, y1, z1), p(x1, y1, z0), role);
            quad(tris, p(x0, y0, z1), p(x0, y0, z0), p(x1, y0, z0), p(x1, y0, z1), role);
            quad(tris, p(x0, y0, z0), p(x0, y1, z0), p(x1, y1, z0), p(x1, y0, z0), role);
            quad(tris, p(x1, y0, z1), p(x1, y1, z1), p(x0, y1, z1), p(x0, y0, z1), role);
            quad(tris, p(x0, y0, z1), p(x0, y1, z1), p(x0, y1, z0), p(x0, y0, z0), role);
            quad(tris, p(x1, y0, z0), p(x1, y1, z0), p(x1, y1, z1), p(x1, y0, z1), role);
        };
        let (w, d, fh) = (24.0f32, 24.0f32, 3.2f32);
        for f in 0..5 {
            let y = f as f32 * fh;
            box3(&mut tris, 0.0, y - 0.2, 0.0, w, y, d, SurfaceRole::Automatic);
            if f < 4 {
                box3(&mut tris, 10.0, y + 1.5, 4.0, 14.0, y + 2.4, 5.0, SurfaceRole::Obstacle);
                quad(
                    &mut tris,
                    Vec3::new(1.0, y, 2.0),
                    Vec3::new(1.0, y + fh, 10.0),
                    Vec3::new(3.0, y + fh, 10.0),
                    Vec3::new(3.0, y, 2.0),
                    SurfaceRole::Automatic,
                );
            }
        }
        let profile = AgentProfile { radius: 0.35, height: 1.8, max_step: 0.35, ..AgentProfile::ground_default() };
        let settings = GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.125);
        (GroundInput::new(tris, settings), BakeConfig::top_down(0.35))
    }

    fn platform_tower_input() -> (PlatformInput, BakeConfig) {
        let mut surfaces = Vec::with_capacity(500);
        let mut solids = Vec::with_capacity(500);
        let mut zones = Vec::with_capacity(100);
        for i in 0..500usize {
            let (col, row) = (i % 10, i / 10);
            let x0 = col as f32 * 5.0 + if row % 2 == 1 { 2.0 } else { 0.0 };
            let (x1, y, id) = (x0 + 3.0, row as f32 * 3.0, (i + 1) as u64);
            surfaces.push(PlatformSurfaceInput::solid(Vec2::new(x0, y), Vec2::new(x1, y), 0, id));
            solids.push(PlatformSolid::rect(x0, y - 0.4, x1, y, 0, id));
        }
        for l in 0..100usize {
            let (row, col) = (l % 49, (l * 3) % 10);
            let x = col as f32 * 5.0 + 1.5 + if row % 2 == 1 { 2.0 } else { 0.0 };
            let y0 = row as f32 * 3.0;
            zones.push(PlatformZone {
                id: 10_000 + l as u64,
                min: Vec2::new(x - 0.5, y0),
                max: Vec2::new(x + 0.5, y0 + 4.0),
                priority: 1,
                effect: PlatformZoneEffect::Ladder(PlatformLadder {
                    id: 1000 + l as u64,
                    bottom: Vec2::new(x, y0),
                    top: Vec2::new(x, y0 + 3.0),
                    half_width: 0.4,
                    direction: efeengine_navigation::LinkDirection::Both,
                    required_capabilities: 0,
                }),
            });
        }
        let mut profile = PlatformProfile::default_meters();
        profile.fixed_dt = 1.0 / 60.0;
        profile.max_slope_radians = FRAC_PI_4;
        let pb = PlatformBakeConfig {
            profile,
            length_unit: 1.0,
            samples_per_interval: 4,
            max_links_per_pair: 2,
            limits: PlatformLimits { max_candidates: 1_000_000, ..PlatformLimits::default() },
        };
        (PlatformInput { surfaces, solids, zones, ..Default::default() }, BakeConfig::platformer(pb).with_quantizer(Quantizer::meters()))
    }

    pub fn run_report() -> String {
        let mut lines = Vec::new();
        lines.push("navigation browser perf report (warm-up=300, frames=3000)".to_string());

        // 1. Installed plugin with empty queues (< 30 us browser).
        {
            let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
            e.add_plugin(NavigationPlugin::new()).expect("plugin");
            e.run_frames(WARMUP, DT);
            let mut samples = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                let t0 = Instant::now();
                e.run_frames(1, DT);
                samples.push(t0.elapsed().as_nanos() as u64);
            }
            let st = *e.resources().get::<Navigation>().expect("nav").stats();
            lines.push(dist_line("empty_plugin", samples, &format!("target=<30us work={}", st.total_work)));
        }

        // 2. 1,000 agents following existing paths (< 1.5 ms p95 browser).
        {
            let mut e = Engine::with_config(EngineConfig::headless()).expect("engine");
            e.add_plugin(NavigationPlugin::with_config(NavConfig { max_requests: 1024, ..NavConfig::default() }).with_agents())
                .expect("plugin");
            let map = e.resources_mut().get_mut::<Navigation>().expect("nav").insert_map("floor", open_floor_mesh()).expect("map");
            let ents: Vec<Entity> = (0..1000)
                .map(|i| {
                    let x = 2.0 + (i % 40) as f32 * 0.4;
                    let y = 2.0 + (i / 40) as f32 * 3.5;
                    e.world_mut().spawn((
                        NavAgent { replan_cooldown_ticks: 60, ..NavAgent::new(i as u64 + 1, map) },
                        NavPosition { feet: NavPoint::Two(Vec2::new(x, y)), grounded: true },
                        NavGoal { position: NavPoint::Two(Vec2::new(98.0, y)), allow_partial: false },
                    ))
                })
                .collect();
            e.run_frames(WARMUP, DT);
            let mut samples = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                for &ent in &ents {
                    if let Ok(mut p) = e.world_mut().get::<&mut NavPosition>(ent)
                        && let NavPoint::Two(v) = p.feet
                    {
                        p.feet = NavPoint::Two(Vec2::new(v.x + 0.005, v.y));
                    }
                }
                let t0 = Instant::now();
                e.run_frames(1, DT);
                samples.push(t0.elapsed().as_nanos() as u64);
            }
            lines.push(dist_line("agents_1000_following", samples, "target_p95=<1500us"));
        }

        // 3. 128 short requests simultaneously (95% complete within 8 ticks).
        {
            let (mesh, pairs) = straight_corridors();
            let mut nav = Navigation::new(NavConfig::default());
            let map = nav.insert_map("corr", mesh).expect("map");
            let reqs: Vec<_> = pairs
                .iter()
                .enumerate()
                .map(|(i, &(s, g))| {
                    let mut q = PathQuery::new(map, s, g, FilterId::INVALID, NavExtent::top_down(0.5));
                    q.owner = i as u64;
                    nav.request_path(q).expect("req")
                })
                .collect();
            let mut samples = Vec::with_capacity(8);
            for _ in 0..8 {
                let t0 = Instant::now();
                nav.begin_frame();
                nav.advance_tick();
                samples.push(t0.elapsed().as_nanos() as u64);
            }
            let done = reqs.iter().filter(|&&r| nav.status(r).expect("st") == RequestStatus::Complete).count();
            lines.push(dist_line("corridors_128_8ticks", samples, &format!("done_in_8={done}/128 target=>=122")));
        }

        // 4. 10,000-region maze search at default budget (< 3 ms p95 browser) + memory note.
        {
            let (mesh, open, unreachable) = maze_10k();
            let (regions, transitions, verts) = (mesh.region_count(), mesh.transition_count(), mesh.vertices().len());
            let mut nav = Navigation::new(NavConfig::default());
            let map = nav.insert_map("maze", mesh).expect("map");
            let mut seed = 0xABCD_1234u64;
            let mut next = || {
                seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                seed ^ (seed >> 17)
            };
            let mut live = Vec::with_capacity(32);
            let mut step = |nav: &mut Navigation, live: &mut Vec<_>| {
                while live.len() < 16 {
                    let si = (next() as usize) % open.len();
                    let g = if (next() % 10) == 0 { unreachable } else { open[(next() as usize) % open.len()] };
                    let mut q = PathQuery::new(map, NavPoint::Two(open[si]), NavPoint::Two(g), FilterId::INVALID, NavExtent::top_down(1.0));
                    q.allow_partial = true;
                    q.owner = live.len() as u64;
                    match nav.request_path(q) {
                        Ok(id) => live.push(id),
                        Err(_) => break,
                    }
                }
                let t0 = Instant::now();
                nav.begin_frame();
                nav.advance_tick();
                let dt = t0.elapsed().as_nanos() as u64;
                live.retain(|&id| {
                    if nav.status(id).expect("st").is_terminal() {
                        let _ = nav.release(id);
                        false
                    } else {
                        true
                    }
                });
                dt
            };
            for _ in 0..WARMUP {
                let _ = step(&mut nav, &mut live);
            }
            let mut samples = Vec::with_capacity(FRAMES);
            for _ in 0..FRAMES {
                samples.push(step(&mut nav, &mut live));
            }
            lines.push(dist_line(
                "search_maze_10k",
                samples,
                &format!("target_p95=<3000us regions={regions} transitions={transitions} verts={verts}"),
            ));
        }

        // 5. Cooperative bake advancement (< 1.5 ms p95) and largest work(1) op (< 250 us).
        {
            let (g_in, g_cfg) = warehouse_input();
            let limits = BakeLimits { max_scratch_bytes: 256 << 20, ..BakeLimits::default() };
            let mut job = BakeJob::new(BakeInput::Ground3D(g_in.clone()), g_cfg, limits).expect("job");
            let mut samples = Vec::new();
            loop {
                let t0 = Instant::now();
                let res = job.step(BakeBudget::cooperative_default()).expect("step");
                samples.push(t0.elapsed().as_nanos() as u64);
                if matches!(res, BakeProgress::Complete(_)) {
                    break;
                }
            }
            lines.push(dist_line("bake_warehouse_coop", samples, "target_p95=<1500us"));

            let mut job1 = BakeJob::new(BakeInput::Ground3D(g_in), g_cfg, limits).expect("job");
            let mut samples1 = Vec::with_capacity(500_000);
            loop {
                let t0 = Instant::now();
                let res = job1.step(BakeBudget::work(1)).expect("step");
                samples1.push(t0.elapsed().as_nanos() as u64);
                if matches!(res, BakeProgress::Complete(_)) {
                    break;
                }
            }
            lines.push(dist_line("bake_warehouse_work1", samples1, "target_max=<250us"));
        }

        {
            let (p_in, p_cfg) = platform_tower_input();
            let mut job = BakeJob::new(BakeInput::Platform2D(p_in), p_cfg, BakeLimits::default()).expect("job");
            let mut samples = Vec::new();
            loop {
                let t0 = Instant::now();
                let res = job.step(BakeBudget::cooperative_default()).expect("step");
                samples.push(t0.elapsed().as_nanos() as u64);
                if matches!(res, BakeProgress::Complete(_)) {
                    break;
                }
            }
            lines.push(dist_line("bake_platform_tower_coop", samples, "target_p95=<1500us"));
        }

        lines.push("hot_follower_allocs: checked natively via counting allocator (wasm has no global tracking)".to_string());
        lines.push("note: browser performance.now() resolution depends on cross-origin isolation (COOP/COEP).".to_string());
        lines.join("\n")
    }
}

#[cfg(target_arch = "wasm32")]
#[efeengine_core::wasm_bindgen::prelude::wasm_bindgen(wasm_bindgen = efeengine_core::wasm_bindgen)]
/// Run the browser performance suite and return a plain-text report with median, p95, p99 and max.
pub fn nav_perf_report() -> String {
    inner::run_report()
}

#[test]
fn browser_perf_fixture_references_export() {
    let html = include_str!("../tests/browser_perf.html");
    assert!(html.contains("nav_perf_report"), "browser_perf.html must call nav_perf_report");
    assert!(inner::dist_line("x", vec![1000, 2000], "k=v").contains("median="));
}
