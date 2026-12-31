//! Independent navigation test fixtures (copied graph data from Adana 1.6 and fixed room meshes).
//!
//! These fixtures intentionally duplicate only the raw waypoint coordinates and edge pairs so
//! `efeengine-navigation` has zero dependency on `examples/adana1.6`.

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{AgentProfile, NavGraphBuilder, NavMesh, NavMode, NavPoint, Quantizer, RegionId, TransitionSpec};

/// Raw waypoint coordinates from `examples/adana1.6/src/map/dust2.rs:323-347`.
pub const DUST2_WAYPOINTS: [[f32; 3]; 23] = [
    [-3.5, 2.42, 33.5],   // 0
    [-28.0, 2.42, 33.0],  // 1
    [16.0, 2.42, 33.0],   // 2
    [-30.0, 0.02, 16.0],  // 3
    [-28.5, 0.02, 1.0],   // 4
    [-29.0, 0.02, -7.0],  // 5
    [-29.0, 0.02, -14.0], // 6
    [-23.5, 0.06, -28.0], // 7
    [-21.5, 0.02, -25.5], // 8
    [-14.0, 0.02, -25.5], // 9
    [-4.0, 0.02, -23.0],  // 10
    [9.0, 0.02, -27.0],   // 11
    [15.0, 0.6, -22.5],   // 12
    [-3.5, 0.02, -6.0],   // 13
    [-16.0, 0.02, -5.8],  // 14
    [-3.5, 0.02, 11.0],   // 15
    [4.0, 2.62, -16.0],   // 16
    [9.5, 3.12, -26.5],   // 17
    [22.2, 2.68, -32.2],  // 18
    [31.5, 0.02, -10.0],  // 19
    [26.5, 0.02, 7.0],    // 20
    [19.5, 0.02, 10.0],   // 21
    [17.0, 0.02, 20.0],   // 22
];

/// Undirected edge pairs from `examples/adana1.6/src/map/dust2.rs:348-359`.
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

/// Raw waypoint coordinates from `examples/adana1.6/src/map/assault.rs:259-279`.
pub const ASSAULT_WAYPOINTS: [[f32; 3]; 19] = [
    [0.0, 0.02, 25.0],    // 0
    [-15.0, 0.02, 23.0],  // 1
    [15.0, 0.02, 22.0],   // 2
    [-25.5, 4.22, 18.0],  // 3
    [-25.5, 4.22, -10.0], // 4
    [-10.0, 5.42, -10.0], // 5
    [5.5, 5.42, -12.4],   // 6
    [16.0, 5.42, -4.0],   // 7
    [25.0, 0.02, 10.0],   // 8
    [25.0, 0.02, -8.0],   // 9
    [-2.0, 0.02, 9.0],    // 10
    [-2.0, 0.02, -2.0],   // 11
    [-5.0, 0.02, -10.0],  // 12
    [-17.0, 0.02, -17.0], // 13
    [-7.0, 0.02, -20.0],  // 14
    [5.5, 2.62, -12.4],   // 15
    [12.0, 2.62, -18.0],  // 16
    [16.0, 0.02, 8.0],    // 17
    [16.0, 0.02, -3.0],   // 18
];

/// Undirected edge pairs from `examples/adana1.6/src/map/assault.rs:280-292`.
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

#[allow(dead_code)]
pub fn build_waypoint_graph(positions: &[[f32; 3]], edges: &[(usize, usize)]) -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::Ground3D, AgentProfile::ground_default()).with_quantizer(Quantizer::meters());
    let ids: Vec<RegionId> = positions.iter().map(|&p| b.add_waypoint(NavPoint::Three(Vec3::from_array(p)), 0).unwrap()).collect();
    for &(u, v) in edges {
        b.connect_both(ids[u], ids[v], TransitionSpec::waypoint_edge()).unwrap();
    }
    b.build().unwrap()
}

#[allow(dead_code)]
pub fn build_dust2() -> NavMesh {
    build_waypoint_graph(&DUST2_WAYPOINTS, &DUST2_EDGES)
}

#[allow(dead_code)]
pub fn build_assault() -> NavMesh {
    build_waypoint_graph(&ASSAULT_WAYPOINTS, &ASSAULT_EDGES)
}

#[allow(dead_code)]
pub fn rect_2d(x0: f32, y0: f32, x1: f32, y1: f32) -> [NavPoint; 4] {
    [NavPoint::Two(Vec2::new(x0, y0)), NavPoint::Two(Vec2::new(x1, y0)), NavPoint::Two(Vec2::new(x1, y1)), NavPoint::Two(Vec2::new(x0, y1))]
}

#[allow(dead_code)]
pub fn rect_3d(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> [NavPoint; 4] {
    // CCW when viewed from +Y: (x0, z1) -> (x1, z1) -> (x1, z0) -> (x0, z0).
    [
        NavPoint::Three(Vec3::new(x0, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z1)),
        NavPoint::Three(Vec3::new(x1, y, z0)),
        NavPoint::Three(Vec3::new(x0, y, z0)),
    ]
}

/// Outer square `(0,0)-(20,20)` with inner hole `(8,8)-(12,12)` split into 4 connected convex rectangles.
#[allow(dead_code)]
pub fn build_room_with_hole_2d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    b.add_polygon(&rect_2d(0.0, 0.0, 20.0, 8.0), 0).unwrap(); // 0: bottom
    b.add_polygon(&rect_2d(0.0, 12.0, 20.0, 20.0), 0).unwrap(); // 1: top
    b.add_polygon(&rect_2d(0.0, 8.0, 8.0, 12.0), 0).unwrap(); // 2: left
    b.add_polygon(&rect_2d(12.0, 8.0, 20.0, 12.0), 0).unwrap(); // 3: right
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}

/// Concave U-shaped room (T04): bottom bar + left arm + right arm.
#[allow(dead_code)]
pub fn build_u_room_2d() -> NavMesh {
    let mut b = NavGraphBuilder::new(NavMode::TopDown2D, AgentProfile::top_down(0.5)).with_quantizer(Quantizer::meters());
    b.add_polygon(&rect_2d(0.0, 0.0, 16.0, 4.0), 0).unwrap();
    b.add_polygon(&rect_2d(0.0, 4.0, 4.0, 12.0), 0).unwrap();
    b.add_polygon(&rect_2d(12.0, 4.0, 16.0, 12.0), 0).unwrap();
    b.connect_shared_edges().unwrap();
    b.build().unwrap()
}
