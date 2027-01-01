//! Authored navigation maps for all three modes (WP13 version 0.1 demonstration).
//!
//! Includes a polygon room with a central hole built from convex regions in both `Ground3D` and
//! `TopDown2D`, a multi-tier `Platform2D` arena with jump/drop/drop-through/ladder/step links, and
//! our own copied waypoint graphs shaped like Dust2 and Assault (independent of `examples/adana1.6`).

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, AgentProfile, BakeBudget, BakeConfig, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, LinkDirection, LinkSpec,
    NavExtent, NavGraphBuilder, NavMesh, NavMode, NavPoint, Polygon2, Quantizer, TopDownBakeConfig, TopDownInput, TransitionSpec, Zone2,
};

/// Selectable scenes inside the navigation demo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DemoScene {
    /// 3D convex-polygon room with a central pillar hole, weighted mud alcove and raised step.
    Ground3DRoom = 0,
    /// 3D waypoint graph shaped like the Dust2 layout (local copy).
    Ground3DDust2 = 1,
    /// 3D waypoint graph shaped like the Assault layout (local copy).
    Ground3DAssault = 2,
    /// Top-down 2D convex-polygon room with a central hole, weighted mud lane and door link.
    TopDown2DRoom = 3,
    /// Platformer 2D intervals connected by ladder, drop, drop-through, jump and step links.
    Platform2DArena = 4,
    /// Top-down map baked from a rotated box, a ball and a capsule.
    TopDown2DColliders = 5,
    /// Generated platformer map baked from physics2d colliders via `capture_platformer`.
    Platform2DGenerated = 6,
    /// Generated platformer map driven by an ECS `NavAgent` and real `CharacterController2D`.
    Platform2DAgent = 7,
    /// Two-floor building baked from 3D triangles (stairs, ramp, bridge, door).
    Ground3DBuilding = 8,
}

impl DemoScene {
    /// All scenes in deterministic switcher order.
    pub const ALL: [Self; 9] = [
        Self::Ground3DRoom,
        Self::Ground3DDust2,
        Self::Ground3DAssault,
        Self::TopDown2DRoom,
        Self::Platform2DArena,
        Self::TopDown2DColliders,
        Self::Platform2DGenerated,
        Self::Platform2DAgent,
        Self::Ground3DBuilding,
    ];

    /// Index into fixed-size per-scene arrays.
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Short CLI/query slug for `NAV_DEMO_MODE` and `?mode=`.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Ground3DRoom => "ground3d",
            Self::Ground3DDust2 => "dust2",
            Self::Ground3DAssault => "assault",
            Self::TopDown2DRoom => "topdown2d",
            Self::Platform2DArena => "platform2d",
            Self::TopDown2DColliders => "colliders2d",
            Self::Platform2DGenerated => "platformer-gen",
            Self::Platform2DAgent => "platformer-agent",
            Self::Ground3DBuilding => "building3d",
        }
    }

    /// Parse a scene from a slug or short alias.
    pub fn from_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ground3d" | "3d" | "room3d" => Some(Self::Ground3DRoom),
            "dust2" => Some(Self::Ground3DDust2),
            "assault" => Some(Self::Ground3DAssault),
            "topdown2d" | "topdown" | "2d" | "room2d" => Some(Self::TopDown2DRoom),
            "platform2d" | "platformer" | "platform" => Some(Self::Platform2DArena),
            "colliders2d" => Some(Self::TopDown2DColliders),
            "platformer-gen" | "platform2d-gen" | "platformgen" => Some(Self::Platform2DGenerated),
            "platformer-agent" | "agent" => Some(Self::Platform2DAgent),
            "building3d" | "building" => Some(Self::Ground3DBuilding),
            _ => None,
        }
    }

    /// Display label shown in the HUD.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ground3DRoom => "3D Ground: Hole Room",
            Self::Ground3DDust2 => "3D Waypoints: Dust2",
            Self::Ground3DAssault => "3D Waypoints: Assault",
            Self::TopDown2DRoom => "Top-Down 2D: Hole Room",
            Self::Platform2DArena => "Platformer 2D: Ledges",
            Self::TopDown2DColliders => "Top-Down 2D: Collider Room",
            Self::Platform2DGenerated => "Platformer (generated)",
            Self::Platform2DAgent => "Platformer (ECS agent)",
            Self::Ground3DBuilding => "3D Ground: Building",
        }
    }

    /// Navigation mode of this scene.
    pub const fn mode(self) -> NavMode {
        match self {
            Self::Ground3DRoom | Self::Ground3DDust2 | Self::Ground3DAssault | Self::Ground3DBuilding => NavMode::Ground3D,
            Self::TopDown2DRoom | Self::TopDown2DColliders => NavMode::TopDown2D,
            Self::Platform2DArena | Self::Platform2DGenerated | Self::Platform2DAgent => NavMode::Platform2D,
        }
    }

    /// Projection extent used for path queries on this scene.
    pub const fn extent(self) -> NavExtent {
        match self {
            Self::Ground3DRoom => NavExtent::uniform(4.0),
            Self::Ground3DDust2 | Self::Ground3DAssault => NavExtent::uniform(12.0),
            Self::TopDown2DRoom | Self::TopDown2DColliders => NavExtent::top_down(3.0),
            Self::Platform2DArena | Self::Platform2DGenerated | Self::Platform2DAgent => NavExtent::uniform(3.0),
            // Short vertically, so that a point never snaps to the other floor.
            Self::Ground3DBuilding => NavExtent { horizontal: 1.0, up: 0.6, down: 0.6 },
        }
    }

    /// Cycle to the next scene.
    pub const fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    /// Build the immutable authored [`NavMesh`] for this scene.
    pub fn build_mesh(self) -> NavMesh {
        match self {
            Self::Ground3DRoom => build_room_with_hole_3d(),
            Self::Ground3DDust2 => build_waypoint_graph(&DUST2_WAYPOINTS, &DUST2_EDGES),
            Self::Ground3DAssault => build_waypoint_graph(&ASSAULT_WAYPOINTS, &ASSAULT_EDGES),
            Self::TopDown2DRoom => build_room_with_hole_2d(),
            Self::Platform2DArena => build_platformer_arena(),
            Self::TopDown2DColliders => crate::collider_room::bake().expect("bake collider room").mesh,
            Self::Platform2DGenerated | Self::Platform2DAgent => {
                crate::platformer_gen::build().expect("bake generated platformer").baked.mesh
            }
            Self::Ground3DBuilding => crate::building3d::bake(&crate::building3d::solids()).expect("bake building").mesh,
        }
    }

    /// Preset `(start, goal)` pairs cycling through interesting routes.
    pub fn presets(self) -> [(NavPoint, NavPoint); 3] {
        match self {
            Self::Ground3DRoom => [
                (NavPoint::Three(Vec3::new(-9.0, 0.0, 9.0)), NavPoint::Three(Vec3::new(9.0, 0.0, -9.0))),
                (NavPoint::Three(Vec3::new(-9.0, 0.0, -9.0)), NavPoint::Three(Vec3::new(14.5, 1.5, 0.0))),
                (NavPoint::Three(Vec3::new(-9.0, 0.0, 0.0)), NavPoint::Three(Vec3::new(9.0, 0.0, 0.0))),
            ],
            Self::Ground3DDust2 => [
                (NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[1])), NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[18]))),
                (NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[0])), NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[7]))),
                (NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[2])), NavPoint::Three(Vec3::from_array(DUST2_WAYPOINTS[14]))),
            ],
            Self::Ground3DAssault => [
                (NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[0])), NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[6]))),
                (NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[3])), NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[9]))),
                (NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[13])), NavPoint::Three(Vec3::from_array(ASSAULT_WAYPOINTS[7]))),
            ],
            Self::TopDown2DRoom => [
                (NavPoint::Two(Vec2::new(-8.0, -8.0)), NavPoint::Two(Vec2::new(8.0, 8.0))),
                (NavPoint::Two(Vec2::new(-8.0, 0.0)), NavPoint::Two(Vec2::new(13.0, 0.0))),
                (NavPoint::Two(Vec2::new(-8.0, 8.0)), NavPoint::Two(Vec2::new(8.0, -8.0))),
            ],
            Self::TopDown2DColliders => [
                (NavPoint::Two(Vec2::new(-8.0, -7.0)), NavPoint::Two(Vec2::new(8.0, 7.0))),
                (NavPoint::Two(Vec2::new(-8.0, 1.0)), NavPoint::Two(Vec2::new(8.0, 1.0))),
                (NavPoint::Two(Vec2::new(-8.0, 7.0)), NavPoint::Two(Vec2::new(8.0, -7.0))),
            ],
            Self::Ground3DBuilding => [
                // Up the stairs, down the ramp and through the door, then from under the bridge onto it.
                (NavPoint::Three(Vec3::new(0.0, 0.0, 2.5)), NavPoint::Three(Vec3::new(-4.0, 3.0, -4.75))),
                (NavPoint::Three(Vec3::new(5.5, 3.0, -4.75)), NavPoint::Three(Vec3::new(-4.0, 0.0, 5.0))),
                (NavPoint::Three(Vec3::new(0.75, 0.0, -4.5)), NavPoint::Three(Vec3::new(0.75, 3.0, -4.5))),
            ],
            Self::Platform2DArena => [
                (NavPoint::Two(Vec2::new(-11.0, -4.0)), NavPoint::Two(Vec2::new(15.0, -1.0))),
                (NavPoint::Two(Vec2::new(-12.0, 0.0)), NavPoint::Two(Vec2::new(8.0, 0.0))),
                (NavPoint::Two(Vec2::new(-10.0, -4.0)), NavPoint::Two(Vec2::new(2.0, 4.0))),
            ],
            Self::Platform2DGenerated | Self::Platform2DAgent => [
                (NavPoint::Two(Vec2::new(-3.0, -4.0)), NavPoint::Two(Vec2::new(-7.5, -0.9))),
                (NavPoint::Two(Vec2::new(-2.0, -2.4)), NavPoint::Two(Vec2::new(8.5, -3.7))),
                (NavPoint::Two(Vec2::new(-7.5, -4.0)), NavPoint::Two(Vec2::new(1.5, -2.0))),
            ],
        }
    }
}

/// Independent copy of the Dust2-shaped waypoint coordinates.
pub const DUST2_WAYPOINTS: [[f32; 3]; 23] = [
    [-3.5, 2.42, 33.5],
    [-28.0, 2.42, 33.0],
    [16.0, 2.42, 33.0],
    [-30.0, 0.02, 16.0],
    [-28.5, 0.02, 1.0],
    [-29.0, 0.02, -7.0],
    [-29.0, 0.02, -14.0],
    [-23.5, 0.06, -28.0],
    [-21.5, 0.02, -25.5],
    [-14.0, 0.02, -25.5],
    [-4.0, 0.02, -23.0],
    [9.0, 0.02, -27.0],
    [15.0, 0.6, -22.5],
    [-3.5, 0.02, -6.0],
    [-16.0, 0.02, -5.8],
    [-3.5, 0.02, 11.0],
    [4.0, 2.62, -16.0],
    [9.5, 3.12, -26.5],
    [22.2, 2.68, -32.2],
    [31.5, 0.02, -10.0],
    [26.5, 0.02, 7.0],
    [19.5, 0.02, 10.0],
    [17.0, 0.02, 20.0],
];

/// Independent copy of the Dust2-shaped undirected waypoint edges.
pub const DUST2_EDGES: [(usize, usize); 27] = [
    (0, 1),
    (0, 2),
    (0, 15),
    (1, 3),
    (3, 4),
    (4, 5),
    (5, 6),
    (5, 14),
    (6, 7),
    (7, 8),
    (8, 9),
    (9, 10),
    (10, 11),
    (11, 12),
    (12, 18),
    (10, 13),
    (13, 14),
    (13, 15),
    (13, 16),
    (16, 17),
    (17, 18),
    (18, 19),
    (19, 20),
    (20, 21),
    (21, 22),
    (22, 2),
    (15, 22),
];

/// Independent copy of the Assault-shaped waypoint coordinates.
pub const ASSAULT_WAYPOINTS: [[f32; 3]; 19] = [
    [0.0, 0.02, 25.0],
    [-15.0, 0.02, 23.0],
    [15.0, 0.02, 22.0],
    [-25.5, 4.22, 18.0],
    [-25.5, 4.22, -10.0],
    [-10.0, 5.42, -10.0],
    [5.5, 5.42, -12.4],
    [16.0, 5.42, -4.0],
    [25.0, 0.02, 10.0],
    [25.0, 0.02, -8.0],
    [-2.0, 0.02, 9.0],
    [-2.0, 0.02, -2.0],
    [-5.0, 0.02, -10.0],
    [-17.0, 0.02, -17.0],
    [-7.0, 0.02, -20.0],
    [5.5, 2.62, -12.4],
    [12.0, 2.62, -18.0],
    [16.0, 0.02, 8.0],
    [16.0, 0.02, -3.0],
];

/// Independent copy of the Assault-shaped undirected waypoint edges.
pub const ASSAULT_EDGES: [(usize, usize); 26] = [
    (0, 1),
    (0, 2),
    (0, 10),
    (1, 3),
    (1, 10),
    (1, 13),
    (3, 4),
    (4, 5),
    (5, 6),
    (5, 7),
    (6, 15),
    (7, 8),
    (2, 8),
    (2, 17),
    (8, 9),
    (10, 11),
    (11, 12),
    (12, 14),
    (13, 14),
    (14, 15),
    (14, 16),
    (15, 16),
    (17, 18),
    (18, 12),
    (18, 9),
    (18, 16),
];

fn rect_2d(x0: f32, y0: f32, x1: f32, y1: f32) -> [NavPoint; 4] {
    [NavPoint::Two(Vec2::new(x0, y0)), NavPoint::Two(Vec2::new(x1, y0)), NavPoint::Two(Vec2::new(x1, y1)), NavPoint::Two(Vec2::new(x0, y1))]
}

fn rect_3d(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> [NavPoint; 4] {
    // CCW when viewed down from +Y.
    [
        NavPoint::Three(Vec3::new(x0, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z0)),
        NavPoint::Three(Vec3::new(x0, y, z0)),
    ]
}

fn build_waypoint_graph(positions: &[[f32; 3]], edges: &[(usize, usize)]) -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    let ids: Vec<_> = positions.iter().map(|&p| b.add_waypoint(NavPoint::Three(Vec3::from_array(p)), 0).expect("valid waypoint")).collect();
    for &(u, v) in edges {
        b.connect_both(ids[u], ids[v], TransitionSpec::waypoint_edge()).expect("valid edge");
    }
    b.build().expect("valid waypoint mesh")
}

/// 3D ground room `[-12, 12] x [-12, 12]` with central pillar hole `[-3, 3] x [-3, 3]`,
/// higher-cost north-east patch (area 1) and raised east platform (`y = 1.5`) reached by jump/drop links.
fn build_room_with_hole_3d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    // 4 convex quads wrapping the central hole.
    b.add_polygon(&rect_3d(-12.0, 3.0, 12.0, 12.0, 0.0), 0).expect("south");
    b.add_polygon(&rect_3d(-12.0, -12.0, 12.0, -3.0, 0.0), 0).expect("north");
    b.add_polygon(&rect_3d(-12.0, -3.0, -3.0, 3.0, 0.0), 0).expect("west");
    b.add_polygon(&rect_3d(3.0, -3.0, 12.0, 3.0, 0.0), 1).expect("east mud");
    // Raised alcove disconnected spatially and linked by jump + drop.
    let alcove = b.add_polygon(&rect_3d(13.0, -4.0, 17.0, 4.0, 1.5), 0).expect("alcove");
    b.connect_shared_edges().expect("shared edges");
    let east = efeengine_navigation::RegionId(3);
    b.connect(
        east,
        alcove,
        TransitionSpec::Link {
            kind: ActionKind::Jump,
            takeoff: NavPoint::Three(Vec3::new(11.5, 0.0, 0.0)),
            landing: NavPoint::Three(Vec3::new(13.5, 1.5, 0.0)),
            area: 0,
            traversal_cost: 2_500,
            required_capabilities: 0,
            link_id: 1,
            initial_velocity: Some(NavPoint::Three(Vec3::new(2.0, 5.5, 0.0))),
            duration_ticks: 30,
            user_tag: 1,
            enabled: true,
        },
    )
    .expect("jump link");
    b.connect(
        alcove,
        east,
        TransitionSpec::Link {
            kind: ActionKind::Drop,
            takeoff: NavPoint::Three(Vec3::new(13.5, 1.5, 1.5)),
            landing: NavPoint::Three(Vec3::new(11.5, 0.0, 1.5)),
            area: 0,
            traversal_cost: 1_500,
            required_capabilities: 0,
            link_id: 2,
            initial_velocity: None,
            duration_ticks: 18,
            user_tag: 2,
            enabled: true,
        },
    )
    .expect("drop link");
    b.build().expect("valid 3d hole room")
}

/// Top-down 2D room `[-10, 10] x [-10, 10]` with central hole `[-2, 2] x [-2, 2]`,
/// high-cost mud east region (area 1) and a side room connected via a `Door` link.
fn build_room_with_hole_2d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.45)).with_quantizer(Quantizer::meters());
    b.add_polygon(&rect_2d(-10.0, -10.0, 10.0, -2.0), 0).expect("bottom");
    b.add_polygon(&rect_2d(-10.0, 2.0, 10.0, 10.0), 0).expect("top");
    b.add_polygon(&rect_2d(-10.0, -2.0, -2.0, 2.0), 0).expect("left");
    let right = b.add_polygon(&rect_2d(2.0, -2.0, 10.0, 2.0), 1).expect("right mud");
    let annex = b.add_polygon(&rect_2d(11.5, -4.0, 15.5, 4.0), 0).expect("annex");
    b.connect_shared_edges().expect("shared edges");
    b.connect_both(
        right,
        annex,
        TransitionSpec::Link {
            kind: ActionKind::Door,
            takeoff: NavPoint::Two(Vec2::new(10.0, 0.0)),
            landing: NavPoint::Two(Vec2::new(11.5, 0.0)),
            area: 0,
            traversal_cost: 2_000,
            required_capabilities: 0,
            link_id: 10,
            initial_velocity: None,
            duration_ticks: 12,
            user_tag: 10,
            enabled: true,
        },
    )
    .expect("door link");
    b.build().expect("valid 2d hole room")
}

/// Outline input matching [`build_room_with_hole_2d`] for WP7/WP8 generation in the demo.
pub fn topdown_room_outline() -> TopDownInput {
    let mut main_room = Polygon2::rect(-10.0, -10.0, 10.0, 10.0, 0, 1);
    main_room.holes.push(vec![Vec2::new(-2.0, -2.0), Vec2::new(2.0, -2.0), Vec2::new(2.0, 2.0), Vec2::new(-2.0, 2.0)]);
    let annex = Polygon2::rect(11.5, -4.0, 15.5, 4.0, 0, 2);
    let mud_zone = Zone2::rect(2.0, -2.0, 10.0, 2.0, 1, 1, 10);
    let door = LinkSpec {
        from: NavPoint::Two(Vec2::new(10.0, 0.0)),
        to: NavPoint::Two(Vec2::new(11.5, 0.0)),
        direction: LinkDirection::Both,
        kind: ActionKind::Door,
        area: 0,
        traversal_cost: 2_000,
        required_capabilities: 0,
        id: 10,
        initial_velocity: None,
        duration_ticks: 12,
        user_tag: 10,
        snap_extent: NavExtent::top_down(1.5),
        enabled: true,
    };
    TopDownInput { walkable: vec![main_room, annex], obstacles: Vec::new(), zones: vec![mud_zone], links: vec![door] }
}

/// Committed `.efnav` asset baked from `assets/navigation/topdown-room.navsrc` via `efe-nav-bake`.
pub const TOPDOWN_BAKED_EFNAV: &[u8] = include_bytes!("../assets/navigation/topdown-room.efnav");

/// Logical asset key used when loading [`TOPDOWN_BAKED_EFNAV`] through `efeengine_platform::fs`.
pub const TOPDOWN_BAKED_ASSET_KEY: &str = "navigation/topdown-room.efnav";

/// Canonical source hash expected for [`TOPDOWN_BAKED_EFNAV`].
pub fn topdown_room_expected_hash() -> [u8; 32] {
    efeengine_navigation::NormalizedTopDown::new(
        &topdown_room_outline(),
        Quantizer::meters(),
        TopDownBakeConfig::new(0.45).with_cell_sizes(0.25, 4.0),
        BakeLimits::default(),
    )
    .expect("valid top-down room outline")
    .input_hash()
}

/// Generate the top-down 2D room from its polygon outline via [`BakeJob`] (radius `0.45`).
pub fn build_room_with_hole_2d_baked() -> BakedMap {
    let cfg = BakeConfig::top_down(0.45).with_top_down(TopDownBakeConfig::new(0.45).with_cell_sizes(0.25, 4.0));
    let mut job = BakeJob::new(BakeInput::TopDown2D(topdown_room_outline()), cfg, BakeLimits::default()).expect("valid outline");
    loop {
        match job.step(BakeBudget::unlimited()).expect("outline bake succeeds") {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return map,
        }
    }
}

/// Multi-tier `Platform2D` arena exercising every link category.
fn build_platformer_arena() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Platform2D, AgentProfile::platformer(0.4, 1.8, 5.0)).with_quantizer(Quantizer::meters());
    let floor = b.add_surface(Vec2::new(-14.0, -4.0), Vec2::new(10.0, -4.0), 1, 0).expect("floor");
    let left_ledge = b.add_surface(Vec2::new(-13.0, 0.0), Vec2::new(-5.0, 0.0), 2, 0).expect("left ledge");
    let right_ledge = b.add_surface(Vec2::new(1.0, 0.0), Vec2::new(10.0, 0.0), 3, 1).expect("right one-way");
    let top_bridge = b.add_surface(Vec2::new(-5.0, 4.0), Vec2::new(4.0, 4.0), 4, 0).expect("top bridge");
    let far_island = b.add_surface(Vec2::new(12.0, -1.0), Vec2::new(17.0, -1.0), 5, 0).expect("far island");

    let mut add_link = |from, to, kind, takeoff, landing, link_id, dir| {
        let spec = TransitionSpec::Link {
            kind,
            takeoff: NavPoint::Two(takeoff),
            landing: NavPoint::Two(landing),
            area: 0,
            traversal_cost: 2_000,
            required_capabilities: 0,
            link_id,
            initial_velocity: None,
            duration_ticks: 24,
            user_tag: link_id as u32,
            enabled: true,
        };
        match dir {
            LinkDirection::Forward => b.connect(from, to, spec),
            LinkDirection::Both => b.connect_both(from, to, spec),
        }
        .expect("valid platformer link");
    };

    add_link(floor, left_ledge, ActionKind::Ladder, Vec2::new(-7.0, -4.0), Vec2::new(-7.0, 0.0), 20, LinkDirection::Both);
    add_link(right_ledge, floor, ActionKind::DropThrough, Vec2::new(5.5, 0.0), Vec2::new(5.5, -4.0), 21, LinkDirection::Forward);
    add_link(top_bridge, right_ledge, ActionKind::Drop, Vec2::new(3.5, 4.0), Vec2::new(3.5, 0.0), 22, LinkDirection::Forward);
    add_link(floor, right_ledge, ActionKind::Jump, Vec2::new(-1.0, -4.0), Vec2::new(2.0, 0.0), 23, LinkDirection::Forward);
    add_link(left_ledge, top_bridge, ActionKind::Jump, Vec2::new(-5.5, 0.0), Vec2::new(-4.5, 4.0), 24, LinkDirection::Forward);
    add_link(right_ledge, far_island, ActionKind::Jump, Vec2::new(9.5, 0.0), Vec2::new(12.5, -1.0), 25, LinkDirection::Forward);
    add_link(far_island, floor, ActionKind::Step, Vec2::new(12.0, -1.0), Vec2::new(9.5, -4.0), 26, LinkDirection::Forward);

    // Also add one bidirectional snap link on the upper tier to verify `add_link` works with demo coords.
    b.add_link(LinkSpec {
        from: NavPoint::Two(Vec2::new(3.0, 4.0)),
        to: NavPoint::Two(Vec2::new(7.5, 0.0)),
        direction: LinkDirection::Forward,
        kind: ActionKind::Jump,
        area: 0,
        traversal_cost: 2_600,
        required_capabilities: 0,
        id: 27,
        initial_velocity: Some(NavPoint::Two(Vec2::new(3.0, 5.0))),
        duration_ticks: 30,
        user_tag: 27,
        snap_extent: NavExtent::uniform(1.0),
        enabled: true,
    })
    .expect("snap link");

    b.build().expect("valid platformer arena")
}
