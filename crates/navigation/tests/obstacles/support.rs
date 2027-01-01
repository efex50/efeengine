//! Shared RNG, fixtures and graph builders for dynamic obstacle tests.

#[path = "../fixtures/graph/mod.rs"]
pub(super) mod fixtures;

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    ActionKind, AgentProfile, FilterId, LinkDirection, LinkSpec, MapId, NavExtent, NavFilter, NavGraphBuilder, NavMesh, NavMode, NavPath,
    NavPoint, NavSearch, Navigation, PathQuery, Quantizer, RequestStatus, SearchProgress, SearchScratch, WorkBudget,
};

pub(super) struct Rng(pub(super) u64);
impl Rng {
    pub(super) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub(super) fn usize(&mut self, max_excl: usize) -> usize {
        (self.next() as usize) % max_excl
    }
    pub(super) fn bool(&mut self, num: u64, den: u64) -> bool {
        (self.next() % den) < num
    }
}

pub(super) fn path_fingerprint(mesh: NavMesh, start: NavPoint, goal: NavPoint, extent: NavExtent) -> (u64, u64, String) {
    let q = PathQuery::new(MapId::INVALID, start, goal, FilterId::INVALID, extent);
    let mut search = NavSearch::begin(mesh.snapshot(), q, NavFilter::all(), SearchScratch::with_capacity(512, 256).unwrap()).unwrap();
    let mut budget = WorkBudget::unlimited();
    loop {
        if search.advance(&mut budget).unwrap() == SearchProgress::Done {
            break;
        }
    }
    let spent = budget.spent();
    let mut path = NavPath::with_capacity(256, 256, 64);
    let _ = search.finish_into(&mut path).unwrap();
    let mut h = blake3::Hasher::new();
    h.update(&path.graph_cost.to_le_bytes());
    h.update(&(path.points().len() as u64).to_le_bytes());
    for p in path.points() {
        match p.position {
            NavPoint::Two(v) => {
                h.update(&v.x.to_bits().to_le_bytes());
                h.update(&v.y.to_bits().to_le_bytes());
            }
            NavPoint::Three(v) => {
                h.update(&v.x.to_bits().to_le_bytes());
                h.update(&v.y.to_bits().to_le_bytes());
                h.update(&v.z.to_bits().to_le_bytes());
            }
        }
        h.update(&[p.area]);
    }
    for r in path.corridor() {
        h.update(&r.region.to_le_bytes());
    }
    (spent, path.graph_cost, h.finalize().to_hex().to_string())
}

pub(super) fn run_nav_to_done(nav: &mut Navigation, req: efeengine_navigation::RequestId) -> RequestStatus {
    for _ in 0..500 {
        nav.advance_tick();
        let st = nav.status(req).unwrap();
        if st.is_terminal() {
            return st;
        }
    }
    panic!("request did not finish in 500 ticks");
}

pub(super) fn make_two_lane_2d() -> NavMesh {
    // Two parallel corridors joining start (region 0) and goal (region 5):
    // north lane: 0 -> 1 -> 2 -> 5
    // south lane: 0 -> 3 -> 4 -> 5
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.4)).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_2d(0.0, 0.0, 4.0, 12.0), 0).unwrap(); // 0: west
    b.add_polygon(&fixtures::rect_2d(4.0, 8.0, 10.0, 12.0), 0).unwrap(); // 1: north-a
    b.add_polygon(&fixtures::rect_2d(10.0, 8.0, 16.0, 12.0), 0).unwrap(); // 2: north-b
    b.add_polygon(&fixtures::rect_2d(4.0, 0.0, 10.0, 4.0), 0).unwrap(); // 3: south-a
    b.add_polygon(&fixtures::rect_2d(10.0, 0.0, 16.0, 4.0), 0).unwrap(); // 4: south-b
    b.add_polygon(&fixtures::rect_2d(16.0, 0.0, 20.0, 12.0), 0).unwrap(); // 5: east
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

pub(super) fn make_stacked_3d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 0.0), 0).unwrap(); // 0: floor y=0
    b.add_polygon(&fixtures::rect_3d(0.0, 0.0, 10.0, 10.0, 4.0), 0).unwrap(); // 1: floor y=4
    b.add_link(LinkSpec {
        id: 100,
        from: NavPoint::Three(Vec3::new(9.0, 0.0, 5.0)),
        to: NavPoint::Three(Vec3::new(9.0, 4.0, 5.0)),
        snap_extent: NavExtent::uniform(0.5),
        direction: LinkDirection::Both,
        kind: ActionKind::Ladder,
        required_capabilities: 0,
        area: 0,
        traversal_cost: 500,
        user_tag: 1,
        enabled: true,
        initial_velocity: None,
        duration_ticks: 20,
    })
    .unwrap();
    b.build().unwrap()
}
