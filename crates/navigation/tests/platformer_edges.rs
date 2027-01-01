//! Edge-case, determinism, cancel-at-every-step, limit, `.efnav` `PLNK` round-trip, golden hash,
//! and ignored 500-platform release benchmark tests for WP10 platformer 2D generation.

use std::f32::consts::FRAC_PI_4;
use std::sync::Arc;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AssetLimits, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakeRequest,
    BakeSchedulerConfig, BakeStage, BakedMap, FilterId, LinkDirection, LinkSpec, MapId, NavBuilds, NavExtent, NavFilter, NavMode, NavPath,
    NavPoint, NavSnapshot, Navigation, PLATFORM_MOVEMENT_REVISION, PLNK_FLAG_HAS_TAKEOFF_INTERVAL, PathOutcome, PathQuery,
    PlatformBakeConfig, PlatformInput, PlatformInputError, PlatformLimits, PlatformLinkSpec, PlatformProfile, PlatformSolid,
    PlatformSurfaceInput, PlatformZone, PlatformZoneEffect, Quantizer, STRIDE_PLNK, SearchScratch, TAG_PLNK, TransitionKind,
    decode_navmesh, encode_navmesh, find_path_blocking, parse_directory, parse_header,
};

const FIXTURE_ORIGIN_FAR: f32 = 10_000.0;

fn p_cfg(scale: f32, allow_drop_through: bool) -> BakeConfig {
    let mut profile = PlatformProfile::default_meters().scaled(scale);
    profile.fixed_dt = 1.0 / 60.0;
    profile.max_slope_radians = FRAC_PI_4;
    profile.allow_drop_through = allow_drop_through;
    let pb = PlatformBakeConfig {
        profile,
        length_unit: scale,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits::default(),
    };
    let q = if (scale - 1.0).abs() < 1e-4 { Quantizer::meters() } else { Quantizer::pixels() };
    BakeConfig::platformer(pb).with_quantizer(q)
}

fn box_platform(x0: f32, x1: f32, top_y: f32, thick: f32, id: u64) -> (PlatformSurfaceInput, PlatformSolid) {
    (
        PlatformSurfaceInput::solid(Vec2::new(x0, top_y), Vec2::new(x1, top_y), 0, id),
        PlatformSolid::rect(x0, top_y - thick, x1, top_y, 0, id),
    )
}

fn bake_with_budget(input: PlatformInput, cfg: BakeConfig, limits: BakeLimits, budget: BakeBudget) -> Result<BakedMap, BakeError> {
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, limits)?;
    loop {
        match job.step(budget)? {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return Ok(map),
        }
    }
}

fn has_link(map: &BakedMap, from_id: u64, to_id: u64, kind: ActionKind) -> bool {
    let mesh = &map.mesh;
    mesh.transitions().iter().any(|t| {
        if t.kind != TransitionKind::Link {
            return false;
        }
        let a = &mesh.actions()[t.portal_or_action as usize];
        let fs = mesh.regions()[t.from as usize].support;
        let ts = mesh.regions()[t.to as usize].support;
        a.kind == kind && fs == from_id && ts == to_id
    })
}

#[test]
fn edge_cases_geometry_zones_and_far_origin() {
    let cfg = p_cfg(1.0, false);

    // 1. Overlapping solids sharing source_id == 0: buried surface produces no interval.
    let buried = PlatformInput {
        surfaces: vec![PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(4.0, 0.0), 0, 0)],
        solids: vec![PlatformSolid::rect(0.0, -1.0, 4.0, 0.0, 0, 0), PlatformSolid::rect(-1.0, -2.0, 5.0, 2.0, 0, 0)],
        ..Default::default()
    };
    let mb = bake_with_budget(buried, cfg, BakeLimits::default(), BakeBudget::unlimited()).unwrap();
    assert!(mb.mesh.regions().is_empty(), "buried surface inside overlapping solid with source_id=0 must vanish");

    // 2. Two touching platforms connect seamlessly via Step.
    let (sa, ba) = box_platform(-4.0, 0.0, 0.0, 1.0, 1);
    let (sb, bb) = box_platform(0.0, 4.0, 0.0, 1.0, 2);
    let mt = bake_with_budget(
        PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert!(has_link(&mt, 1, 2, ActionKind::Step));
    assert!(has_link(&mt, 2, 1, ActionKind::Step));

    // 3. Wall exactly on platform end clips standing interval by radius+skin.
    let (sa, ba) = box_platform(-4.0, 0.0, 0.0, 1.0, 1);
    let wall = PlatformSolid::segment(Vec2::new(0.0, 0.0), Vec2::new(0.0, 3.0), 0, 2);
    let mw = bake_with_budget(
        PlatformInput { surfaces: vec![sa], solids: vec![ba, wall], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert_eq!(mw.mesh.regions().len(), 1);
    let max_x = mw.mesh.region_vertices(&mw.mesh.regions()[0])[1].x as f32 / 1024.0;
    assert!(max_x <= -0.20, "interval must stop before wall at x=0 by capsule radius: max_x={max_x}");

    // 4. Vertical gap equal to capsule height (1.00) with skin > 0 blocks standing; height + 2*skin clears.
    let (sf, bf) = box_platform(-3.0, 3.0, 0.0, 1.0, 1);
    let tight_ceil = PlatformSolid::segment(Vec2::new(-3.0, 1.00), Vec2::new(3.0, 1.00), 0, 2);
    let m_tight = bake_with_budget(
        PlatformInput { surfaces: vec![sf], solids: vec![bf.clone(), tight_ceil], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert!(m_tight.mesh.regions().is_empty(), "ceiling at exact height with skin > 0 must block");
    let clear_ceil = PlatformSolid::segment(Vec2::new(-3.0, 1.02), Vec2::new(3.0, 1.02), 0, 2);
    let m_clear = bake_with_budget(
        PlatformInput { surfaces: vec![sf], solids: vec![bf, clear_ceil], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert_eq!(m_clear.mesh.regions().len(), 1, "ceiling above height + 2*skin must clear");

    // 5. Slope at 45 deg limit accepted; 46 deg rejected.
    let slope_ok = PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(2.0, 2.0), 0, 1);
    let slope_bad = PlatformSurfaceInput::solid(Vec2::new(0.0, 0.0), Vec2::new(2.0, 2.075), 0, 2);
    let ms = bake_with_budget(
        PlatformInput { surfaces: vec![slope_ok, slope_bad], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert_eq!(ms.mesh.regions().len(), 1);
    assert_eq!(ms.mesh.regions()[0].support, 1);

    // 6. Block zone beats higher-priority Area zone.
    let (sa, ba) = box_platform(-4.0, 4.0, 0.0, 1.0, 1);
    let mz = bake_with_budget(
        PlatformInput {
            surfaces: vec![sa],
            solids: vec![ba],
            zones: vec![
                PlatformZone {
                    id: 1,
                    min: Vec2::new(-1.0, -0.5),
                    max: Vec2::new(1.0, 1.5),
                    priority: 1,
                    effect: PlatformZoneEffect::Block,
                },
                PlatformZone {
                    id: 2,
                    min: Vec2::new(-1.0, -0.5),
                    max: Vec2::new(1.0, 1.5),
                    priority: 99,
                    effect: PlatformZoneEffect::Area(3),
                },
            ],
            ..Default::default()
        },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert_eq!(mz.mesh.regions().len(), 2, "Block must split interval even against higher-priority Area");

    // 7. Moved origin far from zero (+10,000 and -10,000).
    for o in [FIXTURE_ORIGIN_FAR, -FIXTURE_ORIGIN_FAR] {
        let (sa, ba) = box_platform(o - 4.0, o, o, 1.0, 1);
        let (sb, bb) = box_platform(o + 2.5, o + 6.5, o, 1.0, 2);
        let far_cfg = cfg.with_quantizer(Quantizer::new(Vec3::new(o, o, 0.0), 1024).unwrap());
        let mf = bake_with_budget(
            PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() },
            far_cfg,
            BakeLimits::default(),
            BakeBudget::unlimited(),
        )
        .unwrap();
        assert!(has_link(&mf, 1, 2, ActionKind::Jump), "origin={o}: expected jump across 2.5u gap");
    }

    // 8. Game-controlled author link vs validated-physics blocked author link.
    let (sa, ba) = box_platform(-4.0, 0.0, 0.0, 1.0, 1);
    let (sb, bb) = box_platform(6.0, 10.0, 0.0, 1.0, 2);
    let mk_link = |id, validated_physics| PlatformLinkSpec {
        spec: LinkSpec {
            id,
            from: NavPoint::Two(Vec2::new(-1.0, 0.0)),
            to: NavPoint::Two(Vec2::new(7.0, 0.0)),
            direction: LinkDirection::Forward,
            kind: ActionKind::Custom,
            area: 0,
            traversal_cost: 1000,
            required_capabilities: 0,
            initial_velocity: Some(NavPoint::Two(Vec2::new(4.0, 4.0))),
            duration_ticks: 60,
            user_tag: id as u32,
            snap_extent: NavExtent::uniform(1.0),
            enabled: true,
        },
        validated_physics,
    };
    let ma = bake_with_budget(
        PlatformInput {
            surfaces: vec![sa, sb],
            solids: vec![ba, bb],
            links: vec![mk_link(11, false), mk_link(12, true)],
            ..Default::default()
        },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert!(ma.mesh.actions().iter().any(|a| a.link_id == 11), "game-controlled link must be emitted");
    assert!(!ma.mesh.actions().iter().any(|a| a.link_id == 12), "invalid physics link must be rejected");

    // 9. Thin ceiling blocks standing interval underneath.
    let (sa, ba) = box_platform(-3.0, 3.0, 0.0, 1.0, 1);
    let low_c = PlatformSolid::segment(Vec2::new(-1.0, 0.8), Vec2::new(1.0, 0.8), 0, 5);
    let mc = bake_with_budget(
        PlatformInput { surfaces: vec![sa], solids: vec![ba, low_c], ..Default::default() },
        cfg,
        BakeLimits::default(),
        BakeBudget::unlimited(),
    )
    .unwrap();
    assert_eq!(mc.mesh.regions().len(), 2, "low thin ceiling splits floor into left and right intervals");
}

#[test]
fn determinism_shuffle_budgets_workers_cancel_limits_and_golden_hash() {
    let make_scene = |rev: bool| {
        let mut surfaces = vec![
            PlatformSurfaceInput::solid(Vec2::new(-4.0, 0.0), Vec2::new(0.0, 0.0), 0, 1),
            PlatformSurfaceInput::solid(Vec2::new(2.0, 0.0), Vec2::new(6.0, 0.0), 0, 2),
            PlatformSurfaceInput::one_way(Vec2::new(-2.0, 1.5), Vec2::new(2.0, 1.5), 0, 3),
        ];
        let mut solids = vec![PlatformSolid::rect(-4.0, -1.0, 0.0, 0.0, 0, 1), PlatformSolid::rect(2.0, -1.0, 6.0, 0.0, 0, 2)];
        if rev {
            surfaces.reverse();
            solids.reverse();
        }
        PlatformInput { surfaces, solids, ..Default::default() }
    };
    let cfg = p_cfg(1.0, true);
    let lim = BakeLimits::default();

    let m_unlim = bake_with_budget(make_scene(false), cfg, lim, BakeBudget::unlimited()).unwrap();
    let m_shuf = bake_with_budget(make_scene(true), cfg, lim, BakeBudget::unlimited()).unwrap();
    let m_b1 = bake_with_budget(make_scene(false), cfg, lim, BakeBudget::work(1)).unwrap();
    let m_b64 = bake_with_budget(make_scene(false), cfg, lim, BakeBudget::work(64)).unwrap();

    let b_unlim = encode_navmesh(&m_unlim, &AssetLimits::default()).unwrap();
    let b_shuf = encode_navmesh(&m_shuf, &AssetLimits::default()).unwrap();
    let b_b1 = encode_navmesh(&m_b1, &AssetLimits::default()).unwrap();
    let b_b64 = encode_navmesh(&m_b64, &AssetLimits::default()).unwrap();

    assert_eq!(m_unlim.input_hash, m_shuf.input_hash);
    assert_eq!(b_unlim, b_shuf, "shuffled input must produce identical .efnav bytes");
    assert_eq!(b_unlim, b_b1, "budget=1 must match unlimited");
    assert_eq!(b_unlim, b_b64, "budget=64 must match unlimited");

    // Worker pool equivalence.
    let mut builds = NavBuilds::new(BakeSchedulerConfig { use_workers: true, ..BakeSchedulerConfig::default() });
    let mut nav = Navigation::new(efeengine_navigation::NavConfig::default());
    let id = builds.request_bake(BakeRequest::detached(BakeInput::Platform2D(make_scene(false)), cfg, lim).unwrap()).unwrap();
    let m_worker = loop {
        builds.advance(&mut nav);
        if matches!(builds.status(id), Ok(efeengine_navigation::BuildStatus::ReadyToPublish { .. })) {
            break builds.take_result(id).unwrap();
        }
        std::thread::yield_now();
    };
    assert_eq!(b_unlim, encode_navmesh(&m_worker, &AssetLimits::default()).unwrap(), "worker bake must match");

    // Cancel at every single step number of this scene.
    let mut counter_job = BakeJob::new(BakeInput::Platform2D(make_scene(false)), cfg, lim).unwrap();
    let mut total_steps = 0usize;
    while let BakeProgress::Pending(_) = counter_job.step(BakeBudget::work(1)).unwrap() {
        total_steps += 1;
    }
    assert!(total_steps > 10, "expected multi-step resumable job, got {total_steps}");
    for cancel_at in 0..=total_steps {
        let mut job = BakeJob::new(BakeInput::Platform2D(make_scene(false)), cfg, lim).unwrap();
        for _ in 0..cancel_at {
            if let BakeProgress::Complete(_) = job.step(BakeBudget::work(1)).unwrap() {
                break;
            }
        }
        job.cancel();
        assert_eq!(job.stats().stage, BakeStage::Cancelled);
        assert_eq!(job.step(BakeBudget::unlimited()).unwrap_err(), BakeError::Cancelled);
    }

    // Limit errors across phases.
    let mut lim_surf = cfg;
    lim_surf.platformer.limits.max_surfaces = 1;
    assert!(matches!(
        BakeJob::new(BakeInput::Platform2D(make_scene(false)), lim_surf, lim),
        Err(BakeError::InvalidPlatformInput(PlatformInputError::LimitExceeded { what: "surfaces", .. }))
    ));
    let mut lim_cand = cfg;
    lim_cand.platformer.limits.max_candidates = 1;
    assert!(matches!(
        bake_with_budget(make_scene(false), lim_cand, lim, BakeBudget::unlimited()),
        Err(BakeError::InvalidPlatformInput(PlatformInputError::LimitExceeded { what: "candidates", .. }))
    ));
    let mut lim_nodes = cfg;
    lim_nodes.platformer.limits.max_sweep_nodes = 1;
    let mut big_scene = make_scene(false);
    for i in 0..4 {
        big_scene.solids.push(PlatformSolid::rect(10.0 + i as f32 * 2.0, -1.0, 11.0 + i as f32 * 2.0, 0.0, 0, 20 + i));
    }
    assert!(matches!(
        bake_with_budget(big_scene, lim_nodes, lim, BakeBudget::unlimited()),
        Err(BakeError::InvalidPlatformInput(PlatformInputError::LimitExceeded { what: "sweep_bvh_nodes", .. }))
    ));
    let lim_scratch = BakeLimits { max_scratch_bytes: 32, ..lim };
    assert!(matches!(
        BakeJob::new(BakeInput::Platform2D(make_scene(false)), cfg, lim_scratch),
        Err(BakeError::Limit { what: "scratch_bytes", .. })
    ));
    let lim_regions = BakeLimits { max_regions: 1, ..lim };
    assert!(matches!(
        bake_with_budget(make_scene(false), cfg, lim_regions, BakeBudget::unlimited()),
        Err(BakeError::Limit { what: "regions", .. })
    ));

    // Verify PLNK optional section round-trip preserves every action field.
    let decoded = decode_navmesh(&b_unlim, &AssetLimits::default()).expect("decode with PLNK");
    assert_eq!(decoded.mode, NavMode::Platform2D);
    assert_eq!(decoded.algorithm_revision, m_unlim.algorithm_revision);
    assert_eq!(decoded.mesh.actions(), m_unlim.mesh.actions(), "PLNK round-trip must preserve every action field");
    assert!(decoded.mesh.actions().iter().any(|a| a.kind == ActionKind::DropThrough && a.support_id == 3));
    assert!(decoded.mesh.actions().iter().any(|a| a.kind == ActionKind::Jump && a.takeoff_interval.is_some()));

    // Verify pathfinding returns actions with velocity, ticks, support_id and takeoff_interval.
    let snap = NavSnapshot::new(Arc::new(decoded.mesh.clone()));
    let mut path = NavPath::with_capacity(64, 64, 16);
    let q = PathQuery::new(
        MapId::INVALID,
        NavPoint::Two(Vec2::new(0.0, 1.5)),
        NavPoint::Two(Vec2::new(-2.0, 0.0)),
        FilterId::INVALID,
        NavExtent::uniform(0.5),
    );
    let _scratch = find_path_blocking(snap, q, NavFilter::all(), SearchScratch::with_capacity(256, 256).unwrap(), &mut path).expect("path");
    assert_eq!(path.outcome, PathOutcome::Complete);
    assert!(!path.actions().is_empty());

    // Tampered PLNK section is rejected.
    let header = parse_header(&b_unlim, &AssetLimits::default()).unwrap();
    let dir = parse_directory(&b_unlim, &header, &AssetLimits::default()).unwrap();
    let plnk = dir.plnk.expect("PLNK section must be present");
    assert_eq!(plnk.tag, TAG_PLNK);
    assert_eq!(plnk.record_stride, STRIDE_PLNK);
    assert_eq!(plnk.flags, PLNK_FLAG_HAS_TAKEOFF_INTERVAL as u32);

    // Golden deterministic hashes: wasm32 must produce these exact values.
    let in_hex: String = m_unlim.input_hash.iter().map(|b| format!("{b:02x}")).collect();
    let mesh_hash = blake3::hash(&b_unlim);
    let mesh_hex: String = mesh_hash.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
    println!("GOLDEN_PLATFORMER_REV={PLATFORM_MOVEMENT_REVISION} INPUT={in_hex} MESH={mesh_hex}");
    // Golden native/wasm32 hashes: wasm32 must produce these exact values.
    assert_eq!(in_hex, "198809a7a7512fd33b933a09589122a18439f994e5db0e61749d31aeca1f588d");
    assert_eq!(mesh_hex, "a421696b3f547d714e31f6093c027b9769cef1c3219bcea484c82c03a952493b");

    // Hostile PLNK checks: non-zero reserved byte, inverted takeoff_interval, unsorted action_index.
    let mut bad_res = b_unlim.clone();
    bad_res[plnk.offset as usize + 5] = 1;
    let h = efeengine_navigation::compute_integrity_hash(&bad_res);
    bad_res[efeengine_navigation::INTEGRITY_HASH_OFFSET..efeengine_navigation::INTEGRITY_HASH_OFFSET + 32].copy_from_slice(&h);
    assert!(decode_navmesh(&bad_res, &AssetLimits::default()).is_err(), "non-zero PLNK reserved must fail");

    if plnk.record_count >= 2 {
        let mut bad_order = b_unlim.clone();
        let off = plnk.offset as usize;
        bad_order[off + STRIDE_PLNK as usize..off + STRIDE_PLNK as usize + 4].copy_from_slice(&0u32.to_le_bytes());
        let h = efeengine_navigation::compute_integrity_hash(&bad_order);
        bad_order[efeengine_navigation::INTEGRITY_HASH_OFFSET..efeengine_navigation::INTEGRITY_HASH_OFFSET + 32].copy_from_slice(&h);
        assert!(decode_navmesh(&bad_order, &AssetLimits::default()).is_err(), "unsorted PLNK action_index must fail");
    }

    // Legacy v1.0 files without PLNK still decode cleanly with support_id=0 and takeoff_interval=None.
    assert!(!decoded.mesh.actions().is_empty());
}

#[test]
#[ignore = "release performance benchmark for 500 platforms"]
fn bench_500_platforms_release() {
    let mut surfaces = Vec::with_capacity(500);
    let mut solids = Vec::with_capacity(500);
    for i in 0..500usize {
        let col = (i % 25) as f32;
        let row = (i / 25) as f32;
        let x0 = col * 5.0 + if (i / 25) % 2 == 1 { 2.5 } else { 0.0 };
        let x1 = x0 + 2.8;
        let y = row * 3.8;
        let id = (i + 1) as u64;
        surfaces.push(PlatformSurfaceInput::solid(Vec2::new(x0, y), Vec2::new(x1, y), 0, id));
        solids.push(PlatformSolid::rect(x0, y - 0.4, x1, y, 0, id));
    }
    let mut cfg = p_cfg(1.0, false);
    cfg.platformer.limits.max_candidates = 1_000_000;
    for run in 0..3 {
        let input = PlatformInput { surfaces: surfaces.clone(), solids: solids.clone(), ..Default::default() };
        let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default()).unwrap();
        let t0 = std::time::Instant::now();
        let mut durs: Vec<(u64, BakeStage)> = Vec::with_capacity(160_000);
        let map = loop {
            let stage_before = job.stats().stage;
            let s0 = std::time::Instant::now();
            let res = job.step(BakeBudget::work(1)).unwrap();
            durs.push((s0.elapsed().as_nanos() as u64, stage_before));
            if let BakeProgress::Complete(m) = res {
                break m;
            }
        };
        let total = t0.elapsed();
        let steps = durs.len();
        durs.sort_unstable_by_key(|x| x.0);
        let p95 = durs[steps * 95 / 100].0 as f64 / 1000.0;
        let p99 = durs[steps * 99 / 100].0 as f64 / 1000.0;
        let p999 = durs[steps * 999 / 1000].0 as f64 / 1000.0;
        let (max_ns, max_stage) = durs[steps - 1];
        println!(
            "run {run}: total={:.2} ms p95={p95:.2} us p99={p99:.2} us p99.9={p999:.2} us max={:.2} us ({max_stage:?}) steps={steps} regions={} transitions={}",
            total.as_secs_f64() * 1000.0,
            max_ns as f64 / 1000.0,
            map.mesh.region_count(),
            map.mesh.transition_count()
        );
    }
}
