//! WP5 `.efnav` v1.0 golden fixture tests, header layout checks, determinism verification and
//! random round-trip tests across all three modes (including top-down outline-baked maps).

use std::path::PathBuf;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ALGORITHM_REVISION, ActionKind, AssetLimits, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap,
    DIR_ENTRY_LEN, EFNAV_MAGIC, EFNAV_MAJOR_VERSION, EFNAV_MINOR_VERSION, FilterId, HASH_LEN, HEADER_LEN, INTEGRITY_HASH_OFFSET,
    LinkDirection, LinkSpec, MapId, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode, NavPath, NavPoint, NearestQuery, PathQuery,
    Polygon2, Quantizer, REQUIRED_TAGS, SECTION_FLAG_OPTIONAL, STRIDE_TILE, SearchScratch, TAG_TILE, TopDownBakeConfig, TopDownInput,
    TransitionSpec, WorkBudget, Zone2, compute_integrity_hash, decode_navmesh, encode_navmesh, find_path_blocking, nearest_point,
    parse_header,
};

struct Rng(u64);

impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range_usize(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn range_i32(&mut self, lo: i32, hi: i32) -> i32 {
        let span = (hi as i64 - lo as i64 + 1) as u64;
        lo + (self.next_u64() % span) as i32
    }

    fn range_f32(&mut self, lo: f32, hi: f32) -> f32 {
        let t = (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32;
        lo + t * (hi - lo)
    }

    fn next_bool(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/assets")
}

fn check_or_write_golden(name: &str, bytes: &[u8]) {
    let path = fixture_dir().join(name);
    if std::env::var_os("NAV_UPDATE_GOLDENS").is_some() {
        std::fs::create_dir_all(fixture_dir()).expect("create fixtures dir");
        std::fs::write(&path, bytes).expect("write golden fixture");
        return;
    }
    let expected = std::fs::read(&path).unwrap_or_else(|e| panic!("missing golden {}: {e}", path.display()));
    assert_eq!(bytes, expected.as_slice(), "golden fixture mismatch for {name}");
}

fn authored_baked(mesh: NavMesh, input_hash: [u8; 32], algorithm_revision: u32, max_clearance_loss: f32) -> BakedMap {
    BakedMap { mode: mesh.mode(), input_hash, input_revision: 7, algorithm_revision, mesh, diagnostics: Vec::new(), max_clearance_loss }
}

fn build_empty_topdown() -> BakedMap {
    let b = NavGraphBuilder::new(NavMode::TopDown2D, efeengine_navigation::AgentProfile::top_down(0.5));
    let mesh = b.build().expect("empty mesh");
    authored_baked(mesh, [0x11; 32], 0, 0.0)
}

fn build_two_rooms_topdown() -> BakedMap {
    let mut b =
        NavGraphBuilder::new(NavMode::TopDown2D, efeengine_navigation::AgentProfile::top_down(0.4)).with_quantizer(Quantizer::pixels());
    let r0 = b
        .add_polygon(
            &[
                NavPoint::Two(Vec2::new(0.0, 0.0)),
                NavPoint::Two(Vec2::new(4.0, 0.0)),
                NavPoint::Two(Vec2::new(4.0, 4.0)),
                NavPoint::Two(Vec2::new(0.0, 4.0)),
            ],
            0,
        )
        .unwrap();
    let r1 = b
        .add_polygon(
            &[
                NavPoint::Two(Vec2::new(4.0, 0.0)),
                NavPoint::Two(Vec2::new(8.0, 0.0)),
                NavPoint::Two(Vec2::new(8.0, 4.0)),
                NavPoint::Two(Vec2::new(4.0, 4.0)),
            ],
            1,
        )
        .unwrap();
    b.connect_both(r0, r1, TransitionSpec::shared_edge()).unwrap();
    b.connect(
        r0,
        r1,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(3.5, 2.0)),
            landing: NavPoint::Two(Vec2::new(4.5, 2.0)),
            area: 0,
            traversal_cost: 500,
            required_capabilities: 0x04,
            link_id: 42,
            initial_velocity: Some(NavPoint::Two(Vec2::new(2.0, -0.0))),
            duration_ticks: 15,
            user_tag: 99,
            enabled: true,
        },
    )
    .unwrap();
    authored_baked(b.build().unwrap(), [0x22; 32], ALGORITHM_REVISION, 0.125)
}

fn build_waypoints_3d() -> BakedMap {
    let q = Quantizer::new(Vec3::new(1.5, -0.25, -4.0), 512).unwrap();
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, efeengine_navigation::AgentProfile::ground_default()).with_quantizer(q);
    let w0 = b.add_waypoint(NavPoint::Three(Vec3::new(1.5, -0.25, -4.0)), 0).unwrap();
    let w1 = b.add_waypoint(NavPoint::Three(Vec3::new(5.5, 0.75, -1.0)), 0).unwrap();
    let w2 = b.add_waypoint(NavPoint::Three(Vec3::new(9.5, 0.75, -1.0)), 2).unwrap();
    b.connect_both(w0, w1, TransitionSpec::waypoint_edge()).unwrap();
    b.connect(
        w1,
        w2,
        TransitionSpec::Link {
            kind: ActionKind::Ladder,
            takeoff: NavPoint::Three(Vec3::new(5.5, 0.75, -1.0)),
            landing: NavPoint::Three(Vec3::new(9.5, 0.75, -1.0)),
            area: 2,
            traversal_cost: 1200,
            required_capabilities: 0x01,
            link_id: 7,
            initial_velocity: Some(NavPoint::Three(Vec3::new(0.0, 3.0, 0.0))),
            duration_ticks: 30,
            user_tag: 3,
            enabled: false,
        },
    )
    .unwrap();
    authored_baked(b.build().unwrap(), [0x33; 32], 0, 0.0)
}

fn build_platform_2d() -> BakedMap {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, efeengine_navigation::AgentProfile::platformer(0.35, 1.8, 3.0));
    let s0 = b.add_surface(Vec2::new(-4.0, 0.0), Vec2::new(2.0, 0.0), 101, 0).unwrap();
    let s1 = b.add_surface(Vec2::new(4.0, 2.0), Vec2::new(9.0, 2.0), 202, 0).unwrap();
    b.connect(
        s0,
        s1,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Two(Vec2::new(1.5, 0.0)),
            landing: NavPoint::Two(Vec2::new(4.5, 2.0)),
            area: 0,
            traversal_cost: 800,
            required_capabilities: 0,
            link_id: 55,
            initial_velocity: Some(NavPoint::Two(Vec2::new(4.0, 9.5))),
            duration_ticks: 24,
            user_tag: 12,
            enabled: true,
        },
    )
    .unwrap();
    authored_baked(b.build().unwrap(), [0x44; 32], 0, 0.0)
}

fn assert_maps_equal(a: &BakedMap, b: &BakedMap) {
    assert_eq!(a.mode, b.mode);
    assert_eq!(a.input_hash, b.input_hash);
    assert_eq!(a.algorithm_revision, b.algorithm_revision);
    assert_eq!(a.max_clearance_loss.to_bits(), b.max_clearance_loss.to_bits());
    assert_eq!(a.mesh.profile(), b.mesh.profile());
    assert_eq!(a.mesh.quantizer().quanta_per_unit(), b.mesh.quantizer().quanta_per_unit());
    assert_eq!(a.mesh.quantizer().origin().to_array().map(f32::to_bits), b.mesh.quantizer().origin().to_array().map(f32::to_bits));
    assert_eq!(a.mesh.bounds_q(), b.mesh.bounds_q());
    assert_eq!(a.mesh.present_areas_mask(), b.mesh.present_areas_mask());
    assert_eq!(a.mesh.shortcut_links(), b.mesh.shortcut_links());
    assert_eq!(a.mesh.vertices(), b.mesh.vertices());
    assert_eq!(a.mesh.regions(), b.mesh.regions());
    assert_eq!(a.mesh.transitions(), b.mesh.transitions());
    assert_eq!(a.mesh.portals(), b.mesh.portals());
    assert_eq!(a.mesh.actions(), b.mesh.actions());
    assert_eq!(a.mesh.spatial().nodes(), b.mesh.spatial().nodes());
    assert_eq!(a.mesh.spatial().region_order(), b.mesh.spatial().region_order());
    assert_eq!(a.mesh.spatial().max_depth(), b.mesh.spatial().max_depth());
}

#[test]
fn golden_fixtures_roundtrip_and_match_bytes() {
    let limits = AssetLimits::default();
    let cases = [
        ("empty_topdown.efnav", build_empty_topdown()),
        ("two_rooms_topdown.efnav", build_two_rooms_topdown()),
        ("waypoints_3d.efnav", build_waypoints_3d()),
        ("platform_2d.efnav", build_platform_2d()),
    ];
    for (name, map) in cases {
        let bytes1 = encode_navmesh(&map, &limits).expect("encode");
        let bytes2 = encode_navmesh(&map, &limits).expect("deterministic re-encode");
        assert_eq!(bytes1, bytes2, "encoding must be deterministic for {name}");
        check_or_write_golden(name, &bytes1);

        let header = parse_header(&bytes1, &limits).expect("parse header");
        assert_eq!(&bytes1[..4], &EFNAV_MAGIC);
        assert_eq!(header.major, EFNAV_MAJOR_VERSION);
        assert_eq!(header.minor, EFNAV_MINOR_VERSION);
        assert_eq!(header.flags, 0);
        assert_eq!(header.mode, map.mode);
        assert_eq!(header.file_length, bytes1.len() as u64);
        assert_eq!(header.input_hash, map.input_hash);
        assert_eq!(header.integrity_hash, compute_integrity_hash(&bytes1));

        let decoded = decode_navmesh(&bytes1, &limits).expect("decode golden");
        assert_maps_equal(&map, &decoded);
        assert_eq!(decoded.input_revision, 0);

        let bytes3 = encode_navmesh(&decoded, &limits).expect("re-encode decoded");
        assert_eq!(bytes1, bytes3);
    }
}

#[test]
fn negative_zero_origin_and_velocity_normalize_to_identical_bytes() {
    let limits = AssetLimits::default();
    let q_pos = Quantizer::new(Vec3::new(0.0, 0.0, 0.0), 1024).unwrap();
    let q_neg = Quantizer::new(Vec3::new(-0.0, -0.0, -0.0), 1024).unwrap();
    let make = |q: Quantizer, vx: f32| {
        let mut b = NavGraphBuilder::new(NavMode::TopDown2D, efeengine_navigation::AgentProfile::top_down(0.5)).with_quantizer(q);
        let a = b.add_waypoint(NavPoint::Two(Vec2::new(0.0, 0.0)), 0).unwrap();
        let c = b.add_waypoint(NavPoint::Two(Vec2::new(2.0, 0.0)), 0).unwrap();
        b.connect(
            a,
            c,
            TransitionSpec::Link {
                kind: ActionKind::Step,
                takeoff: NavPoint::Two(Vec2::new(0.0, 0.0)),
                landing: NavPoint::Two(Vec2::new(2.0, 0.0)),
                area: 0,
                traversal_cost: 0,
                required_capabilities: 0,
                link_id: 1,
                initial_velocity: Some(NavPoint::Two(Vec2::new(vx, -0.0))),
                duration_ticks: 0,
                user_tag: 0,
                enabled: true,
            },
        )
        .unwrap();
        authored_baked(b.build().unwrap(), [0; 32], 0, 0.0)
    };
    let a = encode_navmesh(&make(q_pos, 0.0), &limits).unwrap();
    let b = encode_navmesh(&make(q_neg, -0.0), &limits).unwrap();
    assert_eq!(a, b);
}

#[test]
fn random_maps_all_modes_roundtrip_and_query_identically() {
    let limits = AssetLimits::default();
    let mut rng = Rng(0xC0FF_EE42_9137_55AA);

    // 1. Random TopDown2D and Ground3D waypoint graphs with random links and custom origins.
    for case in 0..24 {
        let is_3d = case % 2 == 1;
        let mode = if is_3d { NavMode::Ground3D } else { NavMode::TopDown2D };
        let qpu = 1u32 << (4 + rng.range_usize(8));
        let origin = if is_3d {
            Vec3::new(rng.range_f32(-8.0, 8.0), rng.range_f32(-2.0, 2.0), rng.range_f32(-8.0, 8.0))
        } else {
            Vec3::new(rng.range_f32(-8.0, 8.0), rng.range_f32(-8.0, 8.0), 0.0)
        };
        let q = Quantizer::new(origin, qpu).unwrap();
        let profile =
            if is_3d { efeengine_navigation::AgentProfile::ground_default() } else { efeengine_navigation::AgentProfile::top_down(0.35) };
        let mut b = NavGraphBuilder::new(mode, profile).with_quantizer(q);
        let node_count = 4 + rng.range_usize(12);
        let mut nodes = Vec::new();
        for i in 0..node_count {
            let p = if is_3d {
                NavPoint::Three(Vec3::new(i as f32 * 2.0 + rng.range_f32(-0.2, 0.2), rng.range_f32(-1.0, 2.0), rng.range_f32(-5.0, 5.0)))
            } else {
                NavPoint::Two(Vec2::new(i as f32 * 2.0 + rng.range_f32(-0.2, 0.2), rng.range_f32(-5.0, 5.0)))
            };
            nodes.push(b.add_waypoint(p, rng.range_usize(8) as u8).unwrap());
        }
        let mut next_link_id = 1u64;
        for i in 0..node_count - 1 {
            if rng.next_bool() {
                b.connect_both(
                    nodes[i],
                    nodes[i + 1],
                    TransitionSpec::WaypointEdge {
                        traversal_cost: (rng.range_usize(500)) as u64,
                        required_capabilities: (rng.range_usize(4)) as u32,
                        link_id: 0,
                    },
                )
                .unwrap();
            } else {
                let id = next_link_id;
                next_link_id += 1;
                let vel = if rng.next_bool() {
                    Some(if is_3d {
                        NavPoint::Three(Vec3::new(rng.range_f32(-3.0, 3.0), rng.range_f32(0.0, 5.0), rng.range_f32(-3.0, 3.0)))
                    } else {
                        NavPoint::Two(Vec2::new(rng.range_f32(-3.0, 3.0), rng.range_f32(-3.0, 3.0)))
                    })
                } else {
                    None
                };
                let takeoff = if is_3d {
                    NavPoint::Three(Vec3::new(i as f32 * 2.0, 0.0, 0.0))
                } else {
                    NavPoint::Two(Vec2::new(i as f32 * 2.0, 0.0))
                };
                let landing = if is_3d {
                    NavPoint::Three(Vec3::new((i + 1) as f32 * 2.0, 0.0, 0.0))
                } else {
                    NavPoint::Two(Vec2::new((i + 1) as f32 * 2.0, 0.0))
                };
                b.connect(
                    nodes[i],
                    nodes[i + 1],
                    TransitionSpec::Link {
                        kind: ActionKind::Door,
                        takeoff,
                        landing,
                        area: rng.range_usize(4) as u8,
                        traversal_cost: rng.range_usize(200) as u64,
                        required_capabilities: 0,
                        link_id: id,
                        initial_velocity: vel,
                        duration_ticks: rng.range_usize(60) as u32,
                        user_tag: rng.range_usize(1000) as u32,
                        enabled: rng.next_bool(),
                    },
                )
                .unwrap();
            }
        }
        let mut hash = [0u8; 32];
        hash[0] = case as u8;
        let orig = authored_baked(b.build().unwrap(), hash, 0, rng.range_f32(0.0, 0.5));
        let bytes = encode_navmesh(&orig, &limits).unwrap();
        let dec = decode_navmesh(&bytes, &limits).unwrap();
        assert_maps_equal(&orig, &dec);

        // Query parity on original vs decoded mesh.
        let s = if is_3d { NavPoint::Three(Vec3::ZERO) } else { NavPoint::Two(Vec2::ZERO) };
        let g = if is_3d {
            NavPoint::Three(Vec3::new((node_count - 1) as f32 * 2.0, 0.0, 0.0))
        } else {
            NavPoint::Two(Vec2::new((node_count - 1) as f32 * 2.0, 0.0))
        };
        let ext = NavExtent::uniform(12.0);
        let filter = NavFilter::all();
        let nq = NearestQuery::new(s, ext);
        let mut scratch_a = SearchScratch::with_capacity(4096, 1024).unwrap();
        let mut scratch_b = SearchScratch::with_capacity(4096, 1024).unwrap();
        let mut work_a = WorkBudget::unlimited();
        let mut work_b = WorkBudget::unlimited();
        assert_eq!(
            nearest_point(&orig.mesh, &nq, &filter, &mut scratch_a, &mut work_a),
            nearest_point(&dec.mesh, &nq, &filter, &mut scratch_b, &mut work_b)
        );
        let mut pq = PathQuery::new(MapId::INVALID, s, g, FilterId::INVALID, ext);
        pq.allow_partial = true;
        pq.max_states = 4096;
        let mut p_a = NavPath::new();
        let mut p_b = NavPath::new();
        let res_a = find_path_blocking(orig.mesh.clone().snapshot(), pq, filter, scratch_a, &mut p_a).map(|_| ());
        let res_b = find_path_blocking(dec.mesh.clone().snapshot(), pq, filter, scratch_b, &mut p_b).map(|_| ());
        assert_eq!(res_a, res_b);
        if res_a.is_ok() {
            assert_eq!(p_a.outcome, p_b.outcome);
            assert_eq!(p_a.graph_cost, p_b.graph_cost);
            assert_eq!(p_a.points(), p_b.points());
            assert_eq!(p_a.actions(), p_b.actions());
        }
    }

    // 2. Random Platform2D surfaces with jump/drop links.
    for case in 0..8 {
        let mut b = NavGraphBuilder::new(NavMode::Platform2D, efeengine_navigation::AgentProfile::platformer(0.3, 1.5, 4.0));
        let mut surfs = Vec::new();
        for i in 0..6 {
            let x0 = i as f32 * 5.0;
            let x1 = x0 + 2.0 + rng.range_f32(0.5, 2.0);
            let y = rng.range_f32(-3.0, 3.0);
            surfs.push(b.add_surface(Vec2::new(x0, y), Vec2::new(x1, y), (i + 1) as u64, (i % 3) as u8).unwrap());
        }
        for i in 0..surfs.len() - 1 {
            b.connect(
                surfs[i],
                surfs[i + 1],
                TransitionSpec::Link {
                    kind: ActionKind::Jump,
                    takeoff: NavPoint::Two(Vec2::new(i as f32 * 5.0 + 1.5, 0.0)),
                    landing: NavPoint::Two(Vec2::new((i + 1) as f32 * 5.0 + 0.5, 0.0)),
                    area: 0,
                    traversal_cost: 300,
                    required_capabilities: 0,
                    link_id: (case * 100 + i + 1) as u64,
                    initial_velocity: Some(NavPoint::Two(Vec2::new(3.0, 8.0))),
                    duration_ticks: 20,
                    user_tag: i as u32,
                    enabled: true,
                },
            )
            .unwrap();
        }
        let orig = authored_baked(b.build().unwrap(), [case as u8; 32], 0, 0.0);
        let bytes = encode_navmesh(&orig, &limits).unwrap();
        let dec = decode_navmesh(&bytes, &limits).unwrap();
        assert_maps_equal(&orig, &dec);
    }

    // 3. Random Ground3D convex polygon grids with reciprocal portals.
    for case in 0..6 {
        let cols = 2 + rng.range_usize(3);
        let rows = 2 + rng.range_usize(3);
        let mut b = NavGraphBuilder::new(NavMode::Ground3D, efeengine_navigation::AgentProfile::ground_default());
        for z in 0..rows {
            for x in 0..cols {
                let x0 = x as f32 * 4.0;
                let z0 = z as f32 * 4.0;
                // CCW when viewed from +Y (plane (x, -z)): (x0, z0+4), (x0+4, z0+4), (x0+4, z0), (x0, z0).
                b.add_polygon(
                    &[
                        NavPoint::Three(Vec3::new(x0, 0.0, z0 + 4.0)),
                        NavPoint::Three(Vec3::new(x0 + 4.0, 0.0, z0 + 4.0)),
                        NavPoint::Three(Vec3::new(x0 + 4.0, 0.0, z0)),
                        NavPoint::Three(Vec3::new(x0, 0.0, z0)),
                    ],
                    ((x + z + case) % 4) as u8,
                )
                .unwrap();
            }
        }
        b.connect_shared_edges().unwrap();
        let orig = authored_baked(b.build().unwrap(), [0xA0 | case as u8; 32], 0, 0.0);
        let bytes = encode_navmesh(&orig, &limits).unwrap();
        let dec = decode_navmesh(&bytes, &limits).unwrap();
        assert_maps_equal(&orig, &dec);
    }

    // 4. Random top-down outline-baked maps (with holes, obstacles, zones and links).
    for case in 0..6 {
        let mut room = Polygon2::rect(-8.0, -8.0, 8.0, 8.0, 0, 1);
        let hx = rng.range_i32(-2, 0) as f32;
        room.holes.push(vec![Vec2::new(hx, -1.5), Vec2::new(hx + 2.0, -1.5), Vec2::new(hx + 2.0, 1.5), Vec2::new(hx, 1.5)]);
        let obs = Polygon2::rect(3.0, -2.0, 4.5, 2.0, 0, 5);
        let zone = Zone2::rect(-7.0, 2.0, 2.0, 7.0, 1, 2, 10);
        let annex = Polygon2::rect(9.5, -3.0, 13.5, 3.0, 0, 2);
        let link = LinkSpec {
            id: 100 + case as u64,
            from: NavPoint::Two(Vec2::new(8.0, 0.0)),
            to: NavPoint::Two(Vec2::new(9.5, 0.0)),
            snap_extent: NavExtent::top_down(1.5),
            direction: LinkDirection::Both,
            kind: ActionKind::Door,
            required_capabilities: 0,
            area: 0,
            traversal_cost: 500,
            user_tag: 7,
            enabled: true,
            initial_velocity: None,
            duration_ticks: 10,
        };
        let input = TopDownInput { walkable: vec![room, annex], obstacles: vec![obs], zones: vec![zone], links: vec![link] };
        let radius = 0.25 + (case as f32) * 0.1;
        let cfg = BakeConfig::top_down(radius).with_top_down(TopDownBakeConfig::new(radius).with_cell_sizes(0.5, 4.0));
        let mut job = BakeJob::new(BakeInput::TopDown2D(input), cfg, BakeLimits::default()).unwrap();
        let baked = loop {
            if let BakeProgress::Complete(m) = job.step(BakeBudget::unlimited()).unwrap() {
                break m;
            }
        };
        let bytes = encode_navmesh(&baked, &limits).unwrap();
        let dec = decode_navmesh(&bytes, &limits).unwrap();
        assert_maps_equal(&baked, &dec);
    }
}

#[test]
fn valid_optional_unknown_section_and_tile_section_are_accepted() {
    let base_map = build_two_rooms_topdown();
    let limits = AssetLimits::default();
    let base = encode_navmesh(&base_map, &limits).unwrap();

    // Insert optional `TILE` (covering regions 0..2) and optional unknown `ZZZZ` (8 bytes).
    let section_count = REQUIRED_TAGS.len() + 2;
    let old_dir_end = HEADER_LEN + REQUIRED_TAGS.len() * DIR_ENTRY_LEN;
    let new_dir_end = HEADER_LEN + section_count * DIR_ENTRY_LEN;
    let delta = (new_dir_end - old_dir_end) as u64;

    let mut entries = Vec::new();
    for i in 0..REQUIRED_TAGS.len() {
        let off = HEADER_LEN + i * DIR_ENTRY_LEN;
        let mut e = base[off..off + DIR_ENTRY_LEN].to_vec();
        let old_sec_off = u64::from_le_bytes(e[16..24].try_into().unwrap());
        e[16..24].copy_from_slice(&(old_sec_off + delta).to_le_bytes());
        entries.push(e);
    }
    let body = &base[old_dir_end..];
    let tile_offset = new_dir_end as u64 + body.len() as u64;
    let mut tile_entry = [0u8; DIR_ENTRY_LEN];
    tile_entry[0..4].copy_from_slice(&TAG_TILE);
    tile_entry[4..8].copy_from_slice(&1u32.to_le_bytes());
    tile_entry[8..12].copy_from_slice(&STRIDE_TILE.to_le_bytes());
    tile_entry[12..16].copy_from_slice(&SECTION_FLAG_OPTIONAL.to_le_bytes());
    tile_entry[16..24].copy_from_slice(&tile_offset.to_le_bytes());
    tile_entry[24..32].copy_from_slice(&(STRIDE_TILE as u64).to_le_bytes());

    let mut tile_bytes = [0u8; STRIDE_TILE as usize];
    let bounds = base_map.mesh.bounds_q().unwrap();
    tile_bytes[8..12].copy_from_slice(&0u32.to_le_bytes()); // region_start
    tile_bytes[12..16].copy_from_slice(&(base_map.mesh.region_count() as u32).to_le_bytes());
    tile_bytes[16..20].copy_from_slice(&bounds.min.x.to_le_bytes());
    tile_bytes[20..24].copy_from_slice(&bounds.min.y.to_le_bytes());
    tile_bytes[24..28].copy_from_slice(&bounds.min.z.to_le_bytes());
    tile_bytes[28..32].copy_from_slice(&bounds.max.x.to_le_bytes());
    tile_bytes[32..36].copy_from_slice(&bounds.max.y.to_le_bytes());
    tile_bytes[36..40].copy_from_slice(&bounds.max.z.to_le_bytes());

    let unk_offset = tile_offset + tile_bytes.len() as u64;
    let mut unk_entry = [0u8; DIR_ENTRY_LEN];
    unk_entry[0..4].copy_from_slice(b"ZZZZ");
    unk_entry[4..8].copy_from_slice(&1u32.to_le_bytes());
    unk_entry[8..12].copy_from_slice(&8u32.to_le_bytes());
    unk_entry[12..16].copy_from_slice(&SECTION_FLAG_OPTIONAL.to_le_bytes());
    unk_entry[16..24].copy_from_slice(&unk_offset.to_le_bytes());
    unk_entry[24..32].copy_from_slice(&8u64.to_le_bytes());

    // Keep directory strictly sorted by tag: ACTN, EDGE, PROF, PRTL, REGN, TILE, VERT, ZZZZ.
    entries.insert(5, tile_entry.to_vec());
    entries.push(unk_entry.to_vec());

    let mut out = Vec::new();
    out.extend_from_slice(&base[..HEADER_LEN]);
    for e in &entries {
        out.extend_from_slice(e);
    }
    out.extend_from_slice(body);
    out.extend_from_slice(&tile_bytes);
    out.extend_from_slice(&[0xAB; 8]);
    let file_len = out.len() as u64;
    out[16..24].copy_from_slice(&file_len.to_le_bytes());
    out[28..32].copy_from_slice(&(section_count as u32).to_le_bytes());
    let digest = compute_integrity_hash(&out);
    out[INTEGRITY_HASH_OFFSET..INTEGRITY_HASH_OFFSET + HASH_LEN].copy_from_slice(&digest);

    let decoded = decode_navmesh(&out, &limits).expect("valid optional TILE + unknown optional section must decode");
    assert_maps_equal(&base_map, &decoded);
}
