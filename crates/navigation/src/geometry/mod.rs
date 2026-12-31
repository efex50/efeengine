//! Exact integer geometry predicates, distances and projections.
//!
//! All predicates and projections operate on quantized integer coordinates ([`QPoint`] and
//! [`Q2Point`]) with checked wide arithmetic so results are identical across native and `wasm32`.

pub mod distance;
pub mod predicates;
pub mod projection;

pub use distance::{
    dist_ceil_doubled, dist_floor_doubled, dist_sq_2d_i128, dist_sq_plane_q, dist_sq_q2point, dist_sq_qpoint, isqrt_ceil_u128,
    isqrt_floor_u128, point_to_aabb_dist_sq_plane, point_to_aabb_within_extent,
};
pub use predicates::{
    div_round_nearest_i128, intersect_segments_rounded, on_segment_i64, orient2d_i32, orient2d_i64, orient2d_plane, orient2d_plane_q2,
    point_in_convex_ccw_plane, segment_crosses_portal_closed, segment_on_directed_edge_ccw, segments_intersect_closed_i64,
    validate_convex_ccw_plane,
};
pub use projection::{
    closest_point_on_convex_2d, closest_point_on_convex_3d, closest_point_on_segment_2d, closest_point_on_segment_3d,
    closest_point_on_surface_interval, interpolate_height_on_convex_3d,
};
